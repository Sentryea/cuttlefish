//! Direct-IP PCM and Opus endpoints. The worker clocks interleaved callbacks like an I/O
//! device; neither the mixer nor the callback performs socket I/O.
use serde::{Deserialize, Serialize};
use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

mod opus;
mod packet;
mod playout;
use packet::{decode, Encoder};
use playout::Playout;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Receive,
    Send,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Codec {
    PcmF32,
    PcmI16,
    Opus,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OpusApplication {
    Voip,
    #[default]
    Audio,
    LowDelay,
}

fn default_opus_bitrate() -> u16 {
    96
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// Local bind IP (receive), or remote destination IP (send). No DNS on the audio thread.
    pub address: String,
    pub port: u16,
    pub channels: usize,
    pub sample_rate: u32,
    /// Send format. Receivers read each packet's format from its header.
    pub codec: Codec,
    /// Target bitrate of each independent mono encoder, in kbit/s.
    #[serde(default = "default_opus_bitrate")]
    pub opus_bitrate_kbps: u16,
    #[serde(default)]
    pub opus_application: OpusApplication,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            address: "127.0.0.1".into(),
            port: 5004,
            channels: 2,
            sample_rate: 48_000,
            codec: Codec::PcmF32,
            opus_bitrate_kbps: default_opus_bitrate(),
            opus_application: OpusApplication::Audio,
        }
    }
}
impl Settings {
    fn endpoint(&self, direction: Direction) -> Result<SocketAddr, String> {
        let ip: IpAddr = self
            .address
            .parse()
            .map_err(|_| "请输入 IPv4 或 IPv6 地址。")?;
        if self.port == 0 {
            return Err("UDP 端口范围为 1–65535。".into());
        }
        if !(1..=crate::model::MAX_CHANNELS).contains(&self.channels) {
            return Err("网络声道数范围为 1–32。".into());
        }
        if !(8000..=192000).contains(&self.sample_rate) {
            return Err("网络采样率范围为 8000–192000 Hz。".into());
        }
        if direction == Direction::Send && self.codec == Codec::Opus {
            if self.sample_rate != opus::RATE {
                return Err("Opus 发送采样率须为 48000 Hz。".into());
            }
            if !(6..=510).contains(&self.opus_bitrate_kbps) {
                return Err("Opus 每声道码率范围为 6–510 kbit/s。".into());
            }
        }
        if ip.is_multicast()
            || ip == Ipv4Addr::BROADCAST
            || direction == Direction::Send && ip.is_unspecified()
        {
            return Err("请选择单播目标 IP；接收可用本机地址或通配地址。".into());
        }
        Ok(SocketAddr::new(ip, self.port))
    }
    pub fn validate(&self, direction: Direction) -> Result<(), String> {
        self.endpoint(direction).map(|_| ())
    }
}

pub struct Stream {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    error: Arc<Mutex<Option<String>>>,
    buffering: BufferObserver,
}

