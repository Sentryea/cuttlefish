//! Engine-owned PipeWire clients. Graph control and PCM I/O run on separate threads.
use super::{Application, Device, Format, Status, SyncReport};
use graph::Graph;
use process::Client;
use routing::Route;
use serde_json::json;
use std::io::{self, Read, Write};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[path = "pipewire/graph.rs"]
mod graph;
#[path = "pipewire/process.rs"]
mod process;
#[path = "pipewire/publisher.rs"]
mod publisher;
#[path = "pipewire/routing.rs"]
mod routing;
pub use publisher::Publisher;

const READY_WAIT: Duration = Duration::from_secs(2);
const CHECK_ROUTES: Duration = Duration::from_secs(2);
static NEXT: AtomicU64 = AtomicU64::new(1);

fn unique(role: &str) -> String {
    format!(
        "io.soundrouter.tap.{role}.{}.{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

fn channel_map(width: usize) -> Vec<String> {
    let bed: &[&str] = match width {
        1 => &["MONO"],
        2 => &["FL", "FR"],
        3 => &["FL", "FR", "FC"],
        4 => &["FL", "FR", "RL", "RR"],
        5 => &["FL", "FR", "FC", "RL", "RR"],
        6 => &["FL", "FR", "FC", "LFE", "RL", "RR"],
        7 => &["FL", "FR", "FC", "LFE", "RC", "SL", "SR"],
        _ => &["FL", "FR", "FC", "LFE", "RL", "RR", "SL", "SR"],
    };
    bed.iter()
        .map(|s| (*s).to_owned())
        .chain((bed.len()..width).map(|i| format!("AUX{}", i - bed.len())))
        .collect()
}

pub fn applications() -> Vec<Application> {
    if !process::installed("pw-cat") || !process::installed("pw-link") {
        return Vec::new();
    }
    Graph::read().map(|g| g.applications()).unwrap_or_default()
}

pub fn system_capture_available() -> bool {
    process::installed("pw-cat")
        && process::installed("pw-link")
        && Graph::read().is_ok_and(|g| g.sink().is_ok_and(|n| !g.ports(n.id, true).is_empty()))
}

type Callback = dyn FnMut(Option<&[f32]>, Option<&mut [f32]>) + Send;

pub struct Stream {
    client: Mutex<Client>,
    error: Arc<Mutex<Option<String>>>,
    stop: Option<mpsc::Sender<()>>,
    watcher: Option<JoinHandle<()>>,
    io: Option<JoinHandle<()>>,
}

impl Stream {
    pub fn system(
        callback: impl FnMut(Option<&[f32]>, Option<&mut [f32]>) + Send + 'static,
    ) -> Result<(Self, u32), String> {
        Self::capture(Route::System, Box::new(callback))
    }

    pub fn application(
        id: &str,
        callback: impl FnMut(Option<&[f32]>, Option<&mut [f32]>) + Send + 'static,
    ) -> Result<(Self, u32), String> {
        Self::capture(Route::Application(id.to_owned()), Box::new(callback))
    }

    fn capture(route: Route, mut callback: Box<Callback>) -> Result<(Self, u32), String> {
        let format = Format::default();
        // Use one stable set of tap ports as applications come and go. PipeWire
        // sums streams into FL, FR, FC, RL, RR. The engine always gets stereo.
        let mut stereo = vec![0.; 2 * format.buffer_frames as usize];
        let downmix: Box<Callback> = Box::new(move |input, _| {
            let raw = input.unwrap();
            let output = &mut stereo[..raw.len() / 5 * 2];
            for (source, dest) in raw.chunks_exact(5).zip(output.chunks_exact_mut(2)) {
                let gain = std::f32::consts::FRAC_1_SQRT_2;
                dest[0] = source[0] + gain * (source[2] + source[3]);
                dest[1] = source[1] + gain * (source[2] + source[4]);
            }
            callback(Some(output), None);
        });
        Self::open(route, 5, format, downmix).map(|s| (s, format.sample_rate))
    }

    pub fn bridge(
        id: u64,
        input: bool,
        channels: usize,
        format: Format,
        callback: impl FnMut(Option<&[f32]>, Option<&mut [f32]>) + Send + 'static,
    ) -> Result<Self, String> {
        if id == 0 || !(1..=32).contains(&channels) || !format.valid() {
            return Err(format!("PipeWire 端点 {id} 的声道数或格式无效。"));
        }
        Self::open(
            Route::Bridge {
                node: publisher::engine_node(id, input),
                read: input,
            },
            channels,
            format,
            Box::new(callback),
        )
    }

    fn open(
        route: Route,
        channels: usize,
        format: Format,
        callback: Box<Callback>,
    ) -> Result<Self, String> {
        let name = unique("pcm");
        let record = route.record();
        let props =
            json!({ "node.name": name, "application.name":"cuttlefish", "node.autoconnect":false,
            "stream.capture.sink":matches!(route, Route::System), "stream.dont-remix":true,
            "adapter.auto-port-config":{"mode":"dsp", "position":"preserve"} })
            .to_string();
        let map = channel_map(channels);
        let positions = map.join(",");
        let width = channels.to_string();
        let rate = format.sample_rate.to_string();
        let frames = format.buffer_frames.to_string();
        let help = process::run("pw-cat", &["--help"])?;
        let mut args = vec![
            if record { "--record" } else { "--playback" },
            "--target",
            "0",
            "--properties",
            &props,
            "--rate",
            &rate,
            "--latency",
            &frames,
            "--channels",
            &width,
            "--channel-map",
            &positions,
            "--format",
            "f32",
        ];
        // Older pw-cat uses raw PCM for '-' automatically. Recent versions
        // support --raw and otherwise open a sound file/container.
        if String::from_utf8_lossy(&help).contains("--raw") {
            args.push("--raw");
        }
        args.push("-");
        let mut client = Client::spawn(
            "pw-cat",
            &args,
            if record {
                Stdio::null()
            } else {
                Stdio::piped()
            },
            if record {
                Stdio::piped()
            } else {
                Stdio::null()
            },
        )?;
        let error = Arc::new(Mutex::new(None::<String>));
        let io_error = Arc::clone(&error);
        let size = format.buffer_frames as usize * channels;
        let input = client.child.stdout.take();
        let output = client.child.stdin.take();
        let io = thread::spawn(move || {
            let result = match (input, output) {
                (Some(pipe), None) => read_pcm(pipe, channels, size, callback),
                (None, Some(pipe)) => write_pcm(pipe, size, callback),
                _ => unreachable!(),
            };
            if let Err(e) = result {
                *io_error.lock().unwrap() = Some(format!("pw-cat PCM: {e}"));
            }
        });
        let (stop, stopped) = mpsc::channel();
        // pw-cat can block in fread/fwrite as soon as the first port is linked.
        // Service its pipe throughout negotiation, and own it on every error path.
        let mut stream = Self {
            client: Mutex::new(client),
            error,
            io: Some(io),
            stop: Some(stop),
            watcher: None,
        };
        let deadline = Instant::now() + READY_WAIT;
        loop {
            if let Some(e) = stream.client.get_mut().unwrap().exited() {
                return Err(e);
            }
            match route.connect(&name, &map) {
                Ok(()) => break,
                Err(e) if Instant::now() >= deadline => return Err(e),
                Err(_) => thread::sleep(Duration::from_millis(40)),
            }
        }
        let graph_error = Arc::clone(&stream.error);
        stream.watcher = Some(thread::spawn(move || {
            // Ports can change without the pw-cat process exiting, e.g. a new
            // browser tab, a default sink switch, or a republished virtual device.
            while let Err(mpsc::RecvTimeoutError::Timeout) = stopped.recv_timeout(CHECK_ROUTES) {
                if let Err(e) = route.connect(&name, &map) {
                    *graph_error.lock().unwrap() = Some(e);
                    break;
                }
            }
        }));
        Ok(stream)
    }

    pub fn error(&self) -> Option<String> {
        self.client
            .lock()
            .unwrap()
            .exited()
            .or_else(|| self.error.lock().unwrap().clone())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.take();
        // Finish any pending link operation while our port IDs are still ours.
        if let Some(watcher) = self.watcher.take() {
            let _ = watcher.join();
        }
        // Closing the native end wakes both a blocked read and a backpressured write.
        self.client.get_mut().unwrap().stop();
        if let Some(io) = self.io.take() {
            let _ = io.join();
        }
    }
}

fn read_pcm(
    mut pipe: impl Read,
    channels: usize,
    size: usize,
    mut callback: Box<Callback>,
) -> io::Result<()> {
    let mut bytes = vec![0; size * 4];
    let mut samples = vec![0.; size];
    let mut carry = 0;
    loop {
        let n = match pipe.read(&mut bytes[carry..]) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            other => other?,
        };
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "capture pipe closed",
            ));
        }
        let total = carry + n;
        let whole = total - total % (channels * 4);
        for (sample, word) in samples.iter_mut().zip(bytes[..whole].chunks_exact(4)) {
            *sample = f32::from_ne_bytes(word.try_into().unwrap());
        }
        if whole != 0 {
            callback(Some(&samples[..whole / 4]), None);
        }
        bytes.copy_within(whole..total, 0);
        carry = total - whole;
    }
}

fn write_pcm(mut pipe: impl Write, size: usize, mut callback: Box<Callback>) -> io::Result<()> {
    let mut samples = vec![0f32; size];
    let mut bytes = vec![0; size * 4];
    loop {
        samples.fill(0.);
        callback(None, Some(&mut samples));
        for (sample, word) in samples.iter().zip(bytes.chunks_exact_mut(4)) {
            word.copy_from_slice(&sample.to_ne_bytes());
        }
        pipe.write_all(&bytes)?;
    }
}
