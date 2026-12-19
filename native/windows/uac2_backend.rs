use super::{
    awaiting, bridge,
    endpoints::{Active, Pair},
    validate_identity, BridgeAccess, Device, Status, SyncReport, PUBLICATION_TIMEOUT, STABLE_FOR,
};
use super::super::{enumerator, Apartment};
use cuttlefish_uac2::{ChannelLayout, Endpoint, Host, SAMPLE_RATE};
use std::{
    collections::BTreeMap,
    os::windows::io::{FromRawHandle, OwnedHandle},
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use windows::{
    core::{w, GUID, PCWSTR},
    Win32::{
        Foundation::{GetLastError, ERROR_ALREADY_EXISTS},
        Media::Audio::{
            IAudioClient, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0,
            AUDCLNT_SHAREMODE_EXCLUSIVE,
        },
        System::{
            Com::{CoTaskMemFree, CLSCTX_ALL},
            Threading::CreateMutexW,
        },
    },
};

#[path = "uac2_attach.rs"]
mod attach;
#[path = "uac2_endpoints.rs"]
mod identity;
#[cfg(test)]
#[path = "uac2_tests.rs"]
mod tests;

use attach::{Client, Request, Target};

const CONTROL_TIMEOUT: Duration = Duration::from_secs(5);
const RETRY: Duration = Duration::from_secs(4);

pub(in super::super) fn owns_endpoint(raw: &str) -> bool {
    identity::endpoint_id(raw).is_some()
}

impl bridge::Transport for Endpoint {
    fn available(&self) -> bool {
        self.is_attached()
    }

    fn subscriptions(&self, playback: bool, capture: bool) {
        self.set_subscriptions(playback, capture);
    }

    fn stats(&self) -> Option<cuttlefish_uac2::BridgeStats> {
        Some(self.bridge_stats())
    }

    fn transfer(
        &self,
        _: u64,
        read: bool,
        write: Option<&[f32]>,
        input: &mut [f32],
        exchange: bridge::Exchange,
    ) -> Result<(), String> {
        let before = exchange.before.ok_or("UAC2 桥接状态不可用。")?;
        self.exchange_bridge(&before, read.then_some(input), write, exchange.late, exchange.catch_up)
            .map_err(|error| format!("UAC2 音频交换失败：{error}"))
    }
}

struct Cable {
    name: String,
    endpoint: Arc<Endpoint>,
    target: Target,
    attempt: Option<(Instant, Result<(), String>)>,
    was_attached: bool,
    waiting: Instant,
    stable: Option<Instant>,
    ready: bool,
}

impl Cable {
    fn invalidate(&mut self, id: u64, access: &BridgeAccess, now: Instant) {
        if self.ready {
            access.retire(id);
            self.waiting = now;
            self.ready = false;
        }
        self.stable = None;
    }
}

struct Stop {
    id: u64,
    started: Instant,
    gone: Option<Instant>,
    retry: Instant,
    error: Option<String>,
}

struct Session {
    host: Host,
    access: BridgeAccess,
    cables: BTreeMap<u64, Cable>,
    stale: BTreeMap<u64, Instant>,
    stops: BTreeMap<Target, Stop>,
    observed: Active,
    check_format: fn(&Pair, ChannelLayout) -> Result<(), String>,
}

fn validate(device: &Device) -> Result<ChannelLayout, &'static str> {
    validate_identity(device)?;
    if device.name.encode_utf16().count() > 126 {
        return Err("UAC2 名称超过 USB 字符串描述符的长度上限（126 个 UTF-16 单元）。");
    }
    let layout = ChannelLayout::from_channels(device.channels);
    match layout {
        Some(layout) if device.format.sample_rate == SAMPLE_RATE && device.format.valid() => Ok(layout),
        _ => Err("USB 音频实验后端仅支持 2/4/8 通道、48 kHz 和 128/256/512/1024 帧桥接缓冲。"),
    }
}

