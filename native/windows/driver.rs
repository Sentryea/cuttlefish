//! The exclusive Windows control lease and its ABI v1 manifest.

use super::super::{Device, Format, Status, SyncReport};
use super::Frames;
use ::windows::Win32::{
    Foundation::{
        ERROR_BUSY, ERROR_DELETE_PENDING, ERROR_DEVICE_IN_USE, ERROR_DEVICE_NOT_AVAILABLE,
        ERROR_DEVICE_NOT_CONNECTED, ERROR_DEVICE_REMOVED, ERROR_DEV_NOT_EXIST,
        ERROR_FILE_NOT_FOUND, ERROR_INVALID_HANDLE, ERROR_NOT_READY, ERROR_NO_SUCH_DEVICE,
        ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION, HANDLE, WIN32_ERROR,
    },
    System::IO::DeviceIoControl,
};
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

#[path = "driver_bridge.rs"]
mod bridge;
#[path = "driver_endpoints.rs"]
mod endpoints;
#[cfg(test)]
#[path = "driver_tests.rs"]
mod tests;
#[path = "uac2_backend.rs"]
pub(super) mod uac2;

pub(super) use bridge::Stream;

const PATH: &str = r"\\.\CuttlefishVirtualAudio";
const ABI: u32 = 1;
const MAX_FRAMES: usize = 512;
const CHANNELS: usize = 2;
const PCM_BYTES: usize = MAX_FRAMES * CHANNELS * 2;
const PORTCLS_FORMAT_LIMIT: &str =
    "PortCls ABI 1 仅支持双声道、48 kHz 和 128/256/512 帧桥接缓冲。";
const READ: u32 = 1;
const WRITE: u32 = 2;
const fn ioctl(function: u32, access: u32) -> u32 {
    (0x8337 << 16) | (access << 14) | (function << 2)
}
const VERSION: u32 = ioctl(0x800, READ);
const UPSERT: u32 = ioctl(0x801, WRITE);
const REMOVE: u32 = ioctl(0x802, WRITE);
const EXCHANGE: u32 = ioctl(0x803, READ | WRITE);
const NAME_UNITS: usize = 129;
const UPSERT_BYTES: usize = 8 + (NAME_UNITS + 3) * 2;
const HEADER_BYTES: usize = 16;

trait Control: Send {
    fn call(&mut self, code: u32, input: &[u8], output: &mut [u8]) -> io::Result<usize>;
}

impl Control for File {
    fn call(&mut self, code: u32, input: &[u8], output: &mut [u8]) -> io::Result<usize> {
        let mut bytes = 0;
        // The file is synchronous. The two slices and the byte count remain valid until return.
        unsafe {
            DeviceIoControl(
                HANDLE(self.as_raw_handle()),
                code,
                (!input.is_empty()).then(|| input.as_ptr().cast()),
                input.len() as u32,
                (!output.is_empty()).then(|| output.as_mut_ptr().cast()),
                output.len() as u32,
                Some(&mut bytes),
                None,
            )
        }
        .map_err(|error| {
            let hr = error.code().0 as u32;
            let code = if hr >> 16 == 0x8007 { hr & 0xffff } else { hr };
            io::Error::from_raw_os_error(code as i32)
        })?;
        Ok(bytes as usize)
    }
}

#[derive(Debug)]
enum Fault {
    Os(io::Error),
    ReplySize { expected: usize, actual: usize },
    Version(u32),
}

impl Fault {
    fn win32(&self) -> Option<WIN32_ERROR> {
        match self {
            Self::Os(error) => error.raw_os_error().map(|code| WIN32_ERROR(code as u32)),
            _ => None,
        }
    }

    fn disconnected(&self) -> bool {
        matches!(
            self.win32(),
            Some(
                ERROR_FILE_NOT_FOUND
                    | ERROR_PATH_NOT_FOUND
                    | ERROR_INVALID_HANDLE
                    | ERROR_NOT_READY
                    | ERROR_DEV_NOT_EXIST
                    | ERROR_DELETE_PENDING
                    | ERROR_NO_SUCH_DEVICE
                    | ERROR_DEVICE_NOT_CONNECTED
                    | ERROR_DEVICE_REMOVED
                    | ERROR_DEVICE_NOT_AVAILABLE
            )
        )
    }

