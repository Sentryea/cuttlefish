use super::*;
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

mod backup;
mod canvas;
mod game_voice;
mod node_extensions;

struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "sr-control-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn file(&self) -> PathBuf {
        self.0.join("Boards.ron")
    }
    fn engine(&self, running: bool) -> Controller {
        // A legacy-style bus with a synthetic UID that cannot open a real device.
        let mut model = Model::new();
        model.set_out_channels(2);
        model.add_source(
            &audio::DeviceInfo {
                id: "cuttlefish.test.missing-device".into(),
                name: "Absent mic".into(),
                channels: 1,
                is_default: false,
                sample_rate: 48_000,
            },
            true,
        );
        model.set_running(running);
        Boards::from_model(&model).save(&self.file()).unwrap();
        Controller::open(&self.file(), false).unwrap()
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn edit(c: &mut Controller, mut req: Value) -> Result<Value, String> {
    req["expected_revision"] = json!(c.saved.revision());
    c.request(req)
}
fn wait(mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !predicate() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the engine"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn catalog(c: &mut Controller) -> Value {
    let mut list = Value::Null;
    wait(|| {
        list = c.request(json!({"op":"plugins.list"})).unwrap();
        list["busy"] == false
    });
    list
}
fn node<'a>(p: &'a Value, kind: &str) -> &'a Value {
    p["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["kind"] == kind)
        .unwrap()
}

#[test]
fn preview_first_launch_and_v1_migration_have_separate_write_contracts() {
    let dir = Sandbox::new();
    let path = dir.file();
    let mut c = Controller::preview(&path).unwrap();
    let state = c.request(json!({"op":"status"})).unwrap();
    assert_eq!(state["profiles"][0]["enabled"], false);
    assert_eq!(state["profiles"][0]["nodes"], json!([]));
    assert_eq!(state["profiles"][0]["wires"], json!([]));
    assert!(c.runtime.is_none());
    for op in [
        "profile.start",
        "quit",
        "device.create",
        "plugins.scan",
        "plugins.probe",
    ] {
        assert!(c
            .request(json!({"op":op,"id":1,"expected_revision":0}))
            .is_err());
    }
    let sync = c.request(json!({"op":"sync","revision":0})).unwrap();
    assert!(sync["state"].is_null());
    assert_eq!(sync["telemetry"]["frames"], 0);
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);

    let v1 = r#"(version:1,devices:[(id:7,name:"Legacy",enabled:false,volume:0.6,muted:false,sources:[],monitors:[],out_channels:1,out_names:["Voice"],wires:[])],active_id:7,next_id:10)"#;
    fs::write(&path, v1).unwrap();
    let mut preview = Controller::preview(&path).unwrap();
    assert_eq!(
        node(&preview.request(json!({"op":"status"})).unwrap()["profiles"][0], "monitor")["virtual_device_id"],
        7
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), v1);
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    let mut live = Controller::open(&path, false).unwrap();
    assert_eq!(
        fs::read_to_string(path.with_extension("v1.ron")).unwrap(),
        v1
    );
    let state = live.request(json!({"op":"status"})).unwrap();
    assert_eq!(state["devices"][0]["id"], 7);
    assert_eq!(
        node(&state["profiles"][0], "bus")["channel_names"],
        json!(["Voice"])
    );
    assert_eq!(
        read(&path).unwrap().unwrap().revision(),
        state["revision"].as_u64().unwrap()
    );
    fs::write(&path, "damaged").unwrap();
    assert!(Controller::open(&path, false).is_err());
    assert_eq!(fs::read_to_string(path).unwrap(), "damaged");
}