fn check_windows_format(pair: &Pair, layout: ChannelLayout) -> Result<(), String> {
    let channels = layout.channels() as u16;
    let block_align = channels * 3;
    let format = WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: 0xfffe,
            nChannels: channels,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * u32::from(block_align),
            nBlockAlign: block_align,
            wBitsPerSample: 24,
            cbSize: 22,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 24 },
        dwChannelMask: layout.channel_mask(),
        SubFormat: GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71),
    };
    let probe = || -> windows::core::Result<bool> {
        let _apartment = Apartment::enter()?;
        let devices = enumerator()?;
        for raw in [&pair.render, &pair.capture].into_iter().flatten() {
            let id: Vec<_> = raw.encode_utf16().chain([0]).collect();
            let matches = unsafe {
                let client = devices.GetDevice(PCWSTR(id.as_ptr()))?.Activate::<IAudioClient>(CLSCTX_ALL, None)?;
                let mix = client.GetMixFormat()?;
                let shared = (*mix).nChannels == channels && (*mix).nSamplesPerSec == SAMPLE_RATE;
                CoTaskMemFree(Some(mix.cast()));
                shared || client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, &raw const format.Format, None).is_ok()
            };
            if !matches {
                return Ok(false);
            }
        }
        Ok(true)
    };
    match probe() {
        Ok(true) => Ok(()),
        Ok(false) => Err(format!("Windows 尚未为 USB 音频端点提供 {channels} 通道、48 kHz 格式。")),
        Err(error) => Err(format!("无法检查 Windows USB 音频端点格式：{error}")),
    }
}

impl Session {
    #[cfg(test)]
    fn new(host: Host, access: BridgeAccess) -> Self {
        Self::with_format_check(host, access, |_, _| Ok(()))
    }

    fn with_format_check(
        host: Host,
        access: BridgeAccess,
        check_format: fn(&Pair, ChannelLayout) -> Result<(), String>,
    ) -> Self {
        Self {
            host,
            access,
            cables: BTreeMap::new(),
            stale: BTreeMap::new(),
            stops: BTreeMap::new(),
            observed: Active::new(),
            check_format,
        }
    }

    fn withdraw(&mut self, id: u64, now: Instant) {
        let cable = self.cables.remove(&id).unwrap();
        self.access.retire(id);
        let attached = cable.was_attached
            || cable.endpoint.is_attached()
            || cable.attempt.is_some_and(|(_, result)| result.is_ok());
        self.host.withdraw(id);
        if attached {
            self.stops.insert(
                cable.target,
                Stop {
                    id,
                    started: now,
                    gone: None,
                    retry: now,
                    error: None,
                },
            );
        }
    }

