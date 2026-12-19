use crate::{audio::DeviceInfo, model::MAX_CHANNELS};
use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{Device, DeviceId, Error, ErrorKind, HostId, StreamConfig, SupportedStreamConfig};
use serde::Serialize;
use std::collections::BTreeMap;
use std::ffi::{c_char, CString};
use std::sync::{mpsc, Arc, Mutex, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Serialize)]
pub(crate) struct Driver {
    id: String,
    name: String,
}

pub(crate) fn drivers() -> Vec<Driver> {
    let mut names = asio_sys::Asio::new().driver_names();
    names.sort_unstable_by_key(|name| name.to_lowercase());
    names.dedup();
    names.into_iter().filter(|name| !name.is_empty()).map(|name| Driver {
        id: DeviceId::new(HostId::Asio, &name).to_string(),
        name,
    }).collect()
}

struct Active {
    id: DeviceId,
    device: Device,
    lease: Weak<AtomicBool>,
}

static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);

#[derive(Clone, Default, Serialize)]
pub(crate) struct ChannelNames {
    pub input: Vec<String>,
    pub output: Vec<String>,
}

static CHANNEL_NAMES: Mutex<BTreeMap<String, ChannelNames>> = Mutex::new(BTreeMap::new());

unsafe extern "C" {
    fn cuttlefish_asio_channel_names(driver: *const c_char, input: i32, names: *mut [u8; 128], capacity: i32) -> i32;
}

pub(crate) fn cached_channels(uid: &str) -> Option<ChannelNames> {
    CHANNEL_NAMES.lock().ok()?.get(uid).cloned()
}

fn decode_names(names: &[[u8; 128]]) -> Vec<String> {
    names.iter().map(|name| {
        let length = name.iter().position(|byte| *byte == 0).unwrap_or(name.len());
        String::from_utf8_lossy(&name[..length]).trim().to_owned()
    }).collect()
}

fn remember_channels(id: &DeviceId) {
    let Ok(driver) = CString::new(id.id()) else { return; };
    let read = |input| {
        let mut names = [[0u8; 128]; MAX_CHANNELS];
        let count = unsafe { cuttlefish_asio_channel_names(driver.as_ptr(), input, names.as_mut_ptr(), MAX_CHANNELS as i32) };
        (0..=MAX_CHANNELS as i32).contains(&count).then(|| decode_names(&names[..count as usize]))
    };
    let channels = match (read(1), read(0)) {
        (Some(input), Some(output)) => Some(ChannelNames { input, output }),
        _ => None,
    };
    if let Ok(mut names) = CHANNEL_NAMES.lock() {
        if let Some(channels) = channels { names.insert(id.to_string(), channels); }
        else { names.remove(&id.to_string()); }
    }
}

pub(super) fn close_stream(stream: super::DeviceStream) {
    let _active = ACTIVE.lock();
    drop(stream);
}

pub(super) struct StreamErrors {
    startup_reset_until: Option<Instant>,
}

impl StreamErrors {
    pub(super) fn new(id: &DeviceId, now: Instant) -> Self {
        Self {
            startup_reset_until: id.id().eq_ignore_ascii_case("ASIO4ALL v2")
                .then(|| now + Duration::from_secs(2)),
        }
    }

    pub(super) fn should_report(&mut self, error: &Error, now: Instant) -> bool {
        if error.kind() == ErrorKind::Xrun { return false; }
        if error.kind() == ErrorKind::StreamInvalidated
            && error.message() == Some("Stream reset was requested by the ASIO driver")
            && self.startup_reset_until.take().is_some_and(|deadline| now < deadline)
        {
            return false;
        }
        true
    }
}

pub(crate) fn with_device<T>(id: &DeviceId, use_device: impl FnOnce(&Device, Arc<AtomicBool>) -> Result<T, String>) -> Result<T, String> {
    let mut active = ACTIVE.lock().map_err(|_| "ASIO 驱动状态不可用。")?;
    if let Some((current, lease)) = active.as_ref().and_then(|current| Some((current, current.lease.upgrade()?))) {
        if &current.id != id {
            return Err("请先停止使用其他 ASIO 驱动的方案。".into());
        }
        if !lease.load(Ordering::Acquire) {
            return Err("正在等待 ASIO 驱动关闭。".into());
        }
        remember_channels(id);
        let result = use_device(&current.device, lease);
        remember_channels(id);
        return result;
    }
    active.take();
    let mut devices = cpal::host_from_id(HostId::Asio).and_then(|host| host.devices()).map_err(|error| {
        if let Ok(mut names) = CHANNEL_NAMES.lock() { names.remove(&id.to_string()); }
        error.to_string()
    })?;
    let device = devices.find(|device| device.id().ok().as_ref() == Some(id))
        .ok_or_else(|| {
            if let Ok(mut names) = CHANNEL_NAMES.lock() { names.remove(&id.to_string()); }
            format!("无法打开 ASIO 驱动 {0}。请检查设备连接和驱动控制面板。", id.id())
        })?;
    remember_channels(id);
    let lease = Arc::new(AtomicBool::new(true));
    let result = use_device(&device, Arc::clone(&lease));
    remember_channels(id);
    *active = Some(Active { id: id.clone(), device, lease: Arc::downgrade(&lease) });
    result
}

