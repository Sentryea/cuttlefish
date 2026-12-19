//! Explicit, portable snapshots. A watched folder never becomes a configuration owner.
use crate::config::Boards;
use crate::model::Model;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_BYTES: u64 = 16 * 1024 * 1024;
const FORMAT: &str = "cuttlefish.config-backup";
const EXCLUDED: [&str; 4] = [
    "plugin_binaries",
    "audio_files",
    "appearance",
    "system_shortcuts",
];
static SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Manual,
    Automatic,
    Safety,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Automatic => "automatic",
            Self::Safety => "safety",
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    format: String,
    version: u32,
    created_at: String,
    product_version: String,
    kind: Kind,
    excluded: Vec<String>,
    boards_ron: String,
    checksum: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    directory: Option<PathBuf>,
    automatic: bool,
    keep: usize,
    #[serde(default)]
    last_automatic_day: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            directory: None,
            automatic: true,
            keep: 20,
            last_automatic_day: None,
        }
    }
}

impl Settings {
    fn validate(&self) -> Result<(), String> {
        if self
            .directory
            .as_ref()
            .is_some_and(|path| !path.is_absolute())
        {
            return Err("备份目录必须是绝对路径。".into());
        }
        if !(5..=100).contains(&self.keep) {
            return Err("自动备份保留数量必须在 5–100 之间。".into());
        }
        if self
            .last_automatic_day
            .as_ref()
            .is_some_and(|day| chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").is_err())
        {
            return Err("自动备份日期无效。".into());
        }
        Ok(())
    }
}

struct Item {
    name: String,
    path: PathBuf,
    created_at: String,
    bytes: u64,
    kind: Kind,
    time: DateTime<Utc>,
}

pub(super) struct Backups {
    default_directory: PathBuf,
    settings_path: PathBuf,
    settings: Settings,
    error: Option<String>,
    last_attempt_day: Option<String>,
    candidate: Option<(u64, Boards)>,
}

impl Backups {
    pub fn open(config_path: &Path) -> Result<Self, String> {
        let absolute = std::path::absolute(config_path)
            .map_err(|error| format!("无法确定存档目录：{error}"))?;
        let parent = absolute.parent().ok_or("存档路径缺少父目录。")?;
        let settings_path = parent.join("backup-settings.json");
        let loaded = (|| {
            let data = match read_limited(&settings_path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    return Ok(Settings::default())
                }
                result => result.map_err(|error| error.to_string())?,
            };
            let settings: Settings =
                serde_json::from_slice(&data).map_err(|error| error.to_string())?;
            settings.validate()?;
            Ok::<_, String>(settings)
        })();
        let (settings, error) = match loaded {
            Ok(settings) => (settings, None),
            Err(error) => (
                Settings::default(),
                Some(format!(
                    "无法读取备份设置 {}：{error}",
                    settings_path.display()
                )),
            ),
        };
        Ok(Self {
            default_directory: parent.join("Backups"),
            settings_path,
            settings,
            error,
            last_attempt_day: None,
            candidate: None,
        })
    }

    fn directory(&self) -> &Path {
        self.settings
            .directory
            .as_deref()
            .unwrap_or(&self.default_directory)
    }

    pub fn status(&self) -> Value {
        let (items, error) = match self.items() {
            Ok(items) => (items, self.error.clone()),
            Err(error) => (
                vec![],
                Some(match &self.error {
                    Some(previous) => format!("{previous}\n{error}"),
                    None => error,
                }),
            ),
        };
        json!({"directory":super::settings::display_path(self.directory()),"default_directory":super::settings::display_path(&self.default_directory),
            "automatic":self.settings.automatic,"keep":self.settings.keep,
            "items":items.iter().map(|item| json!({"name":item.name,"path":super::settings::display_path(&item.path),
                "created_at":item.created_at,"bytes":item.bytes})).collect::<Vec<_>>(),"error":error})
    }

    pub fn configure(
        &mut self,
        directory: Option<PathBuf>,
        automatic: bool,
        keep: usize,
    ) -> Result<Value, String> {
        let next = Settings {
            directory,
            automatic,
            keep,
            ..self.settings.clone()
        };
        next.validate()?;
        let directory = next.directory.as_deref().unwrap_or(&self.default_directory);
        writable_directory(directory)?;
        self.save_settings(&next)?;
        self.settings = next;
        self.error = self.prune().err();
        Ok(self.status())
    }

    pub fn create(&self, boards: &Boards, kind: Kind) -> Result<PathBuf, String> {
        self.create_at(boards, kind, Utc::now())
    }

