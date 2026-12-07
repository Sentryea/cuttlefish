use std::collections::VecDeque;
use std::sync::Arc;

pub const BIN_FRAMES: usize = 256;
pub const BINS: usize = 128;

#[derive(Clone, Copy, Debug)]
struct Window {
    min: f32,
    max: f32,
    squares: f64,
}

impl Default for Window {
    fn default() -> Self {
        Self {
            min: f32::INFINITY,
            max: f32::NEG_INFINITY,
            squares: 0.0,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Channel {
    pub wave: Vec<[f32; 2]>,
    pub peak: f32,
    pub rms: f32,
    pub clips: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub frames: u64,
    pub channels: Arc<[Channel]>,
}

#[derive(Default)]
struct History {
    windows: VecDeque<Window>,
    pending: Window,
    clips: u64,
}

#[derive(Default)]
pub struct Telemetry {
    frames: u64,
    scope: u64,
    channels: Vec<History>,
}

impl Telemetry {
    pub fn record(&mut self, scope: u64, interleaved: &[f32], width: usize, master: f32, frames: usize) {
        if self.scope != scope || self.channels.len() != width {
            self.frames = 0;
            self.scope = scope;
            self.channels.clear();
            self.channels.resize_with(width, History::default);
        }
        if width == 0 {
            self.frames += frames as u64;
            return;
        }
        for frame in interleaved.chunks_exact(width) {
            self.frames += 1;
            for (history, sample) in self.channels.iter_mut().zip(frame) {
                let level = if sample.is_finite() {
                    sample * master
                } else {
                    0.0
                };
                history.pending.min = history.pending.min.min(level);
                history.pending.max = history.pending.max.max(level);
                history.pending.squares += f64::from(level).powi(2);
                history.clips += u64::from(level.abs() >= 1.0);
                if self.frames % BIN_FRAMES as u64 == 0 {
                    if history.windows.len() == BINS {
                        history.windows.pop_front();
                    }
                    history
                        .windows
                        .push_back(std::mem::take(&mut history.pending));
                }
            }
        }
    }

    pub fn report(&self) -> Report {
        Report {
            frames: self.frames,
            channels: self
                .channels
                .iter()
                .map(|h| {
                    let mut channel = Channel {
                        clips: h.clips,
                        ..Default::default()
                    };
                    let mut squares = 0.0;
                    for point in &h.windows {
                        channel.peak = channel.peak.max(point.min.abs()).max(point.max.abs());
                        squares += point.squares;
                        channel.wave.push([point.min, point.max]);
                    }
                    if !h.windows.is_empty() {
                        channel.rms =
                            (squares / (BIN_FRAMES * h.windows.len()) as f64).sqrt() as f32;
                    }
                    channel
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meter_reads_post_fader_samples_and_keeps_channel_counts_separate() {
        let mut stats = Telemetry::default();
        let samples: Vec<_> = (0..BIN_FRAMES * 2)
            .flat_map(|i| [if i % 2 == 0 { 2.0 } else { -2.0 }, 0.25])
            .collect();
        stats.record(7, &samples, 2, 0.5, samples.len() / 2);
        let report = stats.report();
        assert_eq!(report.frames, (BIN_FRAMES * 2) as u64);
        assert_eq!(report.channels[0].wave, [[-1.0, 1.0], [-1.0, 1.0]]);
        assert_eq!(report.channels[0].clips, report.frames);
        assert_eq!(report.channels[1].rms, 0.125);
        assert_eq!(report.channels[1].clips, 0);
        stats.record(8, &samples[..0], 2, 0.5, 0);
        assert_eq!(stats.report().frames, 0);
    }
}
