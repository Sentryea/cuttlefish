//! Local file endpoints. Only their workers open files, run codecs and wait for children.

mod append;
mod pcm;
mod player;
mod recorder;
mod recording_policy;

use super::{StreamInfo, Target};
use crate::model::MAX_CHANNELS;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::{self, JoinHandle};

use player::Player;
pub use recorder::{last_take, check_recording_ready};
pub use recording_policy::{RecordingMode, RecordingPolicy};
use recorder::Recorder;

const BLOCK: usize = 1024;
const FORMATS: [&str; 6] = ["wav", "flac", "aiff", "mp3", "opus", "aac"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaInput {
    pub path: PathBuf,
    pub channels: usize,
    pub sample_rate: u32,
    pub duration_ms: Option<u64>,
    pub paused: bool,
    pub looped: bool,
    pub position_ms: u64,
    /// Each explicit seek is an event, including a second seek to the same position.
    #[serde(default)]
    pub seek_serial: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaOutput {
    pub path: PathBuf,
    pub channels: usize,
    #[serde(default)]
    pub wav_encoding: WavEncoding,
    #[serde(default)]
    pub append: bool,
    /// None follows the mixer clock. Opus always exports on its 48 kHz clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
    /// Legacy explicit destinations keep their original no-overwrite behavior.
    #[serde(default)]
    pub timestamped: bool,
    #[serde(default)]
    pub policy: RecordingPolicy,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WavEncoding {
    Pcm16,
    #[default]
    Pcm24,
    Float32,
}

impl WavEncoding {
    fn codec(self) -> &'static str {
        match self {
            Self::Pcm16 => "pcm_s16le",
            Self::Pcm24 => "pcm_s24le",
            Self::Float32 => "pcm_f32le",
        }
    }
}

#[derive(Clone, Default, Debug, Serialize)]
pub struct Progress {
    pub position_ms: u64,
    pub ended: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recording: Option<recorder::Phase>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recording_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "is_zero")]
    pub saved_files: u64,
}

fn is_zero(n: &u64) -> bool { *n == 0 }

#[derive(Serialize)]
pub struct Capabilities {
    pub ffmpeg: bool,
    pub ffprobe: bool,
    pub formats: [&'static str; 6],
    pub recording_directory: Option<PathBuf>,
}

pub fn recording_directory() -> Option<PathBuf> {
    dirs::audio_dir().or_else(|| dirs::home_dir().map(|home| home.join("Music")))
        .map(|music| music.join("cuttlefish/records"))
}

fn tool(name: &str) -> Command {
    // Finder-launched apps commonly lack Homebrew's bin directory in PATH.
    #[cfg(target_os = "macos")]
    if !std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .any(|p| p.join(name).is_file())
    {
        for dir in ["/opt/homebrew/bin", "/usr/local/bin"] {
            let path = Path::new(dir).join(name);
            if path.is_file() {
                return Command::new(path);
            }
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows::Win32::System::Threading::CREATE_NO_WINDOW;
        let mut command = Command::new(name);
        command.creation_flags(CREATE_NO_WINDOW.0);
        command
    }
    #[cfg(not(windows))]
    Command::new(name)
}

fn available(name: &str) -> bool {
    tool(name)
        .arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

pub fn capabilities_with_dir(recording_dir: Option<PathBuf>) -> Capabilities {
    Capabilities {
        ffmpeg: available("ffmpeg"),
        ffprobe: available("ffprobe"),
        formats: FORMATS,
        recording_directory: recording_dir.or_else(recording_directory),
    }
}

#[cfg(test)]
pub fn capabilities() -> Capabilities {
    capabilities_with_dir(None)
}

fn require_ffmpeg() -> Result<(), String> {
    available("ffmpeg")
        .then_some(())
        .ok_or_else(|| "找不到可运行的 ffmpeg。请将 FFmpeg 加入引擎的 PATH。".into())
}

pub fn format(path: &Path) -> Result<&'static str, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "aif" | "aiff" => Ok("aiff"),
        "m4a" | "aac" => Ok("aac"),
        _ => FORMATS
            .into_iter()
            .find(|f| *f == ext)
            .ok_or_else(|| "请选择 WAV、FLAC、AIFF、MP3、Opus 或 AAC（.aac / .m4a）文件。".into()),
    }
}

impl MediaInput {
    pub fn inspect(path: &Path, paused: bool, looped: bool) -> Result<Self, String> {
        if !path.is_absolute() || !path.is_file() {
            return Err("请输入现有音频文件的完整路径。".into());
        }
        format(path)?;
        require_ffmpeg()?;
        let output = tool("ffprobe")
            .args([
                "-v",
                "error",
                "-protocol_whitelist",
                "file",
                "-format_whitelist",
                "wav,flac,aiff,mp3,ogg,aac,mov",
                "-select_streams",
                "a:0",
                "-show_entries",
                "stream=channels,sample_rate,duration:format=duration",
                "-of",
                "json",
                "-i",
            ])
            .arg(path)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("无法启动 ffprobe，请检查引擎的 PATH：{e}"))?;
        if !output.status.success() {
            return Err(format!(
                "ffprobe 无法读取 {}：{}",
                path.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        let probe: serde_json::Value =
            serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())?;
        let stream = &probe["streams"][0];
        let channels = stream["channels"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| (1..=MAX_CHANNELS).contains(n))
            .ok_or("需要包含 1–32 个通道的音频流。")?;
        let sample_rate = stream["sample_rate"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .filter(|r| *r > 0)
            .ok_or("无法读取采样率。")?;
        let duration_ms = [&stream["duration"], &probe["format"]["duration"]]
            .into_iter()
            .find_map(|v| {
                v.as_str()?
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite() && *n >= 0.0)
            })
            .map(|seconds| (seconds * 1000.0).round() as u64);
        Ok(Self {
            path: path.to_owned(),
            channels,
            sample_rate,
            duration_ms,
            paused,
            looped,
            position_ms: 0,
            seek_serial: 0,
        })
    }

    pub fn valid(&self) -> bool {
        self.path.is_absolute()
            && format(&self.path).is_ok()
            && (1..=MAX_CHANNELS).contains(&self.channels)
            && self.sample_rate > 0
            && self.position_ms <= u64::MAX / 192_000
            && self.duration_ms.is_none_or(|end| self.position_ms <= end)
    }
}

impl MediaOutput {
    pub fn max_channels(path: &Path) -> Result<usize, String> {
        Ok(match format(path)? {
            "mp3" => 2,
            "flac" | "opus" | "aac" => 8,
            _ => MAX_CHANNELS,
        })
    }

