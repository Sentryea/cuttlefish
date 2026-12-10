use crate::{audio::DeviceInfo, model::MAX_CHANNELS};
use std::{
    cell::UnsafeCell,
    collections::HashMap,
    ffi::{c_char, c_int, c_long, c_ulong, c_void, CStr},
    fmt::Write,
    mem::size_of,
    panic::{catch_unwind, AssertUnwindSafe},
    ptr::{self, NonNull},
    slice,
    sync::{
        atomic::{AtomicU8, Ordering},
        Mutex, MutexGuard,
    },
};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_DevNode_Registry_PropertyW, CM_DRP_HARDWAREID, CR_SUCCESS,
};

const HOST_NOT_FOUND: c_int = -9979;
const HOST_ERROR: c_int = -9999;
const DEVICE_UNAVAILABLE: c_int = -9985;
const FLOAT32: c_ulong = 1;
const CONTINUE: c_int = 0;
const ABORT: c_int = 2;
const ACTIVE: u8 = 0;
const FINISHED: u8 = 1;
const CALLBACK_FAILED: u8 = 2;
const CLOSING: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
enum Host {
    Ks = 11,
    Mme = 2,
}

impl Host {
    fn name(self) -> &'static str {
        match self {
            Self::Ks => "WDM-KS",
            Self::Mme => "MME",
        }
    }

    fn prefix(self) -> &'static str {
        match self {
            Self::Ks => "ks",
            Self::Mme => "mme",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Direction {
    Input,
    Output,
}

impl Direction {
    fn key(self) -> &'static str {
        match self {
            Self::Input => "input",
            Self::Output => "output",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Input => "输入",
            Self::Output => "输出",
        }
    }
}

#[repr(C)]
struct HostInfo {
    version: c_int,
    kind: c_int,
    name: *const c_char,
    devices: c_int,
    default_input: c_int,
    default_output: c_int,
}

#[repr(C)]
struct PortDevice {
    version: c_int,
    name: *const c_char,
    host: c_int,
    input_channels: c_int,
    output_channels: c_int,
    low_input_latency: f64,
    low_output_latency: f64,
    high_input_latency: f64,
    high_output_latency: f64,
    default_rate: f64,
}

#[repr(C)]
struct HostErrorInfo {
    host: c_int,
    code: c_long,
    text: *const c_char,
}

#[derive(Default)]
#[repr(C)]
struct KsIdentity {
    filter: *const u16,
    topology: *const u16,
    pin: c_ulong,
    endpoint_pin: c_int,
    mux_node: c_ulong,
    mux_pin: c_ulong,
    device_node: u32,
}

#[repr(C)]
struct Parameters {
    device: c_int,
    channels: c_int,
    format: c_ulong,
    latency: f64,
    host_info: *const c_void,
}

#[repr(C)]
struct StreamInfo {
    version: c_int,
    input_latency: f64,
    output_latency: f64,
    rate: f64,
}

type PortCallback = unsafe extern "C" fn(
    *const c_void,
    *mut c_void,
    c_ulong,
    *const c_void,
    c_ulong,
    *mut c_void,
) -> c_int;

