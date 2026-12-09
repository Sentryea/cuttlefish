#![cfg(unix)]

// Compile the Linux client against the same public types also on a macOS host.
#[allow(dead_code, unused_imports)]
#[path = "../src/virtual_audio.rs"]
mod virtual_audio;
use virtual_audio::{Application, Device, Format, Status, SyncReport};
#[path = "../native/linux/pipewire.rs"]
mod pipewire;
use pipewire::{Publisher, Stream};
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{self, Command};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const STEREO: [[f32; 2]; 3] = [[0.125, -0.25], [0.5, -0.75], [-1.0, 0.875]];
const FIXTURE: &str = "CUTTLEFISH_TEST_PW_DIR";

// A child test executable sees only the four doubles and a Python interpreter on PATH.
// Independent tests run in parallel without changing the harness's environment.
fn isolated(case: &str, test: impl FnOnce(&Path)) {
    if let Some(dir) = std::env::var_os(FIXTURE) {
        assert_eq!(
            std::env::var_os("PATH"),
            Some(Path::new(&dir).join("bin").into_os_string())
        );
        test(Path::new(&dir));
        return;
    }
    let dir = std::env::temp_dir().join(format!("cuttlefish-{case}-{}", process::id()));
    fs::create_dir(&dir).unwrap();
    let bin = dir.join("bin");
    fs::create_dir(&bin).unwrap();
    let python = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|p| p.join("python3"))
        .find(|p| p.is_file())
        .expect("PipeWire fixture requires python3");
    symlink(python, bin.join("python3")).unwrap();
    for name in ["pw-cat", "pw-link", "pw-dump", "pw-loopback"] {
        symlink(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("native/linux/tests/mock-pipewire.py"),
            bin.join(name),
        )
        .unwrap();
    }
    let result = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", case, "--nocapture"])
        .env("PATH", bin)
        .env(FIXTURE, &dir)
        .output()
        .unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}
fn put(dir: &Path, name: &str, value: Value) {
    fs::write(dir.join(name), value.to_string()).unwrap();
}
fn graph() -> Vec<Value> {
    let out = Command::new("pw-dump").output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}
fn node(graph: &[Value], name: &str) -> u64 {
    graph
        .iter()
        .find(|o| o["info"]["props"]["node.name"] == name)
        .unwrap()["id"]
        .as_u64()
        .unwrap()
}
fn links(graph: &[Value]) -> Vec<(u64, u64)> {
    graph
        .iter()
        .filter(|o| o["type"] == "PipeWire:Interface:Link")
        .map(|o| {
            (
                o["info"]["output-port-id"].as_u64().unwrap(),
                o["info"]["input-port-id"].as_u64().unwrap(),
            )
        })
        .collect()
}
fn await_condition(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(6);
    while !condition() {
        assert!(Instant::now() < deadline, "condition did not become true");
        thread::sleep(Duration::from_millis(40));
    }
}
fn samples(rx: &mpsc::Receiver<Vec<f32>>, width: usize) -> Vec<f32> {
    let mut samples = Vec::new();
    while samples.len() < 3 * width {
        let block = rx.recv_timeout(Duration::from_secs(4)).unwrap();
        assert_eq!(block.len() % width, 0);
        samples.extend(block);
    }
    samples
}
fn device() -> Device {
    Device {
        id: 17,
        name: "Studio \"A\" } = { 测试".into(),
        channels: 4,
        format: Format {
            sample_rate: 44_100,
            buffer_frames: 128,
        },
    }
}
fn owned_nodes() -> Vec<(u64, String)> {
    let mut nodes: Vec<_> = graph()
        .into_iter()
        .filter_map(|o| {
            let props = &o["info"]["props"];
            props.get("cuttlefish.owner")?;
            Some((o["id"].as_u64()?, props["node.name"].as_str()?.to_owned()))
        })
        .collect();
    nodes.sort();
    nodes
}
fn ready(report: SyncReport) {
    assert_eq!(report.status, Status::Ready);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(report.adjustable_format);
}