    fn cleanup(
        &mut self,
        now: Instant,
        run: &mut impl FnMut(Request<'_>) -> Result<String, String>,
    ) {
        if !self.stops.values().any(|stop| now >= stop.retry) {
            return;
        }
        let ports = run(Request::Ports);
        self.stops.retain(|target, stop| {
            if now < stop.retry {
                return true;
            }
            let error = match &ports {
                Ok(list) if target.listed(list) => {
                    stop.gone = None;
                    if now.duration_since(stop.started) < PUBLICATION_TIMEOUT {
                        stop.retry = now + STABLE_FOR;
                        return true;
                    }
                    "USB/IP 仍列出了已撤回的导入地址。".to_owned()
                }
                Ok(_) => {
                    let settled = *stop.gone.get_or_insert(now) + STABLE_FOR;
                    if now < settled {
                        stop.retry = settled;
                        return true;
                    }
                    match run(Request::Stop(target)) {
                        Ok(_) => return false,
                        Err(error) => error,
                    }
                }
                Err(error) => error.clone(),
            };
            let message = format!(
                "UAC2 已关闭本机导出，取消 USB/IP 重连失败：{error}。可在来宾的 64 位管理员 PowerShell 执行：{}",
                Request::Stop(target).command()
            );
            if stop.error.as_ref() != Some(&message) {
                eprintln!("{message}");
                stop.error = Some(message);
            }
            stop.retry = now + RETRY;
            true
        });
    }

    fn sync(
        &mut self,
        devices: &[Device],
        active: Result<Active, String>,
        now: Instant,
        mut run: impl FnMut(Request<'_>) -> Result<String, String>,
    ) -> SyncReport {
        let mut report = report(Status::Ready);
        let removed: Vec<_> = self
            .cables
            .iter()
            .filter_map(|(&id, cable)| {
                (!devices
                    .iter()
                    .any(|d| {
                        d.id == id && d.name == cable.name
                            && validate(d) == Ok(cable.endpoint.layout())
                    }))
                .then_some(id)
            })
            .collect();
        for id in removed {
            self.withdraw(id, now);
        }
        self.cleanup(now, &mut run);
        self.stale
            .retain(|id, _| devices.iter().any(|d| d.id == *id));
        for device in devices {
            let id = device.id;
            let layout = match validate(device) {
                Ok(layout) => layout,
                Err(error) => {
                    report.errors.push((id, error.into()));
                    continue;
                }
            };
            let visible = match &active {
                Ok(snapshot) => snapshot.get(&id),
                Err(_)
                    if self
                        .cables
                        .get(&id)
                        .is_some_and(|c| c.ready && c.endpoint.is_attached()) =>
                {
                    self.observed.get(&id)
                }
                Err(error) => {
                    if let Some(cable) = self.cables.get_mut(&id) {
                        cable.invalidate(id, &self.access, now);
                    }
                    report.errors.push((id, error.clone()));
                    continue;
                }
            };
            if !self.cables.contains_key(&id) {
                if let Some(stop) = self.stops.values().find(|stop| stop.id == id) {
                    if let Some(error) = &stop.error {
                        report.errors.push((id, error.clone()));
                    } else {
                        awaiting(&mut report, id, stop.started, now,
                            "Windows 尚未撤下此虚拟设备的旧端点。等待系统更新后将自动重试。");
                    }
                    continue;
                }
                if visible.is_some() {
                    let since = *self.stale.entry(id).or_insert(now);
                    awaiting(
                        &mut report,
                        id,
                        since,
                        now,
                        "同序列号的旧 UAC2 端点仍为 ACTIVE；不会接管它。",
                    );
                    continue;
                }
                self.stale.remove(&id);
                let endpoint = match self.host.publish_layout(id, &device.name, layout) {
                    Ok(endpoint) => endpoint,
                    Err(error) => {
                        report.errors.push((id, format!("UAC2 发布失败：{error}")));
                        continue;
                    }
                };
                let target = match Target::new(self.host.port(), endpoint.bus_id()) {
                    Ok(target) => target,
                    Err(error) => {
                        self.host.withdraw(id);
                        report.errors.push((id, error));
                        continue;
                    }
                };
                self.cables.insert(
                    id,
                    Cable {
                        name: device.name.clone(),
                        endpoint,
                        target,
                        attempt: None,
                        was_attached: false,
                        waiting: now,
                        stable: None,
                        ready: false,
                    },
                );
            }
            let cable = self.cables.get_mut(&id).unwrap();
            if !cable.endpoint.is_attached() {
                cable.invalidate(id, &self.access, now);
                if cable
                    .attempt
                    .as_ref()
                    .is_none_or(|(at, _)| now.duration_since(*at) >= RETRY)
                {
                    let result = run(Request::Attach(&cable.target)).map(|_| ());
                    cable.attempt = Some((now, result));
                }
                let command = Request::Attach(&cable.target).command();
                if let Some((_, Err(error))) = &cable.attempt {
                    report.errors.push((id, format!("UAC2 导入失败：{error}。导出仍可用；如权限不足，请在来宾的 64 位管理员 PowerShell 执行：{command}")));
                } else {
                    awaiting(
                        &mut report,
                        id,
                        cable.waiting,
                        now,
                        &format!("UAC2 未收到本机导出的 IMPORT 连接：{command}"),
                    );
                }
                continue;
            }
            cable.was_attached = true;
            cable.attempt = None;
            if !visible.is_some_and(|pair| pair.complete()) || visible != self.observed.get(&id) {
                cable.invalidate(id, &self.access, now);
            }
            if let Some(pair) = visible.filter(|pair| pair.complete()) {
                if now.duration_since(*cable.stable.get_or_insert(now)) >= STABLE_FOR {
                    if !cable.ready {
                        if let Err(error) = (self.check_format)(pair, layout) {
                            awaiting(&mut report, id, cable.waiting, now, &error);
                            continue;
                        }
                        cable.ready = true;
                    }
                    let transport = Arc::downgrade(&cable.endpoint);
                    self.access.expose(device, transport);
                    continue;
                }
            }
            awaiting(
                &mut report,
                id,
                cable.waiting,
                now,
                &format!(
                    "USB/IP 已连接，但 Windows 尚未为 {} 枚举一对 ACTIVE 播放与录音端点。",
                    cuttlefish_uac2::serial(id)
                ),
            );
        }
        if let Ok(active) = active {
            self.observed = active;
        }
        for stop in self.stops.values() {
            if !devices.iter().any(|d| d.id == stop.id) {
                if let Some(error) = &stop.error {
                    report.errors.push((stop.id, error.clone()));
                } else {
                    report.checking.push(stop.id);
                }
            }
        }
        if devices.is_empty() && self.stops.is_empty() {
            if let Err(error) = run(Request::Ports) {
                report.status =
                    Status::Failed(format!("UAC2：无法查询 usbip-win2 控制器。{error}"));
            }
        } else if !report.errors.is_empty()
            && report.checking.is_empty()
            && !self.cables.values().any(|c| c.ready)
        {
            report.status = Status::Failed(report.errors[0].1.clone());
        }
        report
    }
}

fn report(status: Status) -> SyncReport {
    SyncReport {
        status,
        errors: Vec::new(),
        checking: Vec::new(),
        adjustable_format: true,
    }
}

fn exclusive() -> Result<OwnedHandle, String> {
    unsafe {
        let mutex = CreateMutexW(None, false, w!("Global\\cuttlefish-uac2-publisher-v1"))
            .map_err(|error| format!("无法取得 UAC2 发布权：{error}"))?;
        let exists = GetLastError() == ERROR_ALREADY_EXISTS;
        let guard = OwnedHandle::from_raw_handle(mutex.0);
        if exists {
            return Err("另一个引擎持有 UAC2 发布权。备用存档请使用 --no-virtual-devices。".into());
        }
        Ok(guard)
    }
}

pub struct Publisher {
    access: BridgeAccess,
    session: Option<(Session, OwnedHandle)>,
    client: Client,
}

impl Publisher {
    pub fn new(access: BridgeAccess) -> Self {
        Self {
            access,
            session: None,
            client: Client::default(),
        }
    }

    pub fn sync_report(&mut self, devices: &[Device]) -> SyncReport {
        Self::sync_configured(
            &mut self.session,
            devices,
            crate::config::directory(),
            || {
                let guard = exclusive()?;
                let host = Host::start().map_err(|error| format!("无法启动本机 UAC2 Host：{error}"))?;
                Ok((Session::with_format_check(host, self.access.clone(), check_windows_format), guard))
            },
            identity::active,
            |request, deadline| self.client.run(request, deadline),
        )
    }

    fn sync_configured(
        slot: &mut Option<(Session, OwnedHandle)>,
        devices: &[Device],
        directory: Result<PathBuf, String>,
        start: impl FnOnce() -> Result<(Session, OwnedHandle), String>,
        observe: impl FnOnce(&Active) -> Result<Active, String>,
        mut run: impl FnMut(Request<'_>, Instant) -> Result<String, String>,
    ) -> SyncReport {
        let enabled = directory.and_then(|directory| {
            crate::publishing::usb_enabled(&directory).map_err(|error| error.to_string())
        });
        if !matches!(enabled, Ok(true)) {
            Self::close(slot.take(), run);
            return report(enabled.err().map_or(Status::Disabled, Status::Failed));
        }
        let (session, _) = match slot {
            Some(live) => live,
            None => match start() {
                Ok(live) => slot.insert(live),
                Err(error) => return report(Status::Failed(error)),
            },
        };
        let active = if devices.is_empty() && session.observed.is_empty() {
            Ok(Active::new())
        } else {
            observe(&session.observed)
        };
        let now = Instant::now();
        session.sync(devices, active, now, |request| run(request, now + CONTROL_TIMEOUT))
    }

    pub fn shutdown(&mut self) {
        Self::close(self.session.take(), |request, deadline| self.client.run(request, deadline));
    }

    fn close(
        live: Option<(Session, OwnedHandle)>,
        mut run: impl FnMut(Request<'_>, Instant) -> Result<String, String>,
    ) {
        let Some((mut session, _guard)) = live else {
            return;
        };
        let now = Instant::now();
        let deadline = now + CONTROL_TIMEOUT;
        for id in session.cables.keys().copied().collect::<Vec<_>>() {
            session.withdraw(id, now);
        }
        while !session.stops.is_empty() && Instant::now() < deadline {
            session.cleanup(Instant::now(), &mut |req| run(req, deadline));
            if session.stops.values().all(|stop| stop.error.is_some()) {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        for (target, stop) in &session.stops {
            if stop.error.is_none() {
                eprintln!(
                    "UAC2：等待导入断开超时；如需取消来宾重连，请执行：{}",
                    Request::Stop(target).command()
                );
            }
        }
        drop(session);
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod format_tests {
    use super::*;
    use crate::virtual_audio::Format;
    use std::{
        io::{Read, Write},
        net::{Ipv4Addr, TcpStream},
        sync::{atomic::{AtomicBool, Ordering}, mpsc},
    };

    #[test]
    fn buffer_edits_keep_the_import_and_channel_edits_wait_for_the_new_format() {
        static NEW_FORMAT: AtomicBool = AtomicBool::new(false);
        let access = BridgeAccess::default();
        let mut session = Session::with_format_check(Host::start().unwrap(), access.clone(), |_, layout| {
            if layout == ChannelLayout::Surround && !NEW_FORMAT.load(Ordering::Relaxed) {
                return Err("stale WASAPI format".into());
            }
            Ok(())
        });
        let mut device = Device {
            id: 31,
            name: "Format test".into(),
            channels: 4,
            format: Format::default(),
        };
        let id = device.id;
        let visible = Active::from([(id, Pair {
            render: Some("render".into()),
            capture: Some("capture".into()),
        })]);
        let import = |session: &Session| {
            let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, session.host.port())).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut request = [0; 40];
            request[..4].copy_from_slice(&[1, 0x11, 0x80, 3]);
            let bus = session.cables[&id].endpoint.bus_id().as_bytes();
            request[8..8 + bus.len()].copy_from_slice(bus);
            stream.write_all(&request).unwrap();
            let mut reply = [0; 320];
            stream.read_exact(&mut reply).unwrap();
            assert_eq!(&reply[..8], &[1, 0x11, 0, 3, 0, 0, 0, 0]);
            stream
        };
        let open = |device: &Device| {
            let (sent, blocks) = mpsc::sync_channel(1);
            let stream = access.open(id, true, device.channels, device.format, Box::new(move |input, _| {
                let _ = sent.try_send(input.unwrap().len());
            })).unwrap();
            assert_eq!(blocks.recv_timeout(Duration::from_secs(2)).unwrap(),
                device.channels * device.format.buffer_frames as usize);
            stream
        };
        let attach = |request: Request<'_>| {
            assert!(matches!(request, Request::Attach(_)));
            Ok(String::new())
        };
        let no_command = |_: Request<'_>| panic!("a ready import must stay attached");
        let now = Instant::now();
        session.sync(std::slice::from_ref(&device), Ok(Active::new()), now, attach);
        let _old_peer = import(&session);
        let old_endpoint = Arc::clone(&session.cables[&id].endpoint);
        let old_target = session.cables[&id].target.clone();
        session.sync(std::slice::from_ref(&device), Ok(visible.clone()), now, no_command);
        let settled = now + STABLE_FOR;
        session.sync(std::slice::from_ref(&device), Ok(visible.clone()), settled, no_command);
        let mut current = open(&device);
        for frames in [128, 256, 1024] {
            let previous = device.format;
            device.format.buffer_frames = frames;
            let ready = session.sync(std::slice::from_ref(&device), Ok(visible.clone()), settled, no_command);
            assert!(ready.errors.is_empty() && ready.checking.is_empty());
            assert!(Arc::ptr_eq(&old_endpoint, &session.cables[&id].endpoint));
            assert_eq!(session.cables[&id].target, old_target);
            assert!(current.error().is_some());
            assert!(access.open(id, true, device.channels, previous, Box::new(|_, _| {})).is_err());
            current = open(&device);
        }

        device.channels = 8;
        let changed = settled + STABLE_FOR;
        let mut stopped = false;
        for instant in [changed, changed + STABLE_FOR] {
            let report = session.sync(std::slice::from_ref(&device), Ok(visible.clone()), instant, |request| {
                match request {
                    Request::Ports => {},
                    Request::Stop(target) => {
                        assert_eq!(*target, old_target);
                        stopped = true;
                    }
                    Request::Attach(_) => panic!("old endpoints are still active"),
                }
                Ok(String::new())
            });
            assert_eq!(report.checking, [id]);
            assert!(!session.cables.contains_key(&id));
            assert!(access.0.lock().unwrap().is_empty());
        }
        assert!(stopped && old_endpoint.exchange(None, None).is_err() && current.error().is_some());

        let republished = changed + 2 * STABLE_FOR;
        session.sync(std::slice::from_ref(&device), Ok(Active::new()), republished, attach);
        let _new_peer = import(&session);
        let replacement = &session.cables[&id];
        assert_ne!(replacement.target, old_target);
        assert_eq!(replacement.endpoint.layout(), ChannelLayout::Surround);
        session.sync(std::slice::from_ref(&device), Ok(visible.clone()), republished, no_command);
        let stale = session.sync(std::slice::from_ref(&device), Ok(visible.clone()), republished + STABLE_FOR, no_command);
        assert_eq!(stale.checking, [id]);
        assert!(access.0.lock().unwrap().is_empty());
        NEW_FORMAT.store(true, Ordering::Relaxed);
        let ready = session.sync(std::slice::from_ref(&device), Ok(visible), republished + STABLE_FOR, no_command);
        assert!(ready.errors.is_empty() && ready.checking.is_empty());
        assert_eq!(open(&device).error(), None);
    }
}
