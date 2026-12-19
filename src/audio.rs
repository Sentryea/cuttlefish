//! The audio engine.
//!
//! Capture streams read the real input devices and playback streams write the
//! real output devices. Between them sits a mixer on a thread of its own that
//! renders at the profile’s sample rate. A single capture stream clocks the mixer from the
//! frames it delivers; adding another source keeps that clock. Plans that
//! start with multiple inputs use a timer, except Windows virtual bridges,
//! whose workers also deliver silence when no application is playing. Playback tracks each device.
//!
//! Each elastic buffer sizes itself from the device's I/O blocks, with room
//! for mixer scheduling and resampler lookahead. Drift control keeps devices
//! with independent clocks in sync; a windowed sinc kernel converts rates.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, SampleFormat, StreamConfig};
use crate::profile::{Effect, Wire};
use crate::virtual_audio::Format;

mod flow;
mod port;
use port::{Port, Tap};
mod routes;
use routes::Route;
pub mod latency;
pub mod media;
pub mod network;
pub mod rvc;
mod telemetry;
pub use telemetry::{BINS as WAVE_BINS, BIN_FRAMES as WAVE_BIN_FRAMES};

/// Default rate for new profiles and legacy archives.
pub const ENGINE_RATE: f32 = 44_100.0;

/// Timer for multi-source mixing, stream health, and missed capture callbacks.
const TICK: Duration = Duration::from_millis(5);
/// How long to wait before a stream that failed is opened again.
const RETRY_AFTER: Duration = Duration::from_secs(1);
/// A running stream that moves nothing for this long is treated as gone.
const SILENT_LIMIT: f32 = 2.0;

/// Taps of the resampling kernel and how finely its phase is resolved.
const TAPS: usize = 256;
const PHASES: usize = 256;
/// How many frames the kernel reaches ahead of, and behind, the point it reads.
const AHEAD: usize = TAPS / 2;
const BEHIND: usize = TAPS / 2 - 1;
/// Shape of the Kaiser window: about 70 dB of stopband.
const KAISER_BETA: f32 = 6.76;

/// Size of the ring of an elastic buffer, in frames.
const CAP: usize = 8192;
/// Scheduling headroom in seconds, in addition to the device block and lookahead.
const BUFFER_HEADROOM: f64 = 0.008;
const DRIFT_GAIN: f32 = 0.01;
/// The most the reader of a buffer may run faster or slower than its writer.
const DRIFT_LIMIT: f32 = 0.02;
const DRIFT_SMOOTH: f32 = 0.5;
const FADE_SECONDS: f64 = 0.002;
const RENDER_BLOCK: usize = 256;

/// How fast the bar of a meter falls, in full scale per second.
const METER_FALL: f32 = 1.8;
/// How long the marker of a meter holds the peak it saw.
const HOLD_TIME: f32 = 31.0 / 30.0;
/// How fast the marker lets go after that, in full scale per second.
const HOLD_FALL: f32 = 0.3;
/// How fast the marker dims, in opacity per second.
const HOLD_FADE: f32 = 0.3;
/// The least opaque the marker gets while it stays where it is. Once it lets
/// go it keeps dimming until it is gone.
const HOLD_FLOOR: f32 = 0.7;
/// How fast the clip light fades, so it is gone after two seconds.
const CLIP_FADE: f32 = 0.5;
/// While the clip light is still brighter than this, a new peak puts the
/// marker all the way at the top.
const CLIP_HOLD_FULL: f32 = 0.96;

// --- what the window sees ----------------------------------------------------

/// Default profile rate and shared mixer settings for the standalone self-test.
pub fn settings() -> String {
    format!(
        "default profile {} Hz (configurable 44100–192000 Hz), capture-clocked on single-source start, otherwise {} ms mixer tick; \
         independent clocks: I/O block + lookahead + {:.0} ms headroom, \
         resampler {TAPS} taps x {PHASES} phases (window {KAISER_BETA}), \
         meter falls {METER_FALL}/s, holds {HOLD_TIME:.3} s and lets go \
         {HOLD_FALL}/s at {HOLD_FLOOR}, clip light from {CLIP_HOLD_FULL} \
         fading {CLIP_FADE}/s",
        ENGINE_RATE as u32,
        TICK.as_millis(),
        BUFFER_HEADROOM * 1000.0,
    )
}

/// What has become of the stream of one device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StreamState {
    #[default]
    Idle,
    #[cfg(all(windows, feature = "windows-asio"))]
    Starting,
    Running,
    Failed,
}

impl StreamState {
    fn accepts_callbacks(self) -> bool {
        match self {
            Self::Running => true,
            #[cfg(all(windows, feature = "windows-asio"))]
            Self::Starting => true,
            _ => false,
        }
    }
}

#[cfg(all(windows, feature = "windows-asio"))]
#[path = "../native/windows/asio.rs"]
pub(crate) mod asio;
#[cfg(all(windows, feature = "windows-legacy-io"))]
#[path = "../native/windows/legacy_io.rs"]
pub(crate) mod legacy_io;

pub(crate) fn advanced_windows_device(uid: &str) -> bool {
    uid.starts_with("asio:") || legacy_windows_device(uid)
}

pub(crate) fn legacy_windows_device(uid: &str) -> bool {
    uid.starts_with("ks:") || uid.starts_with("mme:")
}

#[cfg(windows)]
pub(crate) const DEFAULT_INPUT: &str = "cuttlefish:default-input";
#[cfg(windows)]
pub(crate) const DEFAULT_OUTPUT: &str = "cuttlefish:default-output";

/// A capture or playback device the user can pick from.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub channels: usize,
    pub is_default: bool,
    pub sample_rate: u32,
}

/// What one meter shows: `peak` is the bar, `hold` the marker that stays
/// behind after a peak, `mark` how opaque that marker is, and `clip` a value
/// from 0 to 1 that the clip light fades along.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize)]
pub struct Level {
    pub peak: f32,
    pub hold: f32,
    /// How opaque the marker is, from 0 to 1.
    pub mark: f32,
    pub clip: f32,
}