unsafe extern "C" {
    fn Pa_Initialize() -> c_int;
    fn Pa_Terminate() -> c_int;
    fn Pa_HostApiTypeIdToHostApiIndex(host: c_int) -> c_int;
    fn Pa_GetHostApiInfo(index: c_int) -> *const HostInfo;
    fn Pa_HostApiDeviceIndexToDeviceIndex(host: c_int, device: c_int) -> c_int;
    fn Pa_GetDeviceInfo(device: c_int) -> *const PortDevice;
    fn Pa_GetErrorText(code: c_int) -> *const c_char;
    fn Pa_GetLastHostErrorInfo() -> *const HostErrorInfo;
    fn Pa_OpenStream(
        stream: *mut *mut c_void,
        input: *const Parameters,
        output: *const Parameters,
        rate: f64,
        frames: c_ulong,
        flags: c_ulong,
        callback: PortCallback,
        data: *mut c_void,
    ) -> c_int;
    fn Pa_GetStreamInfo(stream: *mut c_void) -> *const StreamInfo;
    fn Pa_SetStreamFinishedCallback(
        stream: *mut c_void,
        callback: unsafe extern "C" fn(*mut c_void),
    ) -> c_int;
    fn Pa_StartStream(stream: *mut c_void) -> c_int;
    fn Pa_CloseStream(stream: *mut c_void) -> c_int;
    fn PaWinMME_GetStreamInputHandle(stream: *mut c_void, index: c_int) -> *mut c_void;
    fn PaWinMME_GetStreamOutputHandle(stream: *mut c_void, index: c_int) -> *mut c_void;
    fn CuttlefishPaKsIdentify(local_index: c_int, identity: *mut KsIdentity) -> c_int;
    fn CuttlefishPaMmeDeviceId(local_index: c_int, id: *mut u32) -> c_int;
    fn CuttlefishPaKsQuiesce(stream: *mut c_void) -> c_int;
    fn CuttlefishPaMmeQuiesce(stream: *mut c_void) -> c_int;
}

unsafe extern "system" {
    fn waveInMessage(device: usize, message: u32, first: usize, second: usize) -> u32;
    fn waveOutMessage(device: usize, message: u32, first: usize, second: usize) -> u32;
    fn waveInGetID(stream: *mut c_void, device: *mut u32) -> u32;
    fn waveOutGetID(stream: *mut c_void, device: *mut u32) -> u32;
    fn BCryptHash(
        algorithm: usize,
        secret: *const u8,
        secret_len: u32,
        input: *const u8,
        len: u32,
        output: *mut u8,
        output_len: u32,
    ) -> i32;
}

struct Device {
    host: Host,
    direction: Direction,
    info: DeviceInfo,
    pa_index: c_int,
    latency: f64,
    mme_endpoint: Option<(u32, String)>,
}

impl Device {
    fn present(&self) -> bool {
        self.mme_endpoint
            .as_ref()
            .is_none_or(|(wave_id, expected)| {
                mme_endpoint(self.direction, *wave_id)
                    .is_some_and(|current| current.eq_ignore_ascii_case(expected))
            })
    }

    fn matches_stream(&self, stream: NonNull<c_void>) -> bool {
        let Some((_, expected)) = &self.mme_endpoint else {
            return true;
        };
        let mut wave_id = u32::MAX;
        let result = unsafe {
            match self.direction {
                Direction::Input => {
                    let handle = PaWinMME_GetStreamInputHandle(stream.as_ptr(), 0);
                    if handle.is_null() {
                        return false;
                    }
                    waveInGetID(handle, &mut wave_id)
                }
                Direction::Output => {
                    let handle = PaWinMME_GetStreamOutputHandle(stream.as_ptr(), 0);
                    if handle.is_null() {
                        return false;
                    }
                    waveOutGetID(handle, &mut wave_id)
                }
            }
        };
        result == 0
            && mme_endpoint(self.direction, wave_id)
                .is_some_and(|id| id.eq_ignore_ascii_case(expected))
    }

    fn label(&self) -> String {
        format!(
            "{} {} {}",
            self.host.name(),
            self.direction.name(),
            self.info.name
        )
    }
}

const WAVE_MAPPER: u32 = u32::MAX;
const QUERY_ENDPOINT_ID: u32 = 0x0800 + 17;
const QUERY_ENDPOINT_ID_SIZE: u32 = 0x0800 + 18;
const SHA256_ALGORITHM: usize = 0x41;

