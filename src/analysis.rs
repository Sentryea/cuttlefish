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
    Tuner,
    Phase,
}
impl Kind {
    pub const ALL: [Self; 6] = [
        Self::Level,
        Self::Lufs,
        Self::Waveform,
        Self::Spectrum,
        Self::Tuner,
        Self::Phase,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Level => "电平表",
            Self::Lufs => "响度表",
            Self::Waveform => "波形",
            Self::Spectrum => "频谱",
            Self::Tuner => "音高校音器",
            Self::Phase => "相位与声场",
        }
    }
    pub fn id(self) -> &'static str {
        match self {
            Self::Level => "analyzer:level",
            Self::Lufs => "analyzer:lufs",
            Self::Waveform => "analyzer:waveform",
            Self::Spectrum => "analyzer:spectrum",
            Self::Tuner => "analyzer:tuner",
            Self::Phase => "analyzer:phase",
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
    Tuner {
        hz: Option<f32>,
        midi: Option<f32>,
        cents: Option<f32>,
        clarity: f32,
        rms_db: f32,
        history: Vec<Option<f32>>,
    },
    Phase {
        correlation: f32,
        balance: f32,
        mid_rms: f32,
        side_rms: f32,
        points: Vec<[f32; 2]>,
    },
}
const N: usize = 2048;
const TUNER_WINDOW: usize = 4096;
const TUNER_HISTORY: usize = 48;
const PHASE_POINTS: usize = 96;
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
    Tuner {
        ring: Vec<f32>,
        pos: usize,
        count: usize,
        work: Vec<f32>,
        cmndf: Vec<f32>,
        history: VecDeque<Option<f32>>,
        smoothed_hz: Option<f32>,
        rate: u32,
    },
    Phase {
        ring_l: Vec<f32>,
        ring_r: Vec<f32>,
        pos: usize,
        count: usize,
        sum_ll: f64,
        sum_rr: f64,
        sum_lr: f64,
        sum_mid: f64,
        sum_side: f64,
        frames: usize,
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
            Kind::Tuner => Self::Tuner {
                ring: vec![0.; TUNER_WINDOW],
                pos: 0,
                count: 0,
                work: vec![0.; TUNER_WINDOW],
                cmndf: vec![0.; TUNER_WINDOW / 2 + 1],
                history: VecDeque::with_capacity(TUNER_HISTORY),
                smoothed_hz: None,
                rate,
            },
            Kind::Phase => Self::Phase {
                ring_l: vec![0.; PHASE_POINTS * 4],
                ring_r: vec![0.; PHASE_POINTS * 4],
                pos: 0,
                count: 0,
                sum_ll: 0.0,
                sum_rr: 0.0,
                sum_lr: 0.0,
                sum_mid: 0.0,
                sum_side: 0.0,
                frames: 0,
            },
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
            Self::Tuner {
                ring, pos, count, ..
            } => {
                for frame in samples.chunks_exact(width) {
                    let mono = if width >= 2 {
                        0.5 * (frame[0] + frame[1])
                    } else {
                        frame[0]
                    };
                    ring[*pos] = mono;
                    *pos = (*pos + 1) % TUNER_WINDOW;
                }
                *count = (*count + samples.len() / width).min(TUNER_WINDOW);
            }
            Self::Phase {
                ring_l,
                ring_r,
                pos,
                count,
                sum_ll,
                sum_rr,
                sum_lr,
                sum_mid,
                sum_side,
                frames,
            } => {
                let capacity = ring_l.len();
                for frame in samples.chunks_exact(width) {
                    let left = frame[0];
                    let right = if width >= 2 { frame[1] } else { frame[0] };
                    ring_l[*pos] = left;
                    ring_r[*pos] = right;
                    *pos = (*pos + 1) % capacity;
                    let fl = f64::from(left);
                    let fr = f64::from(right);
                    *sum_ll += fl * fl;
                    *sum_rr += fr * fr;
                    *sum_lr += fl * fr;
                    let mid = 0.5 * (fl + fr);
                    let side = 0.5 * (fl - fr);
                    *sum_mid += mid * mid;
                    *sum_side += side * side;
                    *frames += 1;
                }
                *count = (*count + samples.len() / width).min(capacity);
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
            Self::Tuner {
                ring,
                pos,
                count,
                work,
                cmndf,
                history,
                smoothed_hz,
                rate,
            } => {
                let detected = if *count >= TUNER_WINDOW / 2 {
                    let len = (*count).min(TUNER_WINDOW);
                    let start = (*pos + TUNER_WINDOW - len) % TUNER_WINDOW;
                    for idx in 0..len {
                        work[idx] = ring[(start + idx) % TUNER_WINDOW];
                    }
                    detect_pitch_yin(&work[..len], cmndf, *rate)
                } else {
                    PitchEstimate::silent()
                };
                let hz = match (detected.hz, *smoothed_hz) {
                    (Some(next), Some(prev)) => {
                        let ratio = (next / prev).max(prev / next);
                        // Smooth small pitch jitter while snapping cleanly on note jumps (> 0.6 semitone).
                        let merged = if ratio < 1.035 {
                            prev * 0.55 + next * 0.45
                        } else {
                            next
                        };
                        *smoothed_hz = Some(merged);
                        Some(merged)
                    }
                    (Some(next), None) => {
                        *smoothed_hz = Some(next);
                        Some(next)
                    }
                    (None, _) => {
                        *smoothed_hz = None;
                        None
                    }
                };
                let (midi, cents) = match hz {
                    Some(freq) => {
                        let m = 69.0 + 12.0 * (freq / 440.0).log2();
                        let nearest = m.round();
                        (Some(m), Some((m - nearest) * 100.0))
                    }
                    None => (None, None),
                };
                if history.len() == TUNER_HISTORY {
                    history.pop_front();
                }
                history.push_back(hz);
                Reading::Tuner {
                    hz,
                    midi,
                    cents,
                    clarity: detected.clarity,
                    rms_db: detected.rms_db,
                    history: history.iter().copied().collect(),
                }
            }
            Self::Phase {
                ring_l,
                ring_r,
                pos,
                count,
                sum_ll,
                sum_rr,
                sum_lr,
                sum_mid,
                sum_side,
                frames,
            } => {
                let denom = (*sum_ll * *sum_rr).sqrt();
                let correlation = if denom > 1e-12 {
                    (*sum_lr / denom).clamp(-1.0, 1.0) as f32
                } else {
                    0.0
                };
                let n = (*frames).max(1) as f64;
                let rms_l = (*sum_ll / n).sqrt();
                let rms_r = (*sum_rr / n).sqrt();
                let balance = if rms_l + rms_r > 1e-9 {
                    ((rms_r - rms_l) / (rms_l + rms_r)).clamp(-1.0, 1.0) as f32
                } else {
                    0.0
                };
                let mid_rms = (*sum_mid / n).sqrt() as f32;
                let side_rms = (*sum_side / n).sqrt() as f32;
                let capacity = ring_l.len();
                let available = (*count).min(capacity);
                let step = (available / PHASE_POINTS).max(1);
                let mut points = Vec::with_capacity(PHASE_POINTS);
                if available > 0 {
                    let start = (*pos + capacity - available) % capacity;
                    let mut idx = 0;
                    while idx < available && points.len() < PHASE_POINTS {
                        let slot = (start + idx) % capacity;
                        points.push([ring_l[slot].clamp(-1.0, 1.0), ring_r[slot].clamp(-1.0, 1.0)]);
                        idx += step;
                    }
                }
                *sum_ll = 0.0;
                *sum_rr = 0.0;
                *sum_lr = 0.0;
                *sum_mid = 0.0;
                *sum_side = 0.0;
                *frames = 0;
                Reading::Phase {
                    correlation,
                    balance,
                    mid_rms,
                    side_rms,
                    points,
                }
            }
        }
    }
}

