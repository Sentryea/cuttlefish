//! Built-in stages run on interleaved engine-rate frames. Open once per node;
//! state, delay lines and scratch storage survive render block boundaries.
use crate::profile::Stage;
#[path = "dsp/dynamics.rs"]
mod dynamics;
#[path = "dsp/filters.rs"]
mod filters;
#[path = "dsp/repair.rs"]
mod repair;
#[path = "dsp/space.rs"]
mod space;
use dynamics::{Compressor, Gate, Limiter};
use filters::{Biquad, DeEsser, GraphicEq};
use repair::{Declick, Suppressor};
use space::{Delay, Reverb};

#[cfg(test)]
const RATE: f32 = crate::audio::ENGINE_RATE;
fn amp(db: f32) -> f32 {
    10_f32.powf(db / 20.0)
}
fn db(level: f32) -> f32 {
    20.0 * level.max(1e-8).log10()
}
#[cfg(test)]
fn frames(ms:f32) -> usize { frames_at(RATE, ms) }
fn frames_at(rate: f32, ms: f32) -> usize {
    (rate * ms / 1000.0).round() as usize
}
fn slew(rate: f32, ms: f32) -> f32 {
    -(-1000.0 / (rate * ms)).exp_m1()
}
fn clean(x: f32) -> f32 {
    if x.is_finite() {
        x
    } else {
        0.0
    }
}

pub(super) struct StageProcessor(Dsp);
enum Dsp {
    Gain([f32; 2]),
    Mute(bool),
    Filter(Biquad),
    Eq(GraphicEq),
    Compressor(Compressor),
    Limiter(Limiter),
    Gate(Gate),
    Delay(Delay),
    Reverb(Reverb),
    Saturator { ceiling: f32, drive: f32 },
    DeEsser(DeEsser),
    Declick(Declick),
    Noise(Suppressor),
}

impl StageProcessor {
    /// Fixed transport delay only. Filter phase, attack/release and echo tails
    /// are not additional block buffers. A fully wet reverb has no one delay.
    pub(super) fn latency_frames(&self, channels: usize) -> Option<u64> {
        Some(match &self.0 {
            Dsp::Limiter(p) => p.latency_frames(channels),
            Dsp::Declick(p) => p.latency_frames(),
            Dsp::Delay(p) => p.latency_frames(channels),
            Dsp::Reverb(p) if p.fully_wet() => return None,
            _ => 0,
        } as u64)
    }
    #[cfg(test)]
    pub(super) fn new(stage: &Stage, channels: usize) -> Self { Self::at_rate(stage,channels,RATE as u32) }
    pub(super) fn at_rate(stage: &Stage, channels: usize, sample_rate: u32) -> Self {
        let rate = sample_rate as f32;
        Self(match *stage {
            Stage::Mute { muted } => Dsp::Mute(muted),
            Stage::Gain { db } => Dsp::Gain([amp(db); 2]),
            Stage::ChannelBalance {
                left_gain_db,
                right_gain_db,
            } => Dsp::Gain([amp(left_gain_db), amp(right_gain_db)]),
            Stage::HighPass { hz } => Dsp::Filter(Biquad::highpass(rate, hz, channels)),
            Stage::PeakEq { hz, db, q } => Dsp::Filter(Biquad::peak(rate, hz, db, q, channels)),
            Stage::GraphicEq { gains_db } => Dsp::Eq(GraphicEq::new(rate, gains_db, channels)),
            Stage::Compressor {
                threshold_db,
                ratio,
                attack_ms,
                release_ms,
                knee_db,
                makeup_db,
            } => Dsp::Compressor(Compressor::new(rate,
                threshold_db,
                ratio,
                attack_ms,
                release_ms,
                knee_db,
                makeup_db,
            )),
            Stage::Limiter {
                ceiling_db,
                lookahead_ms,
                release_ms,
            } => Dsp::Limiter(Limiter::new(rate, ceiling_db, lookahead_ms, release_ms, channels)),
            Stage::NoiseGate {
                threshold_db,
                range_db,
                attack_ms,
                hold_ms,
                release_ms,
            } => Dsp::Gate(Gate::new(rate,
                threshold_db,
                range_db,
                attack_ms,
                hold_ms,
                release_ms,
            )),
            Stage::Delay {
                time_ms,
                feedback,
                mix,
            } => Dsp::Delay(Delay::new(rate, time_ms, feedback, mix, channels)),
            Stage::Reverb {
                room_size,
                damping,
                width,
                mix,
            } => Dsp::Reverb(Reverb::new(rate, room_size, damping, width, mix, channels)),
            Stage::Saturator {
                threshold_db,
                drive_db,
            } => Dsp::Saturator {
                ceiling: amp(threshold_db),
                drive: amp(drive_db),
            },
            Stage::DeEsser {
                frequency,
                threshold_db,
                ratio,
            } => Dsp::DeEsser(DeEsser::new(rate, frequency, threshold_db, ratio, channels)),
            Stage::Declick {
                sensitivity,
                max_width_ms,
            } => Dsp::Declick(Declick::new(rate, sensitivity, max_width_ms, channels)),
            Stage::NoiseSuppressor {
                attenuation_limit_db,
            } => Dsp::Noise(Suppressor::new(rate, attenuation_limit_db, channels)),
        })
    }

    pub(super) fn process(&mut self, samples: &mut [f32], width: usize, key: Option<&[f32]>) {
        for s in samples.iter_mut() {
            *s = clean(*s);
        }
        match &mut self.0 {
            Dsp::Mute(true) => samples.fill(0.0),
            Dsp::Mute(false) => (),
            Dsp::Gain(g) => {
                for frame in samples.chunks_exact_mut(width) {
                    for (ch, x) in frame.iter_mut().enumerate() {
                        *x *= g[ch % 2];
                    }
                }
            }
            Dsp::Filter(p) => p.process(samples, width),
            Dsp::Eq(p) => p.process(samples, width),
            Dsp::Compressor(p) => p.process(samples, width, key),
            Dsp::Gate(p) => p.process(samples, width, key),
            Dsp::Limiter(p) => p.process(samples, width),
            Dsp::Delay(p) => p.process(samples, width),
            Dsp::Reverb(p) => p.process(samples, width),
            Dsp::DeEsser(p) => p.process(samples, width),
            Dsp::Declick(p) => p.process(samples, width),
            Dsp::Noise(p) => p.process(samples, width),
            Dsp::Saturator { ceiling, drive } => {
                for x in samples {
                    *x = *ceiling * (*x * *drive / *ceiling).tanh();
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "dsp/tests.rs"]
mod tests;
