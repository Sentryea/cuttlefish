use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub(crate) const SAMPLE_BYTES: usize = 3;
const QUEUE_FRAMES: usize = 4 * 512;
const QUEUE_DURATION: Duration = Duration::from_nanos(
    (QUEUE_FRAMES as u64 * 1_000_000_000).div_ceil(crate::SAMPLE_RATE as u64),
);
const SCALE: f32 = 8_388_608.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DirectionStats {
    pub generation: u64,
    pub subscribed: bool,
    pub usb_active: bool,
    pub primed: bool,
    pub usb_frames: u64,
    pub pcm_frames: u64,
    pub capacity_frames: usize,
    pub queued_frames: usize,
    pub min_queued_frames: Option<usize>,
    pub max_queued_frames: Option<usize>,
    pub prefill_frames: u64,
    pub zero_filled_frames: u64,
    pub overwritten_frames: u64,
    pub late_exchanges: u64,
    pub catch_up_exchanges: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BridgeStats {
    pub playback: DirectionStats,
    pub capture: DirectionStats,
}

impl BridgeStats {
    pub fn catch_up_frames(&self) -> usize {
        let readable = self.playback.queued_frames;
        let writable = self.capture.capacity_frames.saturating_sub(self.capture.queued_frames);
        [(&self.playback, readable), (&self.capture, writable)]
            .into_iter()
            .filter(|(side, _)| side.subscribed && side.usb_active)
            .map(|(side, frames)| if side.primed { frames } else { 0 })
            .min()
            .unwrap_or(0)
    }
}

struct Queue {
    samples: VecDeque<f32>,
    stats: DirectionStats,
    pending: usize,
    last_packet: Option<Instant>,
}

impl Queue {
    fn new(capacity: usize) -> Self {
        Self {
            samples: VecDeque::with_capacity(capacity),
            stats: DirectionStats {
                capacity_frames: QUEUE_FRAMES,
                ..Default::default()
            },
            pending: 0,
            last_packet: None,
        }
    }

    fn reset(&mut self) {
        self.samples.clear();
        self.pending = 0;
        self.last_packet = None;
        self.stats.generation = self.stats.generation.wrapping_add(1);
        self.stats.usb_active = false;
        self.stats.primed = false;
        self.stats.queued_frames = 0;
    }

    fn subscribe(&mut self, subscribed: bool) {
        if self.stats.subscribed != subscribed {
            self.reset();
            if subscribed {
                self.stats = DirectionStats {
                    generation: self.stats.generation,
                    capacity_frames: QUEUE_FRAMES,
                    subscribed,
                    ..Default::default()
                };
            } else {
                self.stats.subscribed = false;
            }
        }
    }

    fn expire(&mut self, now: Instant) {
        if self.pending == 0
            && self.last_packet.is_some_and(|last| now.saturating_duration_since(last) >= QUEUE_DURATION)
        {
            self.reset();
        }
    }

    fn observe(&mut self, channels: usize) {
        let frames = self.samples.len() / channels;
        let stats = &mut self.stats;
        stats.queued_frames = frames;
        if stats.subscribed && stats.usb_active {
            stats.min_queued_frames = Some(stats.min_queued_frames.map_or(frames, |min| min.min(frames)));
            stats.max_queued_frames = Some(stats.max_queued_frames.map_or(frames, |max| max.max(frames)));
        }
    }

    fn make_room(&mut self, frames: usize, channels: usize) -> usize {
        let overflow = (self.samples.len() / channels + frames).saturating_sub(QUEUE_FRAMES);
        let discard = (overflow * channels).min(self.samples.len());
        self.samples.drain(..discard);
        if self.stats.subscribed && self.pending > 0 {
            self.stats.overwritten_frames += overflow as u64;
        }
        frames.saturating_sub(QUEUE_FRAMES)
    }

    fn read(&mut self, requested: usize, channels: usize) {
        let available = requested.min(self.samples.len() / channels);
        if self.stats.subscribed && self.stats.usb_active {
            self.stats.pcm_frames += available as u64;
            if self.stats.primed {
                if self.pending > 0 {
                    self.stats.zero_filled_frames += (requested - available) as u64;
                }
            } else {
                self.stats.prefill_frames += (requested - available) as u64;
                self.stats.primed = available > 0;
            }
        }
    }

    fn timing(&mut self, late: bool, catch_up: bool) {
        if self.stats.subscribed && self.stats.primed && self.pending > 0 {
            self.stats.late_exchanges += u64::from(late);
            self.stats.catch_up_exchanges += u64::from(catch_up);
        }
    }
}

pub(crate) struct Duplex {
    channels: usize,
    playback: Queue,
    capture: Queue,
    managed: bool,
}

impl Duplex {
    pub(crate) fn new(channels: usize) -> Self {
        let capacity = QUEUE_FRAMES * channels;
        Self {
            channels,
            playback: Queue::new(capacity),
            capture: Queue::new(capacity),
            managed: false,
        }
    }

    pub(crate) fn set_subscriptions(&mut self, playback: bool, capture: bool) {
        self.managed = true;
        self.playback.subscribe(playback);
        self.capture.subscribe(capture);
    }

    pub(crate) fn stats(&mut self, now: Instant) -> BridgeStats {
        self.playback.expire(now);
        self.capture.expire(now);
        BridgeStats {
            playback: self.playback.stats,
            capture: self.capture.stats,
        }
    }

    fn direction(&mut self, capture: bool) -> &mut Queue {
        if capture { &mut self.capture } else { &mut self.playback }
    }

    pub(crate) fn submit(&mut self, capture: bool, now: Instant) -> u64 {
        let queue = self.direction(capture);
        queue.expire(now);
        queue.pending += 1;
        queue.stats.usb_active = true;
        queue.stats.generation
    }

    pub(crate) fn current(&mut self, capture: bool, generation: u64) -> bool {
        self.direction(capture).stats.generation == generation
    }

    pub(crate) fn finish(&mut self, capture: bool, generation: u64, completed: Option<Instant>) {
        let queue = self.direction(capture);
        if queue.stats.generation == generation {
            queue.pending -= 1;
            if completed.is_some() {
                queue.last_packet = completed;
            } else if queue.pending == 0 {
                queue.reset();
            }
        }
    }

    pub(crate) fn clear_playback(&mut self) {
        self.playback.reset();
    }

    pub(crate) fn clear_capture(&mut self) {
        self.capture.reset();
    }

    pub(crate) fn clear(&mut self) {
        self.clear_playback();
        self.clear_capture();
    }

    pub(crate) fn push_playback(&mut self, packet: &[u8], gain: f32) {
        let frames = packet.chunks_exact(self.channels * SAMPLE_BYTES);
        self.playback.stats.usb_frames += frames.len() as u64;
        if self.managed && !self.playback.stats.subscribed {
            return;
        }
        let skip = self.playback.make_room(frames.len(), self.channels);
        for frame in frames.skip(skip) {
            for bytes in frame.chunks_exact(SAMPLE_BYTES) {
                let sample = i32::from_le_bytes([0, bytes[0], bytes[1], bytes[2]]) >> 8;
                self.playback.samples.push_back(sample as f32 * gain / SCALE);
            }
        }
        self.playback.observe(self.channels);
    }

    pub(crate) fn pop_capture(&mut self, packet: &mut [u8], gain: f32) {
        let mut frames = packet.chunks_exact_mut(self.channels * SAMPLE_BYTES);
        self.capture.stats.usb_frames += frames.len() as u64;
        self.capture.read(frames.len(), self.channels);
        for frame in &mut frames {
            for bytes in frame.chunks_exact_mut(SAMPLE_BYTES) {
                let sample = self.capture.samples.pop_front().unwrap_or(0.0);
                let scaled = (sample * gain * SCALE).round();
                let pcm = scaled.clamp(-SCALE, SCALE - 1.0) as i32;
                bytes.copy_from_slice(&pcm.to_le_bytes()[..SAMPLE_BYTES]);
            }
        }
        frames.into_remainder().fill(0);
        self.capture.observe(self.channels);
    }

    pub(crate) fn exchange(&mut self, input: Option<&mut [f32]>, output: Option<&[f32]>) {
        if let Some(input) = input {
            let queue = &mut self.playback;
            if self.managed && !queue.stats.primed && queue.samples.len() < input.len() {
                if queue.stats.subscribed && queue.stats.usb_active {
                    queue.stats.prefill_frames += (input.len() / self.channels) as u64;
                }
                input.fill(0.0);
            } else {
                queue.read(input.len() / self.channels, self.channels);
                for sample in input {
                    *sample = queue.samples.pop_front().unwrap_or(0.0);
                }
                queue.observe(self.channels);
            }
        } else if !self.managed {
            self.playback.samples.clear();
            self.playback.observe(self.channels);
        }
        if let Some(output) = output {
            let queue = &mut self.capture;
            if self.managed && !(queue.stats.subscribed && queue.stats.usb_active) {
                return;
            }
            let skip = queue.make_room(output.len() / self.channels, self.channels);
            queue.samples.extend(output[skip * self.channels..].iter().map(|&sample| {
                if sample.is_finite() { sample } else { 0.0 }
            }));
            queue.observe(self.channels);
        } else if !self.managed {
            self.capture.samples.clear();
            self.capture.observe(self.channels);
        }
    }

    pub(crate) fn exchange_bridge(
        &mut self,
        before: &BridgeStats,
        input: Option<&mut [f32]>,
        output: Option<&[f32]>,
        late: bool,
        catch_up: bool,
    ) {
        let input = input.and_then(|samples| {
            if self.playback.stats.generation != before.playback.generation {
                samples.fill(0.0);
                return None;
            }
            self.playback.timing(late, catch_up);
            Some(samples)
        });
        let output = output.filter(|_| {
            if self.capture.stats.generation != before.capture.generation {
                return false;
            }
            self.capture.timing(late, catch_up);
            true
        });
        self.exchange(input, output);
    }
}
