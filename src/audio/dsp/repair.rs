use super::filters::{crossover, lowpass};
use super::{amp, frames_at, slew};

#[derive(Default)]
struct Edge {
    start: usize,
    before: f32,
    jump: f32,
    age: usize,
}
#[derive(Default)]
struct ClickLane {
    previous: f32,
    slope: f32,
    candidate: Option<Edge>,
}
pub(super) struct Declick {
    threshold: f32,
    lanes: Vec<ClickLane>,
    pending: Vec<f32>,
    length: usize,
    pos: usize,
    warmup: usize,
}
impl Declick {
    pub(super) fn latency_frames(&self) -> usize { self.length - 1 }
    pub(super) fn new(rate: f32, sensitivity: f32, ms: f32, channels: usize) -> Self {
        let length = frames_at(rate, ms) + 1;
        Self {
            threshold: 0.008 + 0.30 * (1.0 - sensitivity).powi(2),
            lanes: (0..channels).map(|_| ClickLane::default()).collect(),
            pending: vec![0.0; length * channels],
            length,
            pos: 0,
            warmup: 4,
        }
    }
    pub(super) fn process(&mut self, samples: &mut [f32], width: usize) {
        for frame in samples.chunks_exact_mut(width) {
            let read = (self.pos + 1) % self.length;
            for (ch, (x, lane)) in frame.iter_mut().zip(&mut self.lanes).enumerate() {
                self.pending[self.pos * width + ch] = *x;
                let delta = *x - lane.previous;
                if let Some(e) = &mut lane.candidate {
                    e.age += 1;
                    // Require a matching return edge as well as a return near the
                    // pre-click level. A step or a smooth crest is not a click.
                    let repaired = delta.signum() != e.jump.signum()
                        && delta.abs() > 0.55 * e.jump.abs()
                        && (*x - e.before).abs() < self.threshold + 0.25 * e.jump.abs();
                    if repaired {
                        let step = (*x - e.before) / (e.age + 1) as f32;
                        for k in 0..e.age {
                            let j = (e.start + k) % self.length;
                            self.pending[j * width + ch] = e.before + (k + 1) as f32 * step;
                        }
                    }
                    if repaired || e.age == self.length - 1 {
                        lane.candidate = None;
                    }
                } else if self.warmup == 0 && delta.abs() > self.threshold + 3.0 * lane.slope {
                    lane.candidate = Some(Edge {
                        start: self.pos,
                        before: lane.previous,
                        jump: delta,
                        age: 0,
                    });
                } else if self.warmup != 4 {
                    lane.slope = (0.985 * lane.slope).max(delta.abs());
                }
                lane.previous = *x;
                *x = self.pending[read * width + ch];
            }
            self.pos = read;
            self.warmup = self.warmup.saturating_sub(1);
        }
    }
}

const BANDS: usize = 5;
#[derive(Clone)]
struct NoiseBand {
    power: f32,
    minimum: f32,
    previous_min: f32,
    noise: f32,
    gain: f32,
}
impl Default for NoiseBand {
    fn default() -> Self {
        Self {
            power: 0.0,
            minimum: f32::INFINITY,
            previous_min: 0.0,
            noise: 1e-6,
            gain: 1.0,
        }
    }
}
#[derive(Clone, Default)]
struct NoiseLane {
    low: [f32; BANDS - 1],
    band: [NoiseBand; BANDS],
}
pub(super) struct Suppressor {
    split: [f32; BANDS - 1],
    lanes: Vec<NoiseLane>,
    floor: f32,
    power_rate: f32,
    open: f32,
    close: f32,
    period: usize,
    count: usize,
}
impl Suppressor {
    pub(super) fn new(rate: f32, limit_db: f32, channels: usize) -> Self {
        Self {
            split: [180., 700., 2300., 6200.].map(|hz| crossover(rate,hz)),
            lanes: vec![NoiseLane::default(); channels],
            floor: amp(-limit_db),
            power_rate: slew(rate, 12.0),
            open: slew(rate, 2.0),
            close: slew(rate, 25.0),
            period: frames_at(rate, 100.0),
            count: 0,
        }
    }
    pub(super) fn process(&mut self, samples: &mut [f32], width: usize) {
        if self.floor == 1.0 {
            return;
        }
        for frame in samples.chunks_exact_mut(width) {
            self.count = (self.count + 1) % self.period;
            for (x, lane) in frame.iter_mut().zip(&mut self.lanes) {
                let mut remainder = *x;
                let mut output = 0.0;
                for (i, band) in lane.band.iter_mut().enumerate() {
                    let part = if i < self.split.len() {
                        let low = lowpass(remainder, &mut lane.low[i], self.split[i]);
                        remainder -= low;
                        low
                    } else {
                        remainder
                    };
                    band.power += self.power_rate * (part * part - band.power);
                    band.minimum = band.minimum.min(band.power);
                    if self.count == 0 {
                        // Track two successive quiet windows; cap upward motion so
                        // a new foreground syllable does not become the noise floor.
                        let observed = band.minimum.min(band.previous_min);
                        band.noise = observed.clamp(1e-9, band.noise.max(1e-7) * 1.7);
                        band.previous_min = band.minimum;
                        band.minimum = f32::INFINITY;
                    }
                    let gain = (1.0 - 1.45 * band.noise / band.power.max(1e-12)).max(self.floor);
                    band.gain += (gain - band.gain)
                        * if gain > band.gain {
                            self.open
                        } else {
                            self.close
                        };
                    output += part * band.gain;
                }
                *x = output;
            }
        }
    }
}
