use std::collections::VecDeque;

pub(crate) const SAMPLE_BYTES: usize = 3;
const QUEUE_FRAMES: usize = 4 * 512;
const SCALE: f32 = 8_388_608.0;

pub(crate) struct Duplex {
    channels: usize,
    playback: VecDeque<f32>,
    capture: VecDeque<f32>,
}

impl Duplex {
    pub(crate) fn new(channels: usize) -> Self {
        let capacity = QUEUE_FRAMES * channels;
        Self {
            channels,
            playback: VecDeque::with_capacity(capacity),
            capture: VecDeque::with_capacity(capacity),
        }
    }

    pub(crate) fn clear_playback(&mut self) {
        self.playback.clear();
    }

    pub(crate) fn clear_capture(&mut self) {
        self.capture.clear();
    }

    pub(crate) fn clear(&mut self) {
        self.clear_playback();
        self.clear_capture();
    }

    pub(crate) fn push_playback(&mut self, packet: &[u8], gain: f32) {
        for frame in packet.chunks_exact(self.channels * SAMPLE_BYTES) {
            make_room(&mut self.playback, self.channels);
            for bytes in frame.chunks_exact(SAMPLE_BYTES) {
                let sample = i32::from_le_bytes([0, bytes[0], bytes[1], bytes[2]]) >> 8;
                self.playback.push_back(sample as f32 * gain / SCALE);
            }
        }
    }

    pub(crate) fn pop_capture(&mut self, packet: &mut [u8], gain: f32) {
        let mut frames = packet.chunks_exact_mut(self.channels * SAMPLE_BYTES);
        for frame in &mut frames {
            for bytes in frame.chunks_exact_mut(SAMPLE_BYTES) {
                let sample = self.capture.pop_front().unwrap_or(0.0);
                let scaled = (sample * gain * SCALE).round();
                let pcm = scaled.clamp(-SCALE, SCALE - 1.0) as i32;
                bytes.copy_from_slice(&pcm.to_le_bytes()[..SAMPLE_BYTES]);
            }
        }
        frames.into_remainder().fill(0);
    }

    pub(crate) fn exchange(&mut self, input: Option<&mut [f32]>, output: Option<&[f32]>) {
        if let Some(input) = input {
            input
                .iter_mut()
                .for_each(|sample| *sample = self.playback.pop_front().unwrap_or(0.0));
        } else {
            self.clear_playback();
        }
        if let Some(output) = output {
            for frame in output.chunks_exact(self.channels) {
                make_room(&mut self.capture, self.channels);
                self.capture.extend(
                    frame.iter().map(|&sample| if sample.is_finite() { sample } else { 0.0 }),
                );
            }
        } else {
            self.clear_capture();
        }
    }
}

fn make_room(queue: &mut VecDeque<f32>, channels: usize) {
    if queue.len() == QUEUE_FRAMES * channels {
        queue.drain(..channels);
    }
}
