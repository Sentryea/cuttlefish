use super::{frames_at, slew};

struct Line {
    buf: Vec<f32>,
    pos: usize,
}
impl Line {
    fn new(n: usize) -> Self {
        Self {
            buf: vec![0.0; n],
            pos: 0,
        }
    }
    fn read(&self) -> f32 {
        self.buf[self.pos]
    }
    fn push(&mut self, x: f32) {
        self.buf[self.pos] = x;
        self.pos = (self.pos + 1) % self.buf.len();
    }
}

pub(super) struct Delay {
    line: Line,
    feedback: f32,
    mix: f32,
}
impl Delay {
    pub(super) fn latency_frames(&self, channels: usize) -> usize {
        if self.mix >= 1.0 { self.line.buf.len() / channels } else { 0 }
    }
    pub(super) fn new(rate: f32, ms: f32, feedback: f32, mix: f32, channels: usize) -> Self {
        Self {
            line: Line::new(frames_at(rate, ms) * channels),
            feedback,
            mix,
        }
    }
    pub(super) fn process(&mut self, samples: &mut [f32], _: usize) {
        for x in samples {
            let echo = self.line.read();
            self.line.push(*x + echo * self.feedback);
            *x = (1.0 - self.mix) * *x + self.mix * echo;
        }
    }
}

struct Comb {
    line: Line,
    memory: f32,
    feedback: f32,
}
struct Tank {
    combs: [Comb; 4],
    diffusers: [Line; 2],
    damping: f32,
}
impl Tank {
    fn new(rate: f32, right: bool, size: f32, damping: f32) -> Self {
        let length = |ms: f32| frames_at(rate, ms + if right { 0.53 } else { 0.0 });
        let rt60_ms = 220.0 + 2900.0 * size * size;
        let combs = [29.3, 32.1, 37.9, 41.7].map(|ms| {
            let n = length(ms);
            Comb {
                line: Line::new(n),
                memory: 0.0,
                feedback: 0.001_f32.powf(n as f32 / frames_at(rate, rt60_ms) as f32),
            }
        });
        Self {
            combs,
            diffusers: [5.3, 2.9].map(|ms| Line::new(length(ms))),
            damping: slew(rate, 0.004 + 0.55 * damping * damping),
        }
    }
    fn tick(&mut self, x: f32) -> f32 {
        let mut wet = 0.0;
        for c in &mut self.combs {
            let tap = c.line.read();
            c.memory += self.damping * (tap - c.memory);
            c.line.push(x + c.feedback * c.memory);
            wet += 0.25 * tap;
        }
        for d in &mut self.diffusers {
            let y = d.read() - 0.58 * wet;
            d.push(wet + 0.58 * y);
            wet = y;
        }
        wet
    }
}
pub(super) struct Reverb {
    tanks: Vec<Tank>,
    width: f32,
    mix: f32,
}
impl Reverb {
    pub(super) fn fully_wet(&self) -> bool { self.mix >= 1.0 }
    pub(super) fn new(rate: f32, size: f32, damping: f32, width: f32, mix: f32, channels: usize) -> Self {
        Self {
            tanks: (0..channels)
                .map(|ch| Tank::new(rate, ch % 2 == 1, size, damping))
                .collect(),
            width,
            mix,
        }
    }
    pub(super) fn process(&mut self, samples: &mut [f32], width: usize) {
        for frame in samples.chunks_exact_mut(width) {
            for (pair, tanks) in frame.chunks_mut(2).zip(self.tanks.chunks_mut(2)) {
                let left = pair[0];
                if pair.len() == 1 {
                    pair[0] = left * (1.0 - self.mix) + self.mix * tanks[0].tick(left);
                } else {
                    let right = pair[1];
                    let l = tanks[0].tick(0.75 * left + 0.25 * right);
                    let r = tanks[1].tick(0.75 * right + 0.25 * left);
                    let mid = 0.5 * (l + r);
                    let side = self.width * 0.5 * (l - r);
                    pair[0] = left * (1.0 - self.mix) + self.mix * (mid + side);
                    pair[1] = right * (1.0 - self.mix) + self.mix * (mid - side);
                }
            }
        }
    }
}