/// What the engine tells the window about one stream.
#[derive(Clone, Debug, Default)]
pub struct StreamInfo {
    callback_times: Option<Arc<port::WorkTimes>>,
    pub diagnostics: Diagnostics,
    #[cfg(windows)]
    pub usb: Option<cuttlefish_uac2::DirectionStats>,
    pub state: StreamState,
    /// Why the stream is not running, when it is not.
    pub error: String,
    /// How many frames the stream has moved since it was opened.
    pub frames: u64,
    /// Interruptions after priming: underruns or overwritten unread audio,
    /// counted once per fade/recovery, not once per missing frame or callback.
    pub dropouts: u64,
    /// One meter per channel.
    pub levels: Vec<Level>,
    /// Source tile output after resampling and its fader. `levels` measures capture.
    pub source_levels: Vec<Level>,
    /// The rate negotiated with the endpoint, when a stream is open.
    pub sample_rate: Option<u32>,
    /// Actual endpoint width and last observed I/O callback (frames, not samples).
    pub channels: Option<usize>,
    pub buffer_frames: Option<usize>,
    pub latency: Option<latency::StreamBuffer>,
    pub target: Option<Target>,
    pub media: Option<media::Progress>,
    ticket: u64,
    /// The loudest sample of every channel since the meters were last read.
    pending: Vec<f32>,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct Diagnostics {
    component: usize,
    clock_mode: &'static str,
    opens: u64,
    xruns: u64,
    warnings: u64,
    underruns: u64,
    overwritten_frames: u64,
    discarded_frames: u64,
    missing_frames: u64,
    depth_frames: usize,
    target_frames: usize,
    capacity_frames: usize,
    peak_block: usize,
    drift_ppm: i32,
    max_gap_us: u64,
    max_callback_us: u64,
    callback_p999_us: Option<u32>,
    last_event_ms: Option<u64>,
    last_error: String,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct ClockReport {
    mode: &'static str,
    frames: u64,
    late_ticks: u64,
    max_interval_us: u64,
    max_mix_us: u64,
    mix_p999_us: Option<u32>,
    skipped_frames: u64,
    switches: u64,
    components: usize,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct RunSummary {
    pub clock: ClockReport,
    pub xruns: u64,
    pub reconnects: u64,
    pub dropouts: u64,
    pub usb_zero_filled_frames: u64,
    pub usb_overwritten_frames: u64,
    pub clipped_samples: u64,
}

impl Diagnostics {
    pub fn present(&self) -> bool { self.opens > 0 || !self.last_error.is_empty() }
}

impl ClockReport {
    pub fn started(&self) -> bool { self.components > 0 }
}

/// Everything the engine tells the window, read in one go.
#[derive(Clone, Debug, Default)]
pub struct Shared {
    pub(crate) readings: latency::Readings,
    pub(crate) mix_times: Option<Arc<port::WorkTimes>>,
    pub clock: ClockReport,
    pub active_output_clock: Option<usize>,
    pub scope: u64,
    pub sources: Vec<StreamInfo>,
    pub monitors: Vec<StreamInfo>,
    /// The meter of every output channel of the board.
    pub bus: Vec<Level>,
    pub telemetry: telemetry::Report,
    pub effect_errors: Vec<flow::EffectReport>,
    pub effect_levels: Vec<(u64, Vec<Level>)>,
    pub analyzers: Vec<(u64, crate::analysis::Reading)>,
    pub latency: latency::Report,
}

impl Shared {
    pub fn summary(&self) -> RunSummary {
        let mut summary = RunSummary {
            clock: self.clock.clone(),
            clipped_samples: self.telemetry.channels.iter().map(|channel| channel.clips).sum(),
            ..Default::default()
        };
        for stream in self.sources.iter().chain(&self.monitors) {
            summary.xruns += stream.diagnostics.xruns;
            summary.reconnects += stream.diagnostics.opens.saturating_sub(1);
            summary.dropouts += stream.dropouts;
            #[cfg(windows)]
            if let Some(usb) = stream.usb {
                summary.usb_zero_filled_frames += usb.zero_filled_frames;
                summary.usb_overwritten_frames += usb.overwritten_frames;
            }
        }
        summary
    }
}

// --- what the window asks for ------------------------------------------------

/// How the board is wired.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Graph {
    pub output_clock: Option<usize>,
    pub scope: u64,
    pub wires: Vec<Wire>,
    pub effects: Vec<Effect>,
    pub source_gain: Vec<f32>,
    pub monitor_gain: Vec<f32>,
    pub master: f32,
    pub out_channels: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Device(String),
    Application(String),
    Virtual { id: u64, channels: usize, format: Format },
    System,
    Network { id:String, settings: network::Settings },
    MediaInput { id: String, file: media::MediaInput },
    MediaOutput { id: String, recorder: media::MediaOutput },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub graph: Graph,
    pub sources: Vec<Option<Target>>,
    pub outputs: Vec<Option<Target>>,
}

/// The engine: a thread of its own that is talked to through a queue.
pub struct Engine {
    latency: Mutex<latency::Cache>,
    cmd: Sender<Cmd>,
    shared: Arc<Mutex<Shared>>,
    stopped: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Engine {
    #[cfg(test)]
    pub fn new() -> Self {
        Self::at_rate(
            crate::model::default_rate(),
            #[cfg(windows)]
            None,
        )
    }

    pub fn at_rate(
        rate: u32,
        #[cfg(windows)] bridge: Option<crate::virtual_audio::BridgeAccess>,
    ) -> Self {
        let (cmd, inbox) = channel::<Cmd>();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let stopped = Arc::new(AtomicBool::new(false));
        let tickets = Arc::new(AtomicU64::new(0));
        let worker = thread::Builder::new()
            .name("audio-engine".into())
            .spawn({
                let (shared, stopped, tickets, opener) = (
                    Arc::clone(&shared),
                    Arc::clone(&stopped),
                    Arc::clone(&tickets),
                    cmd.clone(),
                );
                move || engine_loop(
                    rate, inbox, opener, &shared, &stopped, &tickets,
                    #[cfg(windows)]
                    bridge.as_ref(),
                )
            })
            .expect("the audio engine could not be started");
        Self { cmd, shared, stopped, worker: Some(worker), latency: Mutex::default() }
    }

    /// Update the routes and their stream assignments together.
    pub fn configure(&self, plan: Plan) {
        let _ = self.cmd.send(Cmd::Configure(plan));
        if let Some(worker) = &self.worker { worker.thread().unpark(); }
    }

    /// Read everything the engine knows right now.
    pub fn snapshot(&self) -> Shared {
        let mut snapshot = self.shared.lock().map(|s| s.clone()).unwrap_or_default();
        snapshot.latency = self.latency.lock().unwrap().resolve(&snapshot);
        snapshot.clock.mix_p999_us = snapshot.mix_times.take().and_then(|times| times.p999());
        for stream in snapshot.sources.iter_mut().chain(&mut snapshot.monitors) {
            stream.diagnostics.callback_p999_us = stream.callback_times.take().and_then(|times| times.p999());
        }
        snapshot
    }

    /// Stop the mixer. The streams close with it.
    pub fn shutdown(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        if let Some(worker) = &self.worker { worker.thread().unpark(); }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.shutdown();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Source,
    Monitor,
}

enum Cmd {
    Configure(Plan),
    /// The answer of a thread that was sent to open a device.
    Opened {
        side: Side,
        index: usize,
        ticket: u64,
        result: Result<Handle, String>,
    },
}

/// What the engine works with of an open stream: the buffer it feeds or reads
/// from. When the last of it is dropped the stream closes.
struct Handle {
    buf: Arc<Mutex<Elastic>>,
    channels: usize,
    sample_rate: u32,
    network_buffer: Option<network::BufferObserver>,
    /// Cleared when the handle goes, so the thread that holds the stream
    /// closes it, and its callbacks keep their hands off the place on the
    /// board it belonged to.
    live: Arc<AtomicBool>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.live.store(false, Ordering::Relaxed);
    }
}

/// A stream that is open. It stays on the thread that opened it: Core Audio
/// does not let a stream be handed over to another thread. That thread waits
/// until the engine lets go of the handle, and then the stream closes.
struct Opened {
    stream: DeviceStream,
    handle: Handle,
}

enum DeviceStream {
    Network(network::Stream),
    Physical {
        _stream: cpal::Stream,
        errors: Receiver<cpal::Error>,
        #[cfg(all(windows, feature = "windows-asio"))]
        asio_lease: Option<Arc<AtomicBool>>,
    },
    #[cfg(any(target_os = "macos", target_os="linux", windows))]
    Native { _stream: crate::virtual_audio::Stream },
    #[cfg(all(windows, feature = "windows-legacy-io"))]
    Legacy { _stream: legacy_io::Stream },
}

#[derive(Clone, Copy, Default)]
enum DeviceRetry {
    #[default]
    Ready,
    After(Instant),
}

impl DeviceRetry {
    fn ready(&self, now: Instant) -> bool {
        match self {
            Self::Ready => true,
            Self::After(when) => now >= *when,
        }
    }
}

/// What the engine knows about one place of the board.
#[derive(Default)]
struct Slot {
    last_event: Option<Instant>,
    target: Option<Target>,
    rt: Option<Handle>,
    media: Option<media::Endpoint>,
    /// Which open this place is waiting for; every open gets its own number.
    ticket: u64,
    opening: bool,
    retry: DeviceRetry,
    failures: u8,
    #[cfg(all(windows, feature = "windows-asio"))]
    asio_recover_group: bool,
    #[cfg(all(windows, feature = "windows-asio"))]
    input_layout: Option<Vec<String>>,
    #[cfg(all(windows, feature = "windows-asio"))]
    blocked_lanes: Vec<usize>,
    /// The frames the stream had moved at the last look.
    seen: u64,
    silent: f32,
    node_meter: PeakWindow,
    capture_meters: Vec<Meter>,
}

fn engine_loop(
    rate: u32,
    inbox: Receiver<Cmd>,
    opener: Sender<Cmd>,
    shared: &Arc<Mutex<Shared>>,
    stopped: &AtomicBool,
    tickets: &AtomicU64,
    #[cfg(windows)] bridge: Option<&crate::virtual_audio::BridgeAccess>,
) {
    let mut graph = Graph::default();
    let mut sources: Vec<Slot> = Vec::new();
    let mut monitors: Vec<Slot> = Vec::new();
    let mut mixer = Mixer { flow: flow::Flow::at_rate(rate), ..Mixer::default() };
    let mut routes = Vec::<Route>::new();
    let mut timing = ClockReport::default();
    let mut mix_times = Arc::new(port::WorkTimes::default());
    let mut prepare = true;
    let mut output_clock = OutputClock::default();
    let mut selected_output = None;
    let mut last = Instant::now();
    let mut report_at = last;
    let mut reported = last;
    let mut carry = 0.0f64;
    let mut streams = Vec::new();
    let mut media_workers: Vec<thread::JoinHandle<()>> = Vec::new();
    #[cfg(all(test, windows))]
    let (mut blocks, mut mixed_frames, mut active_time, mut mix_time, mut max_mix, mut max_tick, mut late_ticks) =
        (0, 0, Duration::ZERO, Duration::ZERO, Duration::ZERO, Duration::ZERO, 0);

    loop {
        // Unpark coalesces callbacks when capture paces the mixer. For a
        // timer-paced Windows graph, the coarse park timeout can exceed the
        // buffer's scheduling reserve. Sleep uses the high-resolution timer.
        #[cfg(windows)]
        if routes.iter().all(|route| matches!(route.mode, "capture" | "output")) && !routes.is_empty() {
            thread::park_timeout(TICK);
        } else {
            thread::sleep(TICK.saturating_sub(last.elapsed()));
        }
        #[cfg(not(windows))]
        thread::park_timeout(TICK);
        while let Ok(cmd) = inbox.try_recv() {
            match cmd {
                Cmd::Configure(plan) if graph.same_routing(&plan, &sources, &monitors) => {
                    graph = plan.graph;
                }
                other => {
                    prepare |= matches!(other, Cmd::Configure(_));
                    handle(other, &mut graph, &mut sources, &mut monitors, shared);
                }
            }
        }
        if stopped.load(Ordering::Relaxed) {
            break;
        }

        let now = Instant::now();
        let interval = now - last;
        let elapsed = interval.as_secs_f64().min(0.25);
        last = now;
        let dt = elapsed as f32;
        carry += elapsed * f64::from(rate);
        let timed_frames = (carry as usize).min(rate as usize / 4);
        carry -= timed_frames as f64;
        let mix_start = Instant::now();
        if prepare {
            report_at = last;
            if mixer.flow.scope() != graph.scope {
                routes.clear();
                timing = ClockReport::default();
                mix_times = Arc::default();
                output_clock = OutputClock::default();
            }
            mixer.flow.prepare(&graph, monitors.len());
            selected_output = graph.connected_output_clock();
            routes = Route::compile(&graph, &sources, &monitors, &mixer.flow.stages(), &mut routes);
            prepare = false;
        }

        // Media endpoint construction only creates bounded queues and schedules workers.
        // Give a newly armed recorder the very first mixed block of the plan.
        media_workers.retain(|w| !w.is_finished());
        for (slots, side) in [(&mut sources, Side::Source), (&mut monitors, Side::Monitor)] {
            for (index, slot) in slots.iter_mut().enumerate() {
                let Some(target @ (Target::MediaInput { .. } | Target::MediaOutput { .. })) = &slot.target else { continue };
                if slot.media.is_some() || slot.opening { continue; }
                let result = media::Endpoint::start(graph.scope, target, rate, &mut media_workers);
                let mut state = shared.lock().unwrap();
                let info = match side { Side::Source => &mut state.sources[index], Side::Monitor => &mut state.monitors[index] };
                match result {
                    Ok(endpoint) => {
                        slot.media = Some(endpoint);
                        let width = slot.channels();
                        info.pending.resize(width, 0.0);
                        info.channels = Some(width);
                        info.sample_rate = Some(rate);
                    }
                    Err(e) => { info.state = StreamState::Failed; info.error = e; slot.opening = true; }
                }
            }
        }
        for (slots, side) in [(&sources, Side::Source), (&monitors, Side::Monitor)] {
            for stream in slots.iter().filter_map(|slot| slot.rt.as_ref()) {
                stream.buf.lock().unwrap().service(side);
            }
        }
        let (demand, suspended) = output_clock.schedule(selected_output, &monitors, last);
        for route in &mut routes {
            let primary = selected_output.is_some_and(|index| route.monitors.get(index) == Some(&true));
            let demand = demand.filter(|_| primary);
            mixer.output_pace = demand.map(|pace| pace.1);
            mixer.suspended_output = suspended;
            let (requested, pace) = if let Some((frames, _)) = demand {
                route.clock.capture = None;
                route.mode = if output_clock.coasted != 0 { "coasting" } else { "output" };
                (frames, None)
            } else {
                let result = route.clock.schedule_from(&sources, last, timed_frames, &route.candidates);
                route.mode = if primary || route.clock.fallback { "fallback" }
                    else if result.1.is_some() { "capture" } else { "timer" };
                result
            };
            route.timed = demand.is_none() && (pace.is_none() || route.clock.fallback);
            let burst = demand.map_or_else(|| pace.map_or(0.0, |pace| pace.block), |(_, pace)| pace.block);
            let frames = route.budget(requested, rate, burst, &mut timing);
            let mut remaining = frames;
            loop {
                let block = remaining.min(RENDER_BLOCK);
                let seconds = if frames == 0 { 0.0 } else { dt * block as f32 / frames as f32 };
                mix_route(&sources, &monitors, &graph, &mut mixer, block, seconds, pace, Some(route));
                let stride = mixer.widths.iter().sum();
                for (index, slot) in sources.iter_mut().enumerate().filter(|(index, _)| route.sources[*index]) {
                    slot.node_meter.observe(&mixer.inputs, stride, mixer.offsets[index], mixer.widths[index],
                        graph.source_gain.get(index).copied().unwrap_or(0.0));
                }
                for (index, slot) in monitors.iter_mut().enumerate().filter(|(index, _)| route.monitors[*index]) {
                    let peaks = &mixer.mon_peak[index];
                    slot.node_meter.observe(peaks, peaks.len(), 0, peaks.len(), 1.0);
                }
                remaining -= block;
                if remaining == 0 { break; }
            }
        }
        let work = mix_start.elapsed();
        timing.tick(interval, work, &routes, rate);
        mix_times.record(work.as_micros() as u64);
        #[cfg(all(test, windows))]
        if bridge.is_some() && sources.iter().any(|slot| slot.rt.is_some()) {
            let work = mix_start.elapsed();
            blocks += 1;
            mixed_frames += timed_frames;
            active_time += interval;
            mix_time += work;
            max_mix = max_mix.max(work);
            max_tick = max_tick.max(interval);
            late_ticks += usize::from(interval >= 2 * TICK);
        }
        {
            let mut s = shared.lock().unwrap();
            let publish = last >= report_at;
            if publish {
                let meter_dt = (last - reported).as_secs_f32();
                reported = last;
                for (slot, info) in sources.iter_mut().zip(&mut s.sources) {
                    slot.node_meter.publish(meter_dt, &mut info.source_levels);
                }
                for (slot, info) in monitors.iter_mut().zip(&mut s.monitors) {
                    slot.node_meter.publish(meter_dt, &mut info.levels);
                }
                mixer.flow.publish_levels(&mut s, meter_dt);
                s.telemetry = mixer.telemetry.report();
                s.clock.clone_from(&timing);
                s.mix_times = Some(Arc::clone(&mix_times));
                s.effect_errors = mixer.flow.errors();
                s.analyzers = mixer.flow.analyzers();
                report_at = last + Duration::from_millis(32);
            }
            s.active_output_clock = demand.map(|(_, pace)| pace.index);
            watch(&mut sources, &mut s.sources, dt);
            watch(&mut monitors, &mut s.monitors, dt);
            for (slot, info) in sources.iter_mut().zip(&mut s.sources) {
                if let Some(endpoint) = &slot.media { endpoint.report(info); }
                step_capture(slot, info, dt);
            }
            for (slot, info) in monitors.iter().zip(&mut s.monitors) {
                if let Some(endpoint) = &slot.media { endpoint.report(info); }
            }
            #[cfg(all(windows, feature = "windows-asio"))]
            {
                let Shared { sources: source_info, monitors: monitor_info, .. } = &mut *s;
                recover_asio_groups(&mut sources, source_info, &mut monitors, monitor_info);
            }
            // The same live rings and DSP instances that render the graph
            // supply the budget; configured block sizes are never substituted
            // for an endpoint that has not delivered a callback yet.
            if publish {
                let Shared { sources: source_info, monitors: monitor_info, .. } = &mut *s;
                for (slot, info) in sources.iter().zip(source_info)
                    .chain(monitors.iter().zip(monitor_info)) {
                    info.latency = slot.rt.as_ref().and_then(|rt| {
                        let buffer = rt.buf.lock().unwrap();
                        let mut delay = buffer.latency()?;
                        if let Some(observer) = &rt.network_buffer {
                            let network = observer.lock().unwrap();
                            delay.extra_ms = network.known_ms;
                            delay.unknowns.extend_from_slice(&network.unknowns);
                        }
                        Some(delay)
                    });
                }
                let Shared { readings, sources, monitors, .. } = &mut *s;
                readings.rate = rate;
                mixer.flow.read_latencies(&mut readings.effects);
                readings.timed_outputs.resize(monitors.len(), false);
                for (index, route) in routes.iter().enumerate() {
                    for (info, selected) in sources.iter_mut().zip(&route.sources)
                        .chain(monitors.iter_mut().zip(&route.monitors)) {
                        if *selected {
                            info.diagnostics.component = index + 1;
                            info.diagnostics.clock_mode = route.mode;
                        }
                    }
                    for (timed, selected) in readings.timed_outputs.iter_mut().zip(&route.monitors) {
                        if *selected { *timed = route.timed; }
                    }
                }
            }
        }
        // Devices are opened on threads of their own: opening one can take a
        // moment, and the sound that is already running must not wait for it.
        streams.retain(|worker: &thread::JoinHandle<()>| !worker.is_finished());
        // HAL can block opening an output as well as an input while the system
        // is asking about this capture route. Output-only plans never ask.
        let with_input = cfg!(target_os = "macos") && sources.iter().any(|s| matches!(s.target, Some(Target::Device(_))));
        for (slots, side) in [(&mut sources, Side::Source), (&mut monitors, Side::Monitor)] {
            reopen(
                slots, side, with_input, rate, &opener, shared, tickets, &mut streams,
                #[cfg(windows)]
                bridge,
            );
        }
    }
    #[cfg(all(test, windows))]
    if blocks > 0 {
        eprintln!("mixer timing: {blocks} blocks, {mixed_frames} frames/{active_time:?}, mix total {mix_time:?}, max mix {max_mix:?}, max interval {max_tick:?}, intervals >= 10 ms: {late_ticks}");
    }
    // Drop both live handles and any late open results before joining their
    // owners. No stream may outlive a completed engine shutdown.
    drop(sources);
    drop(monitors);
    drop(inbox);
    for worker in streams.into_iter().chain(media_workers) {
        let _ = worker.join();
    }
}

fn handle(
    cmd: Cmd,
    graph: &mut Graph,
    sources: &mut Vec<Slot>,
    monitors: &mut Vec<Slot>,
    shared: &Mutex<Shared>,
) {
    match cmd {
        Cmd::Configure(plan) => {
            *graph = plan.graph;
            let mut s = shared.lock().unwrap();
            s.readings = latency::Readings { graph: Some(Arc::new(graph.clone())), ..Default::default() };
            let same_scope = s.scope == graph.scope;
            if !same_scope {
                s.scope = graph.scope;
                s.telemetry = Default::default();
                s.effect_errors.clear();
                s.effect_levels.clear();
                s.analyzers.clear();
                s.latency = Default::default();
                s.bus.clear();
            }
            assign(sources, &mut s.sources, plan.sources, same_scope);
            assign(monitors, &mut s.monitors, plan.outputs, same_scope);
        }
        Cmd::Opened { side, index, ticket, result } => {
            let slots = match side {
                Side::Source => &mut *sources,
                Side::Monitor => &mut *monitors,
            };
            let index = if ticket == 0 { index } else {
                let Some(current) = slots.iter().position(|slot| slot.ticket == ticket) else { return };
                current
            };
            let Some(slot) = slots.get_mut(index) else { return };
            // An answer that belongs to an earlier open is dropped together
            // with the stream in it.
            if slot.ticket != ticket || slot.target.is_none() {
                return;
            }
            slot.opening = false;
            let mut s = shared.lock().unwrap();
            let infos = match side {
                Side::Source => &mut s.sources,
                Side::Monitor => &mut s.monitors,
            };
            let Some(info) = infos.get_mut(index) else {
                return;
            };
            match result {
                Ok(rt) => {
                    info.pending.resize(rt.channels, 0.0);
                    info.callback_times = rt.buf.lock().unwrap().port.as_ref().map(|port| Arc::clone(&port.work));
                    info.state = StreamState::Running;
                    #[cfg(all(windows, feature = "windows-asio"))]
                    if slot.is_asio() { info.state = StreamState::Starting; }
                    info.error.clear();
                    #[cfg(all(windows, feature = "windows-asio"))]
                    if side == Side::Source {
                        if let Some(uid) = slot.asio_uid() {
                            let names = asio::cached_channels(uid).map(|layout| layout.input);
                            slot.verify_input_layout(index, graph, names, rt.channels);
                            if !slot.blocked_lanes.is_empty() {
                                info.error = "ASIO 输入通道顺序已变化，相关通道已静音。核对接线后停止并重新启动方案。".into();
                                info.diagnostics.last_error.clone_from(&info.error);
                                info.diagnostics.warnings += 1;
                                slot.last_event = Some(Instant::now());
                            }
                        }
                    }
                    info.frames = 0;
                    info.diagnostics.opens += 1;
                    info.sample_rate = Some(rt.sample_rate);
                    info.channels = Some(rt.channels);
                    info.buffer_frames = None;
                    info.latency = None;
                    slot.seen = 0;
                    slot.silent = 0.0;
                    slot.retry = DeviceRetry::Ready;
                    slot.rt = Some(rt);
                }
                Err(err) => {
                    info.error = err;
                    slot.failed(info);
                }
            }
        }
    }
}

impl Target {
    fn media_id(&self) -> Option<&str> {
        match self { Self::MediaInput { id, .. } | Self::MediaOutput { id, .. } => Some(id), _ => None }
    }
}

impl Slot {
    #[cfg(all(windows, feature = "windows-asio"))]
    fn asio_uid(&self) -> Option<&str> {
        match &self.target {
            Some(Target::Device(uid)) if uid.starts_with("asio:") => Some(uid),
            _ => None,
        }
    }

    #[cfg(all(windows, feature = "windows-asio"))]
    fn is_asio(&self) -> bool { self.asio_uid().is_some() }

    #[cfg(all(windows, feature = "windows-asio"))]
    fn verify_input_layout(&mut self, index: usize, graph: &Graph, labels: Option<Vec<String>>, width: usize) {
        self.blocked_lanes.clear();
        let Some(previous) = &self.input_layout else {
            self.input_layout = labels;
            return;
        };
        for (channel, original) in previous.iter().take(width).enumerate() {
            if original.is_empty() || labels.as_ref().and_then(|names| names.get(channel)) == Some(original) {
                continue;
            }
            if graph.wires.iter().any(|wire| wire.from == crate::profile::Endpoint::Source { device: index, channel }) {
                self.blocked_lanes.push(channel);
            }
        }
    }

    fn failed(&mut self, info: &mut StreamInfo) {
        self.failed_at(info, Instant::now());
    }

    fn failed_at(&mut self, info: &mut StreamInfo, now: Instant) {
        #[cfg(all(windows, feature = "windows-asio"))]
        if self.is_asio() {
            self.asio_recover_group = self.rt.is_some();
            if let Some(rt) = &self.rt {
                let buffer = rt.buf.lock().unwrap();
                if let Some(lease) = buffer.asio_lease.as_ref().and_then(std::sync::Weak::upgrade) {
                    lease.store(false, Ordering::Release);
                }
            }
        }
        if self.rt.is_some() && info.frames >= 5 * u64::from(info.sample_rate.unwrap_or(u32::MAX)) {
            self.failures = 0;
        }
        let wait = RETRY_AFTER * (1 << self.failures);
        self.failures = (self.failures + 1).min(4);
        self.last_event = Some(now);
        info.diagnostics.last_error.clone_from(&info.error);
        info.diagnostics.last_event_ms = Some(0);
        info.diagnostics.depth_frames = 0;
        info.diagnostics.drift_ppm = 0;
        self.retry = DeviceRetry::After(now + wait);
        self.rt = None;
        self.opening = false;
        self.ticket = 0;
        info.ticket = 0;
        info.state = StreamState::Failed;
        info.latency = None;
    }

    fn channels(&self) -> usize {
        match &self.target {
            Some(Target::MediaInput { file, .. }) => file.channels,
            Some(Target::MediaOutput { recorder, .. }) => recorder.channels,
            _ => self.rt.as_ref().map_or(0, |rt| rt.channels),
        }
    }
}

fn assign(slots: &mut Vec<Slot>, infos: &mut Vec<StreamInfo>, targets: Vec<Option<Target>>, same_scope: bool) {
    let mut previous: Vec<_> = slots.drain(..).zip(infos.drain(..)).collect();
    for target in targets {
        let mut existing = None;
        if let Some(next) = target.as_ref().filter(|_| same_scope) {
            let found = previous.iter().position(|(slot, _)| slot.target.as_ref().is_some_and(|old| {
                old == next || old.media_id().is_some_and(|id| Some(id) == next.media_id())
            }));
            if let Some(index) = found { existing = Some(previous.remove(index)); }
        }
        let (mut slot, mut info) = existing.unwrap_or_default();
        if slot.target != target {
            match (&slot.target, &target) {
                (Some(Target::MediaInput { file: old, .. }), Some(Target::MediaInput { file, .. }))
                    if old.path == file.path && old.channels == file.channels && old.seek_serial == file.seek_serial && old.position_ms == file.position_ms => {
                        if let Some(endpoint) = &mut slot.media { endpoint.transport(file); }
                    }
                _ => { slot = Slot::default(); info = StreamInfo::default(); }
            }
            slot.target = target.clone();
            info.target = target;
        }
        slots.push(slot);
        infos.push(info);
    }
}

/// Look for streams that failed or stopped delivering, and close them so they
/// are opened again.
fn watch(slots: &mut [Slot], infos: &mut [StreamInfo], dt: f32) {
    for (slot, info) in slots.iter_mut().zip(infos) {
        info.diagnostics.last_event_ms = slot.last_event.map(|when| when.elapsed().as_millis() as u64);
        let Some(rt) = &slot.rt else { continue; };
        let stats = &mut info.diagnostics;
        let before = (stats.xruns, stats.underruns, stats.overwritten_frames, stats.warnings, stats.discarded_frames);
        let mut buffer = rt.buf.lock().unwrap();
        if let Some(port) = &buffer.port {
            port.heartbeat(info);
            port.collect(&mut info.diagnostics);
        }
        let stats = &mut info.diagnostics;
        info.dropouts += stats.underruns - before.1;
        stats.underruns += std::mem::take(&mut buffer.underruns);
        stats.missing_frames += std::mem::take(&mut buffer.missing);
        stats.overwritten_frames += std::mem::take(&mut buffer.overwritten);
        stats.discarded_frames += std::mem::take(&mut buffer.discarded);
        stats.depth_frames = buffer.total_depth().round() as usize;
        stats.target_frames = buffer.depth(0.5).round() as usize;
        stats.capacity_frames = buffer.capacity() - TAPS;
        stats.drift_ppm = (-buffer.drift * 1_000_000.0).round() as i32;
        info.dropouts += std::mem::take(&mut buffer.dropouts);
        drop(buffer);
        if before != (stats.xruns, stats.underruns, stats.overwritten_frames, stats.warnings, stats.discarded_frames) {
            slot.last_event = Some(Instant::now());
            stats.last_event_ms = Some(0);
        }
        let moved = info.frames.saturating_sub(slot.seen);
        slot.seen = info.frames;
        slot.silent = if moved > 0 { 0.0 } else { slot.silent + dt };
        let gone = if info.state == StreamState::Failed {
            true
        } else if slot.silent >= SILENT_LIMIT && !(cfg!(windows) && matches!(slot.target, Some(Target::System | Target::Application(_)))) {
            info.error = match &slot.target {
                #[cfg(all(windows, feature = "windows-asio"))]
                Some(Target::Device(id)) if id.starts_with("asio:") && info.frames == 0 => {
                    "ASIO 驱动已打开，但没有返回音频帧。".into()
                }
                _ => "the device stopped delivering audio".into(),
            };
            true
        } else {
            false
        };
        if gone {
            slot.failed(info);
        }
    }
}

/// ASIO input and output for one UID share a driver instance. Holding its
/// other lease can otherwise make a recovered direction reuse the old topology.
#[cfg(all(windows, feature = "windows-asio"))]
fn recover_asio_groups(
    sources: &mut [Slot], source_info: &mut [StreamInfo],
    monitors: &mut [Slot], monitor_info: &mut [StreamInfo],
) {
    let mut groups = std::collections::BTreeMap::new();
    for slot in sources.iter_mut().chain(monitors.iter_mut()) {
        if !std::mem::take(&mut slot.asio_recover_group) { continue; }
        let Some(uid) = slot.asio_uid() else { continue };
        let DeviceRetry::After(when) = slot.retry else { continue };
        let group = groups.entry(uid.to_owned()).or_insert((when, slot.failures));
        group.0 = group.0.max(when);
        group.1 = group.1.max(slot.failures);
    }
    if groups.is_empty() { return; }
    for (slot, info) in sources.iter_mut().zip(source_info).chain(monitors.iter_mut().zip(monitor_info)) {
        let Some((when, failures)) = slot.asio_uid().and_then(|uid| groups.get(uid)).copied() else { continue };
        if slot.rt.is_some() || slot.opening {
            slot.rt = None;
            slot.opening = false;
            slot.ticket = 0;
            info.ticket = 0;
            info.state = StreamState::Failed;
            info.error = "ASIO 拓扑已变化，正在重新连接同一驱动的音频流。".into();
            info.diagnostics.last_error.clone_from(&info.error);
            slot.last_event = Some(Instant::now());
            info.latency = None;
        }
        let deadline = match slot.retry { DeviceRetry::After(old) => old.max(when), DeviceRetry::Ready => when };
        slot.retry = DeviceRetry::After(deadline);
        slot.failures = slot.failures.max(failures);
    }
}

/// Open the devices that should be running and are not.
fn reopen(
    slots: &mut [Slot],
    side: Side,
    with_input: bool,
    engine_rate: u32,
    opener: &Sender<Cmd>,
    shared: &Arc<Mutex<Shared>>,
    tickets: &AtomicU64,
    streams: &mut Vec<thread::JoinHandle<()>>,
    #[cfg(windows)] bridge: Option<&crate::virtual_audio::BridgeAccess>,
) {
    for (index, slot) in slots.iter_mut().enumerate() {
        let Some(target) = &slot.target else { continue };
        if target.media_id().is_some() || slot.rt.is_some() || slot.opening {
            continue;
        }
        if !slot.retry.ready(Instant::now()) {
            continue;
        }
        slot.opening = true;
        slot.ticket = tickets.fetch_add(1, Ordering::Relaxed) + 1;
        let ticket = slot.ticket;
        let target = target.clone();
        {
            let mut state = shared.lock().unwrap();
            let infos = match side { Side::Source => &mut state.sources, Side::Monitor => &mut state.monitors };
            infos[index].ticket = ticket;
        }
        let shared = Arc::clone(shared);
        let opener = opener.clone();
        #[cfg(windows)]
        let bridge = bridge.cloned();
        // If the thread cannot be started the place is simply looked at again
        // on the next tick.
        match thread::Builder::new()
            .name("audio-open".into())
            .spawn(move || {
                let held = match open(
                    side, &target, with_input, engine_rate,
                    #[cfg(windows)]
                    bridge.as_ref(),
                ) {
                    Ok(Opened { stream, handle }) => {
                        let live = Arc::clone(&handle.live);
                        // The engine is told first. An answer that is not wanted
                        // any more is dropped there, and that lets go of the stream.
                        let _ = opener.send(Cmd::Opened { side, index, ticket, result: Ok(handle) });
                        Some((stream, live))
                    }
                    Err(err) => {
                        let _ = opener.send(Cmd::Opened { side, index, ticket, result: Err(err) });
                        None
                    }
                };
                // The stream stays open on this thread until the engine lets go
                // of what it was given; then it is closed here.
                if let Some((stream, live)) = held {
                    let mut failure = None;
                    while live.load(Ordering::Relaxed) {
                        if failure.is_none() {
                            failure = match &stream {
                                DeviceStream::Network(s) => s.error(),
                                DeviceStream::Physical { errors, .. } => errors.try_recv().ok().map(|error| error.to_string()),
                                #[cfg(all(windows, feature = "windows-legacy-io"))]
                                DeviceStream::Legacy { _stream } => _stream.error(),
                                #[cfg(any(windows, target_os="linux"))]
                                DeviceStream::Native { _stream } => _stream.error(),
                                #[cfg(target_os = "macos")]
                                DeviceStream::Native { .. } => None,
                            };
                        }
                        #[cfg(all(windows, feature = "windows-asio"))]
                        if let DeviceStream::Physical { asio_lease: Some(lease), .. } = &stream {
                            if failure.is_some() { lease.store(false, Ordering::Release); }
                            if !lease.load(Ordering::Acquire) && failure.is_none() {
                                failure = Some("ASIO 驱动正在重新连接。".into());
                            }
                        }
                        if let Some(error) = failure.as_ref() {
                            let mut state = shared.lock().unwrap();
                            let list = match side { Side::Source => &mut state.sources, Side::Monitor => &mut state.monitors };
                            if let Some(info) = list.iter_mut().find(|info| info.ticket == ticket) {
                                // If the first exchange fails immediately, let Opened be processed
                                // first so it cannot overwrite the stream's error.
                                if !info.state.accepts_callbacks() {
                                    drop(state);
                                    thread::sleep(TICK);
                                    continue;
                                }
                                info.state = StreamState::Failed;
                                info.error = error.clone();
                            }
                            break;
                        }
                        thread::sleep(TICK);
                    }
                    #[cfg(all(windows, feature = "windows-asio"))]
                    if let DeviceStream::Physical { asio_lease: Some(_), .. } = &stream {
                        asio::close_stream(stream);
                        return;
                    }
                    drop(stream);
                }
            })
        {
            Ok(worker) => streams.push(worker),
            Err(_) => slot.opening = false,
        }
    }
}

// --- mixing ------------------------------------------------------------------

/// A single source needs only its sinc lookahead before the mixer. Keep an
/// established capture clock when adding inputs, so opening another source
/// cannot interrupt a live one. Multi-input starts retain the timer clock.
#[derive(Default)]
struct MixClock {
    capture: Option<(u64, u64, Instant)>, // stream ticket, frames written, last delivery
    fallback: bool,
}

#[derive(Clone, Copy)]
struct CapturePace {
    source: usize,
    block: f64, // largest capture block in mixer frames
    rate: u32,
}

impl MixClock {
    #[cfg(test)]
    fn schedule(&mut self, sources: &[Slot], now: Instant, timed: usize) -> (usize, Option<CapturePace>) {
        let candidates: Vec<_> = sources.iter().enumerate()
            .filter(|(_, slot)| slot.target.as_ref().is_some_and(|target| target.media_id().is_none()))
            .map(|(index, _)| index).collect();
        self.schedule_from(sources, now, timed, &candidates)
    }

    fn schedule_from(&mut self, sources: &[Slot], now: Instant, timed: usize, candidates: &[usize]) -> (usize, Option<CapturePace>) {
        self.fallback = false;
        let candidates = || candidates.iter().map(|&index| (index, &sources[index]));
        let live_clock = self.capture.and_then(|(ticket, _, _)| candidates()
            .find(|(_, slot)| slot.ticket == ticket && slot.rt.is_some()));
        let clock = live_clock.or_else(|| {
            let mut assigned = candidates();
            let first = assigned.next()?;
            if assigned.next().is_none() { return Some(first); }
            #[cfg(windows)]
            if candidates().all(|(_, slot)| matches!(slot.target, Some(Target::Virtual { .. }))) {
                return candidates().find(|(_, slot)| slot.rt.is_some());
            }
            None
        });
        let Some((source, slot, rt)) = clock.and_then(|(i, s)| s.rt.as_ref().map(|rt| (i, s, rt))) else {
            self.capture = None;
            return (timed, None);
        };
        let mut buf = rt.buf.lock().unwrap();
        buf.wake_mixer.get_or_insert_with(thread::current);
        if buf.block == 0.0 { return (timed, None); }

        let (ticket, written, last) = self.capture.get_or_insert((slot.ticket, buf.written, now));
        if *ticket != slot.ticket || *written != buf.written {
            (*ticket, *written, *last) = (slot.ticket, buf.written, now);
        }
        let block = buf.block / buf.step;
        let deadline = buf.block / buf.writer_rate + BUFFER_HEADROOM;
        let frames = if now.duration_since(*last).as_secs_f64() > deadline || buf.jump || (buf.starved && buf.fade > 0.0) {
            // A missing callback must not freeze the graph or effect tails.
            // Normal reads fade to silence and count the loss once.
            self.fallback = true;
            timed
        } else {
            buf.ready_frames()
        };
        (frames, Some(CapturePace { source, block, rate: rt.sample_rate }))
    }
}

#[derive(Clone, Copy)]
struct OutputPace {
    index: usize,
    block: f64,
}

/// Keep the designated playback queue at a fixed lead. The output callback
/// consumes frames at its own rate and wakes the producer; queue demand, not
/// wall time, then advances the graph. Opening or stalled outputs cannot halt
/// the other routes.
#[derive(Default)]
struct OutputClock {
    ticket: Option<u64>,
    callbacks: u64,
    last_delivery: Option<Instant>,
    coasted: usize,
    driving: bool,
}

impl OutputClock {
    fn schedule(&mut self, selected: Option<usize>, monitors: &[Slot], now: Instant)
        -> (Option<(usize, OutputPace)>, Option<usize>)
    {
        let selected = selected.and_then(|index| {
            let slot = monitors.get(index)?;
            Some((index, slot.ticket, slot.rt.as_ref()?))
        });
        let ticket = selected.map(|(_, ticket, _)| ticket);
        if self.ticket != ticket {
            if let Some(old) = self.ticket.and_then(|ticket| monitors.iter().find(|slot| slot.ticket == ticket))
                .and_then(|slot| slot.rt.as_ref()) {
                let mut buffer = old.buf.lock().unwrap();
                buffer.output_wake = None;
                buffer.set_wake(false);
            }
            *self = Self { ticket, ..Self::default() };
        }
        let Some((index, _, rt)) = selected else { return (None, None); };
        let mut buf = rt.buf.lock().unwrap();
        buf.output_wake.get_or_insert_with(thread::current);
        buf.set_wake(true);
        if self.callbacks != buf.played {
            self.callbacks = buf.played;
            if !self.driving && self.last_delivery.is_some() {
                buf.deliver();
            }
            self.last_delivery = Some(now);
            self.coasted = 0;
        }
        let Some(last_delivery) = self.last_delivery else { return (None, Some(index)); };
        let elapsed = now.duration_since(last_delivery).as_secs_f64();
        let timeout = (3.0 * buf.block / buf.writer_rate).max(0.050);
        if elapsed > timeout {
            if self.driving {
                // Prime just this sink with silence (including sinc history).
                // Refilling its entire lead from the graph on reconnection
                // would drain the live sources and interrupt unrelated sinks.
                for channel in &mut buf.chans { channel.fill(0.0); }
                buf.last_signal.fill(None);
                if let Some(port) = &buf.port { port.suspend(); }
                buf.pos = (buf.written as f64 - buf.output_lead()).max(BEHIND as f64);
                buf.last.fill(0.0);
                buf.drift = 0.0;
                buf.jump = false;
                buf.starved = true;
                buf.fade = 0.0;
            }
            self.driving = false;
            return (None, Some(index));
        }
        self.driving = true;
        buf.drift = 0.0;
        let depth = buf.total_depth();
        let frames = ((buf.output_lead() - depth).ceil() as usize).min(buf.writer_rate as usize / 4);
        let pace = OutputPace { index, block: buf.block };
        // The loss timeout exceeds peer headroom. After one expected
        // callback period, advance independent routes on elapsed time.
        // Count only the new deficit (control wakes can be back-to-back).
        // Allow at most one callback of extra queue, within the peer reserve.
        // Its next read repays that advance through ordinary queue demand.
        // Include the missed period itself: otherwise each outage depletes
        // the peer by another block before its drift servo can catch up.
        let due = (elapsed * buf.writer_rate) as usize;
        let advance = if due < buf.block as usize {
            0
        } else if self.coasted == 0 {
            // A watchdog wake just before a slightly late callback should
            // feed the master one normal block, not skip it due to jitter.
            buf.block as usize
        } else {
            due.saturating_sub(self.coasted)
        }.min(buf.writer_rate as usize / 4);
        if advance > frames {
            self.coasted += advance;
            let limit = (buf.output_lead() + buf.block + 1.0).min((buf.capacity() - TAPS) as f64);
            let skip = depth + advance as f64 > limit;
            return (Some((advance, pace)), skip.then_some(index));
        }
        (Some((frames, pace)), None)
    }
}

#[derive(Default)]
struct Mixer {
    inputs: Vec<f32>,
    offsets: Vec<usize>,
    widths: Vec<usize>,
    flow: flow::Flow,
    telemetry: telemetry::Telemetry,
    playback: Vec<f32>,
    source_drop: Vec<u64>,
    mon_peak: Vec<Vec<f32>>,
    mon_drop: Vec<u64>,
    output_pace: Option<OutputPace>,
    suspended_output: Option<usize>,
}

#[cfg(test)]
fn mix(sources: &[Slot], monitors: &[Slot], graph: &Graph, mixer: &mut Mixer, frames: usize, dt: f32, pace: Option<CapturePace>) {
    mixer.flow.prepare(graph, monitors.len());
    mix_route(sources, monitors, graph, mixer, frames, dt, pace, None);
}

fn mix_route(sources: &[Slot], monitors: &[Slot], graph: &Graph, mixer: &mut Mixer, frames: usize, dt: f32, pace: Option<CapturePace>, route: Option<&Route>) {
    let mut stride = 0;
    mixer.offsets.clear();
    mixer.widths.clear();
    for (index, slot) in sources.iter().enumerate() {
        let channels = if route.is_some_and(|route| !route.sources[index]) { 0 } else { slot.channels() };
        mixer.offsets.push(stride);
        mixer.widths.push(channels);
        stride += channels;
    }
    mixer.inputs.clear();
    mixer.inputs.resize(frames * stride, 0.0);
    mixer.source_drop.clear();
    mixer.source_drop.resize(sources.len(), 0);
    for (index, slot) in sources.iter().enumerate() {
        if route.is_some_and(|route| !route.sources[index]) { continue; }
        let from = mixer.offsets[index];
        if let Some(file) = &slot.media {
            if frames > 0 { file.read(&mut mixer.inputs[from..], stride, frames); }
            continue;
        }
        let Some(rt) = &slot.rt else { continue; };
        let mut buffer = rt.buf.lock().unwrap();
        buffer.set_wake(pace.is_some_and(|clock| clock.source == index));
        if pace.is_some_and(|clock| clock.source == index) {
            buffer.drift = 0.0;
            buffer.peer = PeerBlock::None;
        } else {
            buffer.wake_mixer = None;
            let block = pace.map(|clock| clock.block).or(mixer.output_pace.map(|clock| clock.block));
            buffer.peer = block.map_or(PeerBlock::None, |block| PeerBlock::Reads(block * buffer.step));
            buffer.steer(if block.is_some() { frames as f32 / mixer.flow.rate() as f32 } else { dt });
        }
        if frames > 0 { buffer.read(&mut mixer.inputs[from..], frames, stride); }
        #[cfg(all(windows, feature = "windows-asio"))]
        if frames > 0 {
            for &channel in &slot.blocked_lanes {
                for sample in mixer.inputs[from + channel..].iter_mut().step_by(stride) { *sample = 0.0; }
            }
        }
        mixer.source_drop[index] = buffer.dropouts;
    }

    // Resolve graph changes off the Core Audio/CPAL callbacks. In particular,
    // an effect processes its block with no stream buffer locked.
    let input = flow::Input { samples: &mixer.inputs, stride, offsets: &mixer.offsets, widths: &mixer.widths };
    mixer.flow.render_route(graph, &input, frames, route);
    if route.is_none_or(|route| route.bus) {
        mixer.telemetry.record(graph.scope, mixer.flow.bus(), graph.out_channels, graph.master, frames);
    }

    mixer.mon_peak.resize_with(monitors.len(), Vec::new);
    mixer.mon_drop.resize(monitors.len(), 0);
    for (index, slot) in monitors.iter().enumerate() {
        if route.is_some_and(|route| !route.monitors[index]) { continue; }
        let peaks = &mut mixer.mon_peak[index];
        peaks.clear();
        mixer.mon_drop[index] = 0;
        let channels = slot.channels();
        if channels == 0 { continue; }
        mixer.playback.clear();
        mixer.playback.resize(frames * channels, 0.0);
        mixer.flow.monitor(graph, &input, index, channels, &mut mixer.playback);
        peaks.resize(channels, 0.0);
        for frame in mixer.playback.chunks_exact_mut(channels) {
            for (peak, sample) in peaks.iter_mut().zip(frame) {
                if !sample.is_finite() { *sample = 0.0; }
                *peak = peak.max(sample.abs());
            }
        }
        if let Some(recorder) = &slot.media { recorder.write(&mixer.playback); continue; }
        let Some(rt) = &slot.rt else { continue; };
        let mut buffer = rt.buf.lock().unwrap();
        // A device clock is identified by the endpoint, never merely by an
        // equal nominal rate. App taps and other devices may drift apart.
        if mixer.suspended_output == Some(index) {
            mixer.mon_drop[index] = buffer.dropouts;
            continue;
        }
        buffer.peer = pace.map_or_else(|| mixer.output_pace.filter(|clock| index != clock.index)
            .map_or(PeerBlock::None, |clock| PeerBlock::Writes(clock.block)), |clock| {
            #[cfg(windows)]
            if matches!((&sources[clock.source].target, &slot.target),
                (Some(Target::Virtual { id: source, .. }), Some(Target::Virtual { id: output, .. }))
                    if source == output && clock.rate == rt.sample_rate) {
                return PeerBlock::SharedBridgeClock;
            }
            let same_device = matches!((&sources[clock.source].target, &slot.target),
                (Some(Target::Device(a)), Some(Target::Device(b))) if a == b && clock.rate == rt.sample_rate);
            if same_device { PeerBlock::None } else { PeerBlock::Writes(clock.block) }
        });
        for frame in mixer.playback.chunks_exact(rt.channels) {
            buffer.push(frame);
        }
        buffer.deliver();
        mixer.mon_drop[index] = buffer.dropouts;
    }
}

// --- meters ------------------------------------------------------------------

/// One meter and how long its marker has held.
#[derive(Clone, Default)]
struct Meter {
    level: Level,
    age: f32,
}

/// Each channel retains the largest sample across *all* mixer blocks until
/// the next report. Neither a quiet block nor an empty capture tick erases it.
#[derive(Default)]
struct PeakWindow {
    peaks: Vec<f32>,
    meters: Vec<Meter>,
}

impl PeakWindow {
    fn observe(&mut self, samples: &[f32], stride: usize, offset: usize, width: usize, gain: f32) {
        self.peaks.resize(width, 0.0);
        if width == 0 || gain == 0.0 { return; }
        for frame in samples.chunks_exact(stride) {
            for (peak, &v) in self.peaks.iter_mut().zip(&frame[offset..]) {
                if v.is_finite() { *peak = peak.max((v * gain).abs()); }
            }
        }
    }

    fn publish(&mut self, dt: f32, levels: &mut Vec<Level>) {
        self.meters.resize(self.peaks.len(), Meter::default());
        levels.clear();
        levels.extend(self.meters.iter_mut().zip(&mut self.peaks).map(|(meter, peak)| {
            step_meter(meter, std::mem::take(peak), dt);
            meter.level
        }));
    }
}

fn step_capture(slot: &mut Slot, info: &mut StreamInfo, dt: f32) {
    slot.capture_meters.resize(info.pending.len(), Meter::default());
    info.levels.resize(info.pending.len(), Level::default());
    for ((meter, level), peak) in slot.capture_meters.iter_mut().zip(&mut info.levels).zip(&mut info.pending) {
        if slot.rt.is_some() || slot.media.is_some() { step_meter(meter, *peak, dt); }
        else { *meter = Meter::default(); }
        *level = meter.level;
        *peak = 0.0;
    }
}

/// Move one meter along by what it saw since the last time.
fn step_meter(meter: &mut Meter, peak: f32, dt: f32) {
    let peak = peak.abs().min(1.0);
    let level = &mut meter.level;
    // The bar falls at a steady pace and never below what it sees now.
    level.peak = peak.max(level.peak - METER_FALL * dt).max(0.0);
    // The clip light comes on fully at full scale and fades from there.
    if peak >= 1.0 {
        level.clip = 1.0;
    } else {
        level.clip = (level.clip - CLIP_FADE * dt).max(0.0);
    }
    // The marker is solid on a peak that just came, dims while it holds, and
    // fades away entirely once it lets go.
    let faded = (level.mark - HOLD_FADE * dt).max(0.0);
    if peak > level.hold {
        // a new peak: the marker jumps up and holds it, all the way to the
        // top while the clip light is still bright
        level.hold = if level.clip > CLIP_HOLD_FULL { 1.0 } else { peak };
        level.mark = 1.0;
        meter.age = 0.0;
    } else {
        meter.age += dt;
        if meter.age >= HOLD_TIME {
            level.hold = (level.hold - HOLD_FALL * dt).max(0.0);
            level.mark = faded;
        } else {
            level.mark = faded.max(HOLD_FLOOR);
        }
    }
}

// --- the buffer between a stream and the mixer -------------------------------

/// A windowed sinc resampling kernel, held as a table. Every row holds the
/// taps for one of the phases between two samples; the two nearest rows are
/// blended for the phase a reader needs.
struct Kernel {
    taps: Vec<f32>,
}

impl Kernel {
    fn for_step(step: f64) -> Arc<Self> {
        static FULL_BAND: std::sync::OnceLock<Arc<Kernel>> = std::sync::OnceLock::new();
        if step <= 1.0 {
            Arc::clone(FULL_BAND.get_or_init(|| Arc::new(Kernel::new(0.5))))
        } else {
            static FILTERS: Mutex<Vec<(u64, std::sync::Weak<Kernel>)>> = Mutex::new(Vec::new());
            let mut filters = FILTERS.lock().unwrap();
            filters.retain(|(_, kernel)| kernel.strong_count() != 0);
            let key = step.to_bits();
            if let Some(kernel) = filters.iter().find(|entry| entry.0 == key).and_then(|entry| entry.1.upgrade()) {
                return kernel;
            }
            let kernel = Arc::new(Kernel::new(0.5 / step));
            filters.push((key, Arc::downgrade(&kernel)));
            kernel
        }
    }

    /// `cutoff` is the edge of what passes, as a share of the rate the signal
    /// is read at (half of it is the most that makes sense).
    fn new(cutoff: f64) -> Self {
        // What passes reaches from `-cutoff` to `+cutoff`, so the low-pass is
        // twice as wide as its edge. A narrower one would take the top of the
        // audible range with it.
        let band = (2.0 * cutoff.min(0.5)) as f32;
        let mut taps = Vec::with_capacity((PHASES + 1) * TAPS);
        for phase in 0..=PHASES {
            let centre = phase as f32 / PHASES as f32;
            let row: Vec<f32> = (0..TAPS)
                .map(|k| {
                    let t = k as f32 - BEHIND as f32 - centre;
                    sinc(band * t) * band * kaiser(t)
                })
                .collect();
            // Every row adds up to one, so a steady signal comes out unchanged.
            let sum: f32 = row.iter().sum();
            taps.extend(row.iter().map(|v| v / sum));
        }
        Self { taps }
    }

    /// The taps for a whole phase.
    fn row(&self, phase: usize) -> &[f32] {
        &self.taps[phase * TAPS..][..TAPS]
    }
}

fn sinc(x: f32) -> f32 {
    if x == 0.0 {
        1.0
    } else {
        let angle = std::f32::consts::PI * x;
        angle.sin() / angle
    }
}

/// The Kaiser window `TAPS` samples wide.
fn kaiser(t: f32) -> f32 {
    let u = t / (TAPS as f32 / 2.0);
    bessel(KAISER_BETA * (1.0 - u * u).max(0.0).sqrt()) / bessel(KAISER_BETA)
}

/// The modified Bessel function of the first kind, order zero.
fn bessel(x: f32) -> f32 {
    let (mut term, mut sum) = (1.0f32, 1.0f32);
    for n in 1..50 {
        term *= (x / (2.0 * n as f32)).powi(2);
        sum += term;
    }
    sum
}

/// Bursts at the mixer end of a buffer, in writer frames. A timer or a
/// phase-locked peer needs no reserve for independent callback phases.
#[derive(Clone, Copy, Default)]
enum PeerBlock {
    #[default]
    None,
    #[cfg(windows)]
    SharedBridgeClock,
    Reads(f64),
    Writes(f64),
}

/// A buffer between a writer that runs at its own pace and the mixer.
struct Elastic {
    #[cfg(all(windows, feature = "windows-asio"))]
    asio_lease: Option<std::sync::Weak<AtomicBool>>,
    port: Option<Arc<Port>>,
    transfer: Vec<f32>,
    last_signal: Vec<Option<u64>>,
    fade_step: f32,
    recent_block: f64,
    recent_frames: f64,
    overwritten: u64,
    discarded: u64,
    held_at: Option<u64>,
    missing: u64,
    underruns: u64,
    recovering: bool,
    /// The samples of every channel, twice over: the second copy lets a run
    /// of taps be read without wrapping.
    chans: Vec<Vec<f32>>,
    kernel: Arc<Kernel>,
    writer_rate: f64,
    /// How many frames the writer has written.
    written: u64,
    /// Where the reader is, counted in frames of the writer.
    pos: f64,
    /// Frames the writer adds per frame of the mixer.
    step: f64,
    /// Scheduling headroom and kernel lookahead, in frames of the writer.
    margin: f64,
    block: f64,
    /// Set only on the capture buffer pacing this mixer. Set/read under the
    /// same lock as the samples so a notification cannot outrun a write.
    wake_mixer: Option<thread::Thread>,
    output_wake: Option<thread::Thread>,
    played: u64,
    peer: PeerBlock,
    /// How much faster or slower than its step the reader runs.
    drift: f32,
    /// Set while the buffer holds too little to be read from.
    starved: bool,
    /// How much of the level is let through while the sound fades in or out.
    fade: f32,
    /// The last frame that was read, kept to let the sound out softly.
    last: Vec<f32>,
    /// Set while the buffer holds too much: the reader fades out, then jumps.
    jump: bool,
    dropouts: u64,
}

impl Elastic {
    fn latency(&self) -> Option<latency::StreamBuffer> {
        (self.block > 0.0).then(|| latency::StreamBuffer {
            callback_ms:self.block * 1000.0 / self.writer_rate,
            ring_ms:self.depth(0.5) * 1000.0 / self.writer_rate,
            lookahead_ms:(AHEAD + 1) as f64 * 1000.0 / self.writer_rate,
            ..Default::default()
        })
    }
    /// `step` is the rate of the writer over the rate of the reader;
    /// `writer_rate` is the rate of the writer.
    fn new(channels: usize, step: f64, writer_rate: f64) -> Self {
        let margin = (AHEAD + 1) as f64 + (BUFFER_HEADROOM * writer_rate).ceil();
        let capacity = CAP.max((margin as usize + TAPS + 8192 * step.max(1.0).ceil() as usize).next_power_of_two()).min(65536);
        Self {
            #[cfg(all(windows, feature = "windows-asio"))]
            asio_lease: None,
            port: None,
            transfer: Vec::new(),
            last_signal: vec![None; channels],
            fade_step: (1.0 / (FADE_SECONDS * writer_rate / step).round().max(1.0)) as f32,
            recent_block: 0.0,
            recent_frames: 0.0,
            overwritten: 0,
            discarded: 0,
            held_at: None,
            missing: 0,
            underruns: 0,
            recovering: false,
            chans: vec![vec![0.0; 2 * capacity]; channels],
            kernel: Kernel::for_step(step),
            writer_rate,
            written: 0,
            pos: BEHIND as f64,
            step,
            margin,
            block: 0.0,
            wake_mixer: None,
            output_wake: None,
            played: 0,
            peer: PeerBlock::None,
            drift: 0.0,
            starved: true,
            fade: 0.0,
            last: vec![0.0; channels],
            jump: false,
            dropouts: 0,
        }
    }

    fn width(&self) -> usize {
        self.chans.len()
    }

    fn capacity(&self) -> usize { self.chans[0].len() / 2 }

    fn observe_callback(&mut self, frames: usize, side: Side) {
        let block = match side {
            Side::Source => frames as f64,
            Side::Monitor => (frames as f64 * self.step).ceil(),
        };
        self.recent_block = self.recent_block.max(block);
        self.recent_frames += block;
        self.block = self.block.max(block);
        if self.recent_frames >= self.writer_rate * 5.0 {
            self.block = self.recent_block;
            self.recent_frames = 0.0;
            self.recent_block = 0.0;
        }
    }

    /// A read must finish its whole request. An independent producer also
    /// sweeps through all callback phases: reserve its mean (half) block
    /// for steering and a whole block when priming from an unknown phase.
    fn output_lead(&self) -> f64 {
        (self.margin + 2.0 * self.block).min((self.capacity() - TAPS) as f64)
    }

    fn depth(&self, producer_share: f64) -> f64 {
        if self.output_wake.is_some() {
            return self.output_lead();
        }
        if self.wake_mixer.is_some() {
            return (AHEAD + 1) as f64;
        }
        let (request, batch) = match self.peer {
            PeerBlock::None => (self.block, 0.0),
            #[cfg(windows)]
            PeerBlock::SharedBridgeClock => (self.block, 0.0),
            PeerBlock::Writes(batch) => (self.block, batch),
            PeerBlock::Reads(request) => (request.ceil(), self.block),
        };
        (self.margin + request + batch * producer_share).min((self.capacity() - TAPS) as f64)
    }

    fn ready_frames(&self) -> usize {
        // At a fractional position the kernel uses floor(pos) + AHEAD, so
        // every position strictly below `written - AHEAD` is readable.
        (((self.written as f64 - AHEAD as f64 - self.pos) / self.step).ceil() as usize).min((self.writer_rate / self.step) as usize / 4)
    }

    fn push(&mut self, frame: &[f32]) {
        let capacity = self.capacity();
        if self.written as f64 - self.pos >= (capacity - TAPS) as f64 {
            // Until it repositions, the reader fades from its cached frame;
            // keep recording the live tail rather than replaying stale audio.
            self.jump = true;
            self.overwritten += 1;
        }
        let at = (self.written as usize) & (capacity - 1);
        for ((channel, signal), &sample) in self.chans.iter_mut().zip(&mut self.last_signal).zip(frame) {
            let sample = if sample.is_finite() { sample } else { 0.0 };
            if sample != 0.0 { *signal = Some(self.written); }
            channel[at] = sample;
            channel[at + capacity] = sample;
        }
        self.written += 1;
    }

    /// Move the reading speed a little towards what keeps the buffer at the
    /// depth it should have.
    fn steer(&mut self, dt: f32) {
        #[cfg(windows)]
        if matches!(self.peer, PeerBlock::SharedBridgeClock) {
            self.drift = 0.0;
            return;
        }
        if self.output_wake.is_some() {
            self.drift = 0.0;
            return;
        }
        if self.starved || self.fade < 1.0 {
            return;
        }
        let depth = self.total_depth();
        // Above the wanted depth the reader speeds up, below it it slows down.
        let target = self.depth(0.5);
        let error = ((target - depth) / target) as f32;
        let wanted = (error * DRIFT_GAIN).clamp(-DRIFT_LIMIT, DRIFT_LIMIT);
        self.drift += (wanted - self.drift) * (dt / DRIFT_SMOOTH).min(1.0);
    }

    /// Read `frames` frames into `out`, whose channels sit `stride` apart.
    fn read(&mut self, out: &mut [f32], frames: usize, stride: usize) {
        let prefill = self.depth(1.0);
        let capacity = self.capacity();
        for n in 0..frames {
            let depth = self.written as f64 - self.pos;
            // A buffer that was empty waits until it holds what it should.
            if self.starved && !self.jump && self.fade == 0.0 && depth >= prefill {
                self.starved = false;
                self.recovering = false;
                if self.wake_mixer.is_none() {
                    self.pos = self.written as f64 - prefill;
                }
            }
            let quiet = self.jump || self.starved || self.pos.floor() + AHEAD as f64 >= self.written as f64;
            if quiet && !self.starved {
                self.starved = true;
                self.recovering = true;
                self.dropouts += 1;
                if !self.jump { self.underruns += 1; }
                self.drift = 0.0;
            }
            let base = n * stride;
            if quiet {
                if self.recovering { self.missing += 1; }
                for (ch, last) in self.last.iter().enumerate() {
                    out[base + ch] = last * self.fade;
                }
                self.fade -= self.fade_step;
                if self.fade <= 0.0 {
                    self.fade = 0.0;
                    if self.jump {
                        self.jump = false;
                        let live_depth = if self.wake_mixer.is_some() {
                            ((AHEAD + 1) as f64 + self.block).min((capacity - TAPS) as f64)
                        } else { prefill };
                        self.pos = self.written as f64 - live_depth;
                    }
                }
                continue;
            }
            let i = self.pos.floor();
            let at = (self.pos - i) * PHASES as f64;
            let phase = at as usize;
            let between = (at - phase as f64) as f32;
            for ch in 0..self.chans.len() {
                let v = if self.last_signal[ch].is_none_or(|last| last + (BEHIND as u64) < i as u64) {
                    0.0
                } else if at == 0.0 && self.step <= 1.0 {
                    self.chans[ch][i as usize & (capacity - 1)]
                } else {
                    self.sample(ch, i as usize, phase, between)
                };
                self.last[ch] = v;
                out[base + ch] = v * self.fade;
            }
            self.pos += self.step * (1.0 - f64::from(self.drift));
            if self.fade < 1.0 {
                self.fade = (self.fade + self.fade_step).min(1.0);
            }
        }
    }

    #[cfg(test)]
    fn playback(&mut self, samples: &mut [f32], frames: usize, width: usize) {
        self.played += frames as u64;
        if let Some(mixer) = &self.output_wake { mixer.unpark(); }
        self.observe_callback(frames, Side::Monitor);
        self.steer((frames as f64 * self.step / self.writer_rate) as f32);
        self.read(samples, frames, width);
    }

    /// One channel at a whole frame `i`, `phase` of the way to the next one.
    fn sample(&self, ch: usize, i: usize, phase: usize, between: f32) -> f32 {
        let from = i.wrapping_sub(BEHIND) & (self.capacity() - 1);
        let x = &self.chans[ch][from..from + TAPS];
        let (a, b) = (self.kernel.row(phase), self.kernel.row(phase + 1));
        #[cfg(all(windows, target_arch = "x86_64"))]
        let (low, high) = sinc_dot_products(x, a, b);
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        let (low, high) = {
            let (mut low, mut high) = (0.0f32, 0.0f32);
            for ((v, a), b) in x.iter().zip(a).zip(b) {
                low += v * a;
                high += v * b;
            }
            (low, high)
        };
        low + (high - low) * between
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn sinc_dot_products(samples: &[f32], first: &[f32], second: &[f32]) -> (f32, f32) {
    use std::arch::x86_64::{_mm_add_ps, _mm_loadu_ps, _mm_mul_ps, _mm_setzero_ps, _mm_storeu_ps};

    // The window and both rows contain exactly TAPS samples.
    const { assert!(TAPS % 4 == 0); }
    // SAFETY: x86-64 guarantees SSE, and each unaligned load reads a four-float chunk.
    unsafe {
        let (mut low, mut high) = (_mm_setzero_ps(), _mm_setzero_ps());
        for ((samples, first), second) in samples
            .as_chunks::<4>()
            .0
            .iter()
            .zip(first.as_chunks::<4>().0)
            .zip(second.as_chunks::<4>().0)
        {
            let sample = _mm_loadu_ps(samples.as_ptr());
            low = _mm_add_ps(low, _mm_mul_ps(sample, _mm_loadu_ps(first.as_ptr())));
            high = _mm_add_ps(high, _mm_mul_ps(sample, _mm_loadu_ps(second.as_ptr())));
        }
        let (mut first_sums, mut second_sums) = ([0.0; 4], [0.0; 4]);
        _mm_storeu_ps(first_sums.as_mut_ptr(), low);
        _mm_storeu_ps(second_sums.as_mut_ptr(), high);
        (first_sums.iter().sum(), second_sums.iter().sum())
    }
}

// --- the streams -------------------------------------------------------------

impl Tap {
    fn capture(&mut self, data: &cpal::Data, format: SampleFormat) {
        if !self.live.load(Ordering::Relaxed) { return; }
        let start = Instant::now();
        let mut scratch = std::mem::take(&mut self.scratch);
        to_f32(format, data, &mut scratch);
        self.capture_samples(&scratch);
        self.report(start, scratch.len() / self.width());
        self.scratch = scratch;
    }

    fn playback(&mut self, data: &mut cpal::Data, format: SampleFormat) {
        let start = Instant::now();
        let frames = data.len() / self.width();
        let mut scratch = std::mem::take(&mut self.scratch);
        scratch.resize(data.len(), 0.0);
        if self.live.load(Ordering::Relaxed) { self.playback_samples(&mut scratch, false); }
        else { scratch.fill(0.0); }
        from_f32(format, data, &scratch);
        self.scratch = scratch;
        self.report(start, frames);
    }
}

/// Read the samples of a callback as floating point numbers from -1 to 1.
fn to_f32(format: SampleFormat, data: &cpal::Data, out: &mut Vec<f32>) {
    out.clear();
    match format {
        SampleFormat::F32 => out.extend(data.as_slice::<f32>().unwrap_or(&[])),
        SampleFormat::I16 => out.extend(
            data.as_slice::<i16>()
                .unwrap_or(&[])
                .iter()
                .map(|v| *v as f32 / 32768.0),
        ),
        SampleFormat::U16 => out.extend(
            data.as_slice::<u16>()
                .unwrap_or(&[])
                .iter()
                .map(|v| (*v as f32 - 32768.0) / 32768.0),
        ),
        SampleFormat::I24 => out.extend(data.as_slice::<cpal::I24>().unwrap_or(&[]).iter()
            .map(|sample| sample.inner() as f32 / 8_388_608.0)),
        SampleFormat::I32 => out.extend(data.as_slice::<i32>().unwrap_or(&[]).iter()
            .map(|sample| *sample as f32 / 2_147_483_648.0)),
        SampleFormat::F64 => out.extend(data.as_slice::<f64>().unwrap_or(&[]).iter()
            .map(|sample| *sample as f32)),
        _ => {}
    }
}

/// Write floating point numbers back in the format of a callback.
fn from_f32(format: SampleFormat, data: &mut cpal::Data, from: &[f32]) {
    let whole = |v: f32| v.clamp(-1.0, 1.0) * 32767.0;
    match format {
        SampleFormat::F32 => {
            if let Some(out) = data.as_slice_mut::<f32>() {
                for (v, s) in out.iter_mut().zip(from) {
                    *v = s.clamp(-1.0, 1.0);
                }
            }
        }
        SampleFormat::I16 => {
            if let Some(out) = data.as_slice_mut::<i16>() {
                for (v, s) in out.iter_mut().zip(from) {
                    *v = whole(*s) as i16;
                }
            }
        }
        SampleFormat::U16 => {
            if let Some(out) = data.as_slice_mut::<u16>() {
                for (v, s) in out.iter_mut().zip(from) {
                    *v = (whole(*s) + 32768.0) as u16;
                }
            }
        }
        SampleFormat::I24 => {
            if let Some(out) = data.as_slice_mut::<cpal::I24>() {
                for (value, sample) in out.iter_mut().zip(from) {
                    *value = cpal::I24::new((sample.clamp(-1.0, 1.0) * 8_388_607.0) as i32).unwrap_or_default();
                }
            }
        }
        SampleFormat::I32 => {
            if let Some(out) = data.as_slice_mut::<i32>() {
                for (value, sample) in out.iter_mut().zip(from) {
                    *value = (f64::from(sample.clamp(-1.0, 1.0)) * 2_147_483_647.0) as i32;
                }
            }
        }
        SampleFormat::F64 => {
            if let Some(out) = data.as_slice_mut::<f64>() {
                for (value, sample) in out.iter_mut().zip(from) {
                    *value = f64::from(sample.clamp(-1.0, 1.0));
                }
            }
        }
        _ => {}
    }
}

fn open(
    side: Side, target: &Target,
    _with_input: bool, engine_rate: u32,
    #[cfg(windows)] bridge: Option<&crate::virtual_audio::BridgeAccess>,
) -> Result<Opened, String> {
    match target {
        Target::Device(id) => {
            #[cfg(target_os = "macos")]
            if _with_input { crate::virtual_audio::input_permission(side == Side::Source)?; }
            let open_device = |device: &Device| match side {
                Side::Source => open_input(device, engine_rate),
                Side::Monitor => open_output(device, engine_rate),
            };
            #[cfg(all(windows, feature = "windows-legacy-io"))]
            if legacy_windows_device(id) {
                return open_callback_stream(side, target, engine_rate, bridge);
            }
            #[cfg(all(windows, not(feature = "windows-legacy-io")))]
            if legacy_windows_device(id) {
                return Err("此构建未包含 KS 或 MME 支持。".into());
            }
            #[cfg(all(windows, not(feature = "windows-asio")))]
            if id.starts_with("asio:") {
                return Err("此构建未包含 ASIO 支持。".into());
            }
            #[cfg(windows)]
            if id == if side == Side::Source { DEFAULT_INPUT } else { DEFAULT_OUTPUT } {
                let host = cpal::default_host();
                let device = if side == Side::Source { host.default_input_device() } else { host.default_output_device() }
                    .ok_or("当前没有 Windows 默认音频设备。")?;
                if device.id().ok().is_some_and(|id| crate::virtual_audio::owns_endpoint(&id)) {
                    return Err("Windows 默认端点是 cuttlefish 虚拟设备。请直接选择这台虚拟设备。".into());
                }
                return open_device(&device);
            }
            let id: cpal::DeviceId = id.parse().map_err(|_| "Invalid audio device ID".to_owned())?;
            #[cfg(all(windows, feature = "windows-asio"))]
            if id.host() == cpal::HostId::Asio {
                return asio::with_device(&id, |device, lease| {
                    let mut opened = open_device(device)?;
                    opened.handle.buf.lock().unwrap().asio_lease = Some(Arc::downgrade(&lease));
                    if let DeviceStream::Physical { asio_lease, .. } = &mut opened.stream {
                        *asio_lease = Some(lease);
                    }
                    Ok(opened)
                });
            }
            let host = cpal::host_from_id(id.host()).map_err(|err| err.to_string())?;
            let device = host.device_by_id(&id)
                .ok_or_else(|| "Reconnect this audio device or choose another one.".to_owned())?;
            open_device(&device)
        }
        Target::MediaInput { .. } | Target::MediaOutput { .. } => unreachable!("media has no device stream"),
        #[cfg(any(windows, target_os="macos", target_os="linux"))]
        Target::Network { .. } | Target::System | Target::Application(_) | Target::Virtual { .. } => {
            open_callback_stream(
                side, target, engine_rate,
                #[cfg(windows)]
                bridge,
            )
        }
        #[cfg(not(any(windows, target_os="macos", target_os="linux")))]
        Target::Network { .. } => open_callback_stream(side, target, engine_rate),
        #[cfg(not(any(windows, target_os="macos", target_os="linux")))]
        _ => Err("当前平台无法发布自定义系统端点。".into()),
    }
}

fn open_callback_stream(
    side: Side, target: &Target, engine_rate: u32,
    #[cfg(windows)] bridge: Option<&crate::virtual_audio::BridgeAccess>,
) -> Result<Opened, String> {
    #[cfg(any(windows, target_os="macos", target_os="linux"))]
    use crate::virtual_audio::Stream;
    let channels = match target {
        Target::Network { settings, .. } => settings.channels,
        Target::Virtual { channels, .. } => *channels,
        _ => 2,
    };
    // The Windows bridge clips after summing listeners. Other streams own their device output.
    let clip_output = !cfg!(windows) || !matches!(target, Target::Virtual { .. });
    let tap = Arc::new(Mutex::new(None::<Tap>));
    let on_frames = {
        let tap = Arc::clone(&tap);
        move |input: Option<&[f32]>, output: Option<&mut [f32]>| {
            let Ok(mut tap) = tap.try_lock() else {
                if let Some(output) = output { output.fill(0.0); }
                return;
            };
            let start = Instant::now();
            if let Some(input) = input {
                if let Some(tap) = tap.as_mut().filter(|tap| tap.live.load(Ordering::Relaxed)) {
                    tap.capture_samples(input);
                    tap.report(start, input.len() / tap.width());
                }
            }
            if let Some(output) = output {
                match tap.as_mut().filter(|tap| tap.live.load(Ordering::Relaxed)) {
                    Some(tap) => {
                        tap.playback_samples(output, clip_output);
                        tap.report(start, output.len() / tap.width());
                    }
                    None => output.fill(0.0),
                }
            }
        }
    };
    let (stream, channels, rate) = match target {
        Target::Network { settings, .. } => {
            let dir = if side == Side::Source {network::Direction::Receive} else {network::Direction::Send};
            let (stream, _, rate) = network::try_open(settings, dir, on_frames)?;
            (DeviceStream::Network(stream), channels, rate)
        }
        #[cfg(all(windows, feature = "windows-legacy-io"))]
        Target::Device(id) => {
            let (stream, channels, rate) = legacy_io::open(id, side == Side::Source, on_frames)?;
            (DeviceStream::Legacy { _stream: stream }, channels, rate)
        }
        #[cfg(any(windows, target_os="macos", target_os="linux"))]
        other => {
            let (stream, rate) = match other {
                Target::System => Stream::system(on_frames)?, Target::Application(id) => Stream::application(id,on_frames)?,
                #[cfg(any(target_os="macos", target_os="linux"))]
                Target::Virtual {id,format,..} => (Stream::bridge(*id,side==Side::Source,channels,*format,on_frames)?,format.sample_rate),
                #[cfg(windows)]
                Target::Virtual { id, format, .. } => {
                    let access = bridge.ok_or("此引擎未启用 Windows 虚拟设备发布。")?;
                    let stream = Stream::bridge(access, *id, side == Side::Source, channels, *format, on_frames)?;
                    (stream, format.sample_rate)
                }
                _ => unreachable!(),
            };
            (DeviceStream::Native { _stream: stream }, channels, rate)
        }
        #[cfg(not(any(windows, target_os="macos", target_os="linux")))]
        _ => unreachable!(),
    };
    let network_buffer = match &stream { DeviceStream::Network(stream) => Some(stream.buffer_observer()), _ => None };
    let (from, to) = match side {
        Side::Source => (f64::from(rate), f64::from(engine_rate)),
        Side::Monitor => (f64::from(engine_rate), f64::from(rate)),
    };
    let buf = Arc::new(Mutex::new(Elastic::new(channels, from / to, from)));
    let live = Arc::new(AtomicBool::new(true));
    let prepared = Tap::new(&mut buf.lock().unwrap(), &live);
    *tap.lock().unwrap() = Some(prepared);
    Ok(Opened { stream, handle: Handle {
        buf, channels, sample_rate: rate, network_buffer,
        live,
    } })
}

fn open_input(device: &Device, engine_rate:u32) -> Result<Opened, String> {
    let supported = device.default_input_config().map_err(|err| err.to_string())?;
    let format = supported.sample_format();
    let config = physical_config(device, supported, true)?;
    let rate = f64::from(config.sample_rate);
    let channels = usize::from(config.channels);

    let buf = Arc::new(Mutex::new(Elastic::new(
        channels,
        rate / f64::from(engine_rate),
        rate,
    )));
    let live = Arc::new(AtomicBool::new(true));
    let mut tap = Tap::new(&mut buf.lock().unwrap(), &live);
    let port = tap.port.clone();
    let (error_tx, errors) = std::sync::mpsc::sync_channel(1);
    let stream = device
        .build_input_stream_raw(
            config,
            format,
            move |data, _| tap.capture(data, format),
            physical_errors(device.id().ok(), port, error_tx),
            None,
        )
        .map_err(|err| err.to_string())?;
    stream.play().map_err(|err| err.to_string())?;
    Ok(Opened {
        stream: DeviceStream::Physical {
            _stream: stream,
            errors,
            #[cfg(all(windows, feature = "windows-asio"))]
            asio_lease: None,
        },
        handle: Handle {
            buf,
            channels,
            sample_rate: rate as u32,
            network_buffer: None,
            live,
        },
    })
}

fn open_output(device: &Device, engine_rate:u32) -> Result<Opened, String> {
    let supported = device.default_output_config().map_err(|err| err.to_string())?;
    let format = supported.sample_format();
    let config = physical_config(device, supported, false)?;
    let rate = f64::from(config.sample_rate);
    let channels = usize::from(config.channels);

    let buf = Arc::new(Mutex::new(Elastic::new(
        channels,
        f64::from(engine_rate) / rate,
        f64::from(engine_rate),
    )));
    let live = Arc::new(AtomicBool::new(true));
    let mut tap = Tap::new(&mut buf.lock().unwrap(), &live);
    let port = tap.port.clone();
    let (error_tx, errors) = std::sync::mpsc::sync_channel(1);
    let stream = device
        .build_output_stream_raw(
            config,
            format,
            move |data: &mut cpal::Data, _| tap.playback(data, format),
            physical_errors(device.id().ok(), port, error_tx),
            None,
        )
        .map_err(|err| err.to_string())?;
    stream.play().map_err(|err| err.to_string())?;
    Ok(Opened {
        stream: DeviceStream::Physical {
            _stream: stream,
            errors,
            #[cfg(all(windows, feature = "windows-asio"))]
            asio_lease: None,
        },
        handle: Handle {
            buf,
            channels,
            sample_rate: rate as u32,
            network_buffer: None,
            live,
        },
    })
}

fn physical_errors(_id: Option<cpal::DeviceId>, port: Arc<Port>, errors: std::sync::mpsc::SyncSender<cpal::Error>) -> impl FnMut(cpal::Error) + Send + 'static {
    #[cfg(all(windows, feature = "windows-asio"))]
    let mut asio = _id.filter(|id| id.host() == cpal::HostId::Asio)
        .map(|id| asio::StreamErrors::new(&id, Instant::now()));
    move |error: cpal::Error| {
        if port.recoverable(error.kind()) { return; }
        #[cfg(all(windows, feature = "windows-asio"))]
        if asio.as_mut().is_some_and(|filter| !filter.should_report(&error, Instant::now())) {
            port.warning();
            return;
        }
        // A one-shot reset must survive mixer-lock contention or a driver
        // reporting it before the engine consumes Opened. Never block the callback.
        let _ = errors.try_send(error);
    }
}

fn physical_config(
    _device: &Device, supported: cpal::SupportedStreamConfig, _input: bool,
) -> Result<StreamConfig, String> {
    #[cfg(all(windows, feature = "windows-asio"))]
    if _device.id().ok().is_some_and(|id| id.host() == cpal::HostId::Asio) {
        return asio::stream_config(_device, supported, _input);
    }
    Ok(supported.into())
}

// --- the devices of this machine ---------------------------------------------

/// The default endpoint is first. cuttlefish's own endpoints use a separate
/// bridge, so they cannot be accidentally wired back into themselves.
pub fn input_devices() -> Vec<DeviceInfo> {
    devices(true)
}

pub fn output_devices() -> Vec<DeviceInfo> {
    devices(false)
}

#[cfg(windows)]
pub(crate) fn follow_default(devices: &[DeviceInfo], input: bool) -> DeviceInfo {
    let actual = devices.iter().find(|device| device.is_default);
    DeviceInfo {
        id: if input { DEFAULT_INPUT } else { DEFAULT_OUTPUT }.into(),
        name: "跟随系统默认".into(),
        channels: actual.map_or(2, |device| device.channels.min(crate::model::MAX_CHANNELS)),
        is_default: false,
        sample_rate: actual.map_or(0, |device| device.sample_rate),
    }
}

fn devices(input: bool) -> Vec<DeviceInfo> {
    let host = cpal::default_host();
    let default = if input { host.default_input_device() } else { host.default_output_device() };
    let default = default.and_then(|device| device.id().ok());
    let Ok(devices) = host.devices() else { return Vec::new() };
    let mut list: Vec<_> = devices.filter_map(|device| {
        let id = device.id().ok()?;
        if crate::virtual_audio::owns_uid(id.id()) { return None; }
        #[cfg(windows)]
        if crate::virtual_audio::owns_endpoint(&id) { return None; }
        let config = if input { device.default_input_config() } else { device.default_output_config() }.ok()?;
        let name = device.description().ok()?.name().to_owned();
        Some(DeviceInfo {
            is_default: default.as_ref() == Some(&id),
            name,
            id: id.to_string(),
            channels: usize::from(config.channels()),
            sample_rate: config.sample_rate(),
        })
    }).collect();
    list.sort_by(|a, b| b.is_default.cmp(&a.is_default).then(a.name.cmp(&b.name)));
    list
}

#[cfg(all(test, target_os = "macos"))]
#[path = "audio/monitor_latency_test.rs"]
mod monitor_latency_test;

#[cfg(test)]
#[path = "audio/clock_tests.rs"]
mod clock_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::Endpoint::*;

    fn tone(rate: f64, hz: f64, frame: f64) -> f32 {
        ((2.0 * std::f64::consts::PI * hz * frame / rate).sin()) as f32
    }

    /// Read `frames` frames of a single channel of `buf`.
    fn read_one(buf: &mut Elastic, frames: usize) -> Vec<f32> {
        let mut out = vec![0.0; frames];
        buf.read(&mut out, frames, 1);
        out
    }

    #[test]
    fn xruns_keep_delivering_and_leave_the_fatal_channel_free() {
        let live = Arc::new(AtomicBool::new(true));
        let mut buffer = Elastic::new(1, 1.0, 48_000.0);
        let mut tap = Tap::new(&mut buffer, &live);
        let (sender, errors) = std::sync::mpsc::sync_channel(1);
        let mut report = physical_errors(None, tap.port.clone(), sender);
        let mut info = StreamInfo::default();
        for _ in 0..100 {
            report(cpal::Error::new(cpal::ErrorKind::Xrun));
            tap.capture_samples(&[0.25; 64]);
            tap.report(Instant::now(), 64);
            buffer.service(Side::Source);
        }
        report(cpal::Error::new(cpal::ErrorKind::RealtimeDenied));
        report(cpal::Error::new(cpal::ErrorKind::DeviceChanged));
        assert!(errors.try_recv().is_err());
        report(cpal::Error::new(cpal::ErrorKind::StreamInvalidated));
        report(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable));
        assert_eq!(errors.try_recv().unwrap().kind(), cpal::ErrorKind::StreamInvalidated);
        assert!(errors.try_recv().is_err());
        tap.port.heartbeat(&mut info);
        tap.port.collect(&mut info.diagnostics);
        tap.port.collect(&mut info.diagnostics);
        assert_eq!((info.diagnostics.xruns, info.diagnostics.warnings, info.frames, buffer.written), (100, 2, 6400, 6400));
    }

    #[test]
    fn stream_details_use_negotiated_rate_and_last_callback_frames() {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let mut graph = Graph::default();
        let (mut inputs, mut outputs) = (Vec::new(), Vec::new());
        let target = Target::Device("test-only".into());
        handle(Cmd::Configure(Plan { sources: vec![Some(target)], ..Default::default() }),
            &mut graph, &mut inputs, &mut outputs, &shared);
        let buf = Arc::new(Mutex::new(Elastic::new(2, 48_000.0 / f64::from(ENGINE_RATE), 48_000.0)));
        let live = Arc::new(AtomicBool::new(true));
        let mut tap = Tap::new(&mut buf.lock().unwrap(), &live);
        handle(Cmd::Opened { side: Side::Source, index: 0, ticket: 0, result: Ok(Handle {
            buf, live, channels: 2, sample_rate: 48_000, network_buffer: None,
        }) }, &mut graph, &mut inputs, &mut outputs, &shared);
        assert_eq!(shared.lock().unwrap().sources[0].buffer_frames, None);
        // The first counter update misses the lock. The next one must carry
        // both callbacks' frames but only the latest callback's buffer size.
        let held = shared.lock().unwrap();
        tap.capture_samples(&[0.0; 128 * 2]);
        tap.report(Instant::now(), 128);
        drop(held);
        tap.capture_samples(&[0.0; 256 * 2]);
        tap.report(Instant::now(), 256);
        let mut state = shared.lock().unwrap();
        watch(&mut inputs, &mut state.sources, SILENT_LIMIT);
        let stream = &state.sources[0];
        assert_eq!((stream.sample_rate, stream.channels, stream.buffer_frames, stream.frames),
            (Some(48_000), Some(2), Some(256), 384));
    }

    #[cfg(all(windows, feature = "windows-asio"))]
    #[test]
    fn asio_waits_for_audio_and_retries_after_each_failure() {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let mut graph = Graph::default();
        let (mut inputs, mut outputs) = (Vec::new(), Vec::new());
        let plan = Plan { outputs: vec![Some(Target::Device("asio:fixture".into()))], ..Plan::default() };
        handle(Cmd::Configure(plan.clone()), &mut graph, &mut inputs, &mut outputs, &shared);
        for ticket in 1..=2 {
            let buf = Arc::new(Mutex::new(Elastic::new(2, 1.0, 44_100.0)));
            let live = Arc::new(AtomicBool::new(true));
            outputs[0].ticket = ticket;
            shared.lock().unwrap().monitors[0].ticket = ticket;
            handle(Cmd::Opened { side: Side::Monitor, index: 0, ticket, result: Ok(Handle {
                buf: Arc::clone(&buf), live: Arc::clone(&live), channels: 2, sample_rate: 44_100, network_buffer: None,
            }) }, &mut graph, &mut inputs, &mut outputs, &shared);
            assert_eq!(shared.lock().unwrap().monitors[0].state, StreamState::Starting);
            if ticket == 2 {
                let mut tap = Tap::new(&mut buf.lock().unwrap(), &live);
                tap.playback_samples(&mut [0.0; 1024], true);
                tap.report(Instant::now(), 512);
                watch(&mut outputs, &mut shared.lock().unwrap().monitors, 0.0);
                assert_eq!(shared.lock().unwrap().monitors[0].state, StreamState::Running);
            }
            let mut stats = shared.lock().unwrap();
            watch(&mut outputs, &mut stats.monitors, SILENT_LIMIT);
            assert_eq!(stats.monitors[0].state, StreamState::Failed);
            assert!(!live.load(Ordering::Relaxed));
            let now = Instant::now();
            assert_eq!(outputs[0].retry.ready(now + RETRY_AFTER), ticket == 1);
            assert!(outputs[0].retry.ready(now + RETRY_AFTER * 2));
        }
        handle(Cmd::Configure(Plan::default()), &mut graph, &mut inputs, &mut outputs, &shared);
        handle(Cmd::Configure(plan), &mut graph, &mut inputs, &mut outputs, &shared);
        assert!(outputs[0].retry.ready(Instant::now()));
        assert_eq!(shared.lock().unwrap().monitors[0].state, StreamState::Idle);
    }

    #[cfg(all(windows, feature = "windows-asio"))]
    #[test]
    fn asio_open_failures_keep_retrying_at_a_capped_delay() {
        let mut slot = Slot { target: Some(Target::Device("asio:fixture".into())), ..Slot::default() };
        let mut info = StreamInfo { sample_rate: Some(48_000), frames: 240_000, error: "driver could not reopen".into(), ..StreamInfo::default() };
        let now = Instant::now();
        for seconds in [1, 2, 4, 8, 16, 16, 16] {
            slot.failed_at(&mut info, now);
            assert!(!slot.retry.ready(now + Duration::from_millis(seconds * 1000 - 1)));
            assert!(slot.retry.ready(now + Duration::from_secs(seconds)));
            assert!(!slot.asio_recover_group);
        }
    }

    #[cfg(all(windows, feature = "windows-asio"))]
    #[test]
    fn asio_reset_releases_both_directions_without_touching_other_devices() {
        let make = |uid: &str| Slot {
            target: Some(Target::Device(uid.into())), ticket: 42, opening: true, ..Slot::default()
        };
        let mut source = [make("asio:fixture"), make("asio:unrelated")];
        let mut output = [make("asio:fixture")];
        let mut input_info = [StreamInfo::default(), StreamInfo::default()];
        let mut output_info = [StreamInfo::default()];
        let now = Instant::now();
        let live = Arc::new(AtomicBool::new(true));
        source[0].rt = Some(Handle {
            buf: Arc::new(Mutex::new(Elastic::new(2, 1.0, 48_000.0))),
            live: Arc::clone(&live), channels: 2, sample_rate: 48_000, network_buffer: None,
        });
        source[0].failures = 4;
        input_info[0].sample_rate = Some(48_000);
        input_info[0].frames = 240_000;
        source[0].failed_at(&mut input_info[0], now);
        recover_asio_groups(&mut source, &mut input_info, &mut output, &mut output_info);
        assert!(!live.load(Ordering::Relaxed));
        assert_eq!(output_info[0].state, StreamState::Failed);
        assert!(!output[0].opening);
        assert_eq!(output[0].ticket, 0);
        assert!(!output[0].retry.ready(now));
        assert!(output[0].retry.ready(now + RETRY_AFTER));
        assert!(source[1].opening);
        assert_eq!(source[1].ticket, 42);
    }

    /// Prints what this machine has: every capture device, the formats it
    /// offers and whether a stream can be opened on it.
    ///
    /// It opens devices, so it is left out of the normal run:
    /// `cargo test -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn what_this_machine_has() {
        let host = cpal::default_host();
        for device in host.input_devices().expect("the capture devices") {
            let name = device.description().map(|d| d.name().to_owned()).unwrap_or_default();
            let offered = device.supported_input_configs().map(|c| c.count()).unwrap_or(0);
            let default = device.default_input_config();
            let opened = default.as_ref().map(|c| {
                let config: cpal::StreamConfig = c.clone().into();
                let format = c.sample_format();
                device
                    .build_input_stream_raw(
                        config,
                        format,
                        |_data, _| {},
                        |_err| {},
                        None,
                    )
                    .is_ok()
            });
            println!(
                "{name} | formats={offered} | default={:?} | stream={opened:?}",
                default.as_ref().map(|c| (c.channels(), c.sample_rate()))
            );
        }
    }

    #[test]
    fn every_row_of_the_kernel_adds_up_to_one() {
        let kernel = Kernel::new(0.5);
        for phase in 0..=PHASES {
            let sum: f32 = kernel.row(phase).iter().sum();
            assert!((sum - 1.0).abs() < 1e-4, "phase {phase}: {sum}");
        }
        // Reading a whole frame straight on takes its neighbours in mirror image.
        let row = kernel.row(0);
        for k in 0..BEHIND {
            assert!((row[k] - row[TAPS - 2 - k]).abs() < 1e-5);
        }
        assert!(row[BEHIND] > 0.4);
        assert!((row[TAPS - 1]).abs() < 0.01);
    }

    #[test]
    fn a_tone_comes_out_of_a_buffer_unchanged() {
        let rate = f64::from(ENGINE_RATE);
        let mut buf = Elastic::new(1, 1.0, rate);
        buf.observe_callback(512, Side::Source);
        for n in 0..3000 {
            buf.push(&[tone(rate, 1000.0, n as f64)]);
        }
        let out = read_one(&mut buf, 512);
        let start = buf.written as f64 - buf.depth(1.0);
        for (n, v) in out.iter().enumerate().skip(200) {
            let wanted = tone(rate, 1000.0, (start + n as f64).round());
            assert!((v - wanted).abs() < 0.01, "frame {n}: {v} against {wanted}");
        }
    }

    #[test]
    fn a_tone_keeps_its_pitch_and_level_across_rates() {
        // 48 kHz written into a mixer that runs at 44.1 kHz.
        let (from, to) = (48_000.0f64, f64::from(ENGINE_RATE));
        let step = from / to;
        let mut buf = Elastic::new(1, step, from);
        buf.observe_callback(512, Side::Source);
        for n in 0..6000 {
            buf.push(&[tone(from, 1000.0, n as f64)]);
        }
        let out = read_one(&mut buf, 512);
        let start = buf.written as f64 - buf.depth(1.0);
        for (n, v) in out.iter().enumerate().skip(200) {
            let wanted = tone(from, 1000.0, start + n as f64 * step);
            assert!((v - wanted).abs() < 0.02, "frame {n}: {v} against {wanted}");
        }
    }

    #[test]
    fn a_wired_tone_reaches_the_playback_buffer_with_channel_and_gain_intact() {
        let rate = f64::from(ENGINE_RATE);
        let make_slot = || {
            let mut buf = Elastic::new(2, 1.0, rate);
            buf.observe_callback(512, Side::Source);
            Slot {
                rt: Some(Handle {
                    buf: Arc::new(Mutex::new(buf)),
                    channels: 2,
                    sample_rate: rate as u32,
                    network_buffer: None,
                    live: Arc::new(AtomicBool::new(true)),
                }),
                ..Slot::default()
            }
        };
        let sources = [make_slot()];
        let monitors = [make_slot(), Slot::default(), make_slot()];
        let source = sources[0].rt.as_ref().unwrap();
        for frame in 0..3200 {
            source.buf.lock().unwrap().push(&[tone(rate, 997.0, frame as f64), 0.0]);
        }
        let mut graph = Graph {
            wires: vec![
                Wire { from: Source { device: 0, channel: 0 }, to: OutputIn { channel: 0 } },
                Wire { from: Output { channel: 0 }, to: Monitor { device: 0, channel: 1 } },
                Wire { from: Output { channel: 0 }, to: Monitor { device: 2, channel: 0 } },
            ],
            source_gain: vec![0.5],
            monitor_gain: vec![0.8, 1.0, 1.0],
            master: 1.0,
            out_channels: 2,
            ..Default::default()
        };
        let frames = 640;
        let mut mixer = Mixer::default();
        mix(&sources, &monitors, &graph, &mut mixer, frames, 0.0, None);
        let mut report = Shared::default();
        mixer.flow.publish_levels(&mut report, 0.032);
        assert!((report.bus[0].peak - 0.5).abs() < 0.001);
        let start = 3200.0 - source.buf.lock().unwrap().depth(1.0);
        for (monitor, channel, gain) in [(0, 1, 0.4), (2, 0, 0.5)] {
            let buffer = monitors[monitor].rt.as_ref().unwrap().buf.lock().unwrap();
            assert_eq!(buffer.written, frames as u64);
            for n in 100..frames {
                let expected = tone(rate, 997.0, start + n as f64) * gain;
                assert!((buffer.chans[channel][n] - expected).abs() < 0.001);
                assert_eq!(buffer.chans[1 - channel][n], 0.0);
            }
        }
        graph.master = 0.0;
        mix(&sources, &monitors, &graph, &mut mixer, 220, 0.0, None);
        let buffer = monitors[0].rt.as_ref().unwrap().buf.lock().unwrap();
        assert_eq!(buffer.written, (frames + 220) as u64);
        assert!(buffer.chans[1][frames..frames + 220].iter().all(|v| *v == 0.0));
    }

    #[test]
    fn what_sits_above_the_new_rate_is_stopped_on_the_way_down() {
        let (from, to) = (48_000.0f64, f64::from(ENGINE_RATE));
        let step = from / to;
        // 19 kHz lies inside what the ear uses; 23.9 kHz would fold back on
        // its way from 48 kHz to 44.1 kHz.
        let mut heard = Elastic::new(1, step, from);
        let mut stopped = Elastic::new(1, step, from);
        for buf in [&mut heard, &mut stopped] {
            buf.observe_callback(512, Side::Source);
        }
        for n in 0..6000 {
            heard.push(&[tone(from, 19_000.0, n as f64)]);
            stopped.push(&[tone(from, 23_900.0, n as f64)]);
        }
        let out = read_one(&mut heard, 512);
        let start = heard.written as f64 - heard.depth(1.0);
        for (n, v) in out.iter().enumerate().skip(200) {
            let wanted = tone(from, 19_000.0, start + n as f64 * step);
            assert!((v - wanted).abs() < 0.02, "frame {n}: {v} against {wanted}");
        }
        let out = read_one(&mut stopped, 512);
        let loudest = out.iter().skip(200).fold(0.0f32, |top, v| top.max(v.abs()));
        assert!(loudest < 0.01, "came through at {loudest}");
    }

    #[test]
    fn the_drift_control_keeps_a_buffer_at_its_depth() {
        let rate = f64::from(ENGINE_RATE);
        let mut buf = Elastic::new(1, 1.0, rate);
        buf.observe_callback(221, Side::Source);
        let target = buf.depth(0.5);
        // The writer runs a hundred parts per million fast, so without the
        // control the buffer would grow by 4.4 frames every second.
        let (mut credit, mut loose, mut worst) = (0.0f64, 0.0f64, 0.0f64);
        let mut out = [0.0f32; 221];
        for tick in 0..4000 {
            credit += 0.005 * rate * 1.0001;
            while credit >= 1.0 {
                buf.push(&[0.0]);
                credit -= 1.0;
            }
            // The depth is always looked at right after the writer, so the
            // swings within a tick do not count.
            let depth = buf.written as f64 - buf.pos;
            if tick > 20 {
                worst = worst.max((depth - target).abs());
            }
            buf.steer(0.005);
            // the reader takes its 220.5 frames a tick
            let frames = if tick % 2 == 0 { 221 } else { 220 };
            buf.read(&mut out, frames, 1);
            loose += 0.005 * rate * 0.0001;
        }
        assert!(worst < 40.0, "the depth moved {worst} frames away from {target}");
        assert_eq!(buf.dropouts, 0);
        assert!(loose > 80.0);
    }

    #[test]
    fn a_buffer_that_ran_dry_goes_quiet_and_comes_back() {
        let mut buf = Elastic::new(2, 1.0, f64::from(ENGINE_RATE));
        buf.observe_callback(220, Side::Monitor);
        let mut out = vec![0.0; 220 * 2];
        // far too little to read from: silence, and not counted as a dropout
        for _ in 0..100 {
            buf.push(&[0.5, -0.5]);
        }
        buf.read(&mut out, 220, 2);
        assert!(out.iter().all(|v| *v == 0.0));
        assert_eq!(buf.dropouts, 0);
        // filled up again: the sound fades in
        for _ in 0..2000 {
            buf.push(&[0.5, -0.5]);
        }
        buf.read(&mut out, 220, 2);
        assert!((out[438] - 0.5).abs() < 0.001 && (out[439] + 0.5).abs() < 0.001);
        assert_eq!(buf.dropouts, 0);
        // and read empty: silence again, and the dry spell is counted once
        for _ in 0..12 {
            buf.read(&mut out, 220, 2);
        }
        assert!(out.iter().all(|v| *v == 0.0));
        assert_eq!(buf.dropouts, 1);
    }

    #[test]
    fn a_meter_moves_like_the_ones_of_the_original() {
        let frame = 0.05;
        let mut meter = Meter::default();
        step_meter(&mut meter, 1.0, frame);
        assert_eq!(meter.level, Level { peak: 1.0, hold: 1.0, mark: 1.0, clip: 1.0 });
        // Every step lets the bar fall 1.8 x 0.05, the marker holds and dims
        // 0.3 x 0.05, the light fades 0.5 x 0.05.
        step_meter(&mut meter, 0.0, frame);
        assert!((meter.level.peak - 0.91).abs() < 1e-4);
        assert_eq!(meter.level.hold, 1.0);
        assert!((meter.level.mark - 0.985).abs() < 1e-4);
        assert!((meter.level.clip - 0.975).abs() < 1e-4);
        // a full second later the marker still holds (it lets go only after
        // 31 frames of a 30 Hz display), dimmed to 0.7 and no further, and
        // the light is half way
        for _ in 0..19 {
            step_meter(&mut meter, 0.0, frame);
        }
        assert_eq!(meter.level.hold, 1.0);
        assert!((meter.level.mark - 0.7).abs() < 1e-4);
        assert!((meter.level.clip - 0.5).abs() < 1e-4);
        // then the marker lets go, 0.3 a second, and keeps dimming
        step_meter(&mut meter, 0.0, frame);
        assert!((meter.level.hold - 0.985).abs() < 1e-4);
        assert!((meter.level.mark - 0.685).abs() < 1e-4);
        // and the light is gone after two seconds
        for _ in 0..19 {
            step_meter(&mut meter, 0.0, frame);
        }
        assert!(meter.level.clip < 1e-4);
        // a smaller peak moves the bar and the marker but never the light
        let mut meter = Meter::default();
        step_meter(&mut meter, -0.5, frame);
        assert_eq!(meter.level, Level { peak: 0.5, hold: 0.5, mark: 1.0, clip: 0.0 });
        // The marker only moves with a new peak: while no new one comes it
        // lets go on its own, whatever the light does, and after it has fallen
        // for long enough it has faded away entirely
        let mut meter = Meter::default();
        step_meter(&mut meter, 1.0, frame);
        step_meter(&mut meter, 0.0, frame);
        for _ in 0..66 {
            step_meter(&mut meter, 0.0, frame);
        }
        let after = meter.level.hold;
        assert!((after - 0.295).abs() < 1e-4 && meter.level.clip == 0.0);
        assert_eq!(meter.level.mark, 0.0);
        // a new peak that is lower than the marker leaves the marker alone,
        // faded away or not
        step_meter(&mut meter, 0.2, frame);
        assert!((meter.level.hold - (after - HOLD_FALL * frame)).abs() < 1e-4);
        assert_eq!(meter.level.mark, 0.0);
    }

    /// The audio numbers of the mechanics sheet are the numbers of the code:
    /// the meter follows what was read off the original, the rest is the
    /// design of this engine.
    #[test]
    fn the_audio_numbers_of_the_sheet_are_the_numbers_of_the_code() {
        let sheet = crate::model::tests::sheet();
        let number = |name: &str| -> f64 {
            sheet
                .iter()
                .find(|(n, _)| n == name)
                .unwrap_or_else(|| panic!("{name} is in the sheet"))
                .1
                .parse()
                .unwrap_or_else(|_| panic!("{name} is a number in the sheet"))
        };
        for (name, code) in [
            ("meter_fall_per_second", f64::from(METER_FALL)),
            ("meter_hold_time", f64::from(HOLD_TIME)),
            ("meter_hold_fall_per_second", f64::from(HOLD_FALL)),
            ("meter_hold_fade_per_second", f64::from(HOLD_FADE)),
            ("meter_hold_opacity", f64::from(HOLD_FLOOR)),
            ("meter_hold_new_peak_opacity", 1.0),
            ("meter_clip_fade_per_second", f64::from(CLIP_FADE)),
            ("meter_clip_hold_threshold", f64::from(CLIP_HOLD_FULL)),
            ("meter_clip_light_time", 1.0 / f64::from(CLIP_FADE)),
            ("mixer_tick", f64::from(TICK.as_secs_f32())),
            ("buffer_headroom", BUFFER_HEADROOM),
            ("resampler_taps", TAPS as f64),
            ("resampler_phases", PHASES as f64),
            ("resampler_window", f64::from(KAISER_BETA)),
        ] {
            assert!(
                (number(name) - code).abs() < 1e-3,
                "{name}: the sheet says {}, the code {code}",
                number(name)
            );
        }
        // and the per-second numbers are the per-update numbers of the
        // original, counted at the rate the sheet assumes
        let rate = number("meter_update_rate");
        assert!((number("meter_fall_per_update") * number("meter_frame_divider") * rate
            - f64::from(METER_FALL))
            .abs()
            < 1e-3);
        assert!((number("meter_hold_fall_per_update") * rate - f64::from(HOLD_FALL)).abs() < 1e-3);
        assert!((number("meter_hold_fade_per_update") * rate - f64::from(HOLD_FADE)).abs() < 1e-3);
        assert!((number("meter_hold_frames") / rate - f64::from(HOLD_TIME)).abs() < 1e-3);
    }

    #[test]
    fn a_device_that_is_not_there_is_reported() {
        let engine = Engine::new();
        engine.configure(Plan { sources: vec![Some(Target::Device("invalid id".to_owned()))], outputs: vec![None], ..Plan::default() });
        let mut state = StreamState::Idle;
        for _ in 0..40 {
            thread::sleep(Duration::from_millis(100));
            state = engine.snapshot().sources[0].state;
            if state == StreamState::Failed {
                break;
            }
        }
        assert_eq!(state, StreamState::Failed);
        let snap = engine.snapshot();
        assert!(!snap.sources[0].error.is_empty());
        assert_eq!(snap.monitors[0].state, StreamState::Idle);
        // Switched off, the report goes with it.
        engine.configure(Plan { sources: vec![None], outputs: vec![None], ..Plan::default() });
        thread::sleep(Duration::from_millis(300));
        let snap = engine.snapshot();
        assert_eq!(snap.sources[0].state, StreamState::Idle);
        assert!(snap.sources[0].error.is_empty());
        engine.shutdown();
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires the installed cuttlefish HAL and both Pass-Thru QA devices"]
    fn two_virtual_boards_route_without_leaking() {
        const RATE: u32 = 48_000;
        const AMPLITUDE: f32 = 0.125;

        #[derive(Default)]
        struct Signal {
            frames: usize,
            power: [f64; 2],
            previous: f32,
            crossings: usize,
        }

        let host = cpal::default_host();
        let mut streams = Vec::new();
        for (name, hz, channel) in [("cuttlefish QA A", 997.0, 0), ("cuttlefish QA B", 613.0, 1)] {
            let device = host.devices().unwrap().find(|device| {
                device.id().is_ok_and(|id| id.id().starts_with("io.soundrouter.device."))
                    && device.description().is_ok_and(|desc| desc.name() == name)
            }).unwrap_or_else(|| panic!("Create and enable the stereo Pass-Thru board {name} first"));
            let input: StreamConfig = device.default_input_config().unwrap().into();
            let output: StreamConfig = device.default_output_config().unwrap().into();
            assert_eq!((input.channels, input.sample_rate), (2, RATE));
            assert_eq!((output.channels, output.sample_rate), (2, RATE));

            let meter = Arc::new(Mutex::new(Signal::default()));
            let capture = Arc::clone(&meter);
            let input = device.build_input_stream(input, move |data: &[f32], _| {
                let mut signal = capture.lock().unwrap();
                for frame in data.chunks_exact(2) {
                    signal.frames += 1;
                    signal.power[0] += f64::from(frame[0]).powi(2);
                    signal.power[1] += f64::from(frame[1]).powi(2);
                    signal.crossings += usize::from(signal.previous <= 0.0 && frame[channel] > 0.0);
                    signal.previous = frame[channel];
                }
            }, move |error| eprintln!("{name} input: {error}"), None).unwrap();
            let mut n = 0;
            let output = device.build_output_stream(output, move |data: &mut [f32], _| {
                for frame in data.chunks_exact_mut(2) {
                    frame[channel] = AMPLITUDE * tone(f64::from(RATE), hz, n as f64);
                    n += 1;
                }
            }, move |error| eprintln!("{name} output: {error}"), None).unwrap();
            input.play().unwrap();
            output.play().unwrap();
            streams.push((input, output, meter, name, hz, channel));
        }

        thread::sleep(Duration::from_secs(1));
        for (_, _, meter, ..) in &streams { *meter.lock().unwrap() = Signal::default(); }
        thread::sleep(Duration::from_secs(1));
        for (_, _, meter, name, hz, channel) in &streams {
            let signal = meter.lock().unwrap();
            assert!(signal.frames > RATE as usize / 2, "{name} has no input stream");
            let pitch = signal.crossings as f64 * f64::from(RATE) / signal.frames as f64;
            let rms = signal.power.map(|power| (power / signal.frames as f64).sqrt());
            println!("{name}: {pitch:.1} Hz, L/R RMS {rms:?}");
            assert!((pitch - hz).abs() < 15.0 && (rms[*channel] - f64::from(AMPLITUDE) / 2.0_f64.sqrt()).abs() < 0.015,
                "{name} did not return its Pass-Thru signal");
            assert!(rms[1 - channel] < 0.002, "{name} received audio from another board or channel");
        }
    }

    /// Runs on the real devices of this machine, so it is left out of the
    /// normal run: `cargo test -- --ignored --nocapture`. Nothing is wired,
    /// so nothing can feed back.
    #[test]
    #[ignore]
    fn audio_flows_through_the_real_devices() {
        let engine = Engine::new();
        let output = output_devices()
            .into_iter()
            .find(|d| d.is_default)
            .or_else(|| output_devices().first().cloned())
            .expect("this machine has no playback device");
        let mut plan = Plan { sources: vec![None], outputs: vec![Some(Target::Device(output.id.clone()))], ..Plan::default() };
        engine.configure(plan.clone());

        // three seconds of playback
        thread::sleep(Duration::from_millis(3200));
        let snap = engine.snapshot();
        let monitor = &snap.monitors[0];
        eprintln!(
            "playback stream: {:?} {:?}, {} frames in 3.2 s (about {} expected), {} dropout(s)",
            monitor.state,
            monitor.error,
            monitor.frames,
            u64::from(output.sample_rate) * 16 / 5,
            monitor.dropouts,
        );
        assert_eq!(monitor.state, StreamState::Running);
        let expected = u64::from(output.sample_rate) * 16 / 5;
        assert!(monitor.frames > expected / 2 && monitor.frames < expected * 2);
        assert!(monitor.dropouts <= 2);

        let input = input_devices()
            .into_iter()
            .find(|d| d.is_default)
            .or_else(|| input_devices().first().cloned());
        if let Some(input) = input {
            plan.sources[0] = Some(Target::Device(input.id.clone()));
            engine.configure(plan);
            thread::sleep(Duration::from_millis(2000));
            let snap = engine.snapshot();
            let source = &snap.sources[0];
            eprintln!(
                "capture stream: {:?} {:?}, {} frames in 2 s (about {} expected), {} dropout(s)",
                source.state,
                source.error,
                source.frames,
                u64::from(input.sample_rate) * 2,
                source.dropouts,
            );
            if source.state == StreamState::Running {
                let expected = u64::from(input.sample_rate) * 2;
                assert!(source.frames > expected / 2 && source.frames < expected * 2);
            }
        }
        engine.shutdown();
    }
}
