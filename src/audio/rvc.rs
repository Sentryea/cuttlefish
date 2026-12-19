//! Isolated sidecar bridge for real-time RVC voice conversion.
//!
//! The realtime mixer thread never waits on IPC, Python, or GPU inference.
//! `RvcProcessor::process` pushes interleaved audio into a bounded input queue
//! and pulls returned audio from a bounded output queue. A dedicated background
//! worker owns the TCP connection (and optional managed child process), frames
//! audio into `block_ms` chunks, exchanges framed binary messages with the
//! sidecar, and publishes status/latency/errors atomically.

use crate::profile::VoiceChangerConfig;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MSG_HELLO: u8 = 0;
const MSG_CONFIG: u8 = 1;
const MSG_AUDIO_IN: u8 = 2;
const MSG_AUDIO_OUT: u8 = 3;
const MSG_STATUS: u8 = 4;
const MSG_SHUTDOWN: u8 = 5;

const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(12);
const EXTERNAL_CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
const READ_POLL: Duration = Duration::from_millis(25);
const RECONNECT_DELAY: Duration = Duration::from_millis(800);

static TOKEN_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SidecarStatus {
    pub state: String,
    #[serde(default)]
    pub backend: String,
    #[serde(default)]
    pub latency_frames: Option<u64>,
    #[serde(default)]
    pub infer_ms: Option<f32>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Serialize)]
struct ConfigPayload<'a> {
    sample_rate: u32,
    channels: usize,
    model_path: &'a str,
    index_path: &'a str,
    device: &'a str,
    f0_method: &'a str,
    pitch_semitones: f32,
    formant_shift: f32,
    index_rate: f32,
    rms_mix_rate: f32,
    protect: f32,
    block_ms: u32,
    crossfade_ms: u32,
    extra_context_ms: u32,
    vad_threshold_db: f32,
    mix: f32,
}

#[derive(Deserialize)]
struct HelloPayload {
    token: String,
    #[serde(default)]
    protocol: u32,
}

struct SharedState {
    in_queue: Mutex<VecDeque<f32>>,
    in_notify: Condvar,
    out_queue: Mutex<VecDeque<f32>>,
    config_update: Mutex<Option<VoiceChangerConfig>>,
    status: Mutex<SidecarStatus>,
    latency_frames: AtomicU64,
    ready: AtomicBool,
    stop: AtomicBool,
}

impl SharedState {
    fn new(initial_latency_frames: u64) -> Self {
        Self {
            in_queue: Mutex::new(VecDeque::new()),
            in_notify: Condvar::new(),
            out_queue: Mutex::new(VecDeque::new()),
            config_update: Mutex::new(None),
            status: Mutex::new(SidecarStatus {
                state: "starting".into(),
                ..Default::default()
            }),
            latency_frames: AtomicU64::new(initial_latency_frames),
            ready: AtomicBool::new(false),
            stop: AtomicBool::new(false),
        }
    }

    fn set_status(&self, status: SidecarStatus) {
        if let Some(frames) = status.latency_frames {
            self.latency_frames.store(frames, Ordering::Relaxed);
        }
        let is_ready = matches!(status.state.as_str(), "ready" | "running");
        self.ready.store(is_ready, Ordering::Relaxed);
        if let Ok(mut guard) = self.status.lock() {
            *guard = status;
        }
    }

    fn set_error(&self, message: String) {
        self.ready.store(false, Ordering::Relaxed);
        if let Ok(mut guard) = self.status.lock() {
            guard.state = "error".into();
            guard.error = Some(message);
        }
    }
}

pub struct RvcProcessor {
    channels: usize,
    rate: u32,
    config: VoiceChangerConfig,
    shared: Arc<SharedState>,
    worker: Option<JoinHandle<()>>,
    /// Smoothly blends between dry passthrough (0.0) and sidecar wet output (1.0)
    /// during startup, reconnect, or underruns so clicks never enter the bus.
    wet_blend: f32,
    primed: bool,
    dry_copy: Vec<f32>,
}

