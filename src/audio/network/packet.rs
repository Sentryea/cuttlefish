//! Splitwave direct-IP datagrams. See LICENSE.splitwave for the protocol reference.
use super::{opus, Codec, Settings};
use std::io;

pub(super) const MAX_PAYLOAD: usize = 1200; // PCM payload budget
const OPUS_DATAGRAM_LIMIT: usize = 2048; // reference receiver's socket buffer

pub(super) struct Packet<'a> {
    pub codec: Codec,
    pub channel: u8,
    pub seq: u16,
    pub rate: u32,
    pub frames: usize,
    pub body: &'a [u8],
}
pub(super) fn decode(bytes: &[u8]) -> Option<Packet<'_>> {
    let (format, channel, seq, rate, body) = match bytes {
        [0x82, f, ch, hi, lo, r0, r1, r2, r3, rest @ ..] => {
            // The Opus extension describes the encoder. Decoding only needs the payload.
            let body = if *f == 2 { rest.get(3..)? } else { rest };
            (
                *f,
                *ch,
                [*hi, *lo],
                u32::from_be_bytes([*r0, *r1, *r2, *r3]),
                body,
            )
        }
        [f, ch, hi, lo, body @ ..] => (*f, *ch, [*hi, *lo], 48000, body),
        _ => return None,
    };
    let pcm = !body.is_empty() && body.len() <= MAX_PAYLOAD;
    let (codec, frames) = match format {
        0 if pcm && body.len().is_multiple_of(4) => (Codec::PcmF32, body.len() / 4),
        1 if pcm && body.len().is_multiple_of(2) => (Codec::PcmI16, body.len() / 2),
        2 if rate == opus::RATE && bytes.len() <= OPUS_DATAGRAM_LIMIT => {
            (Codec::Opus, opus::frames(body)?)
        }
        _ => return None,
    };
    Some(Packet {
        codec,
        channel,
        seq: u16::from_be_bytes(seq),
        rate,
        frames,
        body,
    })
}

pub(super) enum Encoder {
    PcmF32,
    PcmI16,
    Opus(opus::Encoders),
}
impl Encoder {
    pub(super) fn latency_frames(&self) -> usize {
        match self { Self::Opus(enc) => enc.latency_frames(), _ => 0 }
    }
    pub(super) fn new(settings: &Settings) -> io::Result<Self> {
        Ok(match settings.codec {
            Codec::PcmF32 => Self::PcmF32,
            Codec::PcmI16 => Self::PcmI16,
            Codec::Opus => Self::Opus(opus::Encoders::new(settings)?),
        })
    }
    pub(super) fn frames(&self) -> usize {
        match self {
            Self::PcmF32 => MAX_PAYLOAD / 4,
            Self::PcmI16 => MAX_PAYLOAD / 2,
            Self::Opus(_) => opus::FRAMES,
        }
    }
    pub(super) fn write(
        &mut self,
        channel: u8,
        seq: u16,
        rate: u32,
        samples: impl Iterator<Item = f32>,
        out: &mut Vec<u8>,
    ) -> io::Result<()> {
        let format = match self {
            Self::PcmF32 => 0,
            Self::PcmI16 => 1,
            Self::Opus(_) => 2,
        };
        out.clear();
        out.extend_from_slice(&[0x82, format, channel]);
        out.extend_from_slice(&seq.to_be_bytes());
        out.extend_from_slice(&rate.to_be_bytes());
        let samples = samples.map(finite);
        match self {
            Self::PcmF32 => out.extend(samples.flat_map(f32::to_le_bytes)),
            Self::PcmI16 => {
                out.extend(samples.flat_map(|x| ((x.clamp(-1., 1.) * 32767.) as i16).to_le_bytes()))
            }
            Self::Opus(enc) => return enc.append(channel, samples, out),
        }
        Ok(())
    }
}
pub(super) fn finite(x: f32) -> f32 {
    if x.is_finite() {
        x
    } else {
        0.
    }
}