fn mme_endpoint(direction: Direction, wave_id: u32) -> Option<String> {
    if wave_id == WAVE_MAPPER {
        return None;
    }
    let message = match direction {
        Direction::Input => waveInMessage,
        Direction::Output => waveOutMessage,
    };
    let mut bytes = 0u32;
    if unsafe {
        message(
            wave_id as usize,
            QUERY_ENDPOINT_ID_SIZE,
            (&raw mut bytes) as usize,
            0,
        )
    } != 0
        || !(2..=65_536).contains(&bytes)
        || bytes % 2 != 0
    {
        return None;
    }
    let mut units = vec![0u16; bytes as usize / 2];
    if unsafe {
        message(
            wave_id as usize,
            QUERY_ENDPOINT_ID,
            units.as_mut_ptr() as usize,
            bytes as usize,
        )
    } != 0
    {
        return None;
    }
    wide_string(&units).filter(|id| !id.is_empty())
}

fn wide_string(units: &[u16]) -> Option<String> {
    let end = units.iter().position(|&unit| unit == 0)?;
    String::from_utf16(&units[..end]).ok()
}

fn own_ks_device(device_node: u32) -> bool {
    let mut hardware_ids = [0u16; 256];
    let mut bytes = size_of::<[u16; 256]>() as u32;
    let status = unsafe {
        CM_Get_DevNode_Registry_PropertyW(
            device_node,
            CM_DRP_HARDWAREID,
            None,
            Some(hardware_ids.as_mut_ptr().cast()),
            &mut bytes,
            0,
        )
    };
    status == CR_SUCCESS
        && hardware_ids[..(bytes as usize / 2).min(hardware_ids.len())]
            .split(|&unit| unit == 0)
            .any(|id| {
                String::from_utf16_lossy(id).eq_ignore_ascii_case(r"ROOT\CuttlefishVirtualAudio")
            })
}

fn uid(host: Host, direction: Direction, key: &str) -> Result<String, String> {
    let mut digest = [0u8; 32];
    let status = unsafe {
        BCryptHash(
            SHA256_ALGORITHM,
            ptr::null(),
            0,
            key.as_ptr(),
            key.len() as u32,
            digest.as_mut_ptr(),
            32,
        )
    };
    if status < 0 {
        return Err(format!("无法计算音频端点 ID (BCryptHash {status:#x})。"));
    }
    let mut id = format!("{}:{}:", host.prefix(), direction.key());
    for byte in digest {
        write!(&mut id, "{byte:02x}").unwrap();
    }
    Ok(id)
}

fn describe_error(code: c_int, host: Option<Host>) -> String {
    unsafe {
        let base = CStr::from_ptr(Pa_GetErrorText(code)).to_string_lossy();
        if code == HOST_ERROR || code == DEVICE_UNAVAILABLE {
            if let Some(info) = Pa_GetLastHostErrorInfo()
                .as_ref()
                .filter(|info| host.is_none_or(|host| info.host == host as c_int))
            {
                if !info.text.is_null() {
                    let text = CStr::from_ptr(info.text).to_string_lossy();
                    if !text.is_empty() {
                        return format!("{base} ({code}), {text} ({})", info.code);
                    }
                }
            }
        }
        format!("{base} ({code})")
    }
}

fn rate(value: f64) -> Option<u32> {
    (1_000.0..=384_000.0)
        .contains(&value)
        .then(|| value.round() as u32)
}