    pub fn valid(&self) -> bool {
        self.path.is_absolute()
            && Self::max_channels(&self.path).is_ok_and(|max| (1..=max).contains(&self.channels))
            && (!self.append || matches!(format(&self.path), Ok("wav" | "aiff")))
            && self.policy.valid()
            && (!self.append || (!self.timestamped && self.policy.mode == RecordingMode::Complete))
            && (self.policy.mode != RecordingMode::Segmented || self.timestamped)
            && self
                .sample_rate
                .is_none_or(|rate| self.output_rate(rate).is_ok())
    }

    fn output_rate(&self, engine_rate: u32) -> Result<u32, String> {
        let fmt = format(&self.path)?;
        let rate = self
            .sample_rate
            .unwrap_or(if fmt == "opus" { 48_000 } else { engine_rate });
        let supported = match fmt {
            "opus" => rate == 48_000,
            "mp3" => matches!(
                rate,
                8000 | 11025 | 12000 | 16000 | 22050 | 24000 | 32000 | 44100 | 48000
            ),
            "aac" => matches!(
                rate,
                7350 | 8000
                    | 11025
                    | 12000
                    | 16000
                    | 22050
                    | 24000
                    | 32000
                    | 44100
                    | 48000
                    | 64000
                    | 88200
                    | 96000
            ),
            _ => (8000..=192000).contains(&rate),
        };
        if !supported {
            return Err(format!(
                "{} 无法按 {rate} Hz 导出，请调整输出采样率。",
                fmt.to_uppercase()
            ));
        }
        Ok(rate)
    }

    #[cfg(test)]
    pub fn new(
        path: &Path,
        channels: usize,
        wav_encoding: Option<WavEncoding>,
        append: bool,
        sample_rate: Option<u32>,
        engine_rate: u32,
        timestamped: bool,
        policy: RecordingPolicy,
    ) -> Result<Self, String> {
        Self::new_in(
            path,
            channels,
            wav_encoding,
            append,
            sample_rate,
            engine_rate,
            timestamped,
            policy,
            None,
        )
    }

