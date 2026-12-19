use super::{Diagnostics, Elastic, Side, AHEAD, FADE_SECONDS, RENDER_BLOCK};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, OnceLock};
use std::thread::{self, Thread};
use std::time::Instant;

#[derive(Debug)]
pub(crate) struct WorkTimes {
    samples: [AtomicU32; 1024],
    count: AtomicU64,
}

impl Default for WorkTimes {
    fn default() -> Self {
        Self { samples: std::array::from_fn(|_| AtomicU32::new(0)), count: AtomicU64::new(0) }
    }
}

impl WorkTimes {
    pub(super) fn record(&self, micros: u64) {
        let count = self.count.load(Relaxed);
        self.samples[count as usize % self.samples.len()].store(micros.min(u32::MAX.into()) as u32, Relaxed);
        self.count.store(count.wrapping_add(1), Release);
    }

    pub(super) fn p999(&self) -> Option<u32> {
        if self.count.load(Acquire) < self.samples.len() as u64 { return None; }
        let mut highest = 0;
        let mut second = 0;
        for sample in &self.samples {
            let value = sample.load(Relaxed);
            second = second.max(value.min(highest));
            highest = highest.max(value);
        }
        Some(second)
    }
}

struct Frames {
    samples: Box<[AtomicU32]>,
    width: usize,
    capacity: usize,
    read: AtomicU64,
    written: AtomicU64,
    discard: AtomicU64,
}

impl Frames {
    fn new(width: usize, capacity: usize) -> Self {
        Self {
            samples: (0..width * capacity).map(|_| AtomicU32::new(0)).collect(),
            width,
            capacity,
            read: AtomicU64::new(0),
            written: AtomicU64::new(0),
            discard: AtomicU64::new(0),
        }
    }

    fn ready(&self) -> usize {
        let start = self.read.load(Acquire).max(self.discard.load(Acquire));
        self.written.load(Acquire).saturating_sub(start) as usize
    }

    fn space(&self) -> usize {
        self.capacity - (self.written.load(Relaxed) - self.read.load(Acquire)) as usize
    }

    fn push(&self, input: &[f32]) -> usize {
        let start = self.written.load(Relaxed);
        let count = self.space().min(input.len() / self.width);
        let offset = start as usize % self.capacity * self.width;
        for (cell, sample) in self.samples[offset..].iter().chain(&self.samples[..offset])
            .zip(&input[..count * self.width])
        {
            cell.store(sample.to_bits(), Relaxed);
        }
        self.written.store(start + count as u64, Release);
        count
    }

    fn pop(&self, output: &mut [f32]) -> usize {
        let start = self.read.load(Relaxed).max(self.discard.load(Acquire));
        let count = (self.written.load(Acquire) - start).min((output.len() / self.width) as u64);
        let offset = start as usize % self.capacity * self.width;
        for (cell, sample) in self.samples[offset..].iter().chain(&self.samples[..offset])
            .zip(&mut output[..count as usize * self.width])
        {
            *sample = f32::from_bits(cell.load(Relaxed));
        }
        self.read.store(start + count, Release);
        count as usize
    }
}

pub(super) struct Port {
    pub(super) work: Arc<WorkTimes>,
    queue: Frames,
    peaks: Box<[AtomicU32]>,
    frames: AtomicU64,
    block: AtomicUsize,
    recent: AtomicUsize,
    peak_block: AtomicUsize,
    max_gap: AtomicU64,
    max_work: AtomicU64,
    xruns: AtomicU64,
    warnings: AtomicU64,
    missing: AtomicU64,
    lost: AtomicU64,
    underruns: AtomicU64,
    wake: AtomicBool,
    worker: OnceLock<Thread>,
    prefill: AtomicUsize,
    primed: AtomicBool,
    reset: AtomicBool,
}

impl Port {
    fn new(width: usize, capacity: usize) -> Self {
        Self {
            work: Arc::default(),
            queue: Frames::new(width, capacity),
            peaks: (0..width).map(|_| AtomicU32::new(0)).collect(),
            frames: AtomicU64::new(0),
            block: AtomicUsize::new(0),
            recent: AtomicUsize::new(0),
            peak_block: AtomicUsize::new(0),
            max_gap: AtomicU64::new(0),
            max_work: AtomicU64::new(0),
            xruns: AtomicU64::new(0),
            warnings: AtomicU64::new(0),
            missing: AtomicU64::new(0),
            lost: AtomicU64::new(0),
            underruns: AtomicU64::new(0),
            wake: AtomicBool::new(false),
            worker: OnceLock::new(),
            prefill: AtomicUsize::new(usize::MAX),
            primed: AtomicBool::new(false),
            reset: AtomicBool::new(false),
        }
    }

    pub(super) fn warning(&self) { self.warnings.fetch_add(1, Relaxed); }

