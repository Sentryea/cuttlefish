use super::{media_error, tool, MediaInput, Progress, BLOCK};
use crate::audio::{StreamInfo, StreamState};
use std::io::{self, Read};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError};
use std::sync::Arc;
use std::thread::{self, Thread};

// One decoder may run ahead by 16 blocks. Backpressure belongs on the decoder, not the mixer.
enum Packet {
    Samples(Vec<f32>),
    End,
    Error(String),
}
struct Control {
    looped: AtomicBool,
    stop: AtomicBool,
}

pub(in crate::audio) struct Player {
    rx: Receiver<Packet>,
    control: Arc<Control>,
    worker: Option<Thread>,
    channels: usize,
    engine_rate: u32,
    paused: bool,
    cursor: u64,
    frames: u64,
    ended: bool,
    error: Option<String>,
    current: Vec<f32>,
    offset: usize,
    peaks: Vec<f32>,
    starved: bool,
    dropouts: u64,
}

impl Player {
    pub(super) fn new(file: MediaInput, engine_rate: u32) -> (Self, impl FnOnce() + Send) {
        let (tx, rx) = sync_channel(16);
        let control = Arc::new(Control {
            looped: AtomicBool::new(file.looped),
            stop: AtomicBool::new(false),
        });
        let p = Self {
            rx,
            control: control.clone(),
            worker: None,
            channels: file.channels,
            engine_rate,
            paused: file.paused,
            cursor: file.position_ms.saturating_mul(u64::from(engine_rate)) / 1000,
            frames: 0,
            ended: false,
            error: None,
            current: Vec::new(),
            offset: 0,
            peaks: vec![0.0; file.channels],
            starved: false,
            dropouts: 0,
        };
        (p, move || {
            let mut start = file.position_ms;
            while !control.stop.load(Ordering::Acquire) {
                match decode(&file, engine_rate, start, &tx, &control.stop) {
                    Ok(0) if start == 0 => {
                        let _ = tx.send(Packet::Error("文件中没有可播放的音频帧。".into()));
                        return;
                    }
                    Ok(_) => {
                        if tx.send(Packet::End).is_err() {
                            return;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Packet::Error(e));
                        return;
                    }
                }
                start = 0;
                while !control.looped.load(Ordering::Acquire)
                    && !control.stop.load(Ordering::Acquire)
                {
                    thread::park();
                }
            }
        })
    }

    pub(super) fn attach(&mut self, worker: Thread) {
        self.worker = Some(worker);
    }

    pub(super) fn transport(&mut self, file: &MediaInput) {
        self.paused = file.paused;
        self.control.looped.store(file.looped, Ordering::Release);
        if file.looped && self.ended {
            self.ended = false;
            self.cursor = 0;
        }
        if let Some(worker) = &self.worker {
            worker.unpark();
        }
    }

    pub(super) fn read(&mut self, out: &mut [f32], stride: usize, frames: usize) {
        self.peaks.fill(0.0);
        let mut copied = 0;
        while copied < frames && !self.ended && self.error.is_none() {
            if self.offset == self.current.len() {
                match self.rx.try_recv() {
                    Ok(Packet::Samples(block)) => {
                        self.current = block;
                        self.offset = 0;
                    }
                    Ok(Packet::End) => {
                        if self.control.looped.load(Ordering::Relaxed) {
                            self.cursor = 0;
                        } else {
                            self.ended = true;
                        }
                        continue;
                    }
                    Ok(Packet::Error(e)) => {
                        self.error = Some(e);
                        break;
                    }
                    Err(TryRecvError::Empty) => {
                        if !self.paused && self.frames > 0 && !self.starved {
                            self.dropouts += 1;
                            self.starved = true;
                        }
                        break;
                    }
                    Err(TryRecvError::Disconnected) => {
                        self.error = Some("解码线程已退出。".into());
                        break;
                    }
                }
            }
            if self.paused {
                break;
            }
            let n = (frames - copied).min((self.current.len() - self.offset) / self.channels);
            for frame in
                self.current[self.offset..][..n * self.channels].chunks_exact(self.channels)
            {
                let to = &mut out[copied * stride..][..self.channels];
                for ((to, peak), &sample) in to.iter_mut().zip(&mut self.peaks).zip(frame) {
                    *to = if sample.is_finite() { sample } else { 0.0 };
                    *peak = peak.max(to.abs());
                }
                copied += 1;
            }
            self.offset += n * self.channels;
            self.frames += n as u64;
            self.cursor += n as u64;
            self.starved = false;
        }
    }

    pub(super) fn report(&self, info: &mut StreamInfo) {
        info.frames = self.frames;
        info.pending.clone_from(&self.peaks);
        info.dropouts = self.dropouts;
        info.state = if let Some(error) = &self.error {
            info.error.clone_from(error);
            StreamState::Failed
        } else if self.current.is_empty() && !self.ended {
            StreamState::Idle
        } else {
            StreamState::Running
        };
        info.media = Some(Progress {
            position_ms: self.cursor * 1000 / u64::from(self.engine_rate),
            ended: self.ended,
            recording: None,
            ..Progress::default()
        });
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.control.stop.store(true, Ordering::Release);
        if let Some(worker) = &self.worker {
            worker.unpark();
        }
        // Dropping rx also releases a decoder blocked on a full queue.
    }
}

fn decode(
    file: &MediaInput,
    engine_rate: u32,
    start: u64,
    tx: &SyncSender<Packet>,
    stop: &AtomicBool,
) -> Result<u64, String> {
    if !file.path.is_file() {
        return Err(format!("找不到音频文件：{}", file.path.display()));
    }
    let mut cmd = tool("ffmpeg");
    cmd.args([
        "-v",
        "error",
        "-nostdin",
        "-xerror",
        "-protocol_whitelist",
        "file",
        "-format_whitelist",
        "wav,flac,aiff,mp3,ogg,aac,mov",
    ]);
    if start > 0 {
        cmd.arg("-ss")
            .arg(format!("{}.{:03}", start / 1000, start % 1000));
    }
    let mut child = cmd
        .arg("-i")
        .arg(&file.path)
        .args(["-map", "0:a:0", "-vn", "-ar"])
        .arg(engine_rate.to_string())
        .arg("-ac")
        .arg(file.channels.to_string())
        .args(["-f", "f32le", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| media_error("无法启动 ffmpeg 解码", &file.path, e))?;
    let mut stdout = child.stdout.take().unwrap();
    let mut bytes = vec![0; BLOCK * file.channels * 4];
    let mut total = 0;
    let result = (|| -> io::Result<()> {
        while !stop.load(Ordering::Acquire) {
            let mut n = 0;
            while n < bytes.len() {
                match stdout.read(&mut bytes[n..]) {
                    Ok(0) => break,
                    Ok(k) => n += k,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                }
            }
            if n % (4 * file.channels) != 0 {
                return Err(io::Error::other("解码结果缺少完整音频帧"));
            }
            if n != 0 {
                let samples = bytes[..n]
                    .chunks_exact(4)
                    .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
                    .collect();
                if tx.send(Packet::Samples(samples)).is_err() {
                    break;
                }
                total += (n / (4 * file.channels)) as u64;
            }
            if n < bytes.len() {
                break;
            }
        }
        Ok(())
    })();
    drop(stdout);
    if result.is_err() || stop.load(Ordering::Acquire) {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    result.map_err(|e| media_error("解码出错", &file.path, e))?;
    if !status.success() {
        return Err(media_error("ffmpeg 解码失败", &file.path, status));
    }
    Ok(total)
}
