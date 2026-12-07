//! Splice packed PCM without re-encoding the original or discarding its other RIFF/IFF chunks.
use super::{MediaOutput, WavEncoding};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};

fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
fn read_at<const N: usize>(file: &mut File, at: u64) -> io::Result<[u8; N]> {
    let mut b = [0; N];
    file.seek(SeekFrom::Start(at))?;
    file.read_exact(&mut b)?;
    Ok(b)
}
fn put(file: &mut File, at: u64, bytes: &[u8]) -> io::Result<()> {
    file.seek(SeekFrom::Start(at))?;
    file.write_all(bytes)
}
fn copy(file: &mut File, at: u64, len: u64, out: &mut File) -> io::Result<()> {
    file.seek(SeekFrom::Start(at))?;
    if io::copy(&mut file.take(len), out)? != len {
        return Err(invalid("复制期间文件变短"));
    }
    Ok(())
}

#[derive(PartialEq, Eq)]
struct Format {
    channels: u16,
    rate: u32,
    bits: u16,
    float: bool,
}
impl Format {
    fn frame_bytes(&self) -> u64 {
        u64::from(self.channels) * u64::from(self.bits / 8)
    }
    fn wave(file: &mut File, at: u64, len: u64) -> io::Result<Self> {
        if len < 16 {
            return Err(invalid("WAV fmt 块不完整"));
        }
        let b = read_at::<16>(file, at)?;
        let word = |n| u16::from_le_bytes([b[n], b[n + 1]]);
        let bits = word(14);
        let mut tag = word(0);
        if tag == 0xfffe {
            if len < 40 {
                return Err(invalid("WAV 扩展格式不完整"));
            }
            let ext = read_at::<24>(file, at + 16)?;
            let valid_bits = u16::from_le_bytes([ext[2], ext[3]]);
            // WAVEFORMATEXTENSIBLE: only full-width PCM/IEEE_FLOAT with the standard GUID.
            if u16::from_le_bytes([ext[0], ext[1]]) < 22
                || valid_bits != bits
                || ext[10..] != [0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71]
            {
                return Err(invalid("WAV 扩展格式或有效位深不支持追加"));
            }
            tag = u16::from_le_bytes([ext[8], ext[9]]);
        }
        let format = Self {
            channels: word(2),
            rate: u32::from_le_bytes(b[4..8].try_into().unwrap()),
            bits,
            float: tag == 3,
        };
        if !matches!(tag, 1 | 3) || format.frame_bytes() != u64::from(word(12)) {
            return Err(invalid("追加需要未压缩、按帧对齐的 PCM 或浮点 WAV"));
        }
        Ok(format)
    }
    fn aiff(file: &mut File, at: u64, len: u64, aifc: bool) -> io::Result<(Self, u64)> {
        if len < 18
            || (aifc && (len < 22 || !matches!(&read_at::<4>(file, at + 18)?, b"NONE" | b"twos")))
        {
            return Err(invalid("追加需要大端 PCM AIFF"));
        }
        let b = read_at::<18>(file, at)?;
        let exp = i32::from(u16::from_be_bytes([b[8], b[9]]));
        let rate =
            u64::from_be_bytes(b[10..].try_into().unwrap()) as f64 * 2f64.powi(exp - 16383 - 63);
        if rate != (rate as u32) as f64 || rate <= 0. {
            return Err(invalid("AIFF 采样率无效"));
        }
        Ok((
            Self {
                channels: u16::from_be_bytes([b[0], b[1]]),
                rate: rate as u32,
                bits: u16::from_be_bytes([b[6], b[7]]),
                float: false,
            },
            u64::from(u32::from_be_bytes(b[2..6].try_into().unwrap())),
        ))
    }
}

