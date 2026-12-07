//! Windows capture and endpoint controls. The system stream follows the default render device.

#[cfg(test)]
#[path = "capture_tests.rs"]
mod capture_tests;
#[path = "layout.rs"]
mod layout;
#[path = "process.rs"]
mod process;

use ::windows::{
    core::{Interface, HSTRING},
    Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        Media::Audio::{self as audio, Endpoints::IAudioEndpointVolume},
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
        },
    },
};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{DeviceDirection, DeviceId, ErrorKind, FromSample, Sample, SampleFormat, SizedSample};
use std::{
    marker::PhantomData,
    rc::Rc,
    sync::{Arc, OnceLock},
    time::Duration,
};

pub use layout::CablePair;
pub use process::applications;

/// Balance successful COM initialization on the calling thread. An existing STA can enumerate endpoints too.
struct Apartment(bool, PhantomData<Rc<()>>);

impl Apartment {
    fn enter() -> ::windows::core::Result<Self> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == RPC_E_CHANGED_MODE {
            return Ok(Self(false, PhantomData));
        }
        hr.ok()?;
        Ok(Self(true, PhantomData))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() }
        }
    }
}

fn enumerator() -> ::windows::core::Result<audio::IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&audio::MMDeviceEnumerator, None, CLSCTX_ALL) }
}

pub fn system_capture_available() -> bool {
    let Ok(_com) = Apartment::enter() else {
        return false;
    };
    enumerator()
        .and_then(|devices| unsafe {
            devices.GetDefaultAudioEndpoint(audio::eRender, audio::eConsole)
        })
        .is_ok()
}

pub fn cable_pair() -> Result<Option<CablePair>, String> {
    let mut scan = layout::CableScan::default();
    for device in cpal::default_host().devices().map_err(|e| e.to_string())? {
        let (Ok(desc), Ok(uid)) = (device.description(), device.id()) else {
            continue;
        };
        let direction = match desc.direction() {
            DeviceDirection::Input => layout::Direction::Capture,
            DeviceDirection::Output => layout::Direction::Render,
            _ => continue,
        };
        scan.endpoint(direction, uid.to_string(), desc.name(), desc.driver());
    }
    scan.pair()
}

pub fn device_volume(
    uid: &str,
    input: bool,
    request: Option<f32>,
) -> Result<Option<(f32, bool)>, String> {
    let id: DeviceId = uid.parse().map_err(|_| "设备 ID 无效。")?;
    if id.host() != cpal::HostId::Wasapi || id.id().contains('\0') {
        return Err("需要 WASAPI 端点 ID。".into());
    }
    if request.is_some_and(|v| !(0.0..=1.0).contains(&v)) {
        return Err("系统设备音量必须在 0–1 之间。".into());
    }
    let volume = || -> Result<Option<(f32, bool)>, String> {
        let _com = Apartment::enter().map_err(|e| e.to_string())?;
        let (device, flow) = unsafe {
            let device = enumerator()
                .and_then(|e| e.GetDevice(&HSTRING::from(id.id())))
                .map_err(|e| e.to_string())?;
            let flow = device
                .cast::<audio::IMMEndpoint>()
                .and_then(|e| e.GetDataFlow())
                .map_err(|e| e.to_string())?;
            (device, flow)
        };
        if flow
            != if input {
                audio::eCapture
            } else {
                audio::eRender
            }
        {
            return Err("此 WASAPI 端点的方向与节点不符。".into());
        }
        unsafe {
            let volume: IAudioEndpointVolume = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| e.to_string())?;
            if let Some(value) = request {
                volume
                    .SetMasterVolumeLevelScalar(value, std::ptr::null())
                    .map_err(|e| e.to_string())?;
            }
            volume
                .GetMasterVolumeLevelScalar()
                .map(|v| Some((v, true)))
                .map_err(|e| e.to_string())
        }
    };
    match volume() {
        Err(_) if request.is_none() => Ok(None),
        Err(e) => Err(format!("WASAPI 端点音量设置失败。{e}")),
        result => result,
    }
}

type Frames = dyn FnMut(Option<&[f32]>, Option<&mut [f32]>) + Send;

enum Capture {
    System { _stream: cpal::Stream },
    Process { _stream: process::ProcessStream },
}

pub struct Stream {
    _capture: Capture,
    failure: Arc<OnceLock<String>>,
}

impl Stream {
    pub fn system(
        callback: impl FnMut(Option<&[f32]>, Option<&mut [f32]>) + Send + 'static,
    ) -> Result<(Self, u32), String> {
        // A WASAPI render endpoint opened for input sets AUDCLNT_STREAMFLAGS_LOOPBACK in CPAL 0.18.2.
        let device = cpal::default_host()
            .default_output_device()
            .ok_or("Windows 没有可用的默认播放设备。")?;
        let supported = device
            .default_output_config()
            .map_err(|e| format!("无法读取默认播放格式。{e}"))?;
        let rate = supported.sample_rate();
        let format = supported.sample_format();
        let config = supported.into();
        let failure = Arc::new(OnceLock::new());
        let on_error = Arc::clone(&failure);
        let on_error = move |e: cpal::Error| {
            if !matches!(
                e.kind(),
                ErrorKind::DeviceChanged | ErrorKind::Xrun | ErrorKind::RealtimeDenied
            ) {
                let _ = on_error.set(e.to_string());
            }
        };
        let callback: Box<Frames> = Box::new(callback);
        let stream = match format {
            SampleFormat::U8 => loopback::<u8>(&device, config, callback, on_error),
            SampleFormat::I16 => loopback::<i16>(&device, config, callback, on_error),
            SampleFormat::I24 => loopback::<cpal::I24>(&device, config, callback, on_error),
            SampleFormat::I32 => loopback::<i32>(&device, config, callback, on_error),
            SampleFormat::I64 => loopback::<i64>(&device, config, callback, on_error),
            SampleFormat::F32 => loopback::<f32>(&device, config, callback, on_error),
            SampleFormat::F64 => loopback::<f64>(&device, config, callback, on_error),
            _ => return Err(format!("WASAPI 系统混音不支持设备格式 {format}。")),
        }
        .map_err(|e| format!("无法打开 WASAPI 系统混音。{e}"))?;
        stream
            .play()
            .map_err(|e| format!("无法启动 WASAPI 系统混音。{e}"))?;
        Ok((
            Self {
                _capture: Capture::System { _stream: stream },
                failure,
            },
            rate,
        ))
    }

    pub fn application(
        id: &str,
        callback: impl FnMut(Option<&[f32]>, Option<&mut [f32]>) + Send + 'static,
    ) -> Result<(Self, u32), String> {
        let failure = Arc::new(OnceLock::new());
        let stream = process::ProcessStream::open(id, Box::new(callback), Arc::clone(&failure))?;
        Ok((
            Self {
                _capture: Capture::Process { _stream: stream },
                failure,
            },
            process::RATE,
        ))
    }

    pub fn error(&self) -> Option<String> {
        self.failure.get().cloned()
    }
}

fn loopback<T: SizedSample>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut callback: Box<Frames>,
    error: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<cpal::Stream, cpal::Error>
where
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels);
    let mut scratch = [0.; 2048];
    device.build_input_stream::<T, _, _>(
        config,
        move |data, _| {
            layout::stereo(data, channels, &mut scratch, f32::from_sample, |s| {
                callback(Some(s), None)
            });
        },
        error,
        Some(Duration::from_secs(5)),
    )
}