    fn create_at(
        &self,
        boards: &Boards,
        kind: Kind,
        now: DateTime<Utc>,
    ) -> Result<PathBuf, String> {
        let boards_ron = boards.to_ron()?;
        let envelope = Envelope {
            format: FORMAT.into(),
            version: 1,
            created_at: now.to_rfc3339_opts(SecondsFormat::Nanos, true),
            product_version: env!("CUTTLEFISH_PRODUCT_VERSION").into(),
            kind,
            excluded: EXCLUDED.iter().map(|value| (*value).into()).collect(),
            checksum: checksum(boards_ron.as_bytes()),
            boards_ron,
        };
        let data = serde_json::to_vec_pretty(&envelope).map_err(|error| error.to_string())?;
        if data.len() as u64 > MAX_BYTES {
            return Err("配置备份超过 16 MiB，无法创建可恢复的备份。".into());
        }
        let directory = self.directory();
        fs::create_dir_all(directory)
            .map_err(|error| format!("无法创建备份目录 {}：{error}", directory.display()))?;
        loop {
            let path = directory.join(format!(
                "{}{}-{}.json",
                filename_prefix(&envelope)?,
                std::process::id(),
                SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ));
            let mut file = match OpenOptions::new().create_new(true).write(true).open(&path) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(format!("无法创建备份 {}：{error}", path.display())),
            };
            if let Err(error) = file.write_all(&data).and_then(|_| file.sync_all()) {
                drop(file);
                let _ = fs::remove_file(&path);
                return Err(format!("无法保存备份 {}：{error}", path.display()));
            }
            return Ok(path);
        }
    }

    pub fn inspect(&mut self, path: &Path) -> Result<Value, String> {
        // An unsuccessful new preview also invalidates the old confirmation token.
        self.candidate = None;
        let data = read_limited(path)
            .map_err(|error| format!("无法读取恢复文件 {}：{error}", path.display()))?;
        let (boards, metadata) =
            decode(&data).map_err(|error| format!("恢复文件 {} 无效：{error}", path.display()))?;
        let mut model = Model::new();
        boards.clone().apply(&mut model);
        let mut normalized = Boards::from_model_with_revision(&model, boards.revision());
        normalized.presets = boards.presets;
        for preset in &mut normalized.presets { preset.migrate_io(&model.devices); }
        normalized.effect_presets = boards.effect_presets;
        normalized.validate()?;
        let token = next_token()?;
        let result = json!({"token":token,
            "created_at":metadata.as_ref().map(|envelope| &envelope.created_at),
            "product_version":metadata.as_ref().map(|envelope| &envelope.product_version),
            "profiles":model.profiles.iter().map(|profile| json!({"name":profile.name,
                "nodes":profile.sources.len()+profile.monitors.len()+profile.effects.len()+profile.plugins.len()+usize::from(profile.bus_present)})).collect::<Vec<_>>(),
            "devices":model.devices.len(),"presets":normalized.presets.len(),
            "effect_presets":normalized.effect_presets.len(),"plugin_paths":model.plugin_paths});
        self.candidate = Some((token, normalized));
        Ok(result)
    }

    pub fn candidate(&self, token: u64) -> Result<Boards, String> {
        self.candidate
            .as_ref()
            .filter(|(current, _)| *current == token)
            .map(|(_, boards)| boards.clone())
            .ok_or_else(|| "恢复预览已失效，请重新选择并预览备份。".into())
    }

    pub fn clear_candidate(&mut self) {
        self.candidate = None;
    }

    pub fn automatic(&mut self, boards: &Boards) {
        self.automatic_at(boards, Utc::now());
    }

    pub(super) fn automatic_at(&mut self, boards: &Boards, now: DateTime<Utc>) {
        let local_day = now.with_timezone(&chrono::Local).date_naive();
        let day = local_day.format("%Y-%m-%d").to_string();
        if !self.settings.automatic
            || self.last_attempt_day.as_ref() == Some(&day)
            || self.settings.last_automatic_day.as_ref() == Some(&day)
        {
            return;
        }
        self.last_attempt_day = Some(day.clone());
        let result = (|| {
            // Recover the daily marker when the backup succeeded but saving its settings failed.
            let exists = self.items()?.iter().any(|item| {
                item.kind == Kind::Automatic
                    && item.time.with_timezone(&chrono::Local).date_naive() == local_day
            });
            if !exists {
                self.create_at(boards, Kind::Automatic, now)?;
            }
            self.settings.last_automatic_day = Some(day);
            let settings_result = self.save_settings(&self.settings);
            let prune_result = self.prune();
            settings_result.and(prune_result)
        })();
        self.error = result.err();
    }

    fn save_settings(&self, settings: &Settings) -> Result<(), String> {
        let data = serde_json::to_vec_pretty(settings).map_err(|error| error.to_string())?;
        let temporary = self
            .settings_path
            .with_extension(format!("{}.tmp", std::process::id()));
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
        result
            .map_err(|error| format!("无法保存备份设置 {}：{error}", self.settings_path.display()))
    }

    fn items(&self) -> Result<Vec<Item>, String> {
        let entries = match fs::read_dir(self.directory()) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
            Err(error) => {
                return Err(format!(
                    "无法列出备份目录 {}：{error}",
                    self.directory().display()
                ))
            }
        };
        let mut items = vec![];
        for entry in entries {
            let entry = entry.map_err(|error| format!("无法读取备份目录条目：{error}"))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("cuttlefish-backup-")
                || !name.ends_with(".json")
                || !entry.file_type().is_ok_and(|kind| kind.is_file())
            {
                continue;
            }
            let path = entry.path();
            let Ok(data) = read_limited(&path) else {
                continue;
            };
            let Ok((_, Some(envelope))) = decode(&data) else {
                continue;
            };
            let Ok(prefix) = filename_prefix(&envelope) else {
                continue;
            };
            let Some(suffix) = name
                .strip_prefix(&prefix)
                .and_then(|name| name.strip_suffix(".json"))
            else {
                continue;
            };
            let Some((pid, sequence)) = suffix.split_once('-') else {
                continue;
            };
            if pid.parse::<u32>().is_err() || sequence.parse::<u64>().is_err() {
                continue;
            }
            let time = DateTime::parse_from_rfc3339(&envelope.created_at)
                .unwrap()
                .with_timezone(&Utc);
            items.push(Item {
                name,
                path,
                time,
                created_at: envelope.created_at,
                kind: envelope.kind,
                bytes: data.len() as u64,
            });
        }
        items.sort_by(|a, b| b.time.cmp(&a.time).then_with(|| b.name.cmp(&a.name)));
        Ok(items)
    }

    fn prune(&self) -> Result<(), String> {
        for item in self
            .items()?
            .into_iter()
            .filter(|item| item.kind == Kind::Automatic)
            .skip(self.settings.keep)
        {
            fs::remove_file(&item.path)
                .map_err(|error| format!("无法清理自动备份 {}：{error}", item.path.display()))?;
        }
        Ok(())
    }
}

