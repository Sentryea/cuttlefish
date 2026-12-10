//! Windows capture and endpoint controls. The system stream follows the default render device.

use super::Format;

#[path = "driver.rs"]
mod driver;
#[cfg(test)]
#[path = "capture_tests.rs"]
mod capture_tests;
#[path = "layout.rs"]
mod layout;
#[path = "process.rs"]
mod process;

use ::windows::{
    core::{Interface, HSTRING, PCWSTR},
    Win32::{
        Devices::DeviceAndDriverInstallation::{
            CM_Get_DevNode_Registry_PropertyW, CM_Get_Parent, CM_Locate_DevNodeW,
            CM_DRP_HARDWAREID, CM_LOCATE_DEVNODE_NORMAL, CR_SUCCESS,
        },
        Foundation::RPC_E_CHANGED_MODE,
        Media::Audio::{self as audio, Endpoints::IAudioEndpointVolume},
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
        },
    },
};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{DeviceId, ErrorKind, FromSample, Sample, SampleFormat, SizedSample};
use std::{
    marker::PhantomData,
    rc::Rc,
    sync::{Arc, OnceLock},
    time::Duration,
};

pub use driver::BridgeAccess;
pub use process::{application_resolve, application_volume, applications};

pub enum Publisher {
    PortCls(driver::Publisher),
    Uac2(driver::uac2::Publisher),
}

impl Publisher {
    pub fn new(access: BridgeAccess) -> Self {
        Self::select(access, Self::configured_backend())
    }

    pub fn configured_backend() -> &'static str {
        static BACKEND: OnceLock<&'static str> = OnceLock::new();
        BACKEND.get_or_init(|| Self::backend_name(std::env::var_os("CUTTLEFISH_WINDOWS_BACKEND").as_deref()))
    }

    fn backend_name(value: Option<&std::ffi::OsStr>) -> &'static str {
        match value.and_then(std::ffi::OsStr::to_str) {
            Some("uac2") => "uac2",
            Some("portcls") => "portcls",
            _ if cfg!(feature = "windows-uac2-preview") => "uac2",
            _ => "portcls",
        }
    }

    fn select(access: BridgeAccess, backend: &str) -> Self {
        if backend == "uac2" {
            Self::Uac2(driver::uac2::Publisher::new(access))
        } else {
            Self::PortCls(driver::Publisher::new(access))
        }
    }

    pub fn sync_report(&mut self, devices: &[super::Device]) -> super::SyncReport {
        match self {
            Self::PortCls(driver) => driver.sync_report(devices),
            Self::Uac2(driver) => driver.sync_report(devices),
        }
    }

    pub fn shutdown(&mut self) {
        match self {
            Self::PortCls(driver) => driver.shutdown(),
            Self::Uac2(driver) => driver.shutdown(),
        }
    }
}

pub fn application_capture_error() -> Option<String> {
    process::require_capture_support().err()
}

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

/// The software endpoint's parent is the audio adapter. Use its hardware ID,
/// since the endpoint name can be edited and is not an identity.
pub fn owns_endpoint(id: &DeviceId) -> bool {
    id.host() == cpal::HostId::Wasapi
        && (owns_endpoint_id(id.id()) || driver::uac2::owns_endpoint(id.id()))
}

