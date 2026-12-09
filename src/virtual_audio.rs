pub const RATE: u32 = 48_000;

#[cfg(windows)]
pub const WINDOWS_FORMAT_LIMIT: &str = "cuttlefish Windows 虚拟驱动仅支持双声道、48 kHz、512 帧。请手动调整设备格式。";

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Format {
    pub sample_rate: u32,
    pub buffer_frames: u32,
}

impl Format {
    pub const RATES: [u32; 3] = [44_100, RATE, 96_000];
    pub const BUFFERS: [u32; 4] = [128, 256, 512, 1024];

    pub fn valid(&self) -> bool {
        Self::RATES.contains(&self.sample_rate) && Self::BUFFERS.contains(&self.buffer_frames)
    }
}

impl Default for Format {
    fn default() -> Self {
        Self { sample_rate: RATE, buffer_frames: 512 }
    }
}

#[cfg(test)]
mod tests {
    use super::Format;

    #[test]
    fn format_round_trip_and_legacy_defaults() {
        let legacy = Format { sample_rate: 48_000, buffer_frames: 512 };
        assert_eq!(Format::default(), legacy);
        assert_eq!(ron::from_str::<Format>("()").unwrap(), legacy);
        for sample_rate in Format::RATES {
            for buffer_frames in Format::BUFFERS {
                let format = Format { sample_rate, buffer_frames };
                assert!(format.valid());
                assert_eq!(ron::from_str::<Format>(&ron::to_string(&format).unwrap()).unwrap(), format);
            }
        }
        assert!(!Format { sample_rate: 192_000, ..legacy }.valid());
        assert!(!Format { buffer_frames: 129, ..legacy }.valid());
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub id: u64,
    pub name: String,
    pub channels: usize,
    pub format: Format,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Checking,
    Unavailable,
    Disabled,
    Ready,
    Failed(String),
}

/// `Ready` means the driver processed the manifest. A device is ready when
/// its ID has no error or pending system publication. A rejected request can
/// leave its previous registration intact.
#[derive(Clone, Debug)]
pub struct SyncReport {
    pub status: Status,
    pub errors: Vec<(u64, String)>,
    #[cfg(windows)]
    pub checking: Vec<u64>,
    /// The loaded driver accepts per-device formats. HAL still checks each buffer request.
    pub adjustable_format: bool,
}

#[derive(Clone, Debug)]
pub struct Application {
    pub icon: Option<String>,
    pub id: String,
    pub name: String,
}

pub fn owns_uid(uid: &str) -> bool {
    uid.starts_with("io.soundrouter.device.") || uid.starts_with("io.soundrouter.engine.")
        || uid.starts_with("io.soundrouter.tap.")
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn sync_report(_: &[Device]) -> SyncReport {
    SyncReport { status: Status::Unavailable, errors: Vec::new(), adjustable_format: false }
}

#[cfg(target_os = "windows")]
#[path = "../native/windows/virtual_audio.rs"]
mod wasapi;
#[cfg(windows)]
#[path = "../native/windows/uac2_transport.rs"]
pub(crate) mod usbip;
#[cfg(target_os = "windows")]
pub use wasapi::{
    applications, device_volume, owns_endpoint,
    system_capture_available, BridgeAccess, Publisher, Stream,
};

#[cfg(target_os = "linux")]
#[path = "../native/linux/pipewire.rs"]
mod pipewire;
#[cfg(target_os = "linux")]
pub use pipewire::{applications, system_capture_available, Publisher, Stream};

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
pub fn applications() -> Vec<Application> { Vec::new() }
#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
pub fn system_capture_available() -> bool { false }

#[cfg(target_os = "macos")]
pub use macos::{applications, device_volume, input_permission, sync_report, system_capture_available, Stream};

#[cfg(target_os = "macos")]
#[path = "../native/macos/virtual_audio.rs"]
mod macos;

#[cfg(not(any(target_os = "macos", windows)))]
pub fn device_volume(_: &str, _:bool, request: Option<f32>) -> Result<Option<(f32,bool)>,String> {
    if request.is_some() { Err("当前平台未提供设备音量控制。".into()) } else { Ok(None) }
}