    fn message(&self, operation: &str) -> String {
        match self {
            Self::Os(error) => format!("cuttlefish Windows 虚拟驱动{operation}失败。{error}"),
            Self::ReplySize { expected, actual } => format!(
                "cuttlefish Windows 虚拟驱动{operation}返回了 {actual} 字节，预期为 {expected} 字节。"
            ),
            Self::Version(version) => format!(
                "cuttlefish Windows 虚拟驱动 ABI 为 {version}，引擎需要 ABI {ABI}。"
            ),
        }
    }

    fn status(&self, operation: &str) -> Status {
        if self.disconnected() {
            Status::Unavailable
        } else if matches!(
            self.win32(),
            Some(ERROR_SHARING_VIOLATION | ERROR_BUSY | ERROR_DEVICE_IN_USE)
        ) {
            Status::Failed("cuttlefish Windows 虚拟驱动已被另一个引擎占用。".into())
        } else {
            Status::Failed(self.message(operation))
        }
    }
}

struct Lease {
    control: Mutex<Box<dyn Control>>,
    failure: OnceLock<Status>,
}

impl Lease {
    fn new(control: Box<dyn Control>) -> Self {
        Self {
            control: Mutex::new(control),
            failure: OnceLock::new(),
        }
    }

    fn call(&self, code: u32, input: &[u8], output: &mut [u8]) -> Result<(), Fault> {
        let actual = self
            .control
            .lock()
            .unwrap()
            .call(code, input, output)
            .map_err(Fault::Os)?;
        let expected = output.len();
        if actual != expected {
            return Err(Fault::ReplySize { expected, actual });
        }
        Ok(())
    }

    fn verify(&self) -> Result<(), Status> {
        if let Some(status) = self.failure.get() {
            return Err(status.clone());
        }
        let mut reply = [0; 4];
        self.call(VERSION, &[], &mut reply)
            .map_err(|fault| fault.status("查询 ABI 版本"))?;
        let version = u32::from_le_bytes(reply);
        if version != ABI {
            return Err(Fault::Version(version).status("查询 ABI 版本"));
        }
        Ok(())
    }

    fn exchange(
        &self,
        id: u64,
        read: bool,
        write: Option<&[f32]>,
        input: &mut [f32],
    ) -> Result<(), String> {
        let frames = input.len() / CHANNELS;
        let pcm_bytes = input.len() * 2;
        debug_assert!((1..=MAX_FRAMES).contains(&frames) && input.len() % CHANNELS == 0);
        debug_assert!(write.is_none_or(|output| output.len() == input.len()));
        let mut request = [0; HEADER_BYTES + PCM_BYTES];
        request[..8].copy_from_slice(&id.to_le_bytes());
        request[8..12].copy_from_slice(&(frames as u32).to_le_bytes());
        let flags = (if read { READ } else { 0 }) | (if write.is_some() { WRITE } else { 0 });
        request[12..16].copy_from_slice(&flags.to_le_bytes());
        let request = if let Some(samples) = write {
            for (word, &sample) in request[HEADER_BYTES..].chunks_exact_mut(2).zip(samples) {
                // Float-to-integer casts saturate. Quantize once, after summing every output.
                let pcm = (sample * 32768.0).round() as i16;
                word.copy_from_slice(&pcm.to_le_bytes());
            }
            &request[..HEADER_BYTES + pcm_bytes]
        } else {
            &request[..HEADER_BYTES]
        };
        let mut reply = [0; PCM_BYTES];
        let reply = if read { &mut reply[..pcm_bytes] } else { &mut [] };
        if let Err(fault) = self.call(EXCHANGE, request, reply) {
            if fault.disconnected() || matches!(fault, Fault::ReplySize { .. }) {
                let _ = self.failure.set(fault.status("音频交换"));
            }
            return Err(fault.message("音频交换"));
        }
        for (sample, word) in input.iter_mut().zip(reply.chunks_exact(2)) {
            *sample = i16::from_le_bytes([word[0], word[1]]) as f32 / 32768.0;
        }
        Ok(())
    }
}

