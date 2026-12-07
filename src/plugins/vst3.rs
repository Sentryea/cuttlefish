//! VST3 discovery reads bundle metadata. Opening a processor or probing a factory
//! executes native code from a plug-in that the user trusts.
//!
//! The host runs native effects on macOS, Linux and Windows with one mono or stereo main input and output.
//! Auxiliary and event buses stay inactive. The host supplies sample rate and a
//! sample clock. The probe reads controllers on its main thread; the mixer
//! delivers saved normalized values to the processor at audio block boundaries.
//! Processors must run on the mixer thread. MIDI, musical transport, native
//! editors, binary presets and latency compensation are outside this host.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Whether this build can open a native VST3 module.
pub const HOST_AVAILABLE: bool = cfg!(any(
    target_os = "macos",
    target_os = "linux",
    target_os = "windows"
));

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
#[path = "vst3_host.rs"]
mod host;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
#[cfg_attr(target_os = "macos", path = "../../native/macos/vst3.rs")]
#[cfg_attr(target_os = "linux", path = "../../native/linux/vst3.rs")]
#[cfg_attr(target_os = "windows", path = "../../native/windows/vst3.rs")]
mod loader;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub use host::{probe_classes, probe_parameters, Processor};

#[path = "vst3_parameters.rs"]
mod parameters;
pub use parameters::{Parameter, ParameterSnapshot, ParameterValue};

/// A class in a particular bundle, with a cached label for saved profiles.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PluginKey {
    bundle: PathBuf,
    class_id: Option<[u8; 16]>,
    name: String,
}

impl PluginKey {
    pub fn from_cid(bundle: PathBuf, cid: &str) -> Result<Self, String> {
        let name = bundle_name(&bundle);
        Ok(Self {
            bundle,
            name,
            class_id: Some(parse_cid(cid).ok_or("VST3 类别 CID 无效。")?),
        })
    }

    /// Canonical location of the discovered bundle.
    pub fn bundle(&self) -> &Path {
        &self.bundle
    }

    /// The class CID in moduleinfo byte order. `None` is a bundle-only locator.
    pub fn class_id(&self) -> Option<[u8; 16]> {
        self.class_id
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

impl PartialEq for PluginKey {
    fn eq(&self, other: &Self) -> bool {
        self.bundle == other.bundle && self.class_id == other.class_id
    }
}

impl Eq for PluginKey {}

/// How the class was found. Runtime support is established by `Processor::open`
/// for a specific layout and sample rate.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum Discovery {
    /// Class advertised by `moduleinfo.json`.
    Metadata,
    /// Bundle found without readable class metadata. Probe it for exact classes.
    BundleOnly,
    /// Class returned by the native factory during an explicit probe.
    Factory,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Entry {
    pub key: PluginKey,
    pub name: String,
    pub vendor: Option<String>,
    pub discovery: Discovery,
}

impl Entry {
    fn new(
        bundle: &Path,
        class_id: Option<[u8; 16]>,
        name: Option<String>,
        vendor: Option<String>,
        discovery: Discovery,
    ) -> Self {
        let name = name.unwrap_or_else(|| bundle_name(bundle));
        Self {
            key: PluginKey {
                bundle: bundle.to_owned(),
                class_id,
                name: name.clone(),
            },
            name,
            vendor,
            discovery,
        }
    }
}

pub use crate::platform::vst3_paths as default_paths;

pub fn scan() -> Vec<Entry> {
    scan_paths(default_paths())
}

/// Scan the supplied directories and individual `.vst3` bundles. Results are
/// deduplicated by canonical path and class. Missing roots are skipped.
pub fn scan_paths(paths: impl IntoIterator<Item = impl AsRef<Path>>) -> Vec<Entry> {
    let mut pending: Vec<_> = paths.into_iter().map(|p| p.as_ref().to_owned()).collect();
    let mut directories = HashSet::new();
    let mut bundles = HashSet::new();
    let mut entries = Vec::new();
    while let Some(path) = pending.pop() {
        let Ok(canonical) = path.canonicalize() else {
            continue;
        };
        if is_bundle(&path) || is_bundle(&canonical) {
            if bundles.insert(canonical.clone()) {
                discover(&canonical, &mut entries);
            }
        } else if directories.insert(canonical.clone()) {
            if let Ok(children) = fs::read_dir(canonical) {
                pending.extend(children.flatten().map(|child| child.path()));
            }
        }
    }
    entries.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.key.bundle.cmp(&b.key.bundle))
            .then_with(|| a.key.class_id.cmp(&b.key.class_id))
    });
    entries
}

