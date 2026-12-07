//! Splitwave assigns one persistent mono codec to each network channel.
use super::{OpusApplication, Settings};
use opus1::{packet, Application, Bitrate, Channels, OpusDecoder, OpusEncoder, SampleRate};
use std::{io, num::NonZeroU32};

pub(super) const RATE: u32 = 48_000;
pub(super) const FRAMES: usize = 960; // 20 ms at 48 kHz
pub(super) const ENCODE_BYTES: usize = 1276; // maximum single Opus frame plus TOC
const HZ: SampleRate = SampleRate::Hz48000;

pub(super) fn frames(body: &[u8]) -> Option<usize> {
    let packet = packet::parse(body, packet::Framing::Normal).ok()?;
    if packet::nb_channels(packet.toc()) != Channels::Mono {
        return None;
    }
    let n = packet::samples_per_frame(packet.toc(), HZ) * packet.nb_frames();
    (n <= FRAMES).then_some(n)
}

pub(super) struct Encoders {
    channels: Vec<OpusEncoder>,
    mono: Vec<f32>,
    kbps: u16,
    application_byte: u8,
}
impl Encoders {
    pub(super) fn latency_frames(&self) -> usize {
        self.channels.iter().map(OpusEncoder::lookahead).max().unwrap_or(0)
    }
    pub(super) fn new(settings: &Settings) -> io::Result<Self> {
        let (application, application_byte) = match settings.opus_application {
            OpusApplication::Voip => (Application::Voip, 1),
            OpusApplication::Audio => (Application::Audio, 2),
            OpusApplication::LowDelay => (Application::RestrictedLowDelay, 3),
        };
        let bps = NonZeroU32::new(u32::from(settings.opus_bitrate_kbps) * 1000)
            .ok_or_else(|| io::Error::other("Opus bitrate must be positive"))?;
        let mut channels = Vec::with_capacity(settings.channels);
        for _ in 0..settings.channels {
            let mut encoder =
                OpusEncoder::new(HZ, Channels::Mono, application).map_err(io::Error::other)?;
            encoder.set_bitrate(Bitrate::BitsPerSecond(bps));
            channels.push(encoder);
        }
        Ok(Self {
            channels,
            mono: Vec::with_capacity(FRAMES),
            kbps: settings.opus_bitrate_kbps,
            application_byte,
        })
    }

    pub(super) fn append(
        &mut self,
        ch: u8,
        samples: impl Iterator<Item = f32>,
        out: &mut Vec<u8>,
    ) -> io::Result<()> {
        self.mono.clear();
        self.mono.extend(samples.map(|x| x.clamp(-1., 1.)));
        out.extend_from_slice(&self.kbps.to_be_bytes());
        out.push(self.application_byte);
        let start = out.len();
        out.resize(start + ENCODE_BYTES, 0);
        let n = self.channels[usize::from(ch)]
            .encode(&self.mono, FRAMES, &mut out[start..])
            .map_err(io::Error::other)?;
        out.truncate(start + n);
        Ok(())
    }
}

pub(super) struct Decoders {
    channels: Vec<Option<OpusDecoder>>,
    mono: Vec<f32>,
    pub(super) interleaved: Vec<f32>,
}
impl Decoders {
    pub(super) fn new(channels: usize) -> Self {
        Self {
            channels: (0..channels).map(|_| None).collect(),
            mono: vec![0.; FRAMES],
            interleaved: vec![0.; channels * FRAMES],
        }
    }

    /// Decode once at the start of a sequence, after its channels have been reordered.
    pub(super) fn render<'a>(
        &mut self,
        frames: usize,
        packets: impl Iterator<Item = Option<&'a [u8]>>,
    ) -> io::Result<()> {
        let width = self.channels.len();
        for (ch, (decoder, packet)) in self.channels.iter_mut().zip(packets).enumerate() {
            let pcm = &mut self.mono[..frames];
            if decoder.is_none() && packet.is_some() {
                *decoder = Some(OpusDecoder::new(HZ, Channels::Mono).map_err(io::Error::other)?);
            }
            let n = match decoder {
                Some(d) => {
                    // An absent or corrupt packet still occupies its duration on this channel.
                    let decoded = packet.and_then(|body| d.decode(body, frames, pcm).ok());
                    decoded
                        .or_else(|| d.decode(&[], frames, pcm).ok())
                        .unwrap_or(0)
                }
                None => 0,
            };
            pcm[n..].fill(0.);
            for (dst, &x) in self.interleaved[ch..]
                .iter_mut()
                .step_by(width)
                .zip(pcm.iter())
            {
                *dst = x;
            }
        }
        Ok(())
    }
}