fn check_format(channels: usize, format: Format) -> Result<(), &'static str> {
    if channels == CHANNELS
        && format.sample_rate == super::super::RATE
        && matches!(format.buffer_frames, 128 | 256 | 512)
    {
        Ok(())
    } else {
        Err(PORTCLS_FORMAT_LIMIT)
    }
}

fn validate_identity(device: &Device) -> Result<(), &'static str> {
    if device.id == 0 {
        return Err("Windows 虚拟设备 ID 必须非零。");
    }
    if device.name.is_empty() || device.name.chars().count() > 64 || device.name.contains('\0') {
        return Err("Windows 虚拟设备名称须为 1–64 个 Unicode 字符，且不能包含 NUL。");
    }
    Ok(())
}

fn upsert_request(device: &Device) -> Result<[u8; UPSERT_BYTES], &'static str> {
    validate_identity(device)?;
    check_format(device.channels, device.format)?;
    let mut request = [0; UPSERT_BYTES];
    request[..8].copy_from_slice(&device.id.to_le_bytes());
    // Up to 64 surrogate pairs, then a NUL and three reserved UTF-16 words.
    for (word, unit) in request[8..8 + (NAME_UNITS - 1) * 2]
        .chunks_exact_mut(2)
        .zip(device.name.encode_utf16())
    {
        word.copy_from_slice(&unit.to_le_bytes());
    }
    Ok(request)
}

/// An engine can only open devices whose system endpoints are ready.
#[derive(Clone, Default)]
pub struct BridgeAccess(Arc<Mutex<BTreeMap<u64, Arc<bridge::Endpoint>>>>);

impl BridgeAccess {
    pub(crate) fn stats(&self, id: u64, channels: usize, format: Format) -> Option<cuttlefish_uac2::BridgeStats> {
        let endpoint = self.0.lock().unwrap().get(&id)?.clone();
        if !endpoint.matches_format(channels, format) { return None; }
        endpoint.stats()
    }

    fn retire(&self, id: u64) {
        let endpoint = self.0.lock().unwrap().remove(&id);
        if let Some(endpoint) = endpoint {
            endpoint.retire();
        }
    }

    fn expose(&self, device: &Device, transport: Weak<dyn bridge::Transport>) {
        if self.0.lock().unwrap().get(&device.id).is_some_and(|endpoint| {
            endpoint.matches_format(device.channels, device.format)
        }) {
            return;
        }
        self.retire(device.id);
        self.0.lock().unwrap().insert(
            device.id,
            Arc::new(bridge::Endpoint::new(device, transport)),
        );
    }

    pub(super) fn open(
        &self,
        id: u64,
        input: bool,
        channels: usize,
        format: Format,
        callback: Box<Frames>,
    ) -> Result<Stream, String> {
        let endpoint = self
            .0
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or("此引擎未发布该 Windows 虚拟设备。")?;
        if !endpoint.matches_format(channels, format) {
            return Err("Windows 虚拟设备尚未应用请求的格式。".into());
        }
        endpoint.subscribe(input, callback)
    }
}

// AudioEndpointBuilder can keep the old MMDevice active after PortCls removes it.
// Do not register over it, or treat the first ACTIVE observation as stream readiness.
const STABLE_FOR: Duration = Duration::from_secs(1);
const PUBLICATION_TIMEOUT: Duration = Duration::from_secs(30);

struct AwaitingEndpoints {
    started: Instant,
    active_since: Option<Instant>,
    name: String,
}

enum Publication {
    AwaitingWithdrawal(Instant),
    AwaitingEndpoints(AwaitingEndpoints),
    Ready(String),
}

impl Publication {
    fn name(&self) -> Option<&str> {
        match self {
            Self::AwaitingWithdrawal(_) => None,
            Self::AwaitingEndpoints(state) => Some(&state.name),
            Self::Ready(name) => Some(name),
        }
    }
}

