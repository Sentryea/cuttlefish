//! Buffer the original mono packets by sequence. In particular an Opus decoder
//! must see its own channel in playback order, including loss concealment.
use super::{
    opus,
    packet::{finite, Packet, MAX_PAYLOAD},
    Codec,
};
use std::io;

struct Slot {
    tag: Option<u16>,
    mask: u32,
    bodies: Vec<Vec<u8>>,
}
impl Slot {
    fn body(&self, seq: u16, channel: usize) -> Option<&[u8]> {
        (self.tag == Some(seq) && self.mask & (1 << channel) != 0)
            .then(|| self.bodies[channel].as_slice())
    }
    fn read_pcm<const N: usize>(
        &self,
        seq: u16,
        frame: usize,
        out: &mut [f32],
        sample: impl Fn([u8; N]) -> f32,
    ) {
        let width = self.bodies.len();
        for ch in 0..width {
            if let Some(body) = self.body(seq, ch) {
                let (samples, _) = body.as_chunks::<N>();
                for (dst, &bytes) in out[ch..].iter_mut().step_by(width).zip(&samples[frame..]) {
                    *dst = sample(bytes);
                }
            }
        }
    }
}

pub(super) struct Playout {
    slots: Vec<Slot>,
    target_frames: usize,
    channels: usize,
    codec: Codec,
    opus: Option<opus::Decoders>,
    chunk: usize,
    next: u16,
    has_origin: bool,
    frame: usize,
    playing: bool,
}
impl Playout {
    pub(super) fn buffering(&self) -> Option<(usize, Codec)> {
        (self.chunk > 0).then(|| (self.headroom() * self.chunk, self.codec))
    }
    fn headroom(&self) -> usize {
        self.target_frames.div_ceil(self.chunk).clamp(2, self.slots.len() / 2)
    }
    pub(super) fn new(channels: usize, target_frames: usize) -> Self {
        // At 192 kHz a reference sender drains up to 13 f32 packets per 20 ms.
        // A power of two keeps the slot index continuous at the u16 wrap.
        let slots = (2 * target_frames.div_ceil(MAX_PAYLOAD / 4) + 3)
            .max(8)
            .next_power_of_two();
        Self {
            slots: (0..slots)
                .map(|_| Slot {
                    tag: None,
                    mask: 0,
                    bodies: vec![Vec::new(); channels],
                })
                .collect(),
            target_frames,
            channels,
            codec: Codec::PcmF32,
            opus: None,
            chunk: 0,
            next: 0,
            has_origin: false,
            frame: 0,
            playing: false,
        }
    }
    pub(super) fn reset(&mut self) {
        self.chunk = 0;
        self.has_origin = false;
        self.playing = false;
        self.frame = 0;
        self.opus = None;
        for slot in &mut self.slots {
            slot.tag = None;
        }
    }
    pub(super) fn push(&mut self, p: Packet<'_>) -> bool {
        let channel = usize::from(p.channel);
        let gap = p.seq.wrapping_sub(self.next);
        // Draining the queue does not retire the timeline: delayed duplicates
        // must still be rejected until a peer timeout explicitly resets it.
        if channel >= self.channels || self.has_origin && gap > i16::MAX as u16 {
            return false;
        }
        // All Opus channels (including missing ones) have already advanced at frame 0.
        if p.codec == Codec::Opus && gap == 0 && self.frame > 0 {
            return false;
        }
        let slots = self.slots.len();
        if self.chunk == 0
            || self.chunk != p.frames
            || self.codec != p.codec
            || usize::from(gap) >= slots
        {
            // Keep codec history across an empty queue if the next burst is contiguous.
            if self.chunk != 0 || gap != 0 || self.codec != p.codec {
                self.reset();
            }
            self.next = p.seq;
            self.has_origin = true;
            self.chunk = p.frames;
            self.codec = p.codec;
        }
        let slot = &mut self.slots[usize::from(p.seq) % slots];
        if slot.tag != Some(p.seq) {
            slot.tag = Some(p.seq);
            slot.mask = 0;
        }
        let bit = 1u32 << channel;
        if slot.mask & bit != 0 {
            return false;
        }
        slot.mask |= bit;
        slot.bodies[channel].clear();
        slot.bodies[channel].extend_from_slice(p.body);
        let headroom = self.headroom();
        self.playing |= usize::from(p.seq.wrapping_sub(self.next)) >= headroom;
        true
    }
    pub(super) fn read(&mut self, mut out: &mut [f32]) -> io::Result<()> {
        out.fill(0.0);
        while self.playing && out.len() >= self.channels {
            let count = (out.len() / self.channels).min(self.chunk - self.frame);
            let (block, rest) = out.split_at_mut(count * self.channels);
            let index = usize::from(self.next) % self.slots.len();
            let slot = &mut self.slots[index];
            match self.codec {
                Codec::PcmF32 => slot.read_pcm(self.next, self.frame, block, |b| {
                    finite(f32::from_le_bytes(b))
                }),
                Codec::PcmI16 => slot.read_pcm(self.next, self.frame, block, |b| {
                    f32::from(i16::from_le_bytes(b)) / 32767.
                }),
                Codec::Opus => {
                    let decoders = self
                        .opus
                        .get_or_insert_with(|| opus::Decoders::new(self.channels));
                    if self.frame == 0 {
                        decoders.render(
                            self.chunk,
                            (0..self.channels).map(|ch| slot.body(self.next, ch)),
                        )?;
                    }
                    let offset = self.frame * self.channels;
                    block.copy_from_slice(&decoders.interleaved[offset..offset + block.len()]);
                }
            }
            out = rest;
            self.frame += count;
            if self.frame == self.chunk {
                slot.tag = None;
                self.frame = 0;
                self.next = self.next.wrapping_add(1);
                if self.slots.iter().all(|s| s.tag.is_none()) {
                    self.chunk = 0;
                    self.playing = false;
                }
            }
        }
        Ok(())
    }
}
