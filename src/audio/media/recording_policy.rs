//! Recording policy is persisted with the endpoint; the file worker applies it.
use serde::{Deserialize, Serialize};
use super::{recorder::{self, Take}, MediaOutput, BLOCK};
use chrono::{DateTime, Duration, Local};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingMode {
    #[default]
    Complete,
    Recent,
    Segmented,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingPolicy {
    pub mode: RecordingMode,
    pub seconds: u32,
}

impl Default for RecordingPolicy {
    fn default() -> Self { Self { mode: RecordingMode::Complete, seconds: 30 } }
}

impl RecordingPolicy {
    pub fn valid(&self) -> bool { (1..=86_400).contains(&self.seconds) }
}

fn timestamped_path(base: &Path, start: DateTime<Local>) -> Result<PathBuf, String> {
    for suffix in 0u64.. {
        let mut name = OsString::from(base.file_stem().unwrap_or_default());
        name.push(format!("_{}", start.format("%Y-%m-%d_%H-%M-%S%.3f%z")));
        if suffix > 0 { name.push(format!("-{suffix}")); }
        name.push(".");
        name.push(base.extension().unwrap_or_default());
        let path = base.with_file_name(name);
        if recorder::absent(&path).map_err(|e| e.to_string())?
            && recorder::absent(&recorder::stage_for(&path)).map_err(|e| e.to_string())? {
            return Ok(path);
        }
    }
    unreachable!()
}

pub(super) fn record(settings: &MediaOutput, take: &Take, first: Vec<f32>, rx: Receiver<Vec<f32>>) -> Result<(), String> {
    let started = Local::now();
    let mut current = settings.clone();
    if settings.timestamped { current.path = timestamped_path(&settings.path, started)?; }
    match settings.policy.mode {
        RecordingMode::Complete => recorder::encode(&current, take, std::iter::once(first).chain(rx).map(Ok), None),
        RecordingMode::Recent => recent(&current, take, first, rx),
        RecordingMode::Segmented => {
            let frames = u64::from(settings.policy.seconds) * u64::from(take.engine_rate);
            let mut incoming = rx.into_iter();
            let mut pending = Some(first);
            let mut segment = 0u64;
            while pending.is_some() {
                let start = started + Duration::milliseconds((segment * frames * 1000 / u64::from(take.engine_rate)) as i64);
                current.path = timestamped_path(&settings.path, start)?;
                let mut remaining = frames as usize * settings.channels;
                // Split only on complete interleaved frames. Carry the unused suffix
                // into the next encoder so segment boundaries never drop samples.
                let blocks = std::iter::from_fn(|| {
                    if remaining == 0 { return None; }
                    let mut block = pending.take().or_else(|| incoming.next())?;
                    if block.len() > remaining {
                        pending = Some(block.split_off(remaining));
                    }
                    remaining -= block.len();
                    Some(Ok(block))
                });
                recorder::encode(&current, take, blocks, None)?;
                if pending.is_none() { pending = incoming.next(); }
                segment += 1;
            }
            Ok(())
        }
    }
}

// A disk ring holds only the requested window. Even a long take does not grow
// memory or keep an unbounded full-length scratch recording. It lives beside the
// eventual file, with enough metadata to recover chronological PCM after failure.
fn recent(settings: &MediaOutput, take: &Take, first: Vec<f32>, rx: Receiver<Vec<f32>>) -> Result<(), String> {
    recorder::destination(settings, Some(settings.output_rate(take.engine_rate)?))?;
    let dir = recorder::stage_for(&settings.path);
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)] {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&dir).map_err(|e| format!("无法创建录音恢复目录 {}：{e}", dir.display()))?;
    take.output(&settings.path);
    let raw = dir.join("recent.f32le");
    let metadata = dir.join("recent.json");
    let run = || -> Result<(), String> {
        let capacity = u64::from(settings.policy.seconds) * u64::from(take.engine_rate) * settings.channels as u64 * 4;
        let mut ring = File::options().create_new(true).read(true).write(true).open(&raw).map_err(|e| e.to_string())?;
        let mut cursor = 0u64;
        let mut retained = 0u64;
        let mut bytes = Vec::with_capacity(BLOCK * settings.channels * 4);
        let write_meta = |cursor, retained| -> io::Result<()> {
            let data = serde_json::json!({"sample_rate":take.engine_rate,"channels":settings.channels,"capacity_bytes":capacity,"cursor_bytes":cursor,"retained_bytes":retained,"format":"f32le"});
            fs::write(&metadata, data.to_string())
        };
        write_meta(cursor, retained).map_err(|e| e.to_string())?;
        take.recording();
        let mut checkpoint = 0u64;
        for block in std::iter::once(first).chain(rx) {
            bytes.clear();
            for sample in block { bytes.extend_from_slice(&sample.to_le_bytes()); }
            let mut unread = bytes.as_slice();
            while !unread.is_empty() {
                let n = unread.len().min((capacity - cursor) as usize);
                ring.seek(SeekFrom::Start(cursor)).and_then(|_| ring.write_all(&unread[..n])).map_err(|e| e.to_string())?;
                cursor = (cursor + n as u64) % capacity;
                retained = (retained + n as u64).min(capacity);
                unread = &unread[n..];
            }
            // Update recovery position once per second, outside the mixer.
            checkpoint += bytes.len() as u64;
            if checkpoint >= u64::from(take.engine_rate) * settings.channels as u64 * 4 {
                write_meta(cursor, retained).map_err(|e| e.to_string())?;
                checkpoint = 0;
            }
        }
        ring.sync_all().map_err(|e| e.to_string())?;
        write_meta(cursor, retained).map_err(|e| e.to_string())?;
        if take.failed() { return Err("录音提前结束，最近片段保留在恢复目录".into()); }
        let mut at = if retained == capacity { cursor } else { 0 };
        let mut left = retained;
        let blocks = std::iter::from_fn(|| {
            if left == 0 { return None; }
            let n = left.min(capacity - at).min((BLOCK * settings.channels * 4) as u64) as usize;
            let mut bytes = vec![0; n];
            if let Err(e) = ring.seek(SeekFrom::Start(at)).and_then(|_| ring.read_exact(&mut bytes)) {
                left = 0; return Some(Err(e));
            }
            at = (at + n as u64) % capacity;
            left -= n as u64;
            Some(Ok(bytes.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect()))
        });
        recorder::encode(settings, take, blocks, Some(&dir))?;
        drop(ring);
        let _ = fs::remove_file(&raw);
        let _ = fs::remove_file(&metadata);
        let _ = fs::remove_dir(&dir);
        Ok(())
    }();
    run.map_err(|e| format!("{e}。录音恢复目录：{}", dir.display()))
}
