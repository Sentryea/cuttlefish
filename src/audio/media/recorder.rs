use super::{append::Original, filename, format, media_error, tool, MediaOutput, Progress, BLOCK};
use crate::audio::{StreamInfo, StreamState};
use serde::Serialize;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};

// At most 16 MiB of queued samples at the widest supported endpoint. If disk/codec
// cannot keep up, seal the contiguous prefix rather than silently splice out time.
const BLOCKS: usize = 128;
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Starting,
    Recording,
    Finalizing,
    Saved,
    Failed,
}

pub(super) struct Take {
    path: PathBuf,
    channels: usize,
    pub(super) engine_rate: u32,
    frames: AtomicU64,
    status: Mutex<(Phase, String)>,
    output: Mutex<(Option<PathBuf>, u64)>,
}

impl Take {
    pub(super) fn output(&self, path: &Path) { self.output.lock().unwrap().0 = Some(path.to_owned()); }
    pub(super) fn saved_file(&self) { self.output.lock().unwrap().1 += 1; }
    pub(super) fn failed(&self) -> bool { self.status.lock().unwrap().0 == Phase::Failed }
    pub(super) fn recording(&self) {
        let mut status = self.status.lock().unwrap();
        if status.0 == Phase::Starting { status.0 = Phase::Recording; }
    }
    fn phase(&self, phase: Phase) {
        let mut s = self.status.lock().unwrap();
        if s.0 != Phase::Failed {
            s.0 = phase;
        }
    }
    fn fail(&self, message: String) {
        let mut s = self.status.lock().unwrap();
        s.0 = Phase::Failed;
        if !s.1.is_empty() {
            s.1.push(' ');
        }
        s.1.push_str(&message);
    }
    fn report(&self, info: &mut StreamInfo) {
        let s = self.status.lock().unwrap();
        info.state = match s.0 {
            Phase::Recording => StreamState::Running,
            Phase::Failed => StreamState::Failed,
            _ => StreamState::Idle,
        };
        info.error.clone_from(&s.1);
        info.frames = self.frames.load(Ordering::Relaxed);
        info.channels = Some(self.channels);
        info.sample_rate = Some(self.engine_rate);
        let output = self.output.lock().unwrap();
        info.media = Some(Progress {
            position_ms: info.frames * 1000 / u64::from(self.engine_rate),
            ended: matches!(s.0, Phase::Saved | Phase::Failed),
            recording: Some(s.0),
            recording_path: output.0.clone(),
            saved_files: output.1,
        });
    }
}

// Detached finalization can finish after a node or whole profile is stopped. Keep
// its result visible to sync clients even when the profile no longer owns a mixer.
type Recent = (u64, String, Arc<Take>);
static TAKES: Mutex<VecDeque<Recent>> = Mutex::new(VecDeque::new());

pub fn last_take(scope: u64, id: &str, path: &Path) -> Option<StreamInfo> {
    let recent = TAKES.lock().unwrap();
    let (_, _, take) = recent
        .iter()
        .find(|(p, n, t)| *p == scope && n == id && t.path == path)?;
    let mut info = StreamInfo::default();
    take.report(&mut info);
    Some(info)
}

pub fn check_recording_ready(scope: u64, id: &str, path: &Path) -> Result<(), String> {
    let recent = TAKES.lock().unwrap();
    if recent.iter().any(|(p, n, t)| *p == scope && n == id && t.path == path
        && matches!(t.status.lock().unwrap().0, Phase::Starting | Phase::Recording | Phase::Finalizing)) {
        return Err("上一段录音正在停止或写入文件尾，请稍后再开始。".into());
    }
    Ok(())
}

pub(in crate::audio) struct Recorder {
    tx: Option<SyncSender<Vec<f32>>>,
    take: Arc<Take>,
}

impl Recorder {
    pub(super) fn new(
        scope: u64,
        id: &str,
        settings: MediaOutput,
        engine_rate: u32,
    ) -> (Self, impl FnOnce() + Send) {
        let (tx, rx) = sync_channel(BLOCKS);
        let take = Arc::new(Take {
            path: settings.path.clone(),
            channels: settings.channels,
            engine_rate,
            frames: AtomicU64::new(0),
            status: Mutex::new((Phase::Starting, String::new())),
            output: Mutex::new((None, 0)),
        });
        let mut recent = TAKES.lock().unwrap();
        recent.retain(|(p, n, _)| *p != scope || n != id);
        if recent.len() == 256 {
            recent.pop_front();
        }
        recent.push_back((scope, id.to_owned(), take.clone()));
        let sink = Self {
            tx: Some(tx),
            take: take.clone(),
        };
        (sink, move || {
            let Ok(first) = rx.recv() else {
                take.fail("没有收到音频帧，未创建录音文件。".into());
                return;
            };
            match super::recording_policy::record(&settings, &take, first, rx) {
                Ok(()) => take.phase(Phase::Saved),
                Err(e) => take.fail(e),
            }
        })
    }