fn scan(host: Host) -> Result<Vec<Device>, String> {
    let host_index = unsafe { Pa_HostApiTypeIdToHostApiIndex(host as c_int) };
    if host_index == HOST_NOT_FOUND {
        return Ok(Vec::new());
    }
    if host_index < 0 {
        return Err(format!(
            "无法枚举 {}：{}",
            host.name(),
            describe_error(host_index, Some(host))
        ));
    }
    let info = unsafe { Pa_GetHostApiInfo(host_index).as_ref() }
        .ok_or_else(|| format!("{} 没有返回宿主信息。", host.name()))?;
    let mut devices = Vec::new();
    for local_index in 0..info.devices {
        let pa_index = unsafe { Pa_HostApiDeviceIndexToDeviceIndex(host_index, local_index) };
        let Some(device) = (unsafe { Pa_GetDeviceInfo(pa_index).as_ref() }) else {
            continue;
        };
        if device.host != host_index || device.name.is_null() {
            continue;
        }
        let name = unsafe { CStr::from_ptr(device.name) }.to_string_lossy();
        for (direction, channels, default, latency) in [
            (
                Direction::Input,
                device.input_channels,
                info.default_input,
                device.low_input_latency,
            ),
            (
                Direction::Output,
                device.output_channels,
                info.default_output,
                device.low_output_latency,
            ),
        ] {
            if channels <= 0 {
                continue;
            }
            let (key, mme_endpoint) = match host {
                Host::Ks => {
                    let mut identity = KsIdentity::default();
                    if unsafe { CuttlefishPaKsIdentify(local_index, &mut identity) } != 0
                        || identity.filter.is_null()
                        || identity.topology.is_null()
                        || own_ks_device(identity.device_node)
                    {
                        continue;
                    }
                    let Some(filter) =
                        wide_string(unsafe { slice::from_raw_parts(identity.filter, 260) })
                    else {
                        continue;
                    };
                    let Some(topology) =
                        wide_string(unsafe { slice::from_raw_parts(identity.topology, 260) })
                    else {
                        continue;
                    };
                    if filter.is_empty() {
                        continue;
                    }
                    (
                        format!(
                            "{}\0{}\0{}\0{}\0{}\0{}",
                            filter.to_lowercase(),
                            topology.to_lowercase(),
                            identity.pin,
                            identity.endpoint_pin,
                            identity.mux_node,
                            identity.mux_pin
                        ),
                        None,
                    )
                }
                Host::Mme => {
                    let mut wave_id = WAVE_MAPPER;
                    if unsafe { CuttlefishPaMmeDeviceId(local_index, &mut wave_id) } != 0 {
                        continue;
                    }
                    let Some(endpoint) = mme_endpoint(direction, wave_id) else {
                        continue;
                    };
                    if crate::virtual_audio::owns_endpoint(&cpal::DeviceId::new(
                        cpal::HostId::Wasapi,
                        &endpoint,
                    )) {
                        continue;
                    }
                    (endpoint.to_lowercase(), Some((wave_id, endpoint)))
                }
            };
            devices.push(Device {
                host,
                direction,
                pa_index,
                latency,
                mme_endpoint,
                info: DeviceInfo {
                    id: uid(host, direction, &key)?,
                    name: name.to_string(),
                    channels: (channels as usize).min(MAX_CHANNELS),
                    sample_rate: rate(device.default_rate).unwrap_or(0),
                    is_default: pa_index == default,
                },
            });
        }
    }
    let mut counts = HashMap::new();
    for device in &devices {
        *counts.entry(device.info.id.clone()).or_insert(0usize) += 1;
    }
    devices.retain(|device| counts[&device.info.id] == 1);
    devices.sort_by(|left, right| {
        right
            .info
            .is_default
            .cmp(&left.info.is_default)
            .then_with(|| left.info.name.cmp(&right.info.name))
            .then_with(|| left.info.id.cmp(&right.info.id))
    });
    Ok(devices)
}

struct Registry {
    streams: usize,
    devices: Option<Vec<Device>>,
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    streams: 0,
    devices: None,
});