fn awaiting(report: &mut SyncReport, id: u64, since: Instant, now: Instant, timeout: &str) {
    if now.saturating_duration_since(since) >= PUBLICATION_TIMEOUT {
        report.errors.push((id, timeout.into()));
    } else {
        report.checking.push(id);
    }
}

pub struct Publisher {
    access: BridgeAccess,
    lease: Option<Arc<Lease>>,
    devices: BTreeMap<u64, Publication>,
    observed: endpoints::Active,
}

impl Publisher {
    pub fn new(access: BridgeAccess) -> Self {
        Self {
            access,
            lease: None,
            devices: BTreeMap::new(),
            observed: endpoints::Active::new(),
        }
    }

    pub fn sync_report(&mut self, devices: &[Device]) -> SyncReport {
        self.sync(
            devices,
            || {
                if !cfg!(target_arch = "x86_64") {
                    return Err(Status::Failed(
                        "cuttlefish Windows 虚拟驱动需要 x64 引擎。".into(),
                    ));
                }
                let control = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .share_mode(0)
                    .open(PATH)
                    .map_err(|error| Fault::Os(error).status("打开控制设备"))?;
                Ok(Box::new(control))
            },
            endpoints::active,
            Instant::now,
        )
    }

    fn sync(
        &mut self,
        devices: &[Device],
        connect: impl FnOnce() -> Result<Box<dyn Control>, Status>,
        observe: impl FnOnce(&endpoints::Active) -> Result<endpoints::Active, String>,
        clock: impl Fn() -> Instant,
    ) -> SyncReport {
        let mut report = SyncReport {
            status: Status::Ready,
            errors: Vec::new(),
            checking: Vec::new(),
            adjustable_format: true,
        };
        if let Err(status) = self.reconcile(devices, connect, observe, clock, &mut report) {
            self.disconnect();
            report.status = status;
            report.checking.clear();
        }
        report
    }

