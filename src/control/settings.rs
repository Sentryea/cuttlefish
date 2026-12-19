//! Local engine preferences stored beside Boards.ron: custom directories and
//! toggleable built-in modules. Kept separate from portable Boards.ron backups.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_BYTES: u64 = 64 * 1024;
static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn enabled_true() -> bool {
    true
}

/// Toggleable built-in capabilities. Disabling a module avoids background scans,
/// probes, driver polling, or node runtime instantiation while keeping saved graphs intact.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuiltinModules {
    #[serde(default = "enabled_true")]
    pub virtual_devices: bool,
    #[serde(default = "enabled_true")]
    pub vst3_host: bool,
    #[serde(default = "enabled_true")]
    pub clap_host: bool,
    #[serde(default = "enabled_true")]
    pub au_host: bool,
    #[serde(default = "enabled_true")]
    pub local_extensions: bool,
    #[serde(default = "enabled_true")]
    pub builtin_effects: bool,
    #[serde(default = "enabled_true")]
    pub analyzers: bool,
    #[serde(default = "enabled_true")]
    pub media: bool,
    #[serde(default = "enabled_true")]
    pub network: bool,
    #[serde(default = "enabled_true")]
    pub capture: bool,
    #[serde(default = "enabled_true")]
    pub voice_changer: bool,
}

impl Default for BuiltinModules {
    fn default() -> Self {
        Self {
            virtual_devices: true,
            vst3_host: true,
            clap_host: true,
            au_host: true,
            local_extensions: true,
            builtin_effects: true,
            analyzers: true,
            media: true,
            network: true,
            capture: true,
            voice_changer: true,
        }
    }
}

impl BuiltinModules {
    pub fn set(&mut self, id: &str, enabled: bool) -> Result<(), String> {
        match id {
            "virtual_devices" => self.virtual_devices = enabled,
            "vst3_host" => self.vst3_host = enabled,
            "clap_host" => self.clap_host = enabled,
            "au_host" => self.au_host = enabled,
            "local_extensions" => self.local_extensions = enabled,
            "builtin_effects" => self.builtin_effects = enabled,
            "analyzers" => self.analyzers = enabled,
            "media" => self.media = enabled,
            "network" => self.network = enabled,
            "capture" => self.capture = enabled,
            "voice_changer" => self.voice_changer = enabled,
            _ => return Err(format!("未知的内置模块：{id}。")),
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredSettings {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    extensions_dir: Option<PathBuf>,
    #[serde(default)]
    recordings_dir: Option<PathBuf>,
    #[serde(default)]
    modules: BuiltinModules,
}

fn default_version() -> u32 {
    1
}

impl Default for StoredSettings {
    fn default() -> Self {
        Self {
            version: 1,
            extensions_dir: None,
            recordings_dir: None,
            modules: BuiltinModules::default(),
        }
    }
}

impl StoredSettings {
    fn validate(&self) -> Result<(), String> {
        if self.version != 1 {
            return Err("引擎设置版本不受支持。".into());
        }
        if self
            .extensions_dir
            .as_ref()
            .is_some_and(|path| !path.is_absolute())
        {
            return Err("扩展目录必须是绝对路径。".into());
        }
        if self
            .recordings_dir
            .as_ref()
            .is_some_and(|path| !path.is_absolute())
        {
            return Err("录音目录必须是绝对路径。".into());
        }
        Ok(())
    }
}

/// Strip Windows Win32 verbatim prefixes (`\\?\` / `\\?\UNC\`) for readable display
/// and command-line output without changing canonical IPC lock keys.
pub fn display_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    {
        if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{unc}");
        }
        if let Some(local) = raw.strip_prefix(r"\\?\") {
            return local.to_owned();
        }
    }
    raw.into_owned()
}

pub fn clean_path(path: &Path) -> PathBuf {
    PathBuf::from(display_path(path))
}

/// Default Extensions directory:
/// - Normal default store (`~/.config/cuttlefish/Boards.ron`) and Windows UAC2 preview default store
///   share `~/.config/cuttlefish/Extensions` (honoring `XDG_CONFIG_HOME`).
/// - Explicit `--config` stores keep their sibling `Extensions` directory for isolation and tests.
pub fn default_extensions_dir(config_path: &Path) -> PathBuf {
    let sibling = || {
        clean_path(config_path.parent().unwrap_or(Path::new(".")))
            .join("Extensions")
    };
    #[cfg(all(windows, feature = "windows-uac2-preview"))]
    {
        if let Ok(preview) = crate::platform::usb_preview_config() {
            let same = crate::ipc::canonical_store(&preview)
                .ok()
                .zip(crate::ipc::canonical_store(config_path).ok())
                .is_some_and(|(a, b)| a == b)
                || clean_path(&preview) == clean_path(config_path);
            if same {
                if let Ok(config_dir) = crate::config::directory() {
                    return clean_path(&config_dir).join("Extensions");
                }
            }
        }
    }
    sibling()
}

pub fn default_recordings_dir() -> Option<PathBuf> {
    crate::audio::media::recording_directory().map(|p| clean_path(&p))
}

pub(super) struct EngineSettings {
    settings_path: PathBuf,
    default_extensions_dir: PathBuf,
    default_recordings_dir: Option<PathBuf>,
    stored: StoredSettings,
    error: Option<String>,
}

impl EngineSettings {
    pub fn open(config_path: &Path) -> Result<Self, String> {
        let absolute = std::path::absolute(config_path)
            .map_err(|error| format!("无法确定存档目录：{error}"))?;
        let parent = absolute.parent().ok_or("存档路径缺少父目录。")?;
        let settings_path = parent.join("engine-settings.json");
        let loaded = (|| {
            let data = match read_limited(&settings_path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    return Ok(StoredSettings::default())
                }
                result => result.map_err(|error| error.to_string())?,
            };
            let stored: StoredSettings =
                serde_json::from_slice(&data).map_err(|error| error.to_string())?;
            stored.validate()?;
            Ok::<_, String>(stored)
        })();
        let (stored, error) = match loaded {
            Ok(stored) => (stored, None),
            Err(error) => (
                StoredSettings::default(),
                Some(format!(
                    "无法读取引擎设置 {}：{error}",
                    display_path(&settings_path)
                )),
            ),
        };
        Ok(Self {
            settings_path,
            default_extensions_dir: default_extensions_dir(config_path),
            default_recordings_dir: default_recordings_dir(),
            stored,
            error,
        })
    }