    pub(super) fn recoverable(&self, kind: cpal::ErrorKind) -> bool {
        match kind {
            cpal::ErrorKind::Xrun => { self.xruns.fetch_add(1, Relaxed); }
            cpal::ErrorKind::RealtimeDenied | cpal::ErrorKind::DeviceChanged => self.warning(),
            _ => return false,
        }
        true
    }

    pub(super) fn heartbeat(&self, info: &mut super::StreamInfo) {
        info.frames = self.frames.load(Acquire);
        let block = self.block.load(Relaxed);
        info.buffer_frames = (block != 0).then_some(block);
        #[cfg(all(windows, feature = "windows-asio"))]
        if info.state == super::StreamState::Starting && info.frames != 0 {
            info.state = super::StreamState::Running;
        }
        for (level, peak) in info.pending.iter_mut().zip(&self.peaks) {
            *level = level.max(f32::from_bits(peak.swap(0, Relaxed)));
        }
    }

    pub(super) fn collect(&self, stats: &mut Diagnostics) {
        stats.xruns += self.xruns.swap(0, Relaxed);
        stats.warnings += self.warnings.swap(0, Relaxed);
        stats.underruns += self.underruns.swap(0, Relaxed);
        stats.missing_frames += self.missing.swap(0, Relaxed);
        stats.overwritten_frames += self.lost.swap(0, Relaxed);
        stats.peak_block = stats.peak_block.max(self.peak_block.load(Relaxed));
        stats.max_gap_us = stats.max_gap_us.max(self.max_gap.load(Relaxed));
        stats.max_callback_us = stats.max_callback_us.max(self.max_work.load(Relaxed));
    }

    pub(super) fn suspend(&self) {
        self.queue.discard.store(self.queue.written.load(Relaxed), Release);
        self.reset.store(true, Release);
        self.primed.store(false, Release);
    }
}

impl Elastic {
    pub(super) fn attach(&mut self) -> Arc<Port> {
        let width = self.width();
        self.transfer = vec![0.0; RENDER_BLOCK * width];
        let port = Arc::new(Port::new(width, self.capacity()));
        self.port = Some(port.clone());
        port
    }

    pub(super) fn service(&mut self, side: Side) {
        let Some(port) = self.port.clone() else { return };
        port.worker.get_or_init(thread::current);
        let recent = port.recent.swap(0, AcqRel);
        if recent != 0 { self.observe_callback(recent, side); }
        if side == Side::Monitor {
            let played = port.frames.load(Acquire);
            let consumed = played.saturating_sub(self.played);
            self.played = played;
            if consumed > 0 { self.held_at = None; }
            if consumed > 0 && port.primed.load(Acquire) {
                self.steer((consumed as f64 * self.step / self.writer_rate) as f32);
            }
            return;
        }
        if port.reset.swap(false, AcqRel) {
            let written = port.queue.written.load(Acquire);
            self.discarded += written.saturating_sub(port.queue.read.load(Relaxed));
            port.queue.read.store(written, Release);
            if !self.recovering { self.dropouts += 1; }
            self.recovering = true;
            self.skip_old_audio();
        }
        let mut remaining = port.queue.ready();
        if remaining == 0 { return; }
        let width = self.width();
        let mut transfer = std::mem::take(&mut self.transfer);
        while remaining != 0 {
            let count = port.queue.pop(&mut transfer[..remaining.min(RENDER_BLOCK) * width]);
            if count == 0 { break; }
            for frame in transfer[..count * width].chunks_exact(width) { self.push(frame); }
            remaining -= count;
        }
        self.transfer = transfer;
    }

    pub(super) fn total_depth(&self) -> f64 {
        self.written as f64 - self.pos + self.port.as_ref().map_or(0.0, |port| {
            if self.played == 0 { 0.0 } else { port.queue.ready() as f64 * self.step }
        })
    }

    pub(super) fn set_wake(&self, enabled: bool) {
        if let Some(port) = &self.port { port.wake.store(enabled, Release); }
    }

    fn skip_old_audio(&mut self) {
        self.pos = (self.written + super::BEHIND as u64) as f64;
        self.last.fill(0.0);
        self.last_signal.fill(None);
        self.starved = true;
        self.jump = false;
        self.fade = 0.0;
        self.drift = 0.0;
    }