struct Session(MutexGuard<'static, Registry>);

impl Session {
    fn current() -> Self {
        Self(
            REGISTRY
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }

    fn acquire() -> Result<Self, String> {
        let mut session = Self::current();
        if session.0.devices.is_none() {
            let code = unsafe { Pa_Initialize() };
            if code != 0 {
                return Err(format!(
                    "无法初始化 Windows KS / MME：{}",
                    describe_error(code, None)
                ));
            }
            session.0.devices = Some(Vec::new());
            let mut devices = scan(Host::Ks)?;
            devices.extend(scan(Host::Mme)?);
            session.0.devices = Some(devices);
        }
        Ok(session)
    }

    fn devices(&self) -> &[Device] {
        self.0.devices.as_deref().unwrap()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.0.streams == 0 && self.0.devices.take().is_some() {
            unsafe { Pa_Terminate() };
        }
    }
}

pub(crate) fn devices() -> Result<(Vec<DeviceInfo>, Vec<DeviceInfo>), String> {
    let session = Session::acquire()?;
    let (mut inputs, mut outputs) = (Vec::new(), Vec::new());
    for device in session.devices().iter().filter(|device| device.present()) {
        match device.direction {
            Direction::Input => inputs.push(device.info.clone()),
            Direction::Output => outputs.push(device.info.clone()),
        }
    }
    Ok((inputs, outputs))
}

type OnFrames = dyn FnMut(Option<&[f32]>, Option<&mut [f32]>) + Send;

struct CallbackState {
    channels: usize,
    direction: Direction,
    status: AtomicU8,
    on_frames: UnsafeCell<Box<OnFrames>>,
}

unsafe extern "C" fn callback(
    input: *const c_void,
    output: *mut c_void,
    frames: c_ulong,
    _time: *const c_void,
    _flags: c_ulong,
    data: *mut c_void,
) -> c_int {
    let state = unsafe { &*data.cast::<CallbackState>() };
    if state.status.load(Ordering::Acquire) != ACTIVE {
        return ABORT;
    }
    if frames == 0 {
        return CONTINUE;
    }
    let length = (frames as usize)
        .checked_mul(state.channels)
        .filter(|&length| length <= isize::MAX as usize / size_of::<f32>());
    let Some(length) = length.filter(|_| match state.direction {
        Direction::Input => !input.is_null(),
        Direction::Output => !output.is_null(),
    }) else {
        state.status.store(CALLBACK_FAILED, Ordering::Release);
        return ABORT;
    };
    let result = catch_unwind(AssertUnwindSafe(|| unsafe {
        let on_frames = &mut *state.on_frames.get();
        match state.direction {
            Direction::Input => on_frames(
                Some(slice::from_raw_parts(input.cast::<f32>(), length)),
                None,
            ),
            Direction::Output => {
                output.cast::<f32>().write_bytes(0, length);
                on_frames(
                    None,
                    Some(slice::from_raw_parts_mut(output.cast::<f32>(), length)),
                );
            }
        }
    }));
    if let Err(payload) = result {
        if state.direction == Direction::Output {
            unsafe { output.cast::<f32>().write_bytes(0, length) };
        }
        let _ = state.status.compare_exchange(
            ACTIVE,
            CALLBACK_FAILED,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        std::mem::forget(payload);
        return ABORT;
    }
    CONTINUE
}

unsafe extern "C" fn finished(data: *mut c_void) {
    let state = unsafe { &*data.cast::<CallbackState>() };
    let _ = state
        .status
        .compare_exchange(ACTIVE, FINISHED, Ordering::AcqRel, Ordering::Acquire);
}

pub(crate) struct Stream {
    raw: NonNull<c_void>,
    callback: NonNull<CallbackState>,
    host: Host,
    label: String,
    attempted_start: bool,
}

impl Stream {
    pub(crate) fn error(&self) -> Option<String> {
        match unsafe { self.callback.as_ref() }
            .status
            .load(Ordering::Acquire)
        {
            FINISHED => Some(format!(
                "{} 已停止。请检查设备连接或其他程序是否占用设备。",
                self.label
            )),
            CALLBACK_FAILED => Some(format!("{} 的音频回调失败。请重新打开设备。", self.label)),
            _ => None,
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { self.callback.as_ref() }
            .status
            .store(CLOSING, Ordering::Release);
        let mut session = Session::current();
        let raw = self.raw.as_ptr();
        let quiesced = unsafe {
            match (self.host, self.attempted_start) {
                (_, false) => 0,
                (Host::Ks, true) => CuttlefishPaKsQuiesce(raw),
                (Host::Mme, true) => CuttlefishPaMmeQuiesce(raw),
            }
        };
        let code = if quiesced == 0 {
            unsafe { Pa_CloseStream(raw) }
        } else {
            quiesced
        };
        if code == 0 {
            session.0.streams -= 1;
            drop(session);
            unsafe { drop(Box::from_raw(self.callback.as_ptr())) };
        } else {
            eprintln!(
                "无法安全关闭 {}：{}",
                self.label,
                describe_error(code, Some(self.host))
            );
        }
    }
}

pub(crate) fn open(
    uid: &str,
    input: bool,
    on_frames: impl FnMut(Option<&[f32]>, Option<&mut [f32]>) + Send + 'static,
) -> Result<(Stream, usize, u32), String> {
    let direction = if input {
        Direction::Input
    } else {
        Direction::Output
    };
    let mut session = Session::acquire()?;
    let device = session.devices().iter().find(|device| device.info.id == uid && device.direction == direction)
        .filter(|device| device.present())
        .ok_or_else(|| format!("找不到此 KS / MME {}端点。请检查连接并刷新设备；如有旧端点正在运行，请先停止相应方案。", direction.name()))?;
    let label = device.label();
    let host = device.host;
    let channels = device.info.channels;
    let requested_rate = if device.info.sample_rate == 0 {
        48_000
    } else {
        device.info.sample_rate
    };
    let parameters = Parameters {
        device: device.pa_index,
        channels: channels as c_int,
        format: FLOAT32,
        latency: device.latency,
        host_info: ptr::null(),
    };
    let (input_params, output_params) = match direction {
        Direction::Input => (ptr::from_ref(&parameters), ptr::null()),
        Direction::Output => (ptr::null(), ptr::from_ref(&parameters)),
    };
    let state = NonNull::from(Box::leak(Box::new(CallbackState {
        channels,
        direction,
        status: AtomicU8::new(ACTIVE),
        on_frames: UnsafeCell::new(Box::new(on_frames)),
    })));
    let mut raw = ptr::null_mut();
    let code = unsafe {
        Pa_OpenStream(
            &mut raw,
            input_params,
            output_params,
            f64::from(requested_rate),
            0,
            0,
            callback,
            state.as_ptr().cast(),
        )
    };
    if code != 0 {
        unsafe { drop(Box::from_raw(state.as_ptr())) };
        return Err(format!("无法打开 {label}（{channels} 声道，{requested_rate} Hz）：{}。请检查驱动支持的格式与设备占用情况。", describe_error(code, Some(host))));
    }
    let Some(raw) = NonNull::new(raw) else {
        unsafe { drop(Box::from_raw(state.as_ptr())) };
        return Err(format!("{label} 没有返回有效的音频流。"));
    };
    let matches = device.matches_stream(raw);
    session.0.streams += 1;
    let mut stream = Stream {
        raw,
        callback: state,
        host,
        label: label.to_owned(),
        attempted_start: false,
    };
    let result = (|| {
        if !matches {
            return Err(format!("{label} 的设备映射已变化。请刷新后重新选择端点。"));
        }
        let actual_rate = unsafe { Pa_GetStreamInfo(raw.as_ptr()).as_ref() }
            .and_then(|info| rate(info.rate))
            .ok_or_else(|| format!("{label} 没有报告有效的流采样率。"))?;
        let code = unsafe { Pa_SetStreamFinishedCallback(raw.as_ptr(), finished) };
        if code != 0 {
            return Err(format!(
                "无法监测 {label}：{}",
                describe_error(code, Some(host))
            ));
        }
        stream.attempted_start = true;
        let code = unsafe { Pa_StartStream(raw.as_ptr()) };
        if code != 0 {
            return Err(format!(
                "无法启动 {label}：{}。请检查设备连接及占用情况。",
                describe_error(code, Some(host))
            ));
        }
        Ok(actual_rate)
    })();
    drop(session);
    result.map(|actual_rate| (stream, channels, actual_rate))
}

#[cfg(test)]
#[path = "legacy_io_tests.rs"]
mod tests;