pub(super) struct Layout {
    wave: bool,
    spec: Format,
    len: u64,
    data_size_at: u64,
    samples_at: u64,
    sample_bytes: u64,
    count_at: Option<u64>, // WAV fact or AIFF COMM frame count, wherever it is in the file.
    ds64_at: Option<u64>,
}
impl Layout {
    pub fn read(file: &mut File, settings: &MediaOutput, rate: Option<u32>) -> io::Result<Self> {
        let len = file.metadata()?.len();
        let head = read_at::<12>(file, 0)?;
        let wave = super::format(&settings.path) == Ok("wav");
        let rf64 = &head[..4] == b"RF64";
        let aifc = &head[8..] == b"AIFC";
        let supported = if wave {
            (&head[..4] == b"RIFF" || rf64) && &head[8..] == b"WAVE"
        } else {
            &head[..4] == b"FORM" && (&head[8..] == b"AIFF" || aifc)
        };
        if !supported {
            return Err(invalid("音频容器与目标扩展名不符"));
        }
        let size = |b: &[u8]| {
            u64::from(if wave {
                u32::from_le_bytes(b.try_into().unwrap())
            } else {
                u32::from_be_bytes(b.try_into().unwrap())
            })
        };
        if !rf64 && size(&head[4..8]) + 8 != len {
            return Err(invalid("容器长度与文件不符，请先封尾"));
        }
        let mut at = 12;
        let (mut spec, mut data, mut count_at, mut frames, mut ds64, mut wide_data) =
            (None, None, None, None, None, None);
        while at < len {
            let header = read_at::<8>(file, at)?;
            let body = at + 8;
            let tag = &header[..4];
            let mut n = size(&header[4..]);
            if rf64 && tag == b"data" && n == u64::from(u32::MAX) {
                n = wide_data.ok_or_else(|| invalid("RF64 缺少 ds64 数据长度"))?;
            }
            if n > len.saturating_sub(body) {
                return Err(invalid("音频块长度越过文件尾"));
            }
            match (wave, tag) {
                (true, b"ds64") if rf64 => {
                    if n < 28 || ds64.is_some() {
                        return Err(invalid("无效的 ds64 块"));
                    }
                    let b = read_at::<28>(file, body)?;
                    if u64::from_le_bytes(b[..8].try_into().unwrap()) != len - 8
                        || b[24..] != [0; 4]
                    {
                        return Err(invalid("不支持此 RF64 块长度表"));
                    }
                    ds64 = Some(body);
                    wide_data = Some(u64::from_le_bytes(b[8..16].try_into().unwrap()));
                }
                (true, b"fmt ") if spec.is_none() => spec = Some(Format::wave(file, body, n)?),
                (false, b"COMM") if spec.is_none() => {
                    let (fmt, count) = Format::aiff(file, body, n, aifc)?;
                    spec = Some(fmt);
                    frames = Some(count);
                    count_at = Some(body + 2);
                }
                (true, b"data") if data.is_none() => data = Some((at + 4, body, n)),
                (false, b"SSND") if data.is_none() && n >= 8 => {
                    let prefix = 8 + u64::from(u32::from_be_bytes(read_at(file, body)?));
                    if prefix > n {
                        return Err(invalid("AIFF 声音偏移越界"));
                    }
                    data = Some((at + 4, body + prefix, n - prefix));
                }
                (true, b"fact") if n >= 4 && count_at.is_none() => count_at = Some(body),
                (true, b"data" | b"fmt " | b"fact") | (false, b"SSND" | b"COMM") => {
                    return Err(invalid("不支持重复或不完整的音频块"))
                }
                _ => {}
            }
            at = body + n + (n & 1);
        }
        if at != len || (rf64 && ds64.is_none()) {
            return Err(invalid("文件尾或 RF64 头不完整"));
        }
        let spec = spec.ok_or_else(|| invalid("找不到音频格式块"))?;
        let (data_size_at, samples_at, sample_bytes) =
            data.ok_or_else(|| invalid("找不到音频数据块"))?;
        let (bits, float) = match (wave, settings.wav_encoding) {
            (true, WavEncoding::Pcm16) => (16, false),
            (true, WavEncoding::Float32) => (32, true),
            _ => (24, false),
        };
        if usize::from(spec.channels) != settings.channels
            || rate.is_some_and(|r| r != spec.rate)
            || (spec.bits, spec.float) != (bits, float)
        {
            return Err(io::Error::other(format!("追加格式不匹配。目标为 {} 通道、{} Hz、{} 位{}，录音设置为 {} 通道、{}、{bits} 位{}。", spec.channels,spec.rate,spec.bits,if spec.float {"浮点"} else {" PCM"}, settings.channels,rate.map_or_else(||"跟随方案".into(),|r|format!("{r} Hz")),if float {"浮点"} else {" PCM"})));
        }
        if spec.frame_bytes() == 0
            || sample_bytes % spec.frame_bytes() != 0
            || frames.is_some_and(|f| f != sample_bytes / spec.frame_bytes())
        {
            return Err(invalid("PCM 数据与完整音频帧数不符"));
        }
        Ok(Self {
            wave,
            spec,
            len,
            data_size_at,
            samples_at,
            sample_bytes,
            count_at,
            ds64_at: ds64,
        })
    }

    /// Preserve the original header, markers and chunks on either side of the sample payload.
    pub fn join(
        &self,
        base: &mut File,
        next: &Self,
        take: &mut File,
        out: &mut File,
    ) -> io::Result<()> {
        if self.spec != next.spec || self.wave != next.wave {
            return Err(invalid("新片段格式与原文件不符"));
        }
        let end = self.samples_at + self.sample_bytes;
        let old_size = end - (self.data_size_at + 4);
        let new_size = old_size + next.sample_bytes;
        let tail = end + (old_size & 1);
        let grew = next.sample_bytes + (new_size & 1) - (old_size & 1);
        let mut length = self.len + grew;
        let frames = (self.sample_bytes + next.sample_bytes) / self.spec.frame_bytes();
        let promote = self.wave && self.ds64_at.is_none() && length - 8 >= u64::from(u32::MAX);
        if !self.wave && (length - 8 > u64::from(u32::MAX) || frames > u64::from(u32::MAX)) {
            return Err(invalid("拼接后的录音超过 AIFF 大小上限"));
        }
        let shift = if promote { 36 } else { 0 };
        length += shift;
        copy(base, 0, 12, out)?;
        if promote {
            out.write_all(b"ds64\x1c\0\0\0")?;
            out.write_all(&[0; 28])?;
        }
        copy(base, 12, end - 12, out)?;
        copy(take, next.samples_at, next.sample_bytes, out)?;
        if new_size & 1 != 0 {
            out.write_all(&[0])?;
        }
        copy(base, tail, self.len - tail, out)?;
        let word = |n: u64| {
            if self.wave {
                (n as u32).to_le_bytes()
            } else {
                (n as u32).to_be_bytes()
            }
        };
        if let Some(ds64) = self.ds64_at.or(promote.then_some(20)) {
            put(out, 0, b"RF64\xff\xff\xff\xff")?;
            put(out, ds64, &(length - 8).to_le_bytes())?;
            put(out, ds64 + 8, &new_size.to_le_bytes())?;
            put(out, ds64 + 16, &frames.to_le_bytes())?;
            put(out, self.data_size_at + shift, &[0xff; 4])?;
        } else {
            put(out, 4, &word(length - 8))?;
            put(out, self.data_size_at + shift, &word(new_size))?;
        }
        if let Some(at) = self.count_at {
            put(
                out,
                at + shift + if at >= tail { grew } else { 0 },
                &word(frames.min(u64::from(u32::MAX))),
            )?;
        }
        Ok(())
    }
}