    pub(super) fn deliver(&mut self) {
        if self.block == 0.0 { return; }
        let Some(port) = self.port.clone() else { return };
        let width = self.width();
        let prefill = ((self.depth(1.0) - AHEAD as f64) / self.step).ceil() as usize;
        port.prefill.store(prefill.min(port.queue.capacity), Release);
        if let Some(last) = self.held_at {
            self.discarded += self.written.saturating_sub(last);
            self.held_at = Some(self.written);
            self.skip_old_audio();
            return;
        }
        let depth = self.total_depth();
        let reserve = (3.0 * self.block).max(self.writer_rate * 0.050);
        if self.output_wake.is_none() && depth > self.depth(1.0) + reserve {
            port.suspend();
            self.discarded += depth.round() as u64;
            self.held_at = Some(self.written);
            self.dropouts += 1;
            self.skip_old_audio();
            return;
        }
        if self.jump {
            port.suspend();
            self.pos = self.written as f64 - self.depth(1.0);
            self.jump = false;
            self.drift = 0.0;
            self.dropouts += 1;
        }
        let step = self.step * (1.0 - f64::from(self.drift));
        let ready = ((self.written as f64 - AHEAD as f64 - self.pos) / step).ceil() as usize;
        let mut remaining = ready.min(port.queue.space());
        if remaining == 0 { return; }
        self.starved = false;
        self.fade = 1.0;
        let mut transfer = std::mem::take(&mut self.transfer);
        while remaining != 0 {
            let count = remaining.min(RENDER_BLOCK);
            let samples = &mut transfer[..count * width];
            self.read(samples, count, width);
            port.queue.push(samples);
            remaining -= count;
        }
        self.transfer = transfer;
    }
}

pub(super) struct Tap {
    pub(super) port: Arc<Port>,
    pub(super) live: Arc<AtomicBool>,
    pub(super) scratch: Vec<f32>,
    previous: Option<Instant>,
    peaks: Vec<f32>,
    last: Vec<f32>,
    fade: f32,
    increment: f32,
    started: bool,
    running: bool,
}

impl Tap {
    pub(super) fn new(buffer: &mut Elastic, live: &Arc<AtomicBool>) -> Self {
        let width = buffer.width();
        Self {
            port: buffer.attach(), live: live.clone(), previous: None,
            scratch: Vec::with_capacity(width * buffer.capacity()),
            peaks: vec![0.0; width], last: vec![0.0; width], fade: 0.0,
            increment: (1.0 / (FADE_SECONDS * buffer.writer_rate / buffer.step).round()) as f32,
            started: false, running: false,
        }
    }

    pub(super) fn width(&self) -> usize { self.port.queue.width }

    pub(super) fn report(&mut self, start: Instant, frames: usize) {
        if frames == 0 { return; }
        let port = &self.port;
        if let Some(previous) = self.previous.replace(start) {
            port.max_gap.fetch_max((start - previous).as_micros() as u64, Relaxed);
        }
        port.block.store(frames, Relaxed);
        port.recent.fetch_max(frames, Release);
        port.peak_block.fetch_max(frames, Relaxed);
        port.frames.fetch_add(frames as u64, Release);
        if port.wake.load(Acquire) {
            if let Some(worker) = port.worker.get() { worker.unpark(); }
        }
        let elapsed = start.elapsed().as_micros() as u64;
        port.work.record(elapsed);
        port.max_work.fetch_max(elapsed, Relaxed);
    }

    pub(super) fn capture_samples(&mut self, samples: &[f32]) {
        let width = self.width();
        self.peaks.fill(0.0);
        for frame in samples.chunks_exact(width) {
            for (peak, sample) in self.peaks.iter_mut().zip(frame) {
                *peak = peak.max(sample.abs());
            }
        }
        for (peak, cell) in self.peaks.iter().zip(&self.port.peaks) {
            cell.fetch_max(peak.to_bits(), Relaxed);
        }
        let lost = samples.len() / width - self.port.queue.push(samples);
        if lost != 0 {
            self.port.lost.fetch_add(lost as u64, Relaxed);
            self.port.reset.store(true, Release);
        }
    }

    pub(super) fn playback_samples(&mut self, output: &mut [f32], clip: bool) {
        let width = self.width();
        let frames = output.len() / width;
        let port = &self.port;
        if port.reset.swap(false, AcqRel) {
            port.queue.pop(&mut []);
            self.running = false;
            self.started = false;
            self.fade = 0.0;
        }
        if !self.running && self.fade == 0.0 && port.queue.ready() >= port.prefill.load(Acquire).max(frames) {
            self.running = true;
            self.started = true;
            port.primed.store(true, Release);
        }
        let copied = if self.running { port.queue.pop(output) } else { 0 };
        if copied < frames && self.started {
            if self.running {
                self.running = false;
                port.primed.store(false, Release);
                port.underruns.fetch_add(1, Relaxed);
            }
            port.missing.fetch_add((frames - copied) as u64, Relaxed);
        }
        for (index, frame) in output.chunks_exact_mut(width).enumerate() {
            if index < copied {
                self.last.copy_from_slice(frame);
                for sample in frame { *sample *= self.fade; }
                self.fade = (self.fade + self.increment).min(1.0);
            } else {
                for (sample, last) in frame.iter_mut().zip(&self.last) { *sample = last * self.fade; }
                self.fade = (self.fade - self.increment).max(0.0);
            }
        }
        if clip { output.iter_mut().for_each(|sample| *sample = sample.clamp(-1.0, 1.0)); }
    }
}