impl RvcProcessor {
    pub fn open(config: &VoiceChangerConfig, channels: usize, rate: u32) -> Result<Self, String> {
        if !config.valid() || channels == 0 || channels > 2 || rate == 0 {
            return Err("RVC 变声配置或通道数无效。".into());
        }
        let initial_latency = frames_for_ms(rate, config.block_ms);
        let shared = Arc::new(SharedState::new(initial_latency));
        let worker_shared = Arc::clone(&shared);
        let worker_config = config.clone();
        let worker = thread::Builder::new()
            .name("rvc-sidecar-bridge".into())
            .spawn(move || worker_loop(worker_shared, worker_config, channels, rate))
            .map_err(|e| format!("无法启动 RVC Sidecar 桥接线程：{e}"))?;
        Ok(Self {
            channels,
            rate,
            config: config.clone(),
            shared,
            worker: Some(worker),
            wet_blend: 0.0,
            primed: false,
            dry_copy: Vec::new(),
        })
    }

    /// Hot-updates real-time conversion parameters without restarting the sidecar.
    /// Returns `false` if process launch, model, index, device, or endpoint changed.
    pub fn update(&mut self, old: &VoiceChangerConfig, new: &VoiceChangerConfig) -> bool {
        if !old.same_process_target(new) || !new.valid() {
            return false;
        }
        self.config = new.clone();
        if let Ok(mut slot) = self.shared.config_update.lock() {
            *slot = Some(new.clone());
        }
        self.shared.in_notify.notify_one();
        true
    }

    pub fn process(&mut self, samples: &mut [f32], width: usize) {
        if samples.is_empty() || width != self.channels {
            return;
        }
        let max_in = max_queue_samples(self.rate, self.channels, self.config.block_ms);
        if let Ok(mut queue) = self.shared.in_queue.try_lock() {
            if queue.len() + samples.len() > max_in {
                let drop_samples = ((queue.len() + samples.len() - max_in) / width * width).min(queue.len());
                queue.drain(..drop_samples);
            }
            queue.extend(samples.iter().copied());
            self.shared.in_notify.notify_one();
        }

        let target_mix = self.config.mix.clamp(0.0, 1.0);
        let prefill_samples = frames_for_ms(self.rate, self.config.block_ms.min(60)) as usize * width;
        let ramp_step = 1.0 / (self.rate as f32 * 0.012).max(1.0);
        self.dry_copy.clear();
        self.dry_copy.extend_from_slice(samples);

        let pulled = if let Ok(mut queue) = self.shared.out_queue.try_lock() {
            if !self.primed && queue.len() >= prefill_samples.max(samples.len()) {
                self.primed = true;
            }
            if self.primed && queue.len() >= samples.len() {
                let max_out = max_queue_samples(self.rate, self.channels, self.config.block_ms);
                if queue.len() > max_out {
                    let excess = ((queue.len() - max_out) / width * width).min(queue.len());
                    queue.drain(..excess);
                }
                for out in samples.iter_mut() {
                    *out = queue.pop_front().unwrap_or(0.0);
                }
                true
            } else {
                if queue.is_empty() {
                    self.primed = false;
                }
                false
            }
        } else {
            false
        };

        if pulled {
            for (frame_idx, (out_frame, dry_frame)) in samples
                .chunks_exact_mut(width)
                .zip(self.dry_copy.chunks_exact(width))
                .enumerate()
            {
                let _ = frame_idx;
                self.wet_blend = (self.wet_blend + ramp_step).min(1.0);
                let wet = target_mix * self.wet_blend;
                let dry = 1.0 - wet;
                for (o, &d) in out_frame.iter_mut().zip(dry_frame) {
                    let s = if o.is_finite() { o.clamp(-4.0, 4.0) } else { 0.0 };
                    *o = d * dry + s * wet;
                }
            }
        } else {
            // Sidecar warming up or underran: smoothly fade back to dry audio without clicks.
            for (out_frame, dry_frame) in samples
                .chunks_exact_mut(width)
                .zip(self.dry_copy.chunks_exact(width))
            {
                self.wet_blend = (self.wet_blend - ramp_step).max(0.0);
                for (o, &d) in out_frame.iter_mut().zip(dry_frame) {
                    *o = d;
                }
            }
        }
    }

    pub fn latency_frames(&self) -> (Option<u64>, Option<&'static str>) {
        if self.shared.ready.load(Ordering::Relaxed) {
            (Some(self.shared.latency_frames.load(Ordering::Relaxed)), None)
        } else {
            let failed = self
                .shared
                .status
                .lock()
                .ok()
                .is_some_and(|s| s.state == "error");
            if failed {
                (None, Some("processor-failed"))
            } else {
                (None, Some("processor-not-ready"))
            }
        }
    }

