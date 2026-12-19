//! Generated local files through the real, independent engine + CLI. No device routes.
use serde_json::{json, Value};
use std::{
    fs,
    io::{Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Command, Output},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
const EMPTY: &str = "(version:2,profiles:[(id:1,name:\"Media\",enabled:false,volume:1.0,muted:false,sources:[],monitors:[],out_channels:2,out_names:[\"L\",\"R\"],wires:[])],virtual_devices:[],active_id:1,next_id:2)";
struct Session {
    dir: PathBuf,
    revision: u64,
    running: bool,
}
impl Session {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "cuttlefish-media-{}-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("Boards.ron"), EMPTY).unwrap();
        let mut s = Self {
            dir,
            revision: 0,
            running: false,
        };
        s.start();
        s
    }
    fn cli(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_cuttlefish"))
            .arg("--config")
            .arg(self.dir.join("Boards.ron"))
            .arg("--no-virtual-devices")
            .args(args)
            .output()
            .unwrap()
    }
    fn start(&mut self) {
        let state = value(self.cli(&["engine", "start", "--json"]));
        self.running = true;
        self.revision = state["revision"].as_u64().unwrap();
    }
    fn stop(&mut self) -> Value {
        let v = value(self.cli(&["engine", "stop", "--json"]));
        self.running = false;
        v
    }
    fn call(&self, q: &Value) -> Output {
        self.cli(&["request", &q.to_string()])
    }
    fn edit(&mut self, mut q: Value) -> Value {
        q["expected_revision"] = json!(self.revision);
        q["id"] = json!(1);
        let v = value(self.call(&q));
        self.revision = v["revision"].as_u64().unwrap();
        v
    }
    fn rejects(&self, mut q: Value) -> String {
        q["expected_revision"] = json!(self.revision);
        q["id"] = json!(1);
        let output = self.call(&q);
        assert!(!output.status.success(), "unexpectedly accepted {q}");
        String::from_utf8_lossy(&output.stderr).into_owned()
    }
    fn stream(&self, id: &str) -> Value {
        let v = value(self.call(&json!({"op":"sync","profile_id":1,"revision":self.revision})));
        v["telemetry"]["streams"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["node"] == id)
            .unwrap()
            .clone()
    }
    fn until(&self, id: &str, condition: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let s = self.stream(id);
            if condition(&s) {
                return s;
            }
            assert!(Instant::now() < deadline, "{id}: {s}");
            thread::sleep(Duration::from_millis(20));
        }
    }
    fn file(&mut self, path: &Path, paused: bool) -> String {
        let v =
            self.edit(json!({"op":"source.add","source_kind":"file","path":path,"paused":paused}));
        node(&v, "file", path)
    }
    fn recorder(&mut self, path: &Path, encoding: Option<&str>) -> String {
        let mut req = json!({"op":"recorder.add","path":path,"channels":2});
        if let Some(e) = encoding {
            req["wav_encoding"] = json!(e);
        }
        node(&self.edit(req), "recorder", path)
    }
    fn enable(&mut self, id: &str, enabled: bool) {
        self.edit(json!({"op":"node.update","node":id,"patch":{"enabled":enabled}}));
    }
    fn transport(&mut self, id: &str, mut patch: Value) {
        patch["op"] = json!("media.transport");
        patch["node"] = json!(id);
        self.edit(patch);
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        if self.running {
            let _ = self.cli(&["engine", "stop"]);
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}
fn value(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}
fn node(v: &Value, kind: &str, path: &Path) -> String {
    let nodes = v["profiles"][0]["nodes"].as_array().unwrap();
    let node = nodes.iter().rev().find(|n| n[kind].is_object()).unwrap();
    assert_eq!(
        Path::new(node[kind]["path"].as_str().unwrap()).file_name(),
        path.file_name()
    );
    node["id"].as_str().unwrap().into()
}
fn pos(s: &Value) -> u64 {
    s["media"]["position_ms"].as_u64().unwrap_or(0)
}

fn wait_until_paused(s: &Session, id: &str) -> u64 {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let before = pos(&s.stream(id));
        thread::sleep(Duration::from_millis(100));
        let after = pos(&s.stream(id));
        if before > 0 && after == before {
            return before;
        }
        assert!(
            Instant::now() < deadline,
            "{id}: playback did not pause ({before} -> {after})"
        );
    }
}
fn codecs() -> bool {
    for name in ["ffmpeg", "ffprobe"] {
        if !Command::new(name)
            .arg("-version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            eprintln!("skipping external codec test: {name} is not installed");
            return false;
        }
    }
    true
}