fn read_limited(path: &Path) -> io::Result<Vec<u8>> {
    if !fs::metadata(path)?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "请选择普通文件。",
        ));
    }
    let file = fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "请选择普通文件。",
        ));
    }
    if file.metadata()?.len() > MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "文件超过 16 MiB 限制。",
        ));
    }
    let mut data = vec![];
    file.take(MAX_BYTES + 1).read_to_end(&mut data)?;
    if data.len() as u64 > MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "文件超过 16 MiB 限制。",
        ));
    }
    Ok(data)
}

fn decode(data: &[u8]) -> Result<(Boards, Option<Envelope>), String> {
    let text =
        std::str::from_utf8(data).map_err(|_| "恢复文件必须是 UTF-8 JSON 或 Boards.ron。")?;
    if text.trim_start().starts_with('{') {
        let envelope: Envelope =
            serde_json::from_str(text).map_err(|error| format!("JSON 备份格式无效：{error}"))?;
        if envelope.format != FORMAT || envelope.version != 1 {
            return Err("备份格式或版本不受支持。".into());
        }
        DateTime::parse_from_rfc3339(&envelope.created_at).map_err(|_| "备份创建时间无效。")?;
        if envelope.product_version.is_empty() || envelope.excluded != EXCLUDED {
            return Err("备份元数据不完整。".into());
        }
        if envelope.checksum != checksum(envelope.boards_ron.as_bytes()) {
            return Err("备份内容校验失败，文件可能损坏或未同步完整。".into());
        }
        Ok((Boards::parse(&envelope.boards_ron)?, Some(envelope)))
    } else {
        Ok((Boards::parse(text)?, None))
    }
}

fn filename_prefix(envelope: &Envelope) -> Result<String, String> {
    let time =
        DateTime::parse_from_rfc3339(&envelope.created_at).map_err(|_| "备份创建时间无效。")?;
    Ok(format!(
        "cuttlefish-backup-{}-{}-",
        envelope.kind.name(),
        time.with_timezone(&Utc).format("%Y%m%dT%H%M%S%fZ")
    ))
}

fn writable_directory(directory: &Path) -> Result<(), String> {
    fs::create_dir_all(directory)
        .map_err(|error| format!("无法创建备份目录 {}：{error}", directory.display()))?;
    loop {
        let path = directory.join(format!(
            ".cuttlefish-backup-probe-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let mut file = match OpenOptions::new().create_new(true).write(true).open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("备份目录不可写 {}：{error}", directory.display())),
        };
        let result = file
            .write_all(b"cuttlefish backup write probe")
            .and_then(|_| file.sync_all());
        drop(file);
        let removed = fs::remove_file(&path);
        return result
            .and(removed)
            .map_err(|error| format!("备份目录不可写 {}：{error}", directory.display()));
    }
}

fn next_token() -> Result<u64, String> {
    static TOKEN: AtomicU64 = AtomicU64::new(1);
    TOKEN
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
            current.checked_add(1).filter(|next| *next <= (1 << 53) - 1)
        })
        .map_err(|_| "恢复预览编号已达上限，请重启引擎。".into())
}

// CRC32 detects a truncated or damaged file exchanged through a folder-sync service.
fn checksum(data: &[u8]) -> String {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    format!("crc32:{:08x}", !crc)
}