#[test]
fn pipewire_default_monitor_moves_without_capturing_the_microphone() {
    isolated(
        "pipewire_default_monitor_moves_without_capturing_the_microphone",
        |dir| {
            assert!(pipewire::system_capture_available());
            put(dir, "alsa.speakers.input", json!(STEREO));
            put(dir, "alsa.mic.input", json!([[1.0], [1.0], [1.0]]));
            let (tx, rx) = mpsc::channel();
            let (stream, rate) = Stream::system(move |i, o| {
                assert!(o.is_none());
                tx.send(i.unwrap().to_vec()).unwrap();
            })
            .unwrap();
            assert_eq!(rate, 48_000);
            fs::write(dir.join("play-probe"), "").unwrap();
            assert_eq!(samples(&rx, 2), STEREO.concat());
            fs::write(dir.join("default"), "alsa.headphones").unwrap();
            await_condition(|| {
                let l = links(&graph());
                l.iter().any(|p| p.0 == 234)
                    && l.iter().any(|p| p.0 == 235)
                    && !l.iter().any(|p| matches!(p.0, 134 | 135 | 334))
            });
            assert!(stream.error().is_none());
            drop(stream);
            assert_eq!(links(&graph()), vec![(434, 101), (435, 102)]);
            fs::write(dir.join("default"), "alsa.mic").unwrap();
            assert!(!pipewire::system_capture_available());
            fs::write(dir.join("offline"), "").unwrap();
            assert!(!pipewire::system_capture_available());
            assert!(
                matches!(Publisher::default().sync_report(&[]).status, Status::Failed(e) if e.contains("refused"))
            );
        },
    );
}

#[test]
fn pipewire_application_re_resolves_ports_mixes_streams_and_keeps_speakers() {
    isolated(
        "pipewire_application_re_resolves_ports_mixes_streams_and_keeps_speakers",
        |dir| {
            fs::write(dir.join("legacy"), "").unwrap();
            fs::write(dir.join("second-tab"), "").unwrap();
            let apps = pipewire::applications();
            assert_eq!(apps.len(), 1);
            assert_eq!((&*apps[0].id, &*apps[0].name), ("browser", "Browser"));
            // The ID saved in a profile is still usable after PipeWire replaces the node.
            fs::write(dir.join("app-id"), "500").unwrap();
            put(dir, "web.audio.input", json!(STEREO));
            put(dir, "web.tab.input", json!([[0.25], [0.25], [0.25]]));
            let (tx, rx) = mpsc::channel();
            let (stream, _) = Stream::application(&apps[0].id, move |i, _| {
                tx.send(i.unwrap().to_vec()).unwrap();
            })
            .unwrap();
            fs::write(dir.join("play-probe"), "").unwrap();
            assert_eq!(
                samples(&rx, 2),
                STEREO
                    .concat()
                    .into_iter()
                    .map(|s| s + 0.25)
                    .collect::<Vec<_>>()
            );
            let l = links(&graph());
            assert!(l.contains(&(534, 101)) && l.contains(&(535, 102)));
            assert_eq!(l.len(), 6);
            fs::write(dir.join("app-id"), "1000").unwrap();
            await_condition(|| links(&graph()).iter().filter(|p| p.0 == 1034).count() == 2);
            assert!(stream.error().is_none());
            drop(stream);
            assert_eq!(links(&graph()), vec![(1034, 101), (1035, 102)]);
        },
    );
}

#[test]
fn pipewire_surround_monitor_preserves_dialogue_and_sided_surrounds() {
    isolated(
        "pipewire_surround_monitor_preserves_dialogue_and_sided_surrounds",
        |dir| {
            fs::write(dir.join("surround"), "").unwrap();
            // Isolate centre dialogue, left surrounds, then right surrounds. The
            // LFE-only contribution to these stereo frames should be zero.
            put(
                dir,
                "alsa.speakers.input",
                json!([
                    [0, 0, 1, 1, 0, 0, 0, 0],
                    [0, 0, 0, 1, 0.5, 0, 0.25, 0],
                    [0, 0, 0, 1, 0, 0.5, 0, 0.25]
                ]),
            );
            let (tx, rx) = mpsc::channel();
            let (_stream, _) =
                Stream::system(move |input, _| tx.send(input.unwrap().to_vec()).unwrap()).unwrap();
            fs::write(dir.join("play-probe"), "").unwrap();
            let gain = std::f32::consts::FRAC_1_SQRT_2;
            assert_eq!(
                samples(&rx, 2),
                [gain, gain, 0.75 * gain, 0., 0., 0.75 * gain]
            );
        },
    );
}

