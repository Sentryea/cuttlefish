use crate::{audio::DeviceInfo, model::MAX_CHANNELS};
use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{Device, DeviceId, HostId, StreamConfig, SupportedStreamConfig};
use serde::Serialize;
use std::sync::{mpsc, Arc, Mutex, Weak};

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
    lease: Weak<()>,
}

static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);

pub(crate) fn with_device<T>(id: &DeviceId, use_device: impl FnOnce(&Device, Arc<()>) -> Result<T, String>) -> Result<T, String> {
    let mut active = ACTIVE.lock().map_err(|_| "ASIO 驱动状态不可用。")?;
    if let Some((current, lease)) = active.as_ref().and_then(|current| Some((current, current.lease.upgrade()?))) {
        if &current.id != id {
            return Err("请先停止使用其他 ASIO 驱动的方案。".into());
        }
        return use_device(&current.device, lease);
    }
    let host = cpal::host_from_id(HostId::Asio).map_err(|err| err.to_string())?;
    let device = host.device_by_id(id).ok_or_else(|| format!("无法打开 ASIO 驱动 {0}。请检查设备连接和驱动控制面板。", id.id()))?;
    let lease = Arc::new(());
    let result = use_device(&device, Arc::clone(&lease));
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
        let result = Formats { input: format(true), output: format(false) };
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