    fn reconcile(
        &mut self,
        devices: &[Device],
        connect: impl FnOnce() -> Result<Box<dyn Control>, Status>,
        observe: impl FnOnce(&endpoints::Active) -> Result<endpoints::Active, String>,
        clock: impl Fn() -> Instant,
        report: &mut SyncReport,
    ) -> Result<(), Status> {
        if self.lease.is_none() {
            self.lease = Some(Arc::new(Lease::new(connect()?)));
        }
        let lease = self.lease.as_ref().unwrap();
        // Query even when no graph streams are attached. The desired manifest is retried after loss.
        lease.verify()?;
        if devices.is_empty() && self.devices.is_empty() && self.observed.is_empty() {
            return Ok(());
        }
        let snapshot = observe(&self.observed);
        let removed: Vec<_> = self
            .devices
            .keys()
            .copied()
            .filter(|id| {
                !devices
                    .iter()
                    .any(|d| d.id == *id && check_format(d.channels, d.format).is_ok())
            })
            .collect();
        for id in removed {
            let state = self.devices.remove(&id).unwrap();
            self.access.retire(id);
            if state.name().is_some() {
                lease
                    .call(REMOVE, &id.to_le_bytes(), &mut [])
                    .map_err(|fault| fault.status("移除端点"))?;
            }
        }
        for device in devices {
            let id = device.id;
            let request = match upsert_request(device) {
                Ok(request) => request,
                Err(error) => {
                    report.errors.push((id, error.into()));
                    continue;
                }
            };
            let state = self
                .devices
                .entry(id)
                .or_insert_with(|| Publication::AwaitingWithdrawal(clock()));
            let visible = match &snapshot {
                Ok(active) => active.get(&id),
                Err(_) if matches!(state, Publication::Ready(_)) => self.observed.get(&id),
                Err(error) => {
                    if let Publication::AwaitingEndpoints(pending) = state {
                        pending.active_since = None;
                    }
                    report
                        .errors
                        .push((id, format!("无法检查 Windows 虚拟设备的系统端点。{error}")));
                    continue;
                }
            };
            if let Publication::Ready(name) = state {
                if !visible.is_some_and(endpoints::Pair::complete)
                    || visible != self.observed.get(&id)
                {
                    self.access.retire(id);
                    *state = Publication::AwaitingEndpoints(AwaitingEndpoints {
                        started: clock(),
                        active_since: None,
                        name: std::mem::take(name),
                    });
                }
            }
            if let Publication::AwaitingWithdrawal(since) = state {
                if visible.is_some() {
                    awaiting(
                        report,
                        id,
                        *since,
                        clock(),
                        "Windows 尚未撤下此虚拟设备的旧端点。等待系统更新后将自动重试。",
                    );
                    continue;
                }
            }
            if state.name() != Some(device.name.as_str()) {
                match lease.call(UPSERT, &request, &mut []) {
                    Ok(()) => match state {
                        Publication::AwaitingWithdrawal(_) => {
                            *state = Publication::AwaitingEndpoints(AwaitingEndpoints {
                                started: clock(),
                                active_since: None,
                                name: device.name.clone(),
                            });
                            report.checking.push(id);
                            continue;
                        }
                        Publication::AwaitingEndpoints(pending) => {
                            pending.name.clone_from(&device.name)
                        }
                        Publication::Ready(name) => name.clone_from(&device.name),
                    },
                    Err(fault)
                        if fault.disconnected() || matches!(fault, Fault::ReplySize { .. }) =>
                    {
                        return Err(fault.status("发布端点"));
                    }
                    Err(fault) => {
                        report.errors.push((id, fault.message("发布端点")));
                        continue;
                    }
                }
            }
            if let Publication::AwaitingEndpoints(pending) = state {
                let now = clock();
                if visible != self.observed.get(&id) {
                    pending.active_since = None;
                }
                if visible.is_some_and(endpoints::Pair::complete) {
                    let active_since = *pending.active_since.get_or_insert(now);
                    if now.saturating_duration_since(active_since) >= STABLE_FOR {
                        let transport = Arc::downgrade(lease);
                        self.access.expose(device, transport);
                        *state = Publication::Ready(std::mem::take(&mut pending.name));
                        continue;
                    }
                } else {
                    pending.active_since = None;
                }
                awaiting(
                    report,
                    id,
                    pending.started,
                    now,
                    "Windows 虚拟设备的播放与录音端点未就绪。请在声音设置中确认两端均已启用。",
                );
            } else if matches!(state, Publication::Ready(_)) {
                let transport = Arc::downgrade(lease);
                self.access.expose(device, transport);
            }
        }
        if let Ok(active) = snapshot {
            self.observed = active;
        }
        Ok(())
    }

    pub fn shutdown(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        self.withdraw(endpoints::active, || {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
            true
        });
    }

    fn withdraw(
        &mut self,
        mut observe: impl FnMut(&endpoints::Active) -> Result<endpoints::Active, String>,
        mut wait: impl FnMut() -> bool,
    ) {
        if let Some(lease) = &self.lease {
            if self
                .devices
                .values()
                .any(|state| matches!(state, Publication::AwaitingEndpoints(_)))
            {
                if let Ok(snapshot) = observe(&self.observed) {
                    self.observed = snapshot;
                }
            }
            for (id, state) in &self.devices {
                self.access.retire(*id);
                if state.name().is_some() && lease.call(REMOVE, &id.to_le_bytes(), &mut []).is_err()
                {
                    self.disconnect();
                    return;
                }
            }
            while !self.observed.is_empty() {
                if let Ok(snapshot) = observe(&self.observed) {
                    self.observed = snapshot;
                    if self.observed.is_empty() {
                        break;
                    }
                }
                if !wait() {
                    break;
                }
            }
        }
        self.disconnect();
    }

    fn disconnect(&mut self) {
        let published = std::mem::take(&mut *self.access.0.lock().unwrap());
        for endpoint in published.into_values() {
            endpoint.retire();
        }
        self.devices.clear();
        self.observed.clear();
        self.lease.take();
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        self.disconnect();
    }
}