#[test]
fn pipewire_publishing_switch_releases_and_restores_the_saved_manifest() {
    isolated("pipewire_publishing_switch_releases_and_restores_the_saved_manifest", |_| {
        let manifest = [device()];
        let mut publisher = Publisher::default();
        ready(publisher.sync_configured(&manifest, Ok(true)));
        assert_eq!(owned_nodes().len(), 4);
        assert_eq!(publisher.sync_configured(&manifest, Ok(false)).status, Status::Disabled);
        assert!(owned_nodes().is_empty());
        ready(publisher.sync_configured(&manifest, Ok(true)));
        assert_eq!(owned_nodes().len(), 4);
        let failure = publisher.sync_configured(&manifest, Err("fixture".into()));
        assert_eq!(failure.status, Status::Failed("fixture".into()));
        assert!(owned_nodes().is_empty());
    });
}

#[test]
fn pipewire_virtual_endpoints_hold_route_both_directions_and_release() {
    isolated(
        "pipewire_virtual_endpoints_hold_route_both_directions_and_release",
        |dir| {
            let d = device();
            let mut publisher = Publisher::default();
            ready(publisher.sync_report(std::slice::from_ref(&d)));
            let before = owned_nodes();
            assert_eq!(before.len(), 4);
            ready(publisher.sync_report(std::slice::from_ref(&d)));
            assert_eq!(before, owned_nodes());
            let graph = graph();
            for (name, class) in [
                ("io.soundrouter.device.17.sink", "Audio/Sink"),
                ("io.soundrouter.device.17.source", "Audio/Source"),
            ] {
                let props = &graph
                    .iter()
                    .find(|o| o["id"] == node(&graph, name))
                    .unwrap()["info"]["props"];
                assert_eq!(props["node.description"], d.name);
                assert_eq!(props["media.class"], class);
                assert_eq!(props["audio.rate"], 44100);
                assert_eq!(props["node.latency"], "128/44100");
            }
            let wave = [
                [0.25, 0., -0.5, 0.75],
                [-1., 0.125, -0.25, 0.5],
                [0.25, -0.125, 0., 0.5],
            ];
            put(dir, "io.soundrouter.device.17.sink.input", json!(wave));
            fs::write(dir.join("eager-player"), "").unwrap();
            let (tx, rx) = mpsc::channel();
            let read = Stream::bridge(d.id, true, d.channels, d.format, move |i, o| {
                assert!(o.is_none());
                tx.send(i.unwrap().to_vec()).unwrap();
            })
            .unwrap();
            fs::write(dir.join("play-probe"), "").unwrap();
            let write = Stream::bridge(d.id, false, d.channels, d.format, move |i, o| {
                assert!(i.is_none());
                let buffer = o.unwrap();
                assert_eq!(buffer.len(), 128 * 4);
                for (frame, dst) in buffer.chunks_exact_mut(4).enumerate() {
                    for (out, s) in dst.iter_mut().zip(wave[frame % 3]) {
                        *out = -s;
                    }
                }
            })
            .unwrap();
            assert_eq!(samples(&rx, 4), wave.concat());
            let output = dir.join("io.soundrouter.device.17.source.output");
            await_condition(|| output.exists());
            let got: Vec<Vec<f32>> = serde_json::from_slice(&fs::read(output).unwrap()).unwrap();
            assert_eq!(
                got.concat(),
                wave.concat().iter().map(|s| -s).collect::<Vec<_>>()
            );
            for entry in fs::read_dir(dir)
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("cat-"))
            {
                let log: Value = serde_json::from_slice(&fs::read(entry.path()).unwrap()).unwrap();
                let args = log["args"].as_array().unwrap();
                assert!(args.windows(2).any(|v| v[0] == "--rate" && v[1] == "44100"));
                assert!(args
                    .windows(2)
                    .any(|v| v[0] == "--channel-map" && v[1] == "FL,FR,RL,RR"));
            }
            assert!(read.error().is_none() && write.error().is_none());
            drop((read, write)); // reader and writer are both blocked on native pipes
            assert_eq!(before, owned_nodes());
            ready(publisher.sync_report(&[]));
            assert!(owned_nodes().is_empty());
            let wide = Device {
                id: 23,
                channels: 32,
                format: Format {
                    sample_rate: 96_000,
                    buffer_frames: 1024,
                },
                ..d.clone()
            };
            ready(publisher.sync_report(&[d, wide.clone()]));
            let unchanged: Vec<_> = owned_nodes()
                .into_iter()
                .filter(|(_, name)| name.contains(".23."))
                .collect();
            assert_eq!(unchanged.len(), 4);
            ready(publisher.sync_report(&[wide]));
            assert_eq!(unchanged, owned_nodes());
            drop(publisher);
            assert!(owned_nodes().is_empty());
        },
    );
}