    pub fn new_in(
        path: &Path,
        channels: usize,
        wav_encoding: Option<WavEncoding>,
        append: bool,
        sample_rate: Option<u32>,
        engine_rate: u32,
        timestamped: bool,
        policy: RecordingPolicy,
        configured_dir: Option<&Path>,
    ) -> Result<Self, String> {
        if wav_encoding.is_some() && format(path)? != "wav" {
            return Err("只有 WAV 录音可以设定采样位深。".into());
        }
        if append && !matches!(format(path)?, "wav" | "aiff") {
            return Err("只有 WAV 和 AIFF 支持追加录音。".into());
        }
        let max = Self::max_channels(path)?;
        if !(1..=max).contains(&channels) {
            return Err(format!("此录音格式支持 1–{max} 个通道。"));
        }
        // Create our app's default or configured recording directory on first use. Other paths
        // still require an existing parent so a typo never creates a directory tree.
        for candidate in configured_dir
            .into_iter()
            .map(PathBuf::from)
            .chain(recording_directory())
        {
            if path.is_absolute() && path.parent() == Some(candidate.as_path()) {
                std::fs::create_dir_all(&candidate)
                    .map_err(|e| media_error("无法创建录音目录", &candidate, e))?;
            }
        }
        let parent = path
            .parent()
            .filter(|p| path.is_absolute() && p.is_dir())
            .ok_or("请输入已有目录中录音文件的完整路径。")?;
        let path = crate::control::settings::clean_path(
            &parent.canonicalize().map_err(|e| e.to_string())?,
        )
        .join(path.file_name().ok_or("请输入录音文件名。")?);
        let settings = Self {
            path,
            channels,
            wav_encoding: wav_encoding.unwrap_or_default(),
            append,
            sample_rate,
            timestamped,
            policy,
        };
        if !settings.policy.valid()
            || (settings.policy.mode == RecordingMode::Segmented && !settings.timestamped)
            || (settings.append && (settings.timestamped || settings.policy.mode != RecordingMode::Complete)) {
            return Err("录音时长须为 1–86400 秒；分段录音使用时间戳文件名，追加录音只支持完整录制。".into());
        }
        if !settings.timestamped {
            recorder::destination(&settings, Some(settings.output_rate(engine_rate)?))?;
        } else {
            settings.output_rate(engine_rate)?;
        }
        require_ffmpeg()?;
        Ok(settings)
    }

    pub fn check_destination(&self) -> Result<(), String> {
        if !self.timestamped { recorder::destination(self, self.sample_rate)?; }
        require_ffmpeg()
    }
}

pub fn filename(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn media_error(action: &str, path: &Path, e: impl Display) -> String {
    format!("{action} {}：{e}", path.display())
}

/// Both endpoints live on the mixer. The RefCells hold its private cursors, never a worker lock.
pub(super) enum Endpoint {
    Player(RefCell<Player>),
    Recorder(RefCell<Recorder>),
}

impl Endpoint {
    pub(super) fn start(
        scope: u64,
        target: &Target,
        engine_rate: u32,
        workers: &mut Vec<JoinHandle<()>>,
    ) -> Result<Self, String> {
        match target {
            Target::MediaInput { file, .. } => {
                let (mut player, decode) = Player::new(file.clone(), engine_rate);
                let worker = thread::Builder::new()
                    .name("file-decode".into())
                    .spawn(decode)
                    .map_err(|e| e.to_string())?;
                player.attach(worker.thread().clone());
                workers.push(worker);
                Ok(Self::Player(RefCell::new(player)))
            }
            Target::MediaOutput { id, recorder } => {
                let (sink, encode) = Recorder::new(scope, id, recorder.clone(), engine_rate);
                let worker = thread::Builder::new()
                    .name("file-record".into())
                    .spawn(encode)
                    .map_err(|e| sink.error(e))?;
                workers.push(worker);
                Ok(Self::Recorder(RefCell::new(sink)))
            }
            _ => unreachable!(),
        }
    }

    pub(super) fn transport(&mut self, file: &MediaInput) {
        if let Self::Player(p) = self {
            p.get_mut().transport(file);
        }
    }

    pub(super) fn read(&self, out: &mut [f32], stride: usize, frames: usize) {
        if let Self::Player(p) = self {
            p.borrow_mut().read(out, stride, frames);
        }
    }

    pub(super) fn write(&self, samples: &[f32]) {
        if let Self::Recorder(r) = self {
            r.borrow_mut().write(samples);
        }
    }

    pub(super) fn report(&self, info: &mut StreamInfo) {
        match self {
            Self::Player(p) => p.borrow().report(info),
            Self::Recorder(r) => r.borrow().report(info),
        }
    }
}
