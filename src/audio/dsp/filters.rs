use super::{amp, db, slew};
use std::f64::consts::{SQRT_2, TAU};

pub(super) struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    state: Vec<[f64; 2]>,
}
impl Biquad {
    fn new(b: [f64; 3], a: [f64; 3], channels: usize) -> Self {
        Self {
            b: b.map(|b| b / a[0]),
            a: [a[1] / a[0], a[2] / a[0]],
            state: vec![[0.0; 2]; channels],
        }
    }
    pub(super) fn highpass(rate:f32, hz: f32, channels: usize) -> Self {
        let (sin, cos) = (TAU * f64::from(hz / rate)).sin_cos();
        let a = sin / SQRT_2;
        let b = (1.0 + cos) * 0.5;
        Self::new([b, -2.0 * b, b], [1.0 + a, -2.0 * cos, 1.0 - a], channels)
    }
    pub(super) fn peak(rate:f32, hz: f32, gain_db: f32, q: f32, channels: usize) -> Self {
        let (sin, cos) = (TAU * f64::from(hz / rate)).sin_cos();
        let alpha = sin / (2.0 * f64::from(q));
        let a = 10_f64.powf(f64::from(gain_db) / 40.0);
        Self::new(
            [1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a],
            [1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a],
            channels,
        )
    }
    fn high_shelf(rate: f32, hz: f32, gain_db: f32, channels: usize) -> Self {
        let (sin, cos) = (TAU * f64::from(hz / rate)).sin_cos();
        let a = 10_f64.powf(f64::from(gain_db) / 40.0);
        let (p, m, s) = (a + 1.0, a - 1.0, (2.0 * a).sqrt() * sin);
        Self::new(
            [
                a * (p + m * cos + s),
                -2.0 * a * (m + p * cos),
                a * (p + m * cos - s),
            ],
            [p - m * cos + s, 2.0 * (m - p * cos), p - m * cos - s],
            channels,
        )
    }
    pub(super) fn process(&mut self, samples: &mut [f32], width: usize) {
        for frame in samples.chunks_exact_mut(width) {
            for (x, z) in frame.iter_mut().zip(&mut self.state) {
                let input = f64::from(*x);
                let y = self.b[0] * input + z[0];
                z[0] = self.b[1] * input - self.a[0] * y + z[1];
                z[1] = self.b[2] * input - self.a[1] * y;
                *x = y as f32;
            }
        }
        for v in self.state.iter_mut().flatten() {
            if v.abs() < 1e-30 {
                *v = 0.0;
            }
        }
    }
}

pub(super) const BANDS: [f32; 10] = [
    32., 64., 125., 250., 500., 1000., 2000., 4000., 8000., 16000.,
];
pub(super) struct GraphicEq {
    base: f32,
    transitions: Vec<Biquad>,
}
impl GraphicEq {
    pub(super) fn new(rate: f32, gains: [f32; 10], channels: usize) -> Self {
        // One shelf per change between adjacent bands. Equal sliders give an
        // exact broadband gain; a flat bank does not color or delay the dry path.
        let transitions = gains
            .windows(2)
            .zip(BANDS.windows(2))
            .filter(|(g, _)| g[0] != g[1])
            .map(|(g, f)| Biquad::high_shelf(rate, (f[0] * f[1]).sqrt(), g[1] - g[0], channels))
            .collect();
        Self {
            base: amp(gains[0]),
            transitions,
        }
    }
    pub(super) fn process(&mut self, samples: &mut [f32], width: usize) {
        for x in samples.iter_mut() {
            *x *= self.base;
        }
        for filter in &mut self.transitions {
            filter.process(samples, width);
        }
    }
}

// Bilinear one-pole low-pass; x - low shares the crossover phase and the two
// bands reconstruct x exactly when the gain is unity.
pub(super) fn crossover(rate: f32, hz: f32) -> f32 {
    let g = (std::f32::consts::PI * hz / rate).tan();
    g / (1.0 + g)
}
pub(super) fn lowpass(x: f32, state: &mut f32, coeff: f32) -> f32 {
    let v = (x - *state) * coeff;
    let low = *state + v;
    *state = low + v;
    low
}

pub(super) struct DeEsser {
    split: f32,
    state: Vec<f32>,
    high: Vec<f32>,
    threshold: f32,
    slope: f32,
    attack: f32,
    release: f32,
    reduction: f32,
}
impl DeEsser {
    pub(super) fn new(rate: f32, hz: f32, threshold: f32, ratio: f32, channels: usize) -> Self {
        Self {
            split: crossover(rate,hz),
            state: vec![0.; channels],
            high: vec![0.; channels],
            threshold,
            slope: 1.0 - ratio.recip(),
            attack: slew(rate, 0.2),
            release: slew(rate, 50.0),
            reduction: 0.0,
        }
    }
    pub(super) fn process(&mut self, samples: &mut [f32], width: usize) {
        for frame in samples.chunks_exact_mut(width) {
            let mut peak = 0.0_f32;
            for ((&x, z), hi) in frame.iter().zip(&mut self.state).zip(&mut self.high) {
                *hi = x - lowpass(x, z, self.split);
                peak = peak.max(hi.abs());
            }
            let target = self.slope * (db(peak) - self.threshold).max(0.0);
            self.reduction += (target - self.reduction)
                * if target > self.reduction {
                    self.attack
                } else {
                    self.release
                };
            let removed = 1.0 - amp(-self.reduction);
            for (x, hi) in frame.iter_mut().zip(&self.high) {
                *x -= hi * removed;
            }
        }
    }
}