    pub fn error(&self) -> Option<String> {
        self.shared
            .status
            .lock()
            .ok()
            .and_then(|s| s.error.clone())
    }
}

impl Drop for RvcProcessor {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.in_notify.notify_all();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn frames_for_ms(rate: u32, ms: u32) -> u64 {
    ((u64::from(rate) * u64::from(ms)) / 1000).max(1)
}

fn max_queue_samples(rate: u32, channels: usize, block_ms: u32) -> usize {
    let frames = frames_for_ms(rate, (block_ms * 4).max(400)) as usize;
    frames * channels
}

fn generate_token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = TOKEN_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    format!("{pid:08x}{seq:08x}{:016x}", nanos as u64)
}

fn worker_loop(shared: Arc<SharedState>, mut config: VoiceChangerConfig, channels: usize, rate: u32) {
    while !shared.stop.load(Ordering::Relaxed) {
        let session = if config.sidecar_mode == "external" {
            connect_external(&shared, &config)
        } else {
            spawn_managed(&shared, &config)
        };
        let (mut stream, mut child, stderr_tail) = match session {
            Ok(session) => session,
            Err(error) => {
                shared.set_error(error);
                sleep_or_stop(&shared, RECONNECT_DELAY);
                continue;
            }
        };

        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(READ_POLL));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

        if let Err(error) = send_config(&mut stream, &config, channels, rate) {
            let extra = read_stderr(&stderr_tail);
            shared.set_error(format!("无法向 RVC Sidecar 发送配置：{error}{extra}"));
            teardown(Some(stream), child.take());
            sleep_or_stop(&shared, RECONNECT_DELAY);
            continue;
        }

        let run_result = run_session(&shared, &mut stream, &mut config, channels, rate);
        let _ = write_frame(&mut stream, MSG_SHUTDOWN, &[]);
        teardown(Some(stream), child.take());

        if shared.stop.load(Ordering::Relaxed) {
            break;
        }
        if let Err(error) = run_result {
            let extra = read_stderr(&stderr_tail);
            shared.set_error(format!("{error}{extra}"));
        }
        sleep_or_stop(&shared, RECONNECT_DELAY);
    }
}

