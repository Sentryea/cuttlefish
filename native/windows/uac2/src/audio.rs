use std::collections::VecDeque;

pub(crate) const PACKET_BYTES: usize = 48 * 2 * 3;
const QUEUE_SAMPLES: usize = 4 * 512 * 2;
const SCALE: f32 = 8_388_608.0;

struct Queue(VecDeque<f32>);

impl Default for Queue {
    fn default() -> Self {
        Self(VecDeque::with_capacity(QUEUE_SAMPLES))
    }
}

impl Queue {
    fn push(&mut self, sample: f32) {
        if self.0.len() == QUEUE_SAMPLES {
            self.0.pop_front();
        }
        self.0.push_back(sample);
    }

    fn pop(&mut self) -> f32 {
        self.0.pop_front().unwrap_or(0.0)
    }
}

#[derive(Default)]
pub(crate) struct Duplex {
    playback: Queue,
    capture: Queue,
}

impl Duplex {
    pub(crate) fn clear_playback(&mut self) {
        self.playback.0.clear();
    }

    pub(crate) fn clear_capture(&mut self) {
        self.capture.0.clear();
    }

    pub(crate) fn clear(&mut self) {
        self.clear_playback();
        self.clear_capture();
    }

    pub(crate) fn push_playback(&mut self, packet: &[u8], gain: f32) {
        for frame in packet.chunks_exact(6) {
            for bytes in frame.chunks_exact(3) {
                let sample = i32::from_le_bytes([0, bytes[0], bytes[1], bytes[2]]) >> 8;
                self.playback.push(sample as f32 * gain / SCALE);
            }
        }
    }

    pub(crate) fn pop_capture(&mut self, packet: &mut [u8], gain: f32) {
        let mut frames = packet.chunks_exact_mut(6);
        for frame in &mut frames {
            for bytes in frame.chunks_exact_mut(3) {
                let scaled = (self.capture.pop() * gain * SCALE).round();
                let pcm = scaled.clamp(-SCALE, SCALE - 1.0) as i32;
                bytes.copy_from_slice(&pcm.to_le_bytes()[..3]);
            }
        }
        frames.into_remainder().fill(0);
    }

    pub(crate) fn exchange(&mut self, input: Option<&mut [f32]>, output: Option<&[f32]>) {
        if let Some(input) = input {
            input
                .iter_mut()
                .for_each(|sample| *sample = self.playback.pop());
        } else {
            self.clear_playback();
        }
        if let Some(output) = output {
            for &sample in output {
                self.capture
                    .push(if sample.is_finite() { sample } else { 0.0 });
            }
        } else {
            self.clear_capture();
        }
    }
}