#[test]
fn recording_commands_keep_other_audio_running_and_timestamped_takes_restart() {
    if !codecs() { return; }
    let mut s = Session::new();
    let input = s.dir.join("source.wav");
    tone(&input, 44_100, 44_100);
    let src = s.file(&input, false);
    s.transport(&src, json!({"looped":true}));
    s.edit(json!({"op":"node.update","node":src,"patch":{"volume":2.0}}));
    let mut ids = Vec::new();
    for mode in ["complete", "recent", "segmented"] {
        let path = s.dir.join(format!("{mode}.wav"));
        let state = s.edit(json!({"op":"recorder.add","path":path,"channels":2,"wav_encoding":"float32","timestamped":true,"policy":{"mode":mode,"seconds":1}}));
        ids.push(node(&state, "recorder", &path));
    }
    let state = s.edit(json!({"op":"recording.start"}));
    assert_eq!(state["profiles"][0]["enabled"], true);
    for id in &ids { s.until(id, |t| pos(t) >= 1_250); }
    let state = s.edit(json!({"op":"recording.stop"}));
    assert_eq!(state["profiles"][0]["enabled"], true, "stopping recording must leave the patch running");
    let mut first_paths = Vec::new();
    for (i, id) in ids.iter().enumerate() {
        let stream = s.until(id, |t| t["media"]["recording"] == "saved");
        let path = PathBuf::from(stream["media"]["recording_path"].as_str().unwrap());
        assert!(path.is_file());
        if i == 1 {
            let pcm = samples(&path);
            assert_eq!(pcm.len(), 44_100);
            let peak = pcm.iter().map(|f| f[0].abs()).fold(0.0_f32, f32::max);
            assert!((peak - 0.5).abs() < 0.0001, "+6.02 dB gain must reach the actual file: {peak}");
            assert!(pcm.iter().all(|f| f[1] == 0.));
        }
        if i == 2 { assert!(stream["media"]["saved_files"].as_u64().unwrap() >= 2); }
        first_paths.push(path);
    }
    let source = s.stream(&src);
    assert!(source["frames"].as_u64().unwrap() >= 55_125 && source["state"] == "running", "{source}");
    s.edit(json!({"op":"recording.start"}));
    for id in &ids { s.until(id, |t| pos(t) >= 150 && t["media"]["recording"] == "recording"); }
    s.edit(json!({"op":"recording.stop"}));
    for (i, id) in ids.iter().enumerate() {
        let stream = s.until(id, |t| t["media"]["recording"] == "saved");
        let path = Path::new(stream["media"]["recording_path"].as_str().unwrap());
        assert_ne!(path, first_paths[i]);
        assert!(first_paths[i].is_file() && path.is_file());
    }
    let err = s.rejects(json!({"op":"recorder.path","node":ids[0],"path":s.dir.join("invalid.wav"),"timestamped":false,"policy":{"mode":"segmented","seconds":1}}));
    assert!(err.contains("时间戳"), "{err}");
    let err = s.rejects(json!({"op":"recorder.path","node":ids[0],"path":s.dir.join("invalid.wav"),"policy":{"mode":"recent","seconds":0}}));
    assert!(err.contains("1–86400"), "{err}");
    let occupied = s.dir.join("occupied.wav");
    s.recorder(&occupied, None);
    fs::write(&occupied, b"keep this file").unwrap();
    assert!(s.rejects(json!({"op":"recording.start"})).contains("已存在"));
    let unchanged = value(s.call(&json!({"op":"status"})));
    assert_eq!(unchanged["revision"], s.revision);
    assert!(unchanged["profiles"][0]["nodes"].as_array().unwrap().iter().filter(|n| n["recorder"].is_object()).all(|n| n["enabled"] == false));
    assert_eq!(fs::read(&occupied).unwrap(), b"keep this file");
    s.stop();
}
fn tone(path: &Path, frames: usize, rate: u32) {
    // Identifiable 997 Hz sine exclusively on the left; right is digital silence.
    let mut f = fs::File::create_new(path).unwrap();
    let len = frames as u32 * 4;
    f.write_all(b"RIFF").unwrap();
    f.write_all(&(36 + len).to_le_bytes()).unwrap();
    f.write_all(b"WAVEfmt ").unwrap();
    for bytes in [
        &16u32.to_le_bytes()[..],
        &1u16.to_le_bytes(),
        &2u16.to_le_bytes(),
        &rate.to_le_bytes(),
        &(rate * 4).to_le_bytes(),
        &4u16.to_le_bytes(),
        &16u16.to_le_bytes(),
        b"data",
        &len.to_le_bytes(),
    ] {
        f.write_all(bytes).unwrap();
    }
    let mut pcm = Vec::with_capacity(len as usize);
    for frame in 0..frames {
        let left = (8192.0 * (frame as f64 * 997.0 * std::f64::consts::TAU / rate as f64).sin())
            .round() as i16;
        pcm.extend_from_slice(&left.to_le_bytes());
        pcm.extend_from_slice(&0i16.to_le_bytes());
    }
    f.write_all(&pcm).unwrap();
}
fn probe(path: &Path) -> Value {
    value(Command::new("ffprobe").args(["-v","error","-select_streams","a:0","-show_entries","stream=codec_name,channels,sample_rate,bits_per_sample,duration_ts,time_base:format=duration","-of","json","-i"]).arg(path).output().unwrap())
}
fn samples(path: &Path) -> Vec<[f32; 2]> {
    samples_at(path, 44100)
}
fn samples_at(path: &Path, rate: u32) -> Vec<[f32; 2]> {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-map", "0:a:0", "-ac", "2", "-ar"])
        .arg(rate.to_string())
        .args(["-f", "f32le", "pipe:1"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}: {}",
        path.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
        .chunks_exact(8)
        .map(|b| {
            [
                f32::from_le_bytes(b[..4].try_into().unwrap()),
                f32::from_le_bytes(b[4..].try_into().unwrap()),
            ]
        })
        .collect()
}

/// Read one coherent engine snapshot, including the raw capture meter. Wait for
/// fader changes to pass through the runtime and the meter's normal release.
fn wait_levels(s: &Session, expected: &[(&str, [f64; 2])]) -> Value {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let t = value(s.call(&json!({"op":"sync","revision":s.revision})))["telemetry"].take();
        let rows = t["node_levels"].as_array().unwrap();
        if expected.iter().all(|(id, peaks)| {
            rows.iter().find(|r| r["node"] == *id).and_then(|r| r["levels"].as_array()).is_some_and(|levels| {
                levels.len() == peaks.len() && levels.iter().zip(peaks).all(|(level, want)| {
                    level["peak"].as_f64().is_some_and(|v| if *want == 0.0 { v == 0.0 } else { (v - want).abs() < 0.0001 })
                })
            })
        }) { return t; }
        assert!(Instant::now() < deadline, "expected {expected:?}, got {rows:?}");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn node_levels_follow_the_rendered_signal_through_faders_mutes_and_bus_removal() {
    if !codecs() { return; }
    let mut s = Session::new();
    let input = s.dir.join("997 Hz left.wav");
    let take = s.dir.join("direct and bus.wav");
    tone(&input, 44100, 44100);
    let src = s.file(&input, false);
    s.transport(&src, json!({"looped":true}));
    s.edit(json!({"op":"node.update","node":src,"patch":{"volume":0.5}}));
    s.edit(json!({"op":"effect.add","plugin_id":"builtin:gain","insert_before_bus":true}));
    s.edit(json!({"op":"effect.add","plugin_id":"builtin:gain","insert_before_bus":false}));
    for (id, db) in [("effect:1", -6.0206), ("effect:2", 6.0206)] {
        s.edit(json!({"op":"node.update","node":id,"patch":{"stages":[{"Gain":{"db":db}}]}}));
    }
    s.edit(json!({"op":"wire.connect","from":{"node":"effect:1","channel":0},"to":{"node":"effect:2","channel":1}}));
    let sink = s.recorder(&take, Some("float32"));
    s.edit(json!({"op":"wire.connect","from":{"node":src,"channel":0},"to":{"node":sink,"channel":1}}));
    s.edit(json!({"op":"node.update","node":sink,"patch":{"volume":0.5,"enabled":true}}));
    s.edit(json!({"op":"node.update","node":"bus","patch":{"volume":0.5}}));
    s.edit(json!({"op":"profile.start"}));
    let t = wait_levels(&s, &[
        (&src, [0.125, 0.]), ("effect:1", [0.0625, 0.]), ("effect:2", [0., 0.125]),
        // L goes through the bus; R is wired directly from the source.
        // The bus fader must never be applied to that second route.
        ("bus", [0.03125, 0.]), (&sink, [0.015625, 0.0625]),
    ]);
    let raw = t["streams"].as_array().unwrap().iter().find(|r| r["node"] == src).unwrap();
    assert!((raw["levels"][0]["peak"].as_f64().unwrap() - 0.25).abs() < 0.0001);
    assert_eq!(t["bus"], t["node_levels"].as_array().unwrap().iter().find(|r| r["node"] == "bus").unwrap()["levels"]);

    s.edit(json!({"op":"node.update","node":sink,"patch":{"muted":true}}));
    wait_levels(&s, &[("bus", [0.03125, 0.]), (&sink, [0., 0.])]);
    s.edit(json!({"op":"node.update","node":sink,"patch":{"muted":false}}));
    s.edit(json!({"op":"node.update","node":src,"patch":{"muted":true}}));
    wait_levels(&s, &[(&src, [0.; 2]), ("effect:1", [0.; 2]), ("effect:2", [0.; 2]), ("bus", [0.; 2]), (&sink, [0.; 2])]);
    s.edit(json!({"op":"node.update","node":src,"patch":{"muted":false}}));
    s.edit(json!({"op":"node.update","node":"bus","patch":{"muted":true}}));
    wait_levels(&s, &[(&src, [0.125, 0.]), ("bus", [0.; 2]), (&sink, [0., 0.0625])]);

    s.edit(json!({"op":"node.remove","node":"bus"}));
    let t = wait_levels(&s, &[(&sink, [0., 0.0625]), ("effect:2", [0., 0.125])]);
    assert_eq!(t["bus"], json!([]));
    assert!(t["node_levels"].as_array().unwrap().iter().all(|r| r["node"] != "bus"));
    s.edit(json!({"op":"profile.stop"}));
    let idle = value(s.call(&json!({"op":"sync"})));
    let rows = idle["telemetry"]["node_levels"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    assert!(rows.iter().all(|r| r["levels"] == json!([])));
    s.stop();
    let pcm = samples(&take);
    let mut peak = [0.0_f32; 2];
    for frame in &pcm {
        for ch in 0..2 { peak[ch] = peak[ch].max(frame[ch].abs()); }
    }
    assert!((peak[0] - 0.015625).abs() < 0.0001 && (peak[1] - 0.0625).abs() < 0.0001);
    // Confirm both states in the actual recording, not only the meter:
    // a 4:1 direct/bus level ratio, then the direct path alone.
    assert!(pcm.iter().any(|f| f[0].abs() > 0.01 && (f[1] - 4.0 * f[0]).abs() < 0.0001));
    assert!(pcm.iter().any(|f| f[1].abs() > 0.04 && f[0] == 0.));
    println!("997 Hz, recorded L/R peaks {peak:?}, {} frames", pcm.len());
}

#[test]
fn six_codecs_and_three_wav_depths_through_real_channels_then_clean_quit() {
    if !codecs() {
        return;
    }
    let mut s = Session::new();
    let original = s.dir.join("left at 48k.wav");
    tone(&original, 48000, 48000);
    let src = s.file(&original, true);
    s.edit(json!({"op":"wire.disconnect","from":{"node":src,"channel":0},"to":{"node":"bus","channel":0}}));
    s.edit(json!({"op":"wire.connect","from":{"node":src,"channel":0},"to":{"node":"bus","channel":1}}));
    s.edit(json!({"op":"node.update","node":src,"patch":{"volume":0.5}}));
    let cases = [
        ("16.wav", Some("pcm16"), "pcm_s16le"),
        ("24.wav", None, "pcm_s24le"),
        ("float.wav", Some("float32"), "pcm_f32le"),
        ("tone.flac", None, "flac"),
        ("tone.aiff", None, "pcm_s24be"),
        ("tone.mp3", None, "mp3"),
        ("tone.opus", None, "opus"),
        ("tone.aac", None, "aac"),
        ("tone.m4a", None, "aac"),
    ];
    let mut ids = Vec::new();
    for (name, encoding, _) in cases {
        let path = s.dir.join(name);
        let id = s.recorder(&path, encoding);
        assert!(!path.exists());
        s.enable(&id, true);
        ids.push(id);
    }
    s.edit(json!({"op":"profile.start"}));
    for id in &ids {
        s.until(id, |t| t["media"]["recording"] == "recording");
    }
    s.transport(&src, json!({"paused":false}));
    let end = s.until(&src, |t| t["media"]["ended"] == true);
    assert_eq!(end["frames"], 44100, "{end}");
    s.stop(); // The encoder trailers and atomic no-clobber links have completed at reply time.
    assert!(!s.cli(&["status", "--json"]).status.success());
    let mut outputs = Vec::new();
    for (name, _, codec) in cases {
        let path = s.dir.join(name);
        let info = probe(&path);
        let meta = &info["streams"][0];
        assert_eq!(meta["codec_name"], codec);
        assert_eq!(meta["channels"], 2);
        let signal = samples(&path);
        let max_l = signal.iter().map(|f| f[0].abs()).fold(0f32, f32::max);
        let max_r = signal.iter().map(|f| f[1].abs()).fold(0f32, f32::max);
        assert!(
            max_l < 0.008 && (0.10..0.16).contains(&max_r),
            "{name}: {max_l} / {max_r}"
        );
        let active = signal.iter().filter(|f| f[1].abs() > 0.06).count();
        assert!(
            (26000..34000).contains(&active),
            "{name}: {active} audible frames above threshold"
        );
        assert!(signal.len() >= 44100);
        println!("{name}: {} Hz {} channels {} frames after 44.1 kHz decode; L/R peak {max_l:.6}/{max_r:.6}",meta["sample_rate"],meta["channels"],signal.len());
        assert!(!s.dir.join(format!(".{name}.cuttlefish-take")).exists());
        outputs.push((path, signal.len()));
    }
    // Feed every saved container back into the independent engine. Each decoder
    // must consume the exact decoded frame count, including codec delay/padding.
    // Peak/hold meters decay after EOF; signal and crosstalk are measured above.
    s.start();
    for id in ids {
        s.enable(&id, false);
    }
    s.edit(json!({"op":"node.remove","node":src}));
    let mut sources = Vec::new();
    for (file, frames) in outputs {
        sources.push((s.file(&file, false), frames));
    }
    s.edit(json!({"op":"profile.start"}));
    for (id, frames) in sources {
        let stream = s.until(&id, |t| t["media"]["ended"] == true);
        assert_eq!(stream["frames"].as_u64(), Some(frames as u64), "{stream}");
    }
}

#[test]
fn pause_seek_loop_and_index_changes_preserve_the_played_cursor_and_take() {
    if !codecs() {
        return;
    }
    let mut s = Session::new();
    let path = s.dir.join("seek.wav");
    tone(&path, 44100 * 2, 44100);
    let removed = s.file(&path, true);
    let player = s.file(&path, false);
    let old = s.recorder(&s.dir.join("unused.wav"), None);
    let take_path = s.dir.join("uninterrupted.wav");
    let take = s.recorder(&take_path, None);
    s.enable(&take, true);
    s.edit(json!({"op":"profile.start"}));
    s.until(&player, |t| pos(t) > 130);
    s.transport(&player, json!({"paused":true}));
    let frozen = wait_until_paused(&s, &player);
    thread::sleep(Duration::from_millis(100));
    assert_eq!(pos(&s.stream(&player)), frozen);
    let start_frames = s.stream(&take)["frames"].as_u64().unwrap();
    s.edit(json!({"op":"node.remove","node":removed}));
    s.edit(json!({"op":"node.remove","node":old}));
    thread::sleep(Duration::from_millis(80));
    assert_eq!(pos(&s.stream(&player)), frozen);
    s.until(&take, |t| {
        t["frames"].as_u64().unwrap_or(0) > start_frames + 1500
    });
    s.transport(&player, json!({"position_ms":400}));
    s.until(&player, |t| pos(t) == 400 && t["state"] == "running");
    s.transport(&player, json!({"paused":false}));
    s.until(&player, |t| pos(t) > 540);
    s.transport(&player, json!({"paused":true,"position_ms":400}));
    s.until(&player, |t| pos(t) == 400 && t["state"] == "running");
    s.transport(
        &player,
        json!({"position_ms":1940,"looped":true,"paused":false}),
    );
    let looped = s.until(&player, |t| {
        t["media"]["ended"] == false
            && t["frames"].as_u64().unwrap_or(0) > 5500
            && (20..600).contains(&pos(t))
    });
    s.transport(&player, json!({"looped":false}));
    let continued = s.until(&player, |t| pos(t) > pos(&looped) + 60);
    assert!(pos(&continued) < 1000);
    s.enable(&take, false);
    let saved = s.until(&take, |t| t["media"]["recording"] == "saved");
    assert_eq!(
        samples(&take_path).len() as u64,
        saved["frames"].as_u64().unwrap()
    );
    assert!(s
        .rejects(json!({"op":"node.update","node":take,"patch":{"enabled":true}}))
        .contains("已存在"));
    s.edit(json!({"op":"recorder.path","node":take,"path":s.dir.join("next.wav"),"wav_encoding":"float32"}));
    let end = s.until(&player, |t| t["media"]["ended"] == true);
    assert_eq!(pos(&end), 2000);
}

#[test]
fn destination_created_during_recording_is_not_replaced_and_the_take_is_recoverable() {
    if !codecs() {
        return;
    }
    let mut s = Session::new();
    let input = s.dir.join("source.wav");
    tone(&input, 44100, 44100);
    let source = s.file(&input, true);
    assert!(s
        .rejects(json!({"op":"recorder.add","path":input}))
        .contains("已存在"));
    let output = s.dir.join("keep.wav");
    let id = s.recorder(&output, None);
    s.enable(&id, true);
    s.edit(json!({"op":"profile.start"}));
    s.until(&id, |t| t["media"]["recording"] == "recording");
    fs::write(&output, b"owned by another app").unwrap();
    s.transport(&source, json!({"paused":false}));
    let end = s.until(&source, |t| t["media"]["ended"] == true);
    assert_eq!(end["frames"], 44100, "{end}");
    s.edit(json!({"op":"profile.stop"}));
    let failure = s.until(&id, |t| t["media"]["recording"] == "failed");
    let dir = s.dir.join(".keep.wav.cuttlefish-take");
    assert!(failure["error"]
        .as_str()
        .unwrap()
        .contains(".keep.wav.cuttlefish-take"));
    assert_eq!(fs::read(output).unwrap(), b"owned by another app");
    let recovered = samples(&dir.join("keep.wav"));
    assert_eq!(recovered.len() as u64, failure["frames"].as_u64().unwrap());
    let count = |frames: &[[f32; 2]]| frames.iter().filter(|f| f[0].abs() > 0.2).count();
    let expected = count(&samples(&input));
    assert!(expected > 17000);
    assert_eq!(count(&recovered), expected);
    assert!(recovered.iter().all(|f| f[1] == 0.0));
}

#[test]
fn missing_codec_tools_do_not_prevent_opening_the_graph() {
    let mut s = Session::new();
    s.stop();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bin = s.dir.join("no-codecs");
        fs::create_dir(&bin).unwrap();
        for name in ["ffmpeg", "ffprobe"] {
            let p = bin.join(name);
            fs::write(&p, "#!/bin/sh\nexit 127\n").unwrap();
            fs::set_permissions(p, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let state = value(
            Command::new(env!("CARGO_BIN_EXE_cuttlefish"))
                .arg("--config")
                .arg(s.dir.join("Boards.ron"))
                .arg("--no-virtual-devices")
                .args(["engine", "start", "--json"])
                .env("PATH", &bin)
                .output()
                .unwrap(),
        );
        s.running = true;
        s.revision = state["revision"].as_u64().unwrap();
        let caps = value(s.cli(&["io", "list"]));
        assert_eq!(caps["media"]["ffmpeg"], false);
        assert_eq!(caps["media"]["ffprobe"], false);
        let missing = s.rejects(json!({"op":"recorder.add","path":s.dir.join("absent.wav")}));
        assert!(missing.contains("ffmpeg"));
        s.edit(json!({"op":"bus.resize","channels":3}));
    }
}

#[test]
fn system_mix_is_an_independent_stereo_source_and_never_opens_a_monitor() {
    let mut s = Session::new();
    let io = value(s.cli(&["io", "list"]));
    let edit = json!({"op":"source.add","source_kind":"system"});
    if io["system_capture"] == true {
        let state = s.edit(edit.clone());
        let p = &state["profiles"][0];
        assert!(p["device_id"].is_null());
        assert_eq!(p["enabled"], false);
        let nodes = p["nodes"].as_array().unwrap();
        assert_eq!(nodes.len(), 2);
        let src = nodes.iter().find(|n| n["source_kind"] == "system").unwrap();
        assert_eq!(src["channels"], 2);
        assert_eq!(p["wires"].as_array().unwrap().len(), 2);
        for (ch, wire) in p["wires"].as_array().unwrap().iter().enumerate() {
            assert_eq!(
                wire,
                &json!({"from":{"node":src["id"],"channel":ch},"to":{"node":"bus","channel":ch}})
            );
        }
        assert!(s.rejects(edit).contains("已在方案"));
    } else {
        assert!(s.rejects(edit).contains("没有可用的混音捕获端点"));
    }
}

#[test]
fn analyzer_reports_the_same_file_channels_and_stops_with_the_scope() {
    if !codecs() {
        return;
    }
    let mut s = Session::new();
    let path = s.dir.join("meter.wav");
    tone(&path, 96000, 48000);
    s.file(&path, false);
    let state =
        s.edit(json!({"op":"effect.add","plugin_id":"analyzer:level","insert_before_bus":true}));
    let meter = state["profiles"][0]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["effect_kind"] == "analyzer")
        .unwrap()["id"]
        .clone();
    s.edit(json!({"op":"profile.start"}));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let sync = value(s.call(&json!({"op":"sync","revision":s.revision})));
        if let Some(r) = sync["telemetry"]["analyzers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["node"] == meter && r["reading"]["peaks"][0].as_f64().unwrap_or(0.0) > 0.20)
        {
            assert_eq!(r["reading"]["kind"], "level");
            assert_eq!(r["reading"]["peaks"][1], 0.0);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "analyzer did not see stereo input"
        );
        thread::sleep(Duration::from_millis(20));
    }
    s.edit(json!({"op":"profile.stop"}));
    let sync = value(s.call(&json!({"op":"sync","revision":s.revision})));
    assert_eq!(sync["telemetry"]["analyzers"], json!([]));
}

fn encoded_fixture(source: &Path, target: &Path, codec: &str, rate: u32) {
    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-n", "-i"])
        .arg(source)
        .arg("-ar")
        .arg(rate.to_string())
        .arg("-c:a")
        .arg(codec)
        .arg(target)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

const MARKER: &[u8] = b"patched tail";
fn mark_tail(path: &Path, aiff: bool) -> Vec<u8> {
    // Editing suites often put other chunks after data/SSND. Keep that tail in place.
    let mut bytes = fs::read(path).unwrap();
    let word = |n: usize| {
        if aiff {
            (n as u32).to_be_bytes()
        } else {
            (n as u32).to_le_bytes()
        }
    };
    bytes.extend_from_slice(if aiff { b"ANNO" } else { b"JUNK" });
    bytes.extend_from_slice(&word(MARKER.len()));
    bytes.extend_from_slice(MARKER);
    let size = word(bytes.len() - 8);
    bytes[4..8].copy_from_slice(&size);
    fs::write(path, &bytes).unwrap();
    bytes
}

#[test]
fn append_wav_and_aiff_preserves_pcm_chunks_and_uses_the_profile_clock() {
    if !codecs() {
        return;
    }
    let mut s = Session::new();
    s.edit(json!({"op":"profile.rate","sample_rate":48000}));
    let input = s.dir.join("left.wav");
    tone(&input, 22_050, 44_100);
    let src = s.file(&input, true);
    s.edit(json!({"op":"wire.disconnect","from":{"node":src,"channel":0},"to":{"node":"bus","channel":0}}));
    s.edit(json!({"op":"wire.connect","from":{"node":src,"channel":0},"to":{"node":"bus","channel":1}}));
    let mut targets = Vec::new();
    for (name, encoding, codec, rate, explicit) in [
        ("integer.wav", Some("pcm16"), "pcm_s16le", 48_000, false),
        ("wide.wav", Some("pcm24"), "pcm_s24le", 44_100, true),
        ("float.wav", Some("float32"), "pcm_f32le", 48_000, false),
        ("studio.aiff", None, "pcm_s24be", 96_000, true),
    ] {
        let path = s.dir.join(name);
        encoded_fixture(&input, &path, codec, rate);
        let before = mark_tail(&path, name.ends_with("aiff"));
        let old_pcm = samples_at(&path, rate);
        let mut req = json!({"op":"recorder.add","path":path,"channels":2,"append":true});
        if explicit {
            req["sample_rate"] = json!(rate);
        }
        if let Some(enc) = encoding {
            req["wav_encoding"] = json!(enc);
        }
        let state = s.edit(req);
        let id = node(&state, "recorder", &path);
        let settings = &state["profiles"][0]["nodes"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["recorder"];
        assert_eq!(settings["append"], true);
        assert_eq!(settings["sample_rate"], json!(explicit.then_some(rate)));
        s.enable(&id, true);
        targets.push((id, path, before, old_pcm, rate, codec));
    }
    // Preserve a previous backup too, never truncate it for a later append.
    fs::write(s.dir.join("integer.before-append.wav"), b"previous backup").unwrap();
    s.edit(json!({"op":"profile.start"}));
    for (id, path, before, ..) in &targets {
        s.until(id, |t| t["media"]["recording"] == "recording");
        assert_eq!(fs::read(path).unwrap(), *before);
    }
    s.transport(&src, json!({"paused":false,"position_ms":100}));
    let read = s.until(&src, |t| t["media"]["ended"] == true);
    assert_eq!(read["frames"], 19_200, "{read}");
    assert_eq!(pos(&read), 500);
    println!(
        "48 kHz mixer: source from 100 ms to EOF at {} ms, {} consumed frames",
        pos(&read),
        read["frames"]
    );
    s.edit(json!({"op":"profile.stop"}));
    for (id, path, before, old_pcm, rate, codec) in targets {
        let done = s.until(&id, |t| t["media"]["ended"] == true);
        assert_eq!(done["media"]["recording"], "saved", "{done}");
        let frames = done["frames"].as_u64().unwrap();
        assert_eq!(pos(&done), frames * 1000 / 48000);
        let metadata = probe(&path);
        let meta = &metadata["streams"][0];
        assert_eq!(meta["codec_name"], codec);
        assert_eq!(meta["sample_rate"], rate.to_string());
        let joined = samples_at(&path, rate);
        assert_eq!(
            joined[..old_pcm.len()],
            old_pcm,
            "existing samples changed in {}",
            path.display()
        );
        let new = &joined[old_pcm.len()..];
        assert!((new.len() as u64).abs_diff((frames * u64::from(rate)).div_ceil(48000)) <= 1);
        // The seek cuts a sine away from a zero crossing. A band-limited resampler
        // rings at that edge. Measure gain and pitch in the sustained 300 ms instead.
        let first = new.iter().position(|f| f[1].abs() > 0.125).unwrap();
        let steady = &new[first + rate as usize / 20..first + 7 * rate as usize / 20];
        let right_peak = steady.iter().map(|f| f[1].abs()).fold(0f32, f32::max);
        let cycles = steady.windows(2).filter(|p| p[0][1] < 0.0 && p[1][1] >= 0.0).count();
        let audible = new.iter().filter(|f| f[1].abs() > 0.125).count();
        assert!(new.iter().all(|f| f[0] == 0.0));
        assert!((0.249..0.251).contains(&right_peak), "{codec} at {rate} Hz: steady peak {right_peak}");
        assert!((299..=300).contains(&cycles), "997 Hz for 300 ms at {rate} Hz: {cycles} cycles");
        assert!(
            (0.25..0.28).contains(&(audible as f32 / rate as f32)),
            "{codec} at {rate} Hz: {audible}"
        );
        assert!(fs::read(&path).unwrap().ends_with(MARKER));
        let backup = if codec == "pcm_s16le" {
            s.dir.join("integer.before-append-2.wav")
        } else {
            path.with_file_name(format!(
                "{}.before-append.{}",
                path.file_stem().unwrap().to_str().unwrap(),
                path.extension().unwrap().to_str().unwrap()
            ))
        };
        assert_eq!(fs::read(backup).unwrap(), before);
        println!("{codec} at {rate} Hz: {} prefix frames identical, {} new frames, steady L/R peak 0/{right_peak:.6}, {cycles} cycles/300 ms, {audible} above 0.125",old_pcm.len(),new.len());
    }
    assert_eq!(
        fs::read(s.dir.join("integer.before-append.wav")).unwrap(),
        b"previous backup"
    );
}

#[test]
fn append_requires_matching_existing_pcm_and_explicit_consent_for_each_new_path() {
    if !codecs() {
        return;
    }
    let mut s = Session::new();
    let file = s.dir.join("first.wav");
    tone(&file, 4410, 44100);
    for (channels, rate, depth) in [
        (1, 44100, "pcm16"),
        (2, 48000, "pcm16"),
        (2, 44100, "pcm24"),
        (2, 44100, "float32"),
    ] {
        let error=s.rejects(json!({"op":"recorder.add","path":file,"append":true,"channels":channels,"sample_rate":rate,"wav_encoding":depth}));
        assert!(error.contains("格式不匹配"), "{error}");
    }
    let flac = s.dir.join("old.flac");
    assert!(s
        .rejects(json!({"op":"recorder.add","path":flac,"append":true}))
        .contains("只有 WAV 和 AIFF"));
    assert!(s
        .rejects(json!({"op":"recorder.add","path":s.dir.join("absent.wav"),"append":true}))
        .contains("无法追加"));
    let same_bits = s.dir.join("integer32.wav");
    encoded_fixture(&file, &same_bits, "pcm_s32le", 44100);
    assert!(s
        .rejects(
            json!({"op":"recorder.add","path":same_bits,"append":true,"wav_encoding":"float32"})
        )
        .contains("格式不匹配"));
    let aiff = s.dir.join("existing.aif");
    encoded_fixture(&file, &aiff, "pcm_s16be", 44100);
    assert!(s
        .rejects(json!({"op":"recorder.add","path":aiff,"append":true}))
        .contains("格式不匹配"));
    assert!(s
        .rejects(json!({"op":"recorder.add","path":&file}))
        .contains("已存在"));
    let id=node(&s.edit(json!({"op":"recorder.add","path":file,"append":true,"sample_rate":44100,"wav_encoding":"pcm16"})),"recorder",&file);
    let other = s.dir.join("other.wav");
    fs::copy(&file, &other).unwrap();
    assert!(s
        .rejects(json!({"op":"recorder.path","node":id,"path":other}))
        .contains("已存在"));
    let state = s.edit(
        json!({"op":"recorder.path","node":id,"path":other,"append":true,"sample_rate":null}),
    );
    assert_eq!(
        state["profiles"][0]["nodes"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["recorder"]["sample_rate"],
        Value::Null
    );
    s.stop();
    s.start();
    let persisted = value(s.cli(&["status", "--json"]));
    let settings = &persisted["profiles"][0]["nodes"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["recorder"];
    assert_eq!(settings["append"], true);
    assert_eq!(settings["sample_rate"], Value::Null);
    #[cfg(unix)]
    {
        let link = s.dir.join("redirect.wav");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(s
            .rejects(json!({"op":"recorder.add","path":link,"append":true,"wav_encoding":"pcm16"}))
            .contains("无法追加"));
    }
}

#[test]
fn external_edits_and_replacements_during_append_keep_the_target_and_new_take() {
    if !codecs() {
        return;
    }
    let mut s = Session::new();
    let input = s.dir.join("tone.wav");
    tone(&input, 11025, 44100);
    let src = s.file(&input, true);
    let mut cases = Vec::new();
    for name in ["modified.wav", "replaced.wav"] {
        let path = s.dir.join(name);
        fs::copy(&input, &path).unwrap();
        let id = node(
            &s.edit(json!({"op":"recorder.add","path":path,"wav_encoding":"pcm16","append":true})),
            "recorder",
            &path,
        );
        s.enable(&id, true);
        cases.push((name, path, id));
    }
    s.edit(json!({"op":"profile.start"}));
    let mut external = fs::read(&input).unwrap();
    let length = external.len();
    external[length - 2..].copy_from_slice(&1234i16.to_le_bytes());
    for (name, path, id) in &cases {
        s.until(id, |v| v["media"]["recording"] == "recording");
        if *name == "modified.wav" {
            let mut out = fs::File::options().write(true).open(path).unwrap();
            out.seek(SeekFrom::End(-2)).unwrap();
            out.write_all(&external[length - 2..]).unwrap();
        } else {
            let tmp = s.dir.join("external.wav");
            fs::write(&tmp, &external).unwrap();
            fs::rename(tmp, path).unwrap();
        }
    }
    s.transport(&src, json!({"paused":false}));
    s.until(&src, |v| v["media"]["ended"] == true);
    s.edit(json!({"op":"profile.stop"}));
    let reference = samples(&input);
    let audible = |frames: &[[f32; 2]]| frames.iter().filter(|x| x[0].abs() > 0.2).count();
    for (name, path, id) in cases {
        let done = s.until(&id, |v| v["media"]["ended"] == true);
        assert_eq!(done["media"]["recording"], "failed", "{done}");
        assert!(
            done["error"].as_str().unwrap().contains("修改或替换"),
            "{done}"
        );
        assert_eq!(fs::read(path).unwrap(), external);
        let recovered = samples(&s.dir.join(format!(".{name}.cuttlefish-take")).join(name));
        assert_eq!(recovered.len() as u64, done["frames"].as_u64().unwrap());
        assert_eq!(audible(&recovered), audible(&reference));
        assert!(recovered.iter().all(|x| x[1] == 0.0));
        println!(
            "{name}: external bytes intact, {} new frames recoverable",
            recovered.len()
        );
    }
}