fn run_session(
    shared: &Arc<SharedState>,
    stream: &mut TcpStream,
    config: &mut VoiceChangerConfig,
    channels: usize,
    rate: u32,
) -> Result<(), String> {
    let mut reader = stream
        .try_clone()
        .map_err(|e| format!("无法复制 RVC 连接句柄：{e}"))?;
    let _ = reader.set_read_timeout(Some(READ_POLL));
    let reader_shared = Arc::clone(shared);
    let session_alive = Arc::new(AtomicBool::new(true));
    let reader_alive = Arc::clone(&session_alive);
    let reader_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let reader_error_slot = Arc::clone(&reader_error);

    let reader_thread = thread::Builder::new()
        .name("rvc-sidecar-read".into())
        .spawn(move || {
            let mut decoder = FrameDecoder::new();
            let mut scratch = [0u8; 16 * 1024];
            while !reader_shared.stop.load(Ordering::Relaxed)
                && reader_alive.load(Ordering::Relaxed)
            {
                let (msg_type, payload) = match read_next_frame(&mut reader, &mut decoder, &mut scratch) {
                    Ok(Some(frame)) => frame,
                    Ok(None) => continue,
                    Err(err) => {
                        if !reader_shared.stop.load(Ordering::Relaxed) {
                            if let Ok(mut slot) = reader_error_slot.lock() {
                                *slot = Some(format!("RVC Sidecar 连接中断：{err}"));
                            }
                        }
                        reader_alive.store(false, Ordering::Relaxed);
                        break;
                    }
                };
                match (msg_type, payload) {
                    (MSG_AUDIO_OUT, payload) => {
                        if payload.len() < 12 {
                            continue;
                        }
                        let frames = u32::from_le_bytes(payload[8..12].try_into().unwrap()) as usize;
                        let sample_bytes = &payload[12..];
                        let expected_bytes = frames.saturating_mul(channels).saturating_mul(4);
                        if sample_bytes.len() < expected_bytes {
                            continue;
                        }
                        if let Ok(mut out) = reader_shared.out_queue.lock() {
                            let max_out = max_queue_samples(rate, channels, 250);
                            for chunk in sample_bytes[..expected_bytes].chunks_exact(4) {
                                out.push_back(f32::from_le_bytes(chunk.try_into().unwrap()));
                            }
                            if out.len() > max_out {
                                let excess = ((out.len() - max_out) / channels * channels).min(out.len());
                                out.drain(..excess);
                            }
                        }
                    }
                    (MSG_STATUS, payload) => {
                        if let Ok(status) = serde_json::from_slice::<SidecarStatus>(&payload) {
                            reader_shared.set_status(status);
                        }
                    }
                    (MSG_SHUTDOWN, _) => {
                        reader_alive.store(false, Ordering::Relaxed);
                        break;
                    }
                    _ => {}
                }
            }
        })
        .map_err(|e| format!("无法启动 RVC 接收线程：{e}"))?;

    let mut seq: u64 = 0;
    let mut payload = Vec::new();
    let mut write_error: Option<String> = None;

    while !shared.stop.load(Ordering::Relaxed) && session_alive.load(Ordering::Relaxed) {
        if let Some(updated) = shared.config_update.lock().ok().and_then(|mut g| g.take()) {
            *config = updated;
            if let Err(err) = send_config(stream, config, channels, rate) {
                write_error = Some(format!("更新 RVC 参数失败：{err}"));
                break;
            }
        }

        let block_frames = frames_for_ms(rate, config.block_ms) as usize;
        let block_samples = block_frames * channels;
        let samples = {
            let mut guard = shared.in_queue.lock().unwrap();
            if guard.len() < block_samples {
                let (next_guard, _) = shared
                    .in_notify
                    .wait_timeout(guard, READ_POLL)
                    .unwrap();
                guard = next_guard;
            }
            if guard.len() >= block_samples {
                Some(guard.drain(..block_samples).collect::<Vec<f32>>())
            } else {
                None
            }
        };

        if let Some(samples) = samples {
            seq = seq.wrapping_add(1);
            payload.clear();
            payload.reserve(12 + samples.len() * 4);
            payload.extend_from_slice(&seq.to_le_bytes());
            payload.extend_from_slice(&(block_frames as u32).to_le_bytes());
            for sample in samples {
                payload.extend_from_slice(&sample.to_le_bytes());
            }
            if let Err(err) = write_frame(stream, MSG_AUDIO_IN, &payload) {
                write_error = Some(format!("向 RVC Sidecar 发送音频失败：{err}"));
                break;
            }
        }
    }

    session_alive.store(false, Ordering::Relaxed);
    let _ = stream.shutdown(Shutdown::Both);
    let _ = reader_thread.join();

    if let Some(err) = write_error {
        return Err(err);
    }
    if let Some(err) = reader_error.lock().ok().and_then(|mut g| g.take()) {
        return Err(err);
    }
    Ok(())
}

type SessionStart = (TcpStream, Option<Child>, Arc<Mutex<String>>);

fn connect_external(
    shared: &Arc<SharedState>,
    config: &VoiceChangerConfig,
) -> Result<SessionStart, String> {
    let address = config.external_address.trim();
    let addrs: Vec<_> = std::net::ToSocketAddrs::to_socket_addrs(address)
        .map_err(|e| format!("无法解析外部 RVC Sidecar 地址 {address}：{e}"))?
        .collect();
    let addr = addrs
        .into_iter()
        .next()
        .ok_or_else(|| format!("外部 RVC Sidecar 地址无效：{address}"))?;
    let stream = TcpStream::connect_timeout(&addr, EXTERNAL_CONNECT_TIMEOUT)
        .map_err(|e| format!("无法连接外部 RVC Sidecar ({address})：{e}"))?;
    shared.set_status(SidecarStatus {
        state: "connecting".into(),
        ..Default::default()
    });
    Ok((stream, None, Arc::new(Mutex::new(String::new()))))
}