    pub(super) fn error(&self, e: io::Error) -> String {
        let e = format!("无法启动录音工作线程：{e}");
        self.take.fail(e.clone());
        e
    }

    pub(super) fn write(&mut self, samples: &[f32]) {
        let Some(tx) = &self.tx else {
            return;
        };
        for block in samples.chunks(BLOCK * self.take.channels) {
            match tx.try_send(block.to_vec()) {
                Ok(()) => {
                    self.take
                        .frames
                        .fetch_add((block.len() / self.take.channels) as u64, Ordering::Relaxed);
                }
                Err(e) => {
                    if matches!(e, TrySendError::Full(_)) {
                        self.take.fail(
                            "录音队列已满，已停止接收新帧。连续录下的部分保存在恢复目录中。".into(),
                        );
                    }
                    self.tx.take();
                    break;
                }
            }
        }
    }
    pub(super) fn report(&self, info: &mut StreamInfo) {
        self.take.report(info);
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.take.phase(Phase::Finalizing);
    }
}

pub(super) fn stage_for(path: &Path) -> PathBuf {
    let mut name = OsString::from(".");
    name.push(path.file_name().unwrap_or_default());
    name.push(".cuttlefish-take");
    path.with_file_name(name)
}

pub(super) fn absent(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e),
    }
}

pub(super) fn destination(
    settings: &MediaOutput,
    rate: Option<u32>,
) -> Result<Option<Original>, String> {
    let path = &settings.path;
    if settings.append && !matches!(format(path)?, "wav" | "aiff") {
        return Err("只有 WAV 和 AIFF 支持追加录音。".into());
    }
    if !settings.append && !absent(path).map_err(|e| media_error("无法检查目标", path, e))? {
        return Err(format!(
            "录音目标已存在，请选用新文件名：{}",
            path.display()
        ));
    }
    let stage = stage_for(path);
    if !absent(&stage).map_err(|e| media_error("无法检查恢复目录", &stage, e))? {
        return Err(format!(
            "此目标已有录音或待恢复的文件：{}。请选用新文件名。",
            stage.display()
        ));
    }
    settings
        .append
        .then(|| Original::open(settings, rate))
        .transpose()
}