fn owns_endpoint_id(id: &str) -> bool {
    if id.contains('\0') {
        return false;
    }
    let instance: Vec<_> = "SWD\\MMDEVAPI\\"
        .encode_utf16()
        .chain(id.encode_utf16())
        .chain([0])
        .collect();
    let mut endpoint = 0;
    let mut adapter = 0;
    let mut hardware_ids = [0u16; 128];
    let mut bytes = std::mem::size_of_val(&hardware_ids) as u32;
    unsafe {
        if CM_Locate_DevNodeW(&mut endpoint, PCWSTR(instance.as_ptr()), CM_LOCATE_DEVNODE_NORMAL)
            != CR_SUCCESS
            || CM_Get_Parent(&mut adapter, endpoint, 0) != CR_SUCCESS
            || CM_Get_DevNode_Registry_PropertyW(
                adapter,
                CM_DRP_HARDWAREID,
                None,
                Some(hardware_ids.as_mut_ptr().cast()),
                &mut bytes,
                0,
            ) != CR_SUCCESS
        {
            return false;
        }
    }
    hardware_ids[..bytes as usize / 2]
        .split(|&unit| unit == 0)
        .any(|value| String::from_utf16_lossy(value).eq_ignore_ascii_case(r"ROOT\CuttlefishVirtualAudio"))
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

pub fn device_volume(
    uid: &str,
    input: bool,
    request: Option<f32>,
) -> Result<Option<(f32, bool)>, String> {
    if request.is_some_and(|v| !(0.0..=1.0).contains(&v)) {
        return Err("系统设备音量必须在 0–1 之间。".into());
    }
    let default_uid = if input { crate::audio::DEFAULT_INPUT } else { crate::audio::DEFAULT_OUTPUT };
    let flow = if input { audio::eCapture } else { audio::eRender };
    let id = if uid == default_uid {
        None
    } else {
        let id: DeviceId = uid.parse().map_err(|_| "设备 ID 无效。")?;
        if id.host() != cpal::HostId::Wasapi || id.id().contains('\0') {
            return Err("需要 WASAPI 端点 ID。".into());
        }
        Some(id)
    };
    let volume = || -> Result<Option<(f32, bool)>, String> {
        let _com = Apartment::enter().map_err(|e| e.to_string())?;
        let endpoints = enumerator().map_err(|e| e.to_string())?;
        let device = unsafe {
            match &id {
                Some(id) => endpoints.GetDevice(&HSTRING::from(id.id())),
                None => endpoints.GetDefaultAudioEndpoint(flow, audio::eConsole),
            }
        }.map_err(|e| e.to_string())?;
        let actual_flow = device.cast::<audio::IMMEndpoint>()
            .and_then(|endpoint| unsafe { endpoint.GetDataFlow() })
            .map_err(|e| e.to_string())?;
        if actual_flow != flow {
            return Err("此 WASAPI 端点的方向与节点不符。".into());
        }
        if id.is_none() {
            let raw = unsafe { device.GetId() }.map_err(|e| e.to_string())?;
            let endpoint_id = unsafe { raw.to_string() };
            unsafe { CoTaskMemFree(Some(raw.0.cast())) };
            let endpoint_id = endpoint_id.map_err(|e| e.to_string())?;
            if owns_endpoint(&DeviceId::new(cpal::HostId::Wasapi, &endpoint_id)) {
                return Err("虚拟设备请使用节点增益。".into());
            }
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

enum Backend {
    System { _stream: cpal::Stream, failure: Arc<OnceLock<String>> },
    Process(process::ProcessStream),
    Bridge(driver::Stream),
}

pub struct Stream(Backend);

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
            Self(Backend::System { _stream: stream, failure }),
            rate,
        ))
    }

    pub fn application(
        id: &str,
        callback: impl FnMut(Option<&[f32]>, Option<&mut [f32]>) + Send + 'static,
    ) -> Result<(Self, u32), String> {
        let stream = process::ProcessStream::open(id, Box::new(callback))?;
        Ok((Self(Backend::Process(stream)), process::RATE))
    }

    pub fn bridge(
        access: &BridgeAccess,
        id: u64,
        input: bool,
        channels: usize,
        format: Format,
        callback: impl FnMut(Option<&[f32]>, Option<&mut [f32]>) + Send + 'static,
    ) -> Result<Self, String> {
        let stream = access.open(id, input, channels, format, Box::new(callback))?;
        Ok(Self(Backend::Bridge(stream)))
    }

    pub fn error(&self) -> Option<String> {
        match &self.0 {
            Backend::Bridge(stream) => stream.error(),
            Backend::System { failure, .. } => failure.get().cloned(),
            Backend::Process(stream) => stream.error(),
        }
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