fn spawn_managed(
    shared: &Arc<SharedState>,
    config: &VoiceChangerConfig,
) -> Result<SessionStart, String> {
    let script = resolve_sidecar_script(&config.sidecar_script)?;
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("无法绑定本机 RVC Sidecar 端口：{e}"))?;
    let addr = listener
        .local_addr()
        .map_err(|e| format!("无法读取 RVC 监听地址：{e}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("无法设置非阻塞监听：{e}"))?;
    let token = generate_token();

    let mut child = spawn_python(&config.python_path, &script, &addr.to_string(), &token)?;
    let stderr_tail = Arc::new(Mutex::new(String::new()));
    if let Some(stderr) = child.stderr.take() {
        let tail = Arc::clone(&stderr_tail);
        let _ = thread::Builder::new()
            .name("rvc-sidecar-stderr".into())
            .spawn(move || capture_stderr(stderr, tail));
    }

    let deadline = Instant::now() + CONNECT_TIMEOUT;
    let mut stream = loop {
        if shared.stop.load(Ordering::Relaxed) {
            teardown(None, Some(child));
            return Err("RVC Sidecar 启动已取消。".into());
        }
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                if let Ok(Some(status)) = child.try_wait() {
                    let extra = read_stderr(&stderr_tail);
                    return Err(format!("RVC Sidecar 启动后提前退出（{status}）{extra}"));
                }
                if Instant::now() >= deadline {
                    teardown(None, Some(child));
                    let extra = read_stderr(&stderr_tail);
                    return Err(format!("等待 RVC Sidecar 连接超时{extra}"));
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(err) => {
                teardown(None, Some(child));
                return Err(format!("等待 RVC Sidecar 连接失败：{err}"));
            }
        }
    };

    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let (msg_type, payload) = read_frame(&mut stream).map_err(|e| {
        let extra = read_stderr(&stderr_tail);
        format!("RVC Sidecar 握手失败：{e}{extra}")
    })?;
    if msg_type != MSG_HELLO {
        teardown(Some(stream), Some(child));
        return Err("RVC Sidecar 握手协议不匹配。".into());
    }
    let hello: HelloPayload = serde_json::from_slice(&payload)
        .map_err(|e| format!("RVC Sidecar 握手载荷无效：{e}"))?;
    if hello.token != token || (hello.protocol != 0 && hello.protocol != 1) {
        teardown(Some(stream), Some(child));
        return Err("RVC Sidecar 令牌校验失败。".into());
    }
    Ok((stream, Some(child), stderr_tail))
}

fn spawn_python(
    configured_python: &str,
    script: &Path,
    connect_addr: &str,
    token: &str,
) -> Result<Child, String> {
    let candidates: Vec<PathBuf> = if !configured_python.trim().is_empty() {
        vec![PathBuf::from(configured_python.trim())]
    } else if cfg!(windows) {
        resolve_windows_python_candidates()
    } else {
        vec![PathBuf::from("python3"), PathBuf::from("python")]
    };

    let mut last_error = String::new();
    for executable in candidates {
        let mut command = Command::new(&executable);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use windows::Win32::System::Threading::CREATE_NO_WINDOW;
            command.creation_flags(CREATE_NO_WINDOW.0);
        }
        command
            .arg("-u")
            .arg(script)
            .arg("--connect")
            .arg(connect_addr)
            .arg("--token")
            .arg(token)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        match command.spawn() {
            Ok(child) => return Ok(child),
            Err(err) => {
                last_error = format!("{}: {err}", executable.display());
            }
        }
    }
    Err(format!(
        "无法启动 Python RVC Sidecar（{last_error}）。请在节点参数中指定 Python 路径或切换到外部 Sidecar 模式。"
    ))
}

#[cfg(windows)]
fn resolve_windows_python_candidates() -> Vec<PathBuf> {
    let names = ["python.exe", "python3.exe", "py.exe"];
    let mut preferred = Vec::new();
    let mut app_aliases = Vec::new();
    if let Some(path_var) = std::env::var_os("PATH") {
        let raw = path_var.to_string_lossy();
        for entry in raw.split(';') {
            let trimmed = entry.trim().trim_matches('"');
            if trimmed.is_empty() {
                continue;
            }
            let dir = Path::new(trimmed);
            let is_windows_apps = trimmed
                .to_ascii_lowercase()
                .ends_with("\\microsoft\\windowsapps");
            for name in names {
                let candidate = dir.join(name);
                if !candidate.is_file() {
                    continue;
                }
                let target = if is_windows_apps { &mut app_aliases } else { &mut preferred };
                if !target.contains(&candidate) {
                    target.push(candidate);
                }
            }
        }
    }
    let mut found = preferred;
    for candidate in app_aliases {
        if !found.contains(&candidate) {
            found.push(candidate);
        }
    }
    for fallback in ["python", "python3", "py"] {
        let candidate = PathBuf::from(fallback);
        if !found.contains(&candidate) {
            found.push(candidate);
        }
    }
    found
}