    pub fn extensions_dir(&self) -> PathBuf {
        self.stored
            .extensions_dir
            .as_deref()
            .map(clean_path)
            .unwrap_or_else(|| self.default_extensions_dir.clone())
    }

    pub fn recordings_dir(&self) -> Option<PathBuf> {
        self.stored
            .recordings_dir
            .as_deref()
            .map(clean_path)
            .or_else(|| self.default_recordings_dir.clone())
    }

    pub fn modules(&self) -> &BuiltinModules {
        &self.stored.modules
    }

    pub fn json(&self) -> Value {
        json!({
            "extensions_dir": display_path(&self.extensions_dir()),
            "default_extensions_dir": display_path(&self.default_extensions_dir),
            "custom_extensions_dir": self.stored.extensions_dir.as_deref().map(display_path),
            "recordings_dir": self.recordings_dir().as_deref().map(display_path),
            "default_recordings_dir": self.default_recordings_dir.as_deref().map(display_path),
            "custom_recordings_dir": self.stored.recordings_dir.as_deref().map(display_path),
            "modules": self.stored.modules,
            "error": self.error,
        })
    }

    pub fn configure_directories(
        &mut self,
        extensions_dir: Option<Option<String>>,
        recordings_dir: Option<Option<String>>,
    ) -> Result<(bool, Value), String> {
        let mut next = self.stored.clone();
        if let Some(value) = extensions_dir {
            next.extensions_dir = match value {
                None => None,
                Some(text) => {
                    let path = resolve_user_directory(&text, "扩展目录")?;
                    ensure_directory(&path, "扩展目录")?;
                    Some(clean_path(&path))
                }
            };
        }
        if let Some(value) = recordings_dir {
            next.recordings_dir = match value {
                None => None,
                Some(text) => {
                    let path = resolve_user_directory(&text, "录音目录")?;
                    ensure_writable_directory(&path, "录音目录")?;
                    Some(clean_path(&path))
                }
            };
        }
        next.validate()?;
        let extensions_changed = self.extensions_dir()
            != next
                .extensions_dir
                .as_deref()
                .map(clean_path)
                .unwrap_or_else(|| self.default_extensions_dir.clone());
        self.save(&next)?;
        self.stored = next;
        self.error = None;
        Ok((extensions_changed, self.json()))
    }