#[test]
fn pipewire_reconciles_dead_clients_and_rolls_back_partial_publication() {
    isolated(
        "pipewire_reconciles_dead_clients_and_rolls_back_partial_publication",
        |dir| {
            let d = device();
            let mut publisher = Publisher::default();
            ready(publisher.sync_report(std::slice::from_ref(&d)));
            let before = owned_nodes();
            let mut invalid = d.clone();
            invalid.channels = 0;
            assert_eq!(publisher.sync_report(&[invalid]).errors[0].0, d.id);
            assert_eq!(before, owned_nodes());
            let mut other = Publisher::default();
            let r = other.sync_report(std::slice::from_ref(&d));
            assert!(r.errors[0].1.contains("占用"));
            drop(other);
            assert_eq!(before, owned_nodes());
            let mut replacement = d.clone();
            replacement.name = "rejected".into();
            fs::write(dir.join("reject-name"), "rejected").unwrap();
            let report = publisher.sync_report(&[replacement]);
            assert_eq!(report.errors[0].0, 17);
            assert!(
                report.errors[0].1.contains("rejected recording endpoint"),
                "{:?}",
                report.errors
            );
            assert_eq!(owned_nodes().len(), 4);
            ready(publisher.sync_report(std::slice::from_ref(&d)));
            let current = owned_nodes();
            let client_pid = ((current[0].0 - 4096) / 256) as i32;
            // This PID comes from a live process in this test's private registry.
            assert_eq!(unsafe { libc::kill(client_pid, libc::SIGKILL) }, 0);
            ready(publisher.sync_report(std::slice::from_ref(&d)));
            assert_ne!(current, owned_nodes());
            drop(publisher);
            assert!(owned_nodes().is_empty());
            fs::write(dir.join("missing-port"), "").unwrap();
            let r = Publisher::default().sync_report(&[d]);
            assert!(r.errors[0].1.contains("端口"));
            assert!(owned_nodes().is_empty());
        },
    );
}

#[test]
fn pipewire_stream_reports_runtime_exit_and_missing_tools() {
    isolated(
        "pipewire_stream_reports_runtime_exit_and_missing_tools",
        |dir| {
            fs::write(dir.join("cat-error"), "").unwrap();
            put(dir, "alsa.speakers.input", json!(STEREO));
            let (stream, _) = Stream::system(|_, _| {}).unwrap();
            fs::write(dir.join("play-probe"), "").unwrap();
            await_condition(|| {
                stream
                    .error()
                    .is_some_and(|s| s.contains("PCM client lost its server"))
            });
            drop(stream);
            fs::remove_file(dir.join("bin/pw-link")).unwrap();
            assert_eq!(
                Publisher::default().sync_report(&[]).status,
                Status::Unavailable
            );
            assert!(!pipewire::system_capture_available());
            assert!(pipewire::applications().is_empty());
        },
    );
}