#[cfg(not(windows))]
fn resolve_windows_python_candidates() -> Vec<PathBuf> {
    Vec::new()
}

pub fn resolve_sidecar_script(configured: &str) -> Result<PathBuf, String> {
    let trimmed = configured.trim();
    if !trimmed.is_empty() {
        let path = PathBuf::from(trimmed);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!("找不到指定的 RVC Sidecar 脚本：{}", path.display()));
    }
    let mut search = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().take(5) {
            search.push(ancestor.join("sidecar").join("rvc").join("rvc_sidecar.py"));
            search.push(ancestor.join("resources").join("sidecar").join("rvc").join("rvc_sidecar.py"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        search.push(cwd.join("sidecar").join("rvc").join("rvc_sidecar.py"));
    }
    search.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("sidecar/rvc/rvc_sidecar.py"));
    if let Some(found) = search.into_iter().find(|path| path.is_file()) {
        return Ok(found);
    }
    Err("找不到内置的 sidecar/rvc/rvc_sidecar.py，请在节点参数中指定脚本路径。".into())
}

fn capture_stderr(mut stderr: impl Read, tail: Arc<Mutex<String>>) {
    let mut buf = [0u8; 1024];
    loop {
        match stderr.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let text = String::from_utf8_lossy(&buf[..n]);
                if let Ok(mut guard) = tail.lock() {
                    guard.push_str(&text);
                    if guard.len() > 2048 {
                        let start = guard.len() - 2048;
                        let safe = guard.ceil_char_boundary(start);
                        guard.drain(..safe);
                    }
                }
            }
        }
    }
}

fn read_stderr(tail: &Arc<Mutex<String>>) -> String {
    let text = tail.lock().ok().map(|g| g.trim().to_owned()).unwrap_or_default();
    if text.is_empty() {
        String::new()
    } else {
        let last = text.lines().rev().take(3).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | ");
        format!("：{last}")
    }
}

fn teardown(stream: Option<TcpStream>, child: Option<Child>) {
    if let Some(stream) = stream {
        let _ = stream.shutdown(Shutdown::Both);
    }
    if let Some(mut child) = child {
        let deadline = Instant::now() + Duration::from_millis(400);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
            }
        }
    }
}

fn sleep_or_stop(shared: &Arc<SharedState>, duration: Duration) {
    let start = Instant::now();
    while start.elapsed() < duration && !shared.stop.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(25));
    }
}

fn send_config(
    stream: &mut TcpStream,
    config: &VoiceChangerConfig,
    channels: usize,
    rate: u32,
) -> io::Result<()> {
    let payload = serde_json::to_vec(&ConfigPayload {
        sample_rate: rate,
        channels,
        model_path: &config.model_path,
        index_path: &config.index_path,
        device: &config.device,
        f0_method: &config.f0_method,
        pitch_semitones: config.pitch_semitones,
        formant_shift: config.formant_shift,
        index_rate: config.index_rate,
        rms_mix_rate: config.rms_mix_rate,
        protect: config.protect,
        block_ms: config.block_ms,
        crossfade_ms: config.crossfade_ms,
        extra_context_ms: config.extra_context_ms,
        vad_threshold_db: config.vad_threshold_db,
        mix: config.mix,
    })
    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_frame(stream, MSG_CONFIG, &payload)
}

pub(crate) fn write_frame(stream: &mut impl Write, msg_type: u8, payload: &[u8]) -> io::Result<()> {
    let mut frame = Vec::with_capacity(5 + payload.len());
    frame.push(msg_type);
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(payload);
    stream.write_all(&frame)?;
    stream.flush()
}

struct FrameDecoder {
    pending: Vec<u8>,
}

impl FrameDecoder {
    fn new() -> Self {
        Self { pending: Vec::new() }
    }

    fn push(&mut self, bytes: &[u8]) {
        self.pending.extend_from_slice(bytes);
    }