#[derive(Default)]
pub(super) struct Buffering {
    pub known_ms: f64,
    pub unknowns: Vec<&'static str>,
}
pub(super) type BufferObserver = Arc<Mutex<Buffering>>;
impl Stream {
    pub(super) fn buffer_observer(&self) -> BufferObserver { Arc::clone(&self.buffering) }
    /// Runtime socket errors persist for the owner to surface as a failed stream.
    pub fn error(&self) -> Option<String> {
        self.error.lock().unwrap().clone()
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

pub fn try_open(
    settings: &Settings,
    direction: Direction,
    callback: impl FnMut(Option<&[f32]>, Option<&mut [f32]>) + Send + 'static,
) -> Result<(Stream, usize, u32), String> {
    let endpoint = settings.endpoint(direction)?;
    let bind = match direction {
        Direction::Receive => endpoint,
        Direction::Send => SocketAddr::new(
            if endpoint.is_ipv4() {
                Ipv4Addr::UNSPECIFIED.into()
            } else {
                Ipv6Addr::UNSPECIFIED.into()
            },
            0,
        ),
    };
    let socket = UdpSocket::bind(bind).map_err(|e| format!("无法绑定 UDP {bind}：{e}"))?;
    socket.set_nonblocking(true).map_err(|e| e.to_string())?;
    let (channels, rate) = (settings.channels, settings.sample_rate);
    let encoder = match direction {
        Direction::Send => {
            Some(Encoder::new(settings).map_err(|e| format!("无法初始化 UDP 编码器：{e}"))?)
        }
        Direction::Receive => None,
    };
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = Arc::clone(&stop);
    let error = Arc::new(Mutex::new(None));
    let failed = Arc::clone(&error);
    let buffering = Arc::new(Mutex::new(match &encoder {
        Some(encoder) => Buffering { known_ms:encoder.latency_frames() as f64 * 1000.0 / f64::from(rate), unknowns:Vec::new() },
        None => Buffering { known_ms:0.0, unknowns:vec!["network-packets-unobserved"] },
    }));
    let observed = Arc::clone(&buffering);
    let worker = thread::Builder::new()
        .name(format!("udp-{}", settings.port))
        .spawn(move || {
            let result = match encoder {
                Some(encoder) => send(
                    socket, endpoint, encoder, channels, rate, callback, &stopped,
                ),
                None => receive(socket, channels, rate, callback, &stopped, &observed),
            };
            if let Err(e) = result {
                *failed.lock().unwrap() = Some(format!("UDP {endpoint}：{e}"));
            }
        })
        .map_err(|e| format!("无法启动网络音频线程：{e}"))?;
    Ok((
        Stream {
            stop,
            worker: Some(worker),
            error,
            buffering,
        },
        channels,
        rate,
    ))
}

fn next_tick(deadline: &mut Instant, interval: Duration) {
    *deadline += interval;
    let now = Instant::now();
    if *deadline > now {
        // Windows parking uses the coarse system timer and can turn the 2 ms
        // receive clock into ~8 ms callbacks. sleep uses a high-resolution timer.
        #[cfg(windows)]
        thread::sleep(*deadline - now);
        #[cfg(not(windows))]
        thread::park_timeout(*deadline - now);
    } else if now - *deadline > interval {
        *deadline = now;
    } // never burst seconds of delayed audio
}

fn send(
    socket: UdpSocket,
    target: SocketAddr,
    mut encoder: Encoder,
    channels: usize,
    rate: u32,
    mut callback: impl FnMut(Option<&[f32]>, Option<&mut [f32]>),
    stop: &AtomicBool,
) -> io::Result<()> {
    let frames = encoder.frames();
    let mut audio = vec![0.; frames * channels];
    let mut datagram = Vec::with_capacity(12 + opus::ENCODE_BYTES);
    let period = Duration::from_secs_f64(frames as f64 / f64::from(rate));
    let mut deadline = Instant::now();
    let mut seq = 0u16;
    while !stop.load(Ordering::Acquire) {
        audio.fill(0.0);
        callback(None, Some(&mut audio));
        for ch in 0..channels {
            encoder.write(
                ch as u8,
                seq,
                rate,
                audio[ch..].iter().step_by(channels).copied(),
                &mut datagram,
            )?;
            match socket.send_to(&datagram, target) {
                Ok(_) => (),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => (),
                Err(e) => return Err(e),
            }
        }
        seq = seq.wrapping_add(1);
        next_tick(&mut deadline, period);
    }
    Ok(())
}

fn receive(
    socket: UdpSocket,
    channels: usize,
    rate: u32,
    mut callback: impl FnMut(Option<&[f32]>, Option<&mut [f32]>),
    stop: &AtomicBool,
    buffering: &BufferObserver,
) -> io::Result<()> {
    let frames = (rate / 500) as usize; // ~2 ms, independent of packet size
    let mut audio = vec![0.; frames * channels];
    let mut queue = Playout::new(channels, (rate / 50) as usize);
    // Windows reports a truncated datagram as a socket error. Receive a whole
    // UDP datagram and let the packet parser reject oversized payloads.
    let mut packet = [0; 65536];
    let period = Duration::from_secs_f64(frames as f64 / f64::from(rate));
    let mut deadline = Instant::now();
    let mut peer = None;
    while !stop.load(Ordering::Acquire) {
        // Leave time to clock the audio even if a peer floods this UDP port.
        for _ in 0..channels * 8 + 32 {
            let (n, addr) = match socket.recv_from(&mut packet) {
                Ok(v) => v,
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            let Some(p) = decode(&packet[..n]) else {
                continue;
            };
            if p.rate != rate || usize::from(p.channel) >= channels {
                continue;
            }
            let now = Instant::now();
            if let Some((active, last)) = peer {
                if now.duration_since(last) >= Duration::from_secs(1) {
                    queue.reset();
                } else if active != addr {
                    continue;
                }
            }
            if queue.push(p) {
                peer = Some((addr, now));
            }
        }
        {
            let mut info = buffering.lock().unwrap();
            if let Some((frames, codec)) = queue.buffering() {
                info.known_ms = frames as f64 * 1000.0 / f64::from(rate);
                info.unknowns.clear();
                // The datagram tells us its codec, but not the remote encoder's
                // reported lookahead. Never guess it from the receive settings.
                if codec == Codec::Opus { info.unknowns.push("remote-codec-latency-unreported"); }
            } else {
                info.known_ms = 0.0;
                info.unknowns = vec!["network-packets-unobserved"];
            }
        }
        queue.read(&mut audio)?;
        callback(Some(&audio), None);
        next_tick(&mut deadline, period);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
