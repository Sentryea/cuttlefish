//! Non-destructive graph taps. Only the selected instrument is allocated and fed.
use ebur128::{EbuR128, Mode};
use realfft::{num_complex::Complex32, RealFftPlanner, RealToComplex};
use serde::{Deserialize, Serialize};
use std::{collections::VecDeque, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Level,
    Lufs,
    Waveform,
    Spectrum,
}
impl Kind {
    pub const ALL: [Self; 4] = [Self::Level, Self::Lufs, Self::Waveform, Self::Spectrum];
    pub fn name(self) -> &'static str {
        match self {
            Self::Level => "电平表",
            Self::Lufs => "响度表",
            Self::Waveform => "波形",
            Self::Spectrum => "频谱",
        }
    }
    pub fn id(self) -> &'static str {
        match self {
            Self::Level => "analyzer:level",
            Self::Lufs => "analyzer:lufs",
            Self::Waveform => "analyzer:waveform",
            Self::Spectrum => "analyzer:spectrum",
        }
    }
}
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Reading {
    Level {
        peaks: Vec<f32>,
        rms: Vec<f32>,
    },
    Lufs {
        momentary: Option<f64>,
        short_term: Option<f64>,
        integrated: Option<f64>,
    },
    Waveform {
        envelope: Vec<[f32; 2]>,
        duration_ms: f64,
    },
    Spectrum {
        db: Vec<f32>,
        hz_per_bin: f32,
    },
}
const N: usize = 2048;
pub enum Meter {
    Level {
        peaks: Vec<f32>,
        energy: Vec<f64>,
        frames: usize,
    },
    Lufs {
        meter: EbuR128,
        frames: u64,
        rate: u32,
    },
    Waveform {
        envelope: VecDeque<[f32; 2]>,
        partial: [f32; 2],
        frames: usize,
        rate: u32,
    },
    Spectrum {
        fft: Arc<dyn RealToComplex<f32>>,
        ring: Vec<f32>,
        pos: usize,
        count: usize,
        window: Vec<f32>,
        input: Vec<f32>,
        output: Vec<Complex32>,
        scratch: Vec<Complex32>,
        rate: u32,
    },
}
impl Meter {
    pub fn new(kind: Kind, width: usize, rate: u32) -> Result<Self, String> {
        Ok(match kind {
            Kind::Level => Self::Level {
                peaks: vec![0.; width],
                energy: vec![0.; width],
                frames: 0,
            },
            Kind::Lufs => Self::Lufs {
                meter: EbuR128::new(width as u32, rate, Mode::I | Mode::S | Mode::HISTOGRAM)
                    .map_err(|e| e.to_string())?,
                frames: 0,
                rate,
            },
            Kind::Waveform => Self::Waveform {
                envelope: VecDeque::with_capacity(96),
                partial: [f32::INFINITY, f32::NEG_INFINITY],
                frames: 0,
                rate,
            },
            Kind::Spectrum => {
                let fft = RealFftPlanner::<f32>::new().plan_fft_forward(N);
                Self::Spectrum {
                    ring: vec![0.; N],
                    pos: 0,
                    count: 0,
                    window: (0..N)
                        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos())
                        .collect(),
                    input: fft.make_input_vec(),
                    output: fft.make_output_vec(),
                    scratch: fft.make_scratch_vec(),
                    fft,
                    rate,
                }
            }
        })
    }
    pub fn observe(&mut self, samples: &[f32], width: usize) {
        match self {
            Self::Level {
                peaks,
                energy,
                frames,
            } => {
                *frames += samples.len() / width;
                for frame in samples.chunks_exact(width) {
                    for (ch, &s) in frame.iter().enumerate() {
                        peaks[ch] = peaks[ch].max(s.abs());
                        energy[ch] += f64::from(s).powi(2);
                    }
                }
            }
            Self::Lufs { meter, frames, .. } => {
                if meter.add_frames_f32(samples).is_ok() {
                    *frames += (samples.len() / width) as u64;
                }
            }
            Self::Waveform {
                envelope,
                partial,
                frames,
                ..
            } => {
                for frame in samples.chunks_exact(width) {
                    let x = frame[0];
                    partial[0] = partial[0].min(x);
                    partial[1] = partial[1].max(x);
                    *frames += 1;
                    if *frames == 128 {
                        if envelope.len() == 96 {
                            envelope.pop_front();
                        }
                        envelope.push_back(*partial);
                        *partial = [f32::INFINITY, f32::NEG_INFINITY];
                        *frames = 0;
                    }
                }
            }
            Self::Spectrum {
                ring, pos, count, ..
            } => {
                for frame in samples.chunks_exact(width) {
                    ring[*pos] = frame[0];
                    *pos = (*pos + 1) % N;
                }
                *count = (*count + samples.len() / width).min(N);
            }
        }
    }
    pub fn read(&mut self) -> Reading {
        match self {
            Self::Level {
                peaks,
                energy,
                frames,
            } => {
                let reading = Reading::Level {
                    peaks: peaks.clone(),
                    rms: energy
                        .iter()
                        .map(|e| (e / (*frames).max(1) as f64).sqrt() as f32)
                        .collect(),
                };
                peaks.fill(0.);
                energy.fill(0.);
                *frames = 0;
                reading
            }
            Self::Lufs {
                meter,
                frames,
                rate,
            } => {
                let finite = |r: Result<f64, _>| r.ok().filter(|v| v.is_finite());
                Reading::Lufs {
                    momentary: (*frames >= u64::from(*rate) * 4 / 10)
                        .then(|| finite(meter.loudness_momentary()))
                        .flatten(),
                    short_term: (*frames >= u64::from(*rate) * 3)
                        .then(|| finite(meter.loudness_shortterm()))
                        .flatten(),
                    integrated: finite(meter.loudness_global()),
                }
            }
            Self::Waveform { envelope, rate, .. } => Reading::Waveform {
                envelope: envelope.iter().copied().collect(),
                duration_ms: envelope.len() as f64 * 128_000.0 / f64::from(*rate),
            },
            Self::Spectrum {
                fft,
                ring,
                pos,
                count,
                window,
                input,
                output,
                scratch,
                rate,
            } => {
                let mut db = vec![];
                if *count == N {
                    for i in 0..N {
                        input[i] = ring[(*pos + i) % N] * window[i];
                    }
                    if fft.process_with_scratch(input, output, scratch).is_ok() {
                        db = output
                            .iter()
                            .enumerate()
                            .map(|(i, v)| {
                                let norm = if i == 0 || i == N / 2 { 2. } else { 4. };
                                20. * (v.norm() * norm / N as f32).max(1e-6).log10()
                            })
                            .collect();
                    }
                }
                Reading::Spectrum {
                    db,
                    hz_per_bin: *rate as f32 / N as f32,
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn observations_preserve_channel_identity_and_physical_units() {
        let width = 2;
        let rate = 44100;
        let tone: Vec<_> = (0..N)
            .flat_map(|i| {
                [
                    0.5 * (std::f32::consts::TAU * 48. * i as f32 / N as f32).sin(),
                    0.,
                ]
            })
            .collect();
        for kind in Kind::ALL {
            let mut m = Meter::new(kind, width, rate).unwrap();
            for _ in 0..90 {
                m.observe(&tone, width);
            }
            match m.read() {
                Reading::Level { peaks, rms } => {
                    assert_eq!(peaks, [0.5, 0.]);
                    assert!((rms[0] - 0.5 / 2f32.sqrt()).abs() < 0.001);
                }
                Reading::Lufs {
                    momentary,
                    short_term,
                    integrated,
                } => {
                    for v in [momentary, short_term, integrated] {
                        assert!((v.unwrap() + 9.).abs() < 0.4);
                    }
                }
                Reading::Waveform { envelope, duration_ms } => {
                    assert!((duration_ms - envelope.len() as f64 * 128000.0 / f64::from(rate)).abs() < 1e-6);
                    assert!(envelope.len() == 96 && envelope[0][0] < -0.49 && envelope[0][1] > 0.49)
                }
                Reading::Spectrum { db, hz_per_bin } => {
                    let peak = db
                        .iter()
                        .enumerate()
                        .max_by(|a, b| a.1.total_cmp(b.1))
                        .unwrap();
                    assert_eq!(peak.0, 48);
                    assert!((peak.1 + 6.0206).abs() < 0.01);
                    assert_eq!(hz_per_bin, 44100. / 2048.);
                }
            }
        }
    }
}