    fn next(&mut self) -> io::Result<Option<(u8, Vec<u8>)>> {
        if self.pending.len() < 5 {
            return Ok(None);
        }
        let msg_type = self.pending[0];
        let len = u32::from_le_bytes(self.pending[1..5].try_into().unwrap()) as usize;
        if len > MAX_FRAME_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "RVC Sidecar 帧长度超出限制。",
            ));
        }
        let total = 5 + len;
        if self.pending.len() < total {
            return Ok(None);
        }
        let payload = self.pending[5..total].to_vec();
        self.pending.drain(..total);
        Ok(Some((msg_type, payload)))
    }
}

fn read_next_frame(
    reader: &mut impl Read,
    decoder: &mut FrameDecoder,
    scratch: &mut [u8],
) -> io::Result<Option<(u8, Vec<u8>)>> {
    loop {
        if let Some(frame) = decoder.next()? {
            return Ok(Some(frame));
        }
        match reader.read(scratch) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "RVC Sidecar 连接已关闭",
                ));
            }
            Ok(n) => decoder.push(&scratch[..n]),
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
                ) =>
            {
                return Ok(None);
            }
            Err(err) => return Err(err),
        }
    }
}

pub(crate) fn read_frame(stream: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut header = [0u8; 5];
    stream.read_exact(&mut header)?;
    let msg_type = header[0];
    let len = u32::from_le_bytes(header[1..5].try_into().unwrap()) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "RVC Sidecar 帧长度超出限制。",
        ));
    }
    let mut payload = vec![0u8; len];
    if len > 0 {
        stream.read_exact(&mut payload)?;
    }
    Ok((msg_type, payload))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn fragmented_frames_survive_read_timeouts() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let payload = b"status-after-delay";
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.write_all(&[MSG_STATUS]).unwrap();
            stream.write_all(&(payload.len() as u32).to_le_bytes()).unwrap();
            stream.flush().unwrap();
            thread::sleep(READ_POLL * 3);
            stream.write_all(payload).unwrap();
        });
        let mut stream = TcpStream::connect(addr).unwrap();
        stream.set_read_timeout(Some(READ_POLL)).unwrap();
        let mut decoder = FrameDecoder::new();
        let mut scratch = [0u8; 16];
        let deadline = Instant::now() + Duration::from_secs(3);
        let frame = loop {
            match read_next_frame(&mut stream, &mut decoder, &mut scratch) {
                Ok(Some(frame)) => break frame,
                Ok(None) if Instant::now() < deadline => {}
                other => panic!("expected a complete frame, got {other:?}"),
            }
        };
        assert_eq!(frame.0, MSG_STATUS);
        assert_eq!(frame.1, payload);
        server.join().unwrap();
    }

    #[test]
    fn external_sidecar_roundtrips_audio_updates_config_live_and_reports_latency() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let config_updates = Arc::new(AtomicUsize::new(0));
        let server_updates = Arc::clone(&config_updates);

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
            let mut gain = 0.5_f32;
            loop {
                match read_frame(&mut stream) {
                    Ok((MSG_CONFIG, payload)) => {
                        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
                        let count = server_updates.fetch_add(1, Ordering::Relaxed) + 1;
                        if parsed["pitch_semitones"].as_f64().unwrap_or(0.0) > 1.0 {
                            gain = 0.25;
                        }
                        let status = serde_json::to_vec(&SidecarStatus {
                            state: "ready".into(),
                            backend: format!("mock-{count}"),
                            latency_frames: Some(2400),
                            infer_ms: Some(4.2),
                            error: None,
                        })
                        .unwrap();
                        write_frame(&mut stream, MSG_STATUS, &status).unwrap();
                    }
                    Ok((MSG_AUDIO_IN, payload)) => {
                        let seq = &payload[0..8];
                        let frames = u32::from_le_bytes(payload[8..12].try_into().unwrap()) as usize;
                        let mut out = Vec::with_capacity(payload.len());
                        out.extend_from_slice(seq);
                        out.extend_from_slice(&(frames as u32).to_le_bytes());
                        for chunk in payload[12..].chunks_exact(4) {
                            let sample = f32::from_le_bytes(chunk.try_into().unwrap()) * gain;
                            out.extend_from_slice(&sample.to_le_bytes());
                        }
                        write_frame(&mut stream, MSG_AUDIO_OUT, &out).unwrap();
                    }
                    Ok((MSG_SHUTDOWN, _)) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        });

        let mut cfg = VoiceChangerConfig::default();
        cfg.sidecar_mode = "external".into();
        cfg.external_address = addr.to_string();
        cfg.block_ms = 40;
        cfg.crossfade_ms = 10;
        cfg.mix = 1.0;

        let mut proc = RvcProcessor::open(&cfg, 2, 48_000).unwrap();

        // Wait until status is received.
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            if proc.latency_frames() == (Some(2400), None) {
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(proc.latency_frames(), (Some(2400), None));
        assert!(proc.error().is_none());

        // Stream audio blocks until sidecar-processed samples (0.5x amplitude) arrive.
        let mut got_scaled = false;
        for _ in 0..40 {
            let mut block = vec![0.8_f32; 256 * 2];
            proc.process(&mut block, 2);
            if block.iter().all(|&s| (s - 0.4).abs() < 0.05) {
                got_scaled = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(got_scaled, "expected scaled wet audio from sidecar");

        // Live parameter update must not require restarting the processor.
        let mut updated = cfg.clone();
        updated.pitch_semitones = 5.0;
        assert!(proc.update(&cfg, &updated));

        let mut got_updated_gain = false;
        for _ in 0..50 {
            let mut block = vec![0.8_f32; 256 * 2];
            proc.process(&mut block, 2);
            if block.iter().all(|&s| (s - 0.2).abs() < 0.05) {
                got_updated_gain = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(got_updated_gain, "expected live config update to affect returned audio");
        assert!(config_updates.load(Ordering::Relaxed) >= 2);

        // Changing model_path must report restart required (false).
        let mut model_changed = updated.clone();
        model_changed.model_path = "C:/models/other.pth".into();
        assert!(!proc.update(&updated, &model_changed));

        drop(proc);
        server.join().unwrap();
    }

    #[test]
    fn managed_python_sidecar_streams_audio_end_to_end_when_python_is_available() {
        let python_bin = if cfg!(windows) {
            resolve_windows_python_candidates()
                .into_iter()
                .find(|candidate| {
                    Command::new(candidate)
                        .arg("--version")
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status()
                        .is_ok_and(|s| s.success())
                })
        } else {
            Command::new("python")
                .arg("--version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
                .then(|| PathBuf::from("python"))
        };
        let Some(_) = python_bin else {
            return;
        };
        let mut cfg = VoiceChangerConfig::default();
        cfg.sidecar_mode = "managed".into();
        cfg.pitch_semitones = 4.0;
        cfg.block_ms = 60;
        cfg.crossfade_ms = 15;
        cfg.vad_threshold_db = -80.0;
        cfg.mix = 1.0;

        let mut proc = RvcProcessor::open(&cfg, 2, 48_000).unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            if let (Some(frames), None) = proc.latency_frames() {
                assert!(frames > 0);
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        assert!(
            proc.error().is_none(),
            "unexpected sidecar error: {:?}",
            proc.error()
        );
        assert!(
            matches!(proc.latency_frames(), (Some(_), None)),
            "managed python sidecar did not report ready"
        );

        let mut phase = 0.0_f32;
        let step = std::f32::consts::TAU * 220.0 / 48_000.0;
        let mut received_transformed = false;
        for _ in 0..80 {
            let mut dry = vec![0.0_f32; 256 * 2];
            for frame in dry.chunks_exact_mut(2) {
                let s = phase.sin() * 0.4;
                frame[0] = s;
                frame[1] = s;
                phase += step;
            }
            let mut wet = dry.clone();
            proc.process(&mut wet, 2);
            let diff: f32 = wet
                .iter()
                .zip(&dry)
                .map(|(a, b)| (a - b).abs())
                .sum::<f32>()
                / dry.len() as f32;
            let energy: f32 = wet.iter().map(|s| s * s).sum::<f32>() / wet.len() as f32;
            if diff > 0.05 && energy > 0.005 {
                received_transformed = true;
                break;
            }
            thread::sleep(Duration::from_millis(12));
        }
        assert!(
            received_transformed,
            "expected transformed audio from managed Python sidecar"
        );
        drop(proc);
    }
}