    pub fn configure_module(&mut self, id: &str, enabled: bool) -> Result<Value, String> {
        let mut next = self.stored.clone();
        next.modules.set(id, enabled)?;
        next.validate()?;
        self.save(&next)?;
        self.stored = next;
        self.error = None;
        Ok(self.json())
    }

    fn save(&self, stored: &StoredSettings) -> Result<(), String> {
        if let Some(parent) = self.settings_path.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                format!("无法保存引擎设置 {}：{error}", display_path(&self.settings_path))
            })?;
        }
        let data = serde_json::to_vec_pretty(stored).map_err(|error| error.to_string())?;
        let temporary = self.settings_path.with_extension(format!(
            "{}.{}.tmp",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let result = (|| -> io::Result<()> {
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&temporary)?;
            let written = file.write_all(&data).and_then(|_| file.sync_all());
            drop(file);
            let result = written.and_then(|_| fs::rename(&temporary, &self.settings_path));
            if result.is_err() {
                let _ = fs::remove_file(&temporary);
            }
            result
        })();
        result.map_err(|error| {
            format!("无法保存引擎设置 {}：{error}", display_path(&self.settings_path))
        })
    }
}

fn resolve_user_directory(text: &str, label: &str) -> Result<PathBuf, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(format!("{label}必须是绝对路径。"));
    }
    let path = if let Some(sub) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        let home = dirs::home_dir().ok_or_else(|| format!("{label}必须是绝对路径。"))?;
        home.join(sub)
    } else if trimmed == "~" {
        dirs::home_dir().ok_or_else(|| format!("{label}必须是绝对路径。"))?
    } else {
        PathBuf::from(trimmed)
    };
    if !path.is_absolute() {
        return Err(format!("{label}必须是绝对路径。"));
    }
    Ok(path)
}

fn ensure_directory(path: &Path, label: &str) -> Result<(), String> {
    if path.exists() && !path.is_dir() {
        return Err(format!("{label}不是文件夹：{}。", display_path(path)));
    }
    fs::create_dir_all(path)
        .map_err(|error| format!("无法创建{label} {}：{error}", display_path(path)))
}

fn ensure_writable_directory(path: &Path, label: &str) -> Result<(), String> {
    ensure_directory(path, label)?;
    loop {
        let probe = path.join(format!(
            ".cuttlefish-write-probe-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let mut file = match OpenOptions::new().create_new(true).write(true).open(&probe) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!("{label}不可写 {}：{error}", display_path(path)))
            }
        };
        let result = file.write_all(b"probe").and_then(|_| file.sync_all());
        drop(file);
        let removed = fs::remove_file(&probe);
        return result
            .and(removed)
            .map_err(|error| format!("{label}不可写 {}：{error}", display_path(path)));
    }
}

fn read_limited(path: &Path) -> io::Result<Vec<u8>> {
    if !fs::metadata(path)?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "请选择普通文件。"));
    }
    let file = fs::File::open(path)?;
    if file.metadata()?.len() > MAX_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "引擎设置文件超过 64 KiB。"));
    }
    let mut data = vec![];
    file.take(MAX_BYTES + 1).read_to_end(&mut data)?;
    if data.len() as u64 > MAX_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "引擎设置文件超过 64 KiB。"));
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_path_strips_windows_verbatim_prefix() {
        let plain = Path::new(r"C:\Users\SCY\.config\cuttlefish\Extensions");
        assert_eq!(display_path(plain), r"C:\Users\SCY\.config\cuttlefish\Extensions");
        #[cfg(windows)]
        {
            let verbatim = Path::new(r"\\?\C:\Users\SCY\.config\cuttlefish\Extensions");
            assert_eq!(
                display_path(verbatim),
                r"C:\Users\SCY\.config\cuttlefish\Extensions"
            );
            let unc = Path::new(r"\\?\UNC\server\share\Extensions");
            assert_eq!(display_path(unc), r"\\server\share\Extensions");
        }
    }
}
