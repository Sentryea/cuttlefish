use super::{amp, clean, db, frames_at, slew};
use std::collections::VecDeque;

fn peak(frame: &[f32], key: Option<&[f32]>, i: usize) -> f32 {
    match key {
        Some(k) => clean(k[i]).abs(),
        None => frame.iter().map(|x| x.abs()).fold(0.0, f32::max),
    }
}

pub(super) struct Compressor {
    threshold: f32,
    slope: f32,
    knee: f32,
    makeup: f32,
    attack: f32,
    release: f32,
    reduction: f32,
}
impl Compressor {
    pub(super) fn new(rate: f32,
        threshold: f32,
        ratio: f32,
        attack: f32,
        release: f32,
        knee: f32,
        makeup: f32,
    ) -> Self {
        Self {
            threshold,
            slope: 1.0 - ratio.recip(),
            knee,
            makeup,
            attack: slew(rate, attack),
            release: slew(rate, release),
            reduction: 0.0,
        }
    }
    pub(super) fn process(&mut self, samples: &mut [f32], width: usize, key: Option<&[f32]>) {
        for (i, frame) in samples.chunks_exact_mut(width).enumerate() {
            let over = db(peak(frame, key, i)) - self.threshold;
            let excess = if self.knee > 0.0 && over.abs() < 0.5 * self.knee {
                (over + self.knee * 0.5).powi(2) / (2.0 * self.knee)
            } else {
                over.max(0.0)
            };
            let target = self.slope * excess;
            self.reduction += (target - self.reduction)
                * if target > self.reduction {
                    self.attack
                } else {
                    self.release
                };
            let gain = amp(self.makeup - self.reduction);
            for x in frame {
                *x *= gain;
            }
        }
    }
}

pub(super) struct Gate {
    threshold: f32,
    floor: f32,
    attack: f32,
    release: f32,
    hold_frames: usize,
    remaining: usize,
    gain: f32,
}
impl Gate {
    pub(super) fn new(rate: f32, threshold: f32, range: f32, attack: f32, hold: f32, release: f32) -> Self {
        let floor = amp(range);
        Self {
            threshold: amp(threshold),
            floor,
            attack: slew(rate, attack),
            release: slew(rate, release),
            hold_frames: frames_at(rate, hold),
            remaining: 0,
            gain: floor,
        }
    }
    pub(super) fn process(&mut self, samples: &mut [f32], width: usize, key: Option<&[f32]>) {
        for (i, frame) in samples.chunks_exact_mut(width).enumerate() {
            let triggered = peak(frame, key, i) >= self.threshold;
            let (target, alpha) = if triggered || self.remaining > 0 {
                (1.0, self.attack)
            } else {
                (self.floor, self.release)
            };
            self.remaining = if triggered {
                self.hold_frames
            } else {
                self.remaining.saturating_sub(1)
            };
            self.gain += alpha * (target - self.gain);
            for x in frame {
                *x *= self.gain;
            }
        }
    }
}

pub(super) struct Limiter {
    ceiling: f32,
    release: f32,
    gain: f32,
    clock: u64,
    peaks: VecDeque<(u64, f32)>,
    audio: Vec<f32>,
    pos: usize,
    gains: Vec<f32>,
    gain_pos: usize,
    sum: f64,
}
impl Limiter {
    pub(super) fn latency_frames(&self, channels: usize) -> usize { self.audio.len() / channels }
    pub(super) fn new(rate: f32, ceiling: f32, lookahead: f32, release: f32, channels: usize) -> Self {
        let delay = frames_at(rate, lookahead);
        Self {
            ceiling: amp(ceiling),
            release: slew(rate, release),
            gain: 1.0,
            clock: 0,
            peaks: VecDeque::with_capacity(delay + 1),
            audio: vec![0.0; delay * channels],
            pos: 0,
            gains: vec![1.0; delay + 1],
            gain_pos: 0,
            sum: (delay + 1) as f64,
        }
    }
    pub(super) fn process(&mut self, samples: &mut [f32], width: usize) {
        let window = self.gains.len();
        for frame in samples.chunks_exact_mut(width) {
            let p = peak(frame, None, 0);
            if self
                .peaks
                .front()
                .is_some_and(|v| self.clock - v.0 >= window as u64)
            {
                self.peaks.pop_front();
            }
            while self.peaks.back().is_some_and(|v| v.1 <= p) {
                self.peaks.pop_back();
            }
            self.peaks.push_back((self.clock, p));
            let target = self.ceiling / self.peaks[0].1.max(self.ceiling);
            self.gain = if target <= self.gain {
                target
            } else {
                self.gain + self.release * (target - self.gain)
            };
            // Every gain in this average has seen the delayed output sample's peak.
            // A transient therefore gets a gradual attack and still meets the ceiling.
            self.sum += f64::from(self.gain) - f64::from(self.gains[self.gain_pos]);
            self.gains[self.gain_pos] = self.gain;
            let gain = (self.sum / window as f64) as f32;
            for (x, delayed) in frame.iter_mut().zip(&mut self.audio[self.pos..]) {
                *x = std::mem::replace(delayed, *x) * gain;
            }
            self.pos = (self.pos + width) % self.audio.len();
            self.gain_pos = (self.gain_pos + 1) % window;
            self.clock += 1;
        }
    }
}