#[test]
fn clients_edit_by_id_and_share_a_revision_and_running_slot() {
    let dir = Sandbox::new();
    let mut c = dir.engine(false);
    edit(&mut c, json!({"op":"bus.add","id":1})).unwrap();
    let uid = c.model.devices[0].io_uid();
    edit(&mut c, json!({"op":"monitor.add","id":1,"uid":uid})).unwrap();
    let a = c.request(json!({"op":"status"})).unwrap();
    let b = c.request(json!({"op":"sync","profile_id":1})).unwrap();
    assert_eq!(a, b["state"]);
    let dup = edit(
        &mut c,
        json!({"op":"profile.duplicate","id":1,"name":"Alternate"}),
    )
    .unwrap();
    let id = dup["active_id"].as_u64().unwrap();
    assert_ne!(id, 1);
    assert!(c
        .request(
            json!({"op":"profile.rename","id":1,"name":"stale","expected_revision":a["revision"]})
        )
        .unwrap_err()
        .contains("修订号"));
    assert!(c
        .request(json!({"op":"profile.rename","id":1,"name":"unguarded"}))
        .is_err());
    assert!(edit(
        &mut c,
        json!({"op":"profile.rename","id":1,"name":"Alternate"})
    )
    .is_err());
    c.request(json!({"op":"profile.start","id":id})).unwrap();
    let s = c.request(json!({"op":"profile.start","id":1})).unwrap();
    assert_eq!(s["active_id"], id);
    assert_eq!(s["profiles"][1]["enabled"], false);
    assert_eq!(s["profiles"][0]["enabled"], true);
    let sync = c
        .request(json!({"op":"sync","revision":s["revision"],"profile_id":1}))
        .unwrap();
    assert!(sync["state"].is_null());
    assert_eq!(sync["telemetry"]["profile_id"], 1);
    assert!(c.request(json!({"op":"sync","profile_id":999})).is_err());
    edit(&mut c, json!({"op":"bus.resize","id":id,"channels":3})).unwrap();
    let s = edit(&mut c,json!({"op":"device.update","id":1,"patch":{"channels":4,"format":{"sample_rate":96_000,"buffer_frames":256}}})).unwrap();
    assert!(s["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| node(p, "monitor")["channels"] == 4));
    assert_eq!(node(&s["profiles"][1], "bus")["channels"], 3);
    let s = edit(&mut c, json!({"op":"device.delete","id":1})).unwrap();
    assert!(s["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p["device_id"].is_null()));
    assert_eq!(s["profiles"][0]["enabled"], true);
    assert_eq!(s["profiles"][1]["enabled"], false);
    let s = edit(&mut c, json!({"op":"profile.delete","id":1})).unwrap();
    assert_eq!(s["active_id"], id);
    assert!(edit(&mut c, json!({"op":"profile.delete","id":id})).is_err());
    let mut reopened = Controller::preview(&dir.file()).unwrap();
    assert_eq!(
        reopened.request(json!({"op":"status"})).unwrap()["profiles"],
        s["profiles"]
    );
}

#[test]
fn profile_edits_support_undo_and_redo_without_restarting_audio() {
    let dir = Sandbox::new();
    let mut c = dir.engine(false);
    let original = c.request(json!({"op":"status"})).unwrap();
    let renamed = edit(
        &mut c,
        json!({"op":"profile.rename","id":1,"name":"人声监听"}),
    )
    .unwrap();
    assert_eq!(renamed["profiles"][0]["name"], "人声监听");
    assert_eq!(
        renamed["history"],
        json!({"can_undo":true,"can_redo":false})
    );

    let undone = edit(&mut c, json!({"op":"history.undo"})).unwrap();
    assert_eq!(undone["profiles"], original["profiles"]);
    assert_eq!(undone["history"], json!({"can_undo":false,"can_redo":true}));

    let redone = edit(&mut c, json!({"op":"history.redo"})).unwrap();
    assert_eq!(redone["profiles"][0]["name"], "人声监听");
    assert_eq!(redone["history"], json!({"can_undo":true,"can_redo":false}));
}

#[test]
fn history_is_per_profile_and_never_restarts_a_stopped_route() {
    let dir = Sandbox::new();
    let mut c = dir.engine(true);
    edit(&mut c, json!({"op":"profile.rename","id":1,"name":"First"})).unwrap();
    edit(&mut c, json!({"op":"profile.stop","id":1})).unwrap();
    let b =
        edit(&mut c, json!({"op":"profile.create","name":"Second"})).unwrap()["active_id"].clone();
    edit(
        &mut c,
        json!({"op":"profile.rename","id":b,"name":"Separate"}),
    )
    .unwrap();
    let tmp = dir
        .file()
        .with_extension(format!("{}.tmp", std::process::id()));
    fs::create_dir(&tmp).unwrap();
    assert!(edit(&mut c, json!({"op":"history.undo","id":1})).is_err());
    fs::remove_dir(&tmp).unwrap();
    let s = edit(&mut c, json!({"op":"history.undo","id":1})).unwrap();
    assert_eq!(s["active_id"], b);
    assert_eq!(s["profiles"][0]["enabled"], false);
    assert_ne!(s["profiles"][0]["name"], "First");
    assert_eq!(s["profiles"][1]["name"], "Separate");
    edit(
        &mut c,
        json!({"op":"profile.rename","id":1,"name":"Branch"}),
    )
    .unwrap();
    assert!(edit(&mut c, json!({"op":"history.redo","id":1})).is_err());
    assert_eq!(
        edit(&mut c, json!({"op":"history.undo","id":b})).unwrap()["profiles"][1]["name"],
        "Second"
    );
}

#[test]
fn reusable_patches_and_templates_do_not_own_endpoints_or_transport() {
    let dir = Sandbox::new();
    let mut c = dir.engine(false);
    c.model.available_sources = vec![audio::DeviceInfo {
        id: "fixture-in".into(),
        name: "测试输入".into(),
        channels: 2,
        is_default: false,
        sample_rate: 48000,
    }];
    let s = edit(
        &mut c,
        json!({"op":"preset.create","template":"swap","input":"fixture-in","name":"左右互换"}),
    )
    .unwrap();
    let p = s["profiles"].as_array().unwrap().last().unwrap();
    assert_eq!(
        (p["device_id"].clone(), p["enabled"].clone()),
        (Value::Null, json!(false))
    );
    for wire in p["wires"].as_array().unwrap() {
        assert_ne!(wire["to"]["channel"], wire["from"]["channel"]);
    }
    assert_eq!(p["wires"].as_array().unwrap().len(), 2);
    let voice = edit(
        &mut c,
        json!({"op":"preset.create","template":"voice","input":"fixture-in"}),
    )
    .unwrap();
    let voice = voice["profiles"].as_array().unwrap().last().unwrap();
    assert_eq!(
        voice["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|n| n["kind"] == "effect")
            .count(),
        2
    );
    let id = voice["id"].clone();
    edit(&mut c, json!({"op":"preset.save","id":id,"name":"主播"})).unwrap();
    drop(c);
    let mut c = Controller::open(&dir.file(), false).unwrap();
    assert_eq!(c.status()["presets"], json!(["主播"]));
    let s = edit(
        &mut c,
        json!({"op":"preset.create","preset":"主播","name":"客席"}),
    )
    .unwrap();
    let fresh = s["profiles"].as_array().unwrap().last().unwrap();
    assert_eq!(fresh["device_id"], Value::Null);
    assert_eq!(fresh["enabled"], false);
    assert_eq!(fresh["wires"], voice["wires"]);
    assert_eq!(fresh["nodes"], voice["nodes"]);
    let deleted = edit(&mut c, json!({"op":"preset.delete","preset":"主播"})).unwrap();
    assert_eq!(deleted["profiles"], s["profiles"]);
    assert_eq!(deleted["presets"], json!([]));
}

#[test]
fn write_failure_leaves_the_running_engine_and_revision_intact_until_quit_can_commit() {
    let dir = Sandbox::new();
    let path = dir.file();
    let mut c = dir.engine(true);
    let frames = |c: &mut Controller| {
        c.request(json!({"op":"sync"})).unwrap()["telemetry"]["frames"]
            .as_u64()
            .unwrap()
    };
    wait(|| frames(&mut c) > 256);
    let start = frames(&mut c);
    let initial = c.status();
    let persisted = fs::read(&path).unwrap();
    let temp_path = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::create_dir(&temp_path).unwrap();
    for req in [
        json!({"op":"profile.rename","id":1,"name":"Lost"}),
        json!({"op":"quit"}),
    ] {
        let err = edit(&mut c, req).unwrap_err();
        assert!(err.contains(path.to_str().unwrap()));
        assert_eq!(c.status(), initial);
        assert!(!c.stopping());
        assert_eq!(fs::read(&path).unwrap(), persisted);
    }
    wait(|| frames(&mut c) > start + 512);
    fs::remove_dir(temp_path).unwrap();
    let stopped = edit(&mut c, json!({"op":"quit"})).unwrap();
    assert!(c.stopping());
    assert_eq!(frames(&mut c), 0);
    assert_eq!(stopped["profiles"][0]["enabled"], false);
    assert_eq!(
        stopped["profiles"][0]["wires"],
        initial["profiles"][0]["wires"]
    );
    let mut reopened = Controller::open(&path, false).unwrap();
    assert_eq!(reopened.request(json!({"op":"status"})).unwrap(), stopped);
    assert!(c.request(json!({"op":"profile.start","id":1})).is_err());
}

#[test]
fn concurrent_config_owners_cannot_overwrite_a_newer_file() {
    let dir = Sandbox::new();
    let path = dir.file();
    let mut first = dir.engine(false);
    let mut second = Controller::open(&path, false).unwrap();
    let gate = std::sync::Barrier::new(2);
    let outcome = std::thread::scope(|t| {
        let a = t.spawn(|| {
            gate.wait();
            edit(
                &mut first,
                json!({"op":"profile.rename","id":1,"name":"One"}),
            )
        });
        let b = t.spawn(|| {
            gate.wait();
            edit(
                &mut second,
                json!({"op":"profile.rename","id":1,"name":"Two"}),
            )
        });
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_ne!(outcome.0.is_ok(), outcome.1.is_ok());
    let s = outcome.0.or(outcome.1).unwrap();
    assert_eq!(
        Controller::preview(&path).unwrap().status()["profiles"],
        s["profiles"]
    );
}

#[cfg(unix)]
#[test]
fn an_inherited_descriptor_does_not_extend_a_finished_write_transaction() {
    let dir = Sandbox::new();
    let guard = write_guard(&dir.file(), None).unwrap();
    let _inherited = guard.0.try_clone().unwrap();
    assert!(write_guard(&dir.file(), None).is_err());
    drop(guard);
    assert!(write_guard(&dir.file(), None).is_ok());
}

#[test]
fn plugin_scan_insert_canvas_and_snapshot_survive_rescan_and_restart() {
    let dir = Sandbox::new();
    let mut c = dir.engine(false);
    let ext = dir.0.join("Extensions");
    fs::create_dir(&ext).unwrap();
    let manifest = ext.join("voice.srfx.ron");
    fs::write(
        &manifest,
        include_bytes!("../../plugins/examples/voice-cleanup.srfx.ron"),
    )
    .unwrap();
    let root = dir.0.join("custom");
    let bundle = root.join("Fixture Gain.vst3/Contents/Resources");
    fs::create_dir_all(&bundle).unwrap();
    fs::write(
        bundle.join("moduleinfo.json"),
        include_bytes!("../../native/macos/tests/vst3/moduleinfo.json"),
    )
    .unwrap();
    edit(&mut c, json!({"op":"plugins.path.add","path":root})).unwrap();
    let list = catalog(&mut c);
    let entries = list["entries"].as_array().unwrap();
    let effect = entries.iter().find(|e| e["name"] == "人声清理").unwrap();
    assert_eq!(effect["stages"].as_array().unwrap().len(), 3);
    let classes: Vec<_> = entries
        .iter()
        .filter(|e| {
            e["name"]
                .as_str()
                .is_some_and(|n| n.starts_with("Fixture Gain"))
        })
        .collect();
    assert_eq!(classes.len(), 2);
    assert_ne!(classes[0]["id"], classes[1]["id"]);
    let half = classes
        .iter()
        .find(|e| e["name"] == "Fixture Gain Half")
        .unwrap();
    assert_eq!(half["class_id"], "f071cafe17754033a2e797045b340002");
    let rev = c.saved.revision();
    assert!(edit(
        &mut c,
        json!({"op":"effect.add","id":1,"plugin_id":"extension:missing"})
    )
    .is_err());
    assert_eq!(c.saved.revision(), rev);
    let s = edit(
        &mut c,
        json!({"op":"effect.add","id":1,"plugin_id":effect["id"]}),
    )
    .unwrap();
    let p = &s["profiles"][0];
    let e = &node(p, "effect")["id"];
    let input = &node(p, "source")["id"];
    let from = json!({"node":input,"channel":0});
    let to = json!({"node":e,"channel":1});
    assert!(p["wires"]
        .as_array()
        .unwrap()
        .contains(&json!({"from":from,"to":to})));
    assert!(edit(
        &mut c,
        json!({"op":"wire.connect","id":1,"from":{"node":"bus","channel":0},"to":to})
    )
    .is_err());
    edit(
        &mut c,
        json!({"op":"wire.disconnect","id":1,"from":from,"to":to}),
    )
    .unwrap();
    edit(
        &mut c,
        json!({"op":"wire.connect","id":1,"from":from,"to":to}),
    )
    .unwrap();
    edit(
        &mut c,
        json!({"op":"node.move","id":1,"node":e,"position":{"x":36,"y":92}}),
    )
    .unwrap();
    edit(&mut c,json!({"op":"node.update","id":1,"node":e,"patch":{"bypass":true,"stages":[{"Gain":{"db":-2}}]}})).unwrap();
    if cfg!(target_os = "macos") {
        let s = edit(
            &mut c,
            json!({"op":"effect.add","id":1,"plugin_id":half["id"]}),
        )
        .unwrap();
        assert!(s["profiles"][0]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["plugin_id"] == half["id"]));
    }
    fs::remove_file(manifest).unwrap();
    c.request(json!({"op":"plugins.scan"})).unwrap();
    assert!(!catalog(&mut c)["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["id"] == effect["id"]));
    let p = Controller::preview(&dir.file()).unwrap().status()["profiles"][0].clone();
    let saved = p["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == *e)
        .unwrap();
    assert_eq!(saved["position"], json!({"x":36.0,"y":92.0}));
    assert_eq!(saved["bypass"], true);
    assert_eq!(saved["stages"], json!([{"Gain":{"db":-2.0}}]));
}

#[test]
fn profile_rate_is_persisted_and_cannot_change_via_edit_or_undo_while_running() {
    let dir = Sandbox::new();
    let mut c = dir.engine(false);
    assert_eq!(c.status()["profiles"][0]["sample_rate"], 44100);
    for rate in [0, 44099, 192001] {
        assert!(edit(&mut c, json!({"op":"profile.rate","id":1,"sample_rate":rate})).is_err());
    }
    edit(&mut c, json!({"op":"profile.rate","id":1,"sample_rate":96000})).unwrap();
    edit(&mut c, json!({"op":"profile.start","id":1})).unwrap();
    assert!(edit(&mut c, json!({"op":"profile.rate","id":1,"sample_rate":48000})).is_err());
    assert!(edit(&mut c, json!({"op":"history.undo","id":1})).is_err());
    assert_eq!(c.model.sample_rate, 96000);
    edit(&mut c, json!({"op":"profile.stop","id":1})).unwrap();
    edit(&mut c, json!({"op":"history.undo","id":1})).unwrap();
    assert_eq!(c.model.sample_rate, 44100);
    edit(&mut c, json!({"op":"history.redo","id":1})).unwrap();
    drop(c);
    let c = Controller::preview(&dir.file()).unwrap();
    assert_eq!(c.model.sample_rate, 96000);
    assert!(!c.model.enabled);
}

#[test]
fn shared_effect_settings_preserve_the_graph_and_undo_in_the_edited_profile() {
    let dir = Sandbox::new();
    let mut c = dir.engine(false);
    let add = |c: &mut Controller, id, builtin| {
        edit(c, json!({"op":"effect.add","id":id,"plugin_id":builtin})).unwrap();
    };
    add(&mut c, 1, "builtin:gain");
    edit(&mut c, json!({"op":"node.update","id":1,"node":"effect:1","patch":{"stages":[{"Gain":{"db":-9.0}}]}})).unwrap();
    edit(
        &mut c,
        json!({"op":"effect.preset.save","id":1,"node":"effect:1","name":"旁白"}),
    )
    .unwrap();
    let id = edit(&mut c, json!({"op":"profile.create"})).unwrap()["active_id"]
        .as_u64()
        .unwrap();
    add(&mut c, id, "builtin:gain");
    add(&mut c, id, "builtin:limiter");
    edit(
        &mut c,
        json!({"op":"node.move","id":id,"node":"effect:1","position":{"x":39,"y":70}}),
    )
    .unwrap();
    edit(
        &mut c,
        json!({"op":"node.update","id":id,"node":"effect:1","patch":{"bypass":true}}),
    )
    .unwrap();
    let before = c.model.profiles[1].clone();
    let command = |op, node| json!({"op":op,"id":id,"node":node,"name":"旁白"});
    assert!(edit(&mut c, command("effect.preset.apply", "effect:2")).is_err());
    edit(&mut c, command("effect.preset.apply", "effect:1")).unwrap();
    let mut copy = c.model.profiles[1].clone();
    assert_eq!(copy.effects[0].kind, c.model.profiles[0].effects[0].kind);
    copy.effects[0].kind = before.effects[0].kind.clone();
    assert_eq!(copy, before);
    edit(&mut c, json!({"op":"history.undo","id":id})).unwrap();
    assert_eq!(c.model.profiles[1], before);
    drop(c);
    let mut c = Controller::open(&dir.file(), false).unwrap();
    edit(&mut c, command("effect.preset.apply", "effect:1")).unwrap();
    edit(&mut c, command("effect.preset.factory", "effect:1")).unwrap();
    assert_eq!(before, c.model.profiles[1]);
    edit(&mut c, command("effect.preset.delete", "effect:1")).unwrap();
    assert!(c.saved.effect_presets.is_empty());
}

#[test]
fn microphone_and_app_templates_route_program_and_detector_independently() {
    use crate::profile::{EffectKind, Endpoint::*, Stage};
    let dir = Sandbox::new();
    let mut c = dir.engine(false);
    let device = audio::DeviceInfo {
        id: "fixture-io".into(),
        name: "fixture".into(),
        channels: 1,
        sample_rate: 48000,
        is_default: false,
    };
    c.model.available_sources = vec![device.clone()];
    c.model.available_monitors = vec![device];
    c.apps = vec![virtual_audio::Application {
        id: "fixture-app".into(),
        name: "音乐".into(),
        icon: None,
    }];
    for template in [
        "clean-mic",
        "push-to-talk",
        "safe-game-audio",
        "voice-ducking",
        "full-voice-and-ducking",
    ] {
        edit(&mut c,json!({"op":"preset.create","template":template,"application":"fixture-app","input":"fixture-io","output":"fixture-io"})).unwrap();
        let p = &*c.model;
        assert!(!p.enabled && p.device_id.is_none());
        assert_eq!(p.monitors.len(), 1);
        assert!(crate::profile::execution_order(&p.effects, &p.wires).is_some());
        if template == "push-to-talk" {
            assert_eq!(
                p.effects[0].kind,
                EffectKind::Builtin(Stage::Mute { muted: true })
            );
        }
        if template.contains("ducking") {
            let key = p
                .effects
                .iter()
                .find(|e| matches!(e.kind, EffectKind::Builtin(Stage::Compressor { .. })))
                .unwrap()
                .id;
            assert!(p.wires.iter().any(|w| w.to
                == EffectIn {
                    id: key,
                    channel: 2
                }
                && matches!(w.from, EffectOut { channel: 0, .. })));
            assert!(p.wires.iter().any(|w| w.from
                == Source {
                    device: 0,
                    channel: 1
                }
                && w.to
                    == EffectIn {
                        id: key,
                        channel: 1
                    }));
        }
    }
    assert_eq!(
        Controller::preview(&dir.file()).unwrap().model.profiles,
        c.model.profiles
    );
}