pub(crate) fn stream_config(device: &Device, supported: SupportedStreamConfig, input: bool) -> Result<StreamConfig, String> {
    let mut config: StreamConfig = supported.into();
    config.channels = config.channels.min(MAX_CHANNELS as u16);
    if config.sample_rate == 0 {
        let mut rates: Vec<_> = if input {
            device.supported_input_configs().map_err(|error| error.to_string())?
                .map(|format| format.min_sample_rate()).collect()
        } else {
            device.supported_output_configs().map_err(|error| error.to_string())?
                .map(|format| format.min_sample_rate()).collect()
        };
        rates.retain(|rate| *rate > 0);
        rates.sort_unstable_by_key(|rate| (rate.abs_diff(48_000), *rate));
        config.sample_rate = *rates.first().ok_or("ASIO 驱动没有报告可用采样率。")?;
    }
    Ok(config)
}

#[derive(Serialize)]
pub(crate) struct Formats {
    pub input: Option<DeviceInfo>,
    pub output: Option<DeviceInfo>,
    pub channel_names: ChannelNames,
}

fn probe(id: &DeviceId) -> Result<Formats, String> {
    with_device(id, |device, _lease| {
        let format = |input| {
            let supported = if input { device.default_input_config() } else { device.default_output_config() }.ok()?;
            let config = stream_config(device, supported, input).ok()?;
            Some(DeviceInfo {
                id: id.to_string(), name: id.id().to_owned(), channels: config.channels as usize,
                is_default: false, sample_rate: config.sample_rate,
            })
        };
        let result = Formats { input: format(true), output: format(false), channel_names: cached_channels(&id.to_string()).unwrap_or_default() };
        if result.input.is_none() && result.output.is_none() {
            return Err("ASIO 驱动没有可用的输入或输出通道。".into());
        }
        Ok(result)
    })
}

#[derive(Default)]
pub(crate) struct Probe(Option<(String, mpsc::Receiver<Result<Formats, String>>)>);

impl Probe {
    pub fn poll(&mut self, uid: &str) -> Result<Option<Formats>, String> {
        if let Some((current, results)) = &self.0 {
            let result = match results.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => Some(Err("ASIO 驱动探测已退出。".into())),
                Err(mpsc::TryRecvError::Empty) if current == uid => return Ok(None),
                Err(mpsc::TryRecvError::Empty) => return Err("正在检测另一个 ASIO 驱动，请稍后重试。".into()),
            };
            let matches = current == uid;
            self.0 = None;
            if matches { return result.transpose(); }
        }
        if !drivers().iter().any(|driver| driver.id == uid) {
            return Err("找不到此 ASIO 驱动，请刷新设备列表。".into());
        }
        let id = uid.parse::<DeviceId>().map_err(|error| error.to_string())?;
        let (send, receive) = mpsc::channel();
        std::thread::Builder::new().name("asio-probe".into()).spawn(move || {
            let _ = send.send(probe(&id));
        }).map_err(|error| error.to_string())?;
        self.0 = Some((uid.to_owned(), receive));
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_names_keep_indices_with_blank_duplicate_and_unicode_labels() {
        let mut names = [[0u8; 128]; 4];
        for (slot, name) in names.iter_mut().zip([" Speaker Left ", "", "Speaker Left", "麦克风 右"]) {
            slot[..name.len()].copy_from_slice(name.as_bytes());
        }
        assert_eq!(decode_names(&names), ["Speaker Left", "", "Speaker Left", "麦克风 右"]);
        assert_eq!(decode_names(&[[b'x'; 128]]), ["x".repeat(128)]);
    }

    #[test]
    fn asio4all_ignores_only_one_startup_reset() {
        let start = Instant::now();
        let driver = DeviceId::new(HostId::Asio, "ASIO4ALL v2");
        let reset = Error::with_message(ErrorKind::StreamInvalidated, "Stream reset was requested by the ASIO driver");
        let rate_change = Error::with_message(ErrorKind::StreamInvalidated, "Sample rate changed to 48000 Hz by the ASIO driver");
        let mut errors = StreamErrors::new(&driver, start);
        assert!(errors.should_report(&rate_change, start));
        assert!(!errors.should_report(&Error::new(ErrorKind::Xrun), start));
        assert!(!errors.should_report(&reset, start + Duration::from_millis(750)));
        assert!(errors.should_report(&reset, start + Duration::from_secs(1)));
        assert!(StreamErrors::new(&driver, start).should_report(&reset, start + Duration::from_secs(3)));
        let other = DeviceId::new(HostId::Asio, "Another driver");
        assert!(StreamErrors::new(&other, start).should_report(&reset, start));
    }
}