fn is_bundle(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("vst3"))
}

fn bundle_name(bundle: &Path) -> String {
    bundle
        .file_stem()
        .unwrap_or(bundle.as_os_str())
        .to_string_lossy()
        .into_owned()
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct FactoryInfo {
    vendor: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ModuleInfo {
    #[serde(default, rename = "Factory Info")]
    factory: FactoryInfo,
    classes: Vec<ClassInfo>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct ClassInfo {
    #[serde(rename = "CID")]
    cid: String,
    category: String,
    name: String,
    vendor: String,
    #[serde(rename = "Sub Categories")]
    subcategories: Vec<String>,
}

fn discover(bundle: &Path, entries: &mut Vec<Entry>) {
    let info = read_metadata(&bundle.join("Contents/Resources/moduleinfo.json"))
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .and_then(|text| json_five::from_str::<ModuleInfo>(&text).ok());
    if let Some(info) = info {
        let vendor = nonempty(&info.factory.vendor);
        let mut ids = HashSet::new();
        let mut unreadable = info.classes.is_empty();
        for class in info.classes {
            if !is_audio_effect(
                &class.category,
                class.subcategories.iter().map(String::as_str),
            ) {
                continue;
            }
            let Some(cid) = parse_cid(&class.cid) else {
                unreadable = true;
                continue;
            };
            if !ids.insert(cid) {
                continue;
            }
            entries.push(Entry::new(
                bundle,
                Some(cid),
                nonempty(&class.name),
                nonempty(&class.vendor).or_else(|| vendor.clone()),
                Discovery::Metadata,
            ));
        }
        // Keep a bundle-only entry when effect metadata exists but doesn't
        // identify a usable class. The native factory can still supply its CID.
        if !unreadable || !ids.is_empty() {
            return;
        }
    }

    #[cfg(target_os = "macos")]
    let name = loader::bundle_display_name(bundle);
    #[cfg(not(target_os = "macos"))]
    let name = None;
    entries.push(Entry::new(bundle, None, name, None, Discovery::BundleOnly));
}

fn parse_cid(text: &str) -> Option<[u8; 16]> {
    let mut cid = [0; 16];
    if text.len() != cid.len() * 2 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    for (byte, digits) in cid.iter_mut().zip(text.as_bytes().chunks_exact(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()?;
    }
    Some(cid)
}

fn is_audio_effect<'a>(category: &str, subcategories: impl Iterator<Item = &'a str>) -> bool {
    if category != "Audio Module Class" {
        return false;
    }
    let mut effect = false;
    let mut instrument = false;
    for subcategory in subcategories.flat_map(|s| s.split('|')).map(str::trim) {
        match subcategory {
            "Fx" => effect = true,
            "Instrument" => instrument = true,
            "OnlyOfflineProcess" | "OnlyARA" => return false,
            _ => {}
        }
    }
    effect || !instrument
}

fn nonempty(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn read_metadata(path: &Path) -> Option<Vec<u8>> {
    const MAX_BYTES: u64 = 1024 * 1024;
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= MAX_BYTES).then_some(bytes)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub fn probe_classes(_bundle: &Path) -> Result<Vec<Entry>, String> {
    Err("Native VST3 hosting is unavailable on this platform.".to_owned())
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub fn probe_parameters(_key: &PluginKey) -> Result<Vec<Parameter>, String> {
    Err("Native VST3 hosting is unavailable on this platform.".to_owned())
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub struct Processor(std::convert::Infallible);

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
impl Processor {
    pub fn latency_frames(&self) -> u32 { match self.0 {} }
    pub fn open(
        _key: &PluginKey,
        _channels: usize,
        _rate: u32,
        _max_frames: usize,
    ) -> Result<Self, String> {
        Err("Native VST3 hosting is unavailable on this platform.".to_owned())
    }

    pub fn open_with_state(
        _key: &PluginKey,
        _channels: usize,
        _rate: u32,
        _max_frames: usize,
        _state: Option<&ParameterSnapshot>,
    ) -> Result<Self, String> {
        Err("Native VST3 hosting is unavailable on this platform.".to_owned())
    }

    pub fn process(&mut self, _interleaved: &mut [f32]) -> Result<(), String> {
        match self.0 {}
    }

    pub fn set_parameter(&mut self, _id: u32, _normalized: f64) -> Result<(), String> {
        match self.0 {}
    }
}
