pub const RATE: u32 = 48_000;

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

/// `Ready` means the manifest was processed. A device is ready if its ID has
/// no entry in `errors`. A rejected request keeps its previous manifest entry,
/// if one exists. A published endpoint can also fail HAL format or buffer checks.
#[derive(Clone, Debug)]
pub struct SyncReport {
    pub status: Status,
    pub errors: Vec<(u64, String)>,
    /// The loaded driver accepts per-device formats. HAL still checks each buffer request.
    pub adjustable_format: bool,
}

#[derive(Clone, Debug)]
pub struct Application {
    pub id: String,
    pub name: String,
}

pub fn owns_uid(uid: &str) -> bool {
    uid.starts_with("io.soundrouter.device.") || uid.starts_with("io.soundrouter.engine.")
        || uid.starts_with("io.soundrouter.tap.")
}

#[cfg(not(target_os = "macos"))]
pub fn sync_report(_: &[Device]) -> SyncReport {
    SyncReport { status: Status::Unavailable, errors: Vec::new(), adjustable_format: false }
}

#[cfg(not(target_os = "macos"))]
pub fn applications() -> Vec<Application> {
    Vec::new()
}

#[cfg(target_os = "macos")]
pub use macos::{applications, input_permission, sync_report, Stream};

#[cfg(target_os = "macos")]
#[path = "../native/macos/virtual_audio.rs"]
mod macos;