struct PitchEstimate {
    hz: Option<f32>,
    clarity: f32,
    rms_db: f32,
}

impl PitchEstimate {
    fn silent() -> Self {
        Self {
            hz: None,
            clarity: 0.0,
            rms_db: -96.0,
        }
    }
}

/// YIN pitch estimator with cumulative mean normalized difference and parabolic interpolation.
fn detect_pitch_yin(samples: &[f32], cmndf: &mut [f32], rate: u32) -> PitchEstimate {
    let len = samples.len();
    if len < 512 || rate == 0 {
        return PitchEstimate::silent();
    }
    let mean = samples.iter().copied().map(f64::from).sum::<f64>() / len as f64;
    let energy = samples
        .iter()
        .map(|&s| {
            let v = f64::from(s) - mean;
            v * v
        })
        .sum::<f64>();
    let rms = (energy / len as f64).sqrt() as f32;
    let rms_db = if rms > 1e-6 {
        (20.0 * rms.log10()).max(-96.0)
    } else {
        -96.0
    };
    // Noise gate around -52 dBFS so ambient room noise doesn't bounce the tuner needle.
    if rms < 0.0025 {
        return PitchEstimate {
            hz: None,
            clarity: 0.0,
            rms_db,
        };
    }
    let half = len / 2;
    let min_tau = ((rate as f32 / 2200.0).floor() as usize).max(8);
    let max_tau = ((rate as f32 / 36.0).ceil() as usize).min(half.saturating_sub(1));
    if min_tau >= max_tau {
        return PitchEstimate {
            hz: None,
            clarity: 0.0,
            rms_db,
        };
    }
    let mean_f32 = mean as f32;
    cmndf[0] = 1.0;
    let mut running_sum = 0.0f64;
    for tau in 1..=max_tau {
        let mut diff = 0.0f64;
        for idx in 0..half {
            let delta = (samples[idx] - mean_f32) - (samples[idx + tau] - mean_f32);
            diff += f64::from(delta) * f64::from(delta);
        }
        running_sum += diff;
        cmndf[tau] = if running_sum > 1e-12 {
            (diff * tau as f64 / running_sum) as f32
        } else {
            1.0
        };
    }
    const THRESHOLD: f32 = 0.16;
    let mut best_tau = None;
    let mut tau = min_tau;
    while tau <= max_tau {
        if cmndf[tau] < THRESHOLD {
            while tau + 1 <= max_tau && cmndf[tau + 1] <= cmndf[tau] {
                tau += 1;
            }
            best_tau = Some(tau);
            break;
        }
        tau += 1;
    }
    let tau = match best_tau {
        Some(found) => found,
        None => {
            let mut min_idx = min_tau;
            let mut min_val = cmndf[min_tau];
            for candidate in (min_tau + 1)..=max_tau {
                if cmndf[candidate] < min_val {
                    min_val = cmndf[candidate];
                    min_idx = candidate;
                }
            }
            if min_val > 0.28 {
                return PitchEstimate {
                    hz: None,
                    clarity: (1.0 - min_val).clamp(0.0, 1.0),
                    rms_db,
                };
            }
            min_idx
        }
    };
    let clarity = (1.0 - cmndf[tau]).clamp(0.0, 1.0);
    let refined_tau = if tau > min_tau && tau < max_tau {
        let s0 = cmndf[tau - 1];
        let s1 = cmndf[tau];
        let s2 = cmndf[tau + 1];
        let denom = 2.0 * (s0 - 2.0 * s1 + s2);
        if denom.abs() > 1e-9 {
            tau as f32 + ((s0 - s2) / denom).clamp(-0.5, 0.5)
        } else {
            tau as f32
        }
    } else {
        tau as f32
    };
    PitchEstimate {
        hz: (refined_tau > 0.0).then_some(rate as f32 / refined_tau),
        clarity,
        rms_db,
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
                Reading::Tuner {
                    hz,
                    cents,
                    clarity,
                    ..
                } => {
                    let expected_hz = 48.0 * rate as f32 / N as f32;
                    assert!((hz.unwrap() - expected_hz).abs() < 1.5);
                    assert!(cents.unwrap().abs() <= 50.0);
                    assert!(clarity > 0.9);
                }
                Reading::Phase {
                    correlation,
                    balance,
                    points,
                    ..
                } => {
                    assert!(correlation.abs() < 1e-4);
                    assert!((balance + 1.0).abs() < 1e-3);
                    assert!(!points.is_empty());
                }
            }
        }
    }

    #[test]
    fn tuner_detects_concert_a_and_guitar_low_e_accurately() {
        let rate = 48_000;
        for target_hz in [82.4069f32, 110.0, 220.0, 440.0, 880.0] {
            let mut meter = Meter::new(Kind::Tuner, 2, rate).unwrap();
            let samples: Vec<f32> = (0..TUNER_WINDOW)
                .flat_map(|idx| {
                    let t = idx as f32 / rate as f32;
                    let val = 0.45 * (std::f32::consts::TAU * target_hz * t).sin()
                        + 0.15 * (std::f32::consts::TAU * target_hz * 2.0 * t).sin();
                    [val, val]
                })
                .collect();
            meter.observe(&samples, 2);
            let Reading::Tuner {
                hz,
                cents,
                clarity,
                history,
                ..
            } = meter.read()
            else {
                panic!("expected tuner reading");
            };
            let detected = hz.expect("should detect pitch");
            assert!(
                (detected - target_hz).abs() < target_hz * 0.004,
                "target={target_hz}, detected={detected}"
            );
            assert!(clarity > 0.9, "clarity={clarity}");
            assert!(cents.unwrap().abs() < 8.0, "cents={cents:?}");
            assert_eq!(history.len(), 1);
        }
    }

    #[test]
    fn phase_meter_distinguishes_mono_in_phase_and_anti_phase() {
        let rate = 48_000;
        let mut in_phase = Meter::new(Kind::Phase, 2, rate).unwrap();
        let mut anti_phase = Meter::new(Kind::Phase, 2, rate).unwrap();
        let frames = 1024;
        let mono: Vec<f32> = (0..frames)
            .flat_map(|i| {
                let s = 0.5 * (std::f32::consts::TAU * 440.0 * i as f32 / rate as f32).sin();
                [s, s]
            })
            .collect();
        let inverted: Vec<f32> = (0..frames)
            .flat_map(|i| {
                let s = 0.5 * (std::f32::consts::TAU * 440.0 * i as f32 / rate as f32).sin();
                [s, -s]
            })
            .collect();
        in_phase.observe(&mono, 2);
        anti_phase.observe(&inverted, 2);
        let Reading::Phase {
            correlation: c1,
            balance: b1,
            mid_rms: m1,
            side_rms: s1,
            ..
        } = in_phase.read()
        else {
            panic!("expected phase");
        };
        assert!((c1 - 1.0).abs() < 1e-4);
        assert!(b1.abs() < 1e-4);
        assert!(m1 > 0.3 && s1 < 1e-5);
        let Reading::Phase {
            correlation: c2,
            mid_rms: m2,
            side_rms: s2,
            ..
        } = anti_phase.read()
        else {
            panic!("expected phase");
        };
        assert!((c2 + 1.0).abs() < 1e-4);
        assert!(m2 < 1e-5 && s2 > 0.3);
    }
}