pub(super) fn encode(
    settings: &MediaOutput,
    take: &Take,
    blocks: impl Iterator<Item = io::Result<Vec<f32>>>,
    prepared_dir: Option<&Path>,
) -> Result<(), String> {
    let path = &settings.path;
    let rate = settings.output_rate(take.engine_rate)?;
    let original = if prepared_dir.is_some() {
        if settings.append || !absent(path).map_err(|e| media_error("无法检查目标", path, e))? {
            return Err(format!("录音目标已存在，请从恢复目录另存：{}", path.display()));
        }
        None
    } else {
        destination(settings, Some(rate))?
    };
    let format = format(path)?;
    let dir = stage_for(path);
    let mut create = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        create.mode(0o700);
    }
    if prepared_dir.is_none() {
        create.create(&dir).map_err(|e| media_error("无法独占录音恢复目录", &dir, e))?;
    } else if prepared_dir != Some(dir.as_path()) {
        return Err("录音恢复目录与目标不一致。".into());
    }
    take.output(path);
    let staged = dir.join(filename(path));
    let log = dir.join("ffmpeg.log");
    // No codec ever opens the user-visible destination. ffmpeg gets a new file
    // in our private, exclusively created sibling directory; never use -y.
    let run = || -> Result<(), String> {
        let stderr = File::create_new(&log).map_err(|e| e.to_string())?;
        let mut cmd = tool("ffmpeg");
        cmd.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-n",
            "-xerror",
            "-f",
            "f32le",
            "-ar",
        ])
        .arg(take.engine_rate.to_string())
        .arg("-ac")
        .arg(settings.channels.to_string())
        .args(["-i", "pipe:0", "-map", "0:a:0", "-ar"])
        .arg(rate.to_string())
        .arg("-c:a")
        .arg(match format {
            "wav" => settings.wav_encoding.codec(),
            "flac" => "flac",
            "aiff" => "pcm_s24be",
            "mp3" => "libmp3lame",
            "opus" => "libopus",
            "aac" => "aac",
            _ => unreachable!(),
        });
        match format {
            "wav" => {
                cmd.args(["-rf64", "auto"]);
            }
            "opus" if settings.channels > 2 => {
                cmd.args(["-mapping_family", "255"]);
            }
            _ => {}
        }
        let mut child = cmd
            .arg(&staged)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(stderr)
            .spawn()
            .map_err(|e| format!("无法启动 ffmpeg：{e}"))?;
        let mut stdin = child.stdin.take().unwrap();
        // Do not move a take backwards from finalizing to recording if Stop won the race.
        take.recording();
        let mut bytes = Vec::with_capacity(BLOCK * settings.channels * 4);
        let mut samples = 0u64;
        let writing = (|| -> io::Result<()> {
            for block in blocks {
                let block = block?;
                samples += block.len() as u64;
                if format == "aiff"
                    && u128::from(samples) * u128::from(rate) * 3
                        > u128::from(u32::MAX - 4096) * u128::from(take.engine_rate)
                {
                    return Err(io::Error::other(
                        "已达到 AIFF 大小上限；长录音请使用 WAV 或 FLAC",
                    ));
                }
                bytes.clear();
                for sample in block {
                    bytes.extend_from_slice(&sample.to_le_bytes());
                }
                stdin.write_all(&bytes)?;
            }
            Ok(())
        })();
        drop(stdin);
        let result = child.wait().map_err(|e| e.to_string())?;
        if !result.success() {
            let mut diagnostic = String::new();
            if let Ok(file) = File::open(&log) {
                let _ = file.take(2048).read_to_string(&mut diagnostic);
            }
            return Err(format!("ffmpeg {result}：{}", diagnostic.trim()));
        }
        writing.map_err(|e| e.to_string())?;
        if take.failed() {
            return Err("录音提前结束".into());
        }
        // Windows FlushFileBuffers requires write access even after ffmpeg closed the file.
        File::options()
            .write(true)
            .open(&staged)
            .and_then(|f| f.sync_all())
            .map_err(|e| e.to_string())?;
        if let Some(original) = original {
            original.publish(settings, rate, &staged)?;
        } else {
            fs::hard_link(&staged, path).map_err(|e| media_error("无法发布录音", path, e))?;
        }
        take.saved_file();
        Ok(())
    }();
    match run {
        Ok(()) => {
            let _ = fs::remove_file(&staged);
            let _ = fs::remove_file(log);
            let _ = fs::remove_dir(dir);
            Ok(())
        }
        Err(e) => Err(format!("{e}。录音恢复目录：{}", dir.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::media::{recording_policy, RecordingMode, RecordingPolicy, WavEncoding};
    use std::sync::mpsc::channel;

    #[test]
    fn segmented_and_recent_recordings_preserve_exact_frames_across_boundaries() {
        if !super::super::available("ffmpeg") { return; }
        let dir = std::env::temp_dir().join(format!("cuttlefish-policy-{}-{}", std::process::id(), chrono::Local::now().timestamp_nanos_opt().unwrap()));
        fs::create_dir(&dir).unwrap();
        let rate = 44_100;
        // Different, deterministic values on each channel reveal wrap/order errors.
        let input: Vec<f32> = (0..rate as usize * 5 / 2).flat_map(|i| {
            let value = (i % 2003) as f32 / 4096.; [value, -value * 0.5]
        }).collect();
        for mode in [RecordingMode::Segmented, RecordingMode::Recent] {
            let sub = dir.join(format!("{mode:?}"));
            fs::create_dir(&sub).unwrap();
            let settings = MediaOutput::new(&sub.join("session.wav"), 2, Some(WavEncoding::Float32), false, None, rate, true,
                RecordingPolicy { mode, seconds: 1 }).unwrap();
            let take = Take {
                path: settings.path.clone(), channels: 2, engine_rate: rate,
                frames: AtomicU64::new(0), status: Mutex::new((Phase::Starting, String::new())), output: Mutex::new((None, 0)),
            };
            let (tx, rx) = channel();
            let mut blocks = input.chunks(2026).map(|s| s.to_vec());
            let first = blocks.next().unwrap();
            for block in blocks { tx.send(block).unwrap(); }
            drop(tx);
            recording_policy::record(&settings, &take, first, rx).unwrap();
            let mut paths: Vec<_> = fs::read_dir(&sub).unwrap().map(|e| e.unwrap().path()).collect();
            paths.sort();
            assert_eq!(paths.len(), if mode == RecordingMode::Segmented { 3 } else { 1 });
            assert_eq!(take.output.lock().unwrap().1, paths.len() as u64);
            let mut decoded = Vec::new();
            for (index, path) in paths.iter().enumerate() {
                let out = tool("ffmpeg").args(["-v", "error", "-nostdin", "-i"]).arg(path)
                    .args(["-f", "f32le", "pipe:1"]).output().unwrap();
                assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
                let samples: Vec<f32> = out.stdout.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
                if mode == RecordingMode::Segmented { assert_eq!(samples.len(), if index == 2 { rate as usize } else { rate as usize * 2 }); }
                decoded.extend(samples);
            }
            let wanted = if mode == RecordingMode::Recent { &input[input.len() - rate as usize * 2..] } else { &input };
            assert_eq!(decoded.len(), wanted.len());
            assert!(decoded.iter().zip(wanted).all(|(a, b)| a == b), "PCM order or channel content changed for {mode:?}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
