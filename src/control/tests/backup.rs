use super::*;
use crate::control::backup::{Backups, Kind};
use crate::model::{Monitor, Source, SourceKind};
use crate::profile::{EffectKind, Stage};
use chrono::{Local, TimeZone, Utc};

fn settings(c: &mut Controller, directory: Option<&Path>, automatic: bool, keep: usize) -> Value {
    c.request(
        json!({"op":"backup.configure","directory":directory,"automatic":automatic,"keep":keep}),
    )
    .unwrap()
}

fn listing(c: &mut Controller) -> Value {
    c.request(json!({"op":"backup.status"})).unwrap()
}

fn create(c: &mut Controller) -> PathBuf {
    PathBuf::from(
        c.request(json!({"op":"backup.create"})).unwrap()["path"]
            .as_str()
            .unwrap(),
    )
}

fn inspect(c: &mut Controller, path: &Path) -> Value {
    c.request(json!({"op":"backup.inspect","path":path}))
        .unwrap()
}

fn restore(c: &mut Controller, token: &Value) -> Result<Value, String> {
    edit(c, json!({"op":"backup.restore","token":token}))
}

fn backed_up(path: &Path) -> Boards {
    let envelope: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    Boards::parse(envelope["boards_ron"].as_str().unwrap()).unwrap()
}

fn rich_boards(dir: &Sandbox, running: bool) -> Boards {
    let mut model = Model::new();
    model.bus_present = true;
    model.add_source(
        &audio::DeviceInfo {
            id: "cuttlefish.test.backup-missing-input".into(),
            name: "Absent input".into(),
            channels: 2,
            sample_rate: 48_000,
            is_default: false,
        },
        true,
    );
    model
        .add_effect(EffectKind::Builtin(Stage::Gain { db: -7.0 }), 2, true)
        .unwrap();
    model.plugin_paths = vec![dir.0.join("Plugins on original computer")];
    model.sources.push(Source {
        id: "fixture-file".into(),
        name: "Audio reference".into(),
        kind: SourceKind::File,
        enabled: true,
        channels: 2,
        volume: 1.0,
        muted: false,
        options_open: false,
        format: "WAV".into(),
    });
    model.files.insert(
        "fixture-file".into(),
        audio::media::MediaInput {
            path: dir.0.join("missing-audio.wav"),
            channels: 2,
            sample_rate: 48_000,
            duration_ms: Some(1000),
            paused: false,
            looped: true,
            position_ms: 500,
            seek_serial: 7,
        },
    );
    model.monitors.push(Monitor {
        id: "fixture-recorder".into(),
        name: "Recorder".into(),
        enabled: true,
        channels: 2,
        volume: 1.0,
        muted: false,
        options_open: false,
        format: "WAV".into(),
    });
    model.recorders.insert(
        "fixture-recorder".into(),
        audio::media::MediaOutput {
            path: dir.0.join("must-not-create.wav"),
            channels: 2,
            wav_encoding: Default::default(),
            append: false,
            sample_rate: Some(48_000),
            timestamped: false,
            policy: Default::default(),
        },
    );
    let mut preset = model.profiles[0].clone();
    preset.name = "Saved patch".into();
    preset.enabled = false;
    preset.device_id = None;
    assert!(model.add_profile(true));
    for profile in &mut model.profiles {
        profile.enabled = running;
    }
    let mut boards = Boards::from_model_with_revision(&model, 8500);
    boards.presets = vec![preset];
    boards.effect_presets = serde_json::from_value(json!([
        {"name":"Saved gain","kind":{"Builtin":{"Gain":{"db":-7.0}}}}
    ]))
    .unwrap();
    boards.validate().unwrap();
    boards
}

fn frames(c: &mut Controller) -> u64 {
    c.request(json!({"op":"sync"})).unwrap()["telemetry"]["frames"]
        .as_u64()
        .unwrap()
}

#[test]
fn backup_envelope_round_trips_the_complete_store_and_is_portable() {
    let source = Sandbox::new();
    let original = rich_boards(&source, false);
    original.save(&source.file()).unwrap();
    let mut c = Controller::open(&source.file(), false).unwrap();
    let before = c.status();
    let status = listing(&mut c);
    assert_eq!(status["directory"], json!(settings::display_path(&source.0.join("Backups"))));
    assert_eq!(status["default_directory"], status["directory"]);
    assert_eq!(status["automatic"], true);
    assert_eq!(status["keep"], 20);
    assert_eq!(status["items"], json!([]));
    assert!(status["error"].is_null());
    assert!(!source.0.join("Backups").exists());
    let first = create(&mut c);
    let bytes = fs::read(&first).unwrap();
    let second = create(&mut c);
    assert_ne!(first, second);
    assert_eq!(fs::read(&first).unwrap(), bytes);
    assert_eq!(backed_up(&first), original);
    let envelope: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        envelope["product_version"],
        env!("CUTTLEFISH_PRODUCT_VERSION")
    );
    assert_eq!(
        envelope["excluded"],
        json!([
            "plugin_binaries",
            "audio_files",
            "appearance",
            "system_shortcuts"
        ])
    );
    assert!(envelope["checksum"].as_str().unwrap().starts_with("crc32:"));
    chrono::DateTime::parse_from_rfc3339(envelope["created_at"].as_str().unwrap()).unwrap();
    let status = listing(&mut c);
    assert_eq!(status["items"].as_array().unwrap().len(), 2);
    assert_eq!(status["items"][0]["path"], json!(second));
    assert_eq!(status["items"][1]["bytes"], bytes.len());
    assert_eq!(c.status(), before);

    let other = Sandbox::new();
    let copied = other.0.join("copied-backup.json");
    fs::write(&copied, bytes).unwrap();
    let mut target = other.engine(false);
    let preview = inspect(&mut target, &copied);
    assert_eq!(preview["profiles"].as_array().unwrap().len(), 2);
    assert_eq!(preview["profiles"][0]["nodes"], 5);
    assert_eq!(preview["devices"], 1);
    assert_eq!(preview["presets"], 1);
    assert_eq!(preview["effect_presets"], 1);
    assert_eq!(
        preview["plugin_paths"],
        json!([source.0.join("Plugins on original computer")])
    );
    assert_eq!(preview["created_at"], envelope["created_at"]);
    assert!(!source.0.join("must-not-create.wav").exists());
    assert_eq!(listing(&mut target)["items"], json!([]));
}

#[test]
fn backup_restore_uses_the_preview_stops_routes_and_recorders_and_resets_history() {
    let source = Sandbox::new();
    let original = rich_boards(&source, true);
    let incoming = Backups::open(&source.file())
        .unwrap()
        .create(&original, Kind::Manual)
        .unwrap();
    let dir = Sandbox::new();
    let mut c = dir.engine(true);
    settings(&mut c, None, false, 20);
    edit(
        &mut c,
        json!({"op":"profile.rename","id":1,"name":"Current route"}),
    )
    .unwrap();
    assert_eq!(c.status()["history"]["can_undo"], true);
    wait(|| frames(&mut c) > 256);
    let saved_before = c.saved.clone();
    let preview = inspect(&mut c, &incoming);
    fs::write(&incoming, "changed after preview").unwrap();
    let restored = restore(&mut c, &preview["token"]).unwrap();
    let mut expected = original;
    expected.stop_for_restore();
    expected.set_revision(saved_before.revision() + 1);
    assert_eq!(c.saved, expected);
    assert_eq!(Boards::load(&dir.file()).unwrap().unwrap(), expected);
    assert_eq!(restored["revision"], saved_before.revision() + 1);
    assert_eq!(
        restored["history"],
        json!({"can_undo":false,"can_redo":false})
    );
    assert!(c.model.profiles.iter().all(|profile| !profile.enabled));
    assert!(c
        .model
        .profiles
        .iter()
        .chain(&c.saved.presets)
        .all(|profile| {
            profile
                .monitors
                .iter()
                .filter(|monitor| profile.recorders.contains_key(&monitor.id))
                .all(|monitor| !monitor.enabled)
        }));
    assert_eq!(c.model.devices[0].id, 1);
    assert_eq!(c.model.devices[0].io_uid(), "cuttlefish:virtual:1");
    assert_eq!(
        backed_up(Path::new(restored["safety_backup"].as_str().unwrap())),
        saved_before
    );
    wait(|| frames(&mut c) == 0);
    assert!(restore(&mut c, &preview["token"])
        .unwrap_err()
        .contains("预览"));
    assert!(edit(&mut c, json!({"op":"history.undo"})).is_err());
    let reopened = Controller::preview(&dir.file()).unwrap();
    assert_eq!(reopened.saved, expected);
    assert!(!source.0.join("must-not-create.wav").exists());
}

#[test]
fn backup_inspection_rejects_invalid_inputs_limits_size_and_invalidates_old_tokens() {
    let dir = Sandbox::new();
    let mut c = dir.engine(false);
    let incoming = create(&mut c);
    let good = fs::read(&incoming).unwrap();
    let old = inspect(&mut c, &incoming)["token"].clone();
    let current = inspect(&mut c, &incoming)["token"].clone();
    assert_ne!(old, current);
    assert!(restore(&mut c, &old).is_err());
    let before = c.status();
    let persisted = fs::read(dir.file()).unwrap();
    let malformed = dir.0.join("incoming.json");
    let mut damaged: Value = serde_json::from_slice(&good).unwrap();
    damaged["boards_ron"] = json!("damaged contents");
    let mut wrong_version: Value = serde_json::from_slice(&good).unwrap();
    wrong_version["version"] = json!(999);
    let invalid_graph = c
        .saved
        .to_ron()
        .unwrap()
        .replace("out_channels: 2", "out_channels: 0");
    for data in [
        vec![],
        vec![0xff],
        b"{}".to_vec(),
        b"not RON".to_vec(),
        serde_json::to_vec(&damaged).unwrap(),
        serde_json::to_vec(&wrong_version).unwrap(),
        invalid_graph.into_bytes(),
    ] {
        fs::write(&malformed, data).unwrap();
        assert!(c
            .request(json!({"op":"backup.inspect","path":malformed}))
            .is_err());
        assert_eq!(c.status(), before);
        assert_eq!(fs::read(dir.file()).unwrap(), persisted);
    }
    assert!(restore(&mut c, &current).is_err());
    fs::File::create(&malformed)
        .unwrap()
        .set_len(16 * 1024 * 1024 + 1)
        .unwrap();
    assert!(c
        .request(json!({"op":"backup.inspect","path":malformed}))
        .unwrap_err()
        .contains("16 MiB"));
    assert!(c
        .request(json!({"op":"backup.inspect","path":dir.0}))
        .is_err());
    assert!(c
        .request(json!({"op":"backup.inspect","path":dir.0.join("missing.ron")}))
        .is_err());
}

#[test]
fn backup_legacy_ron_restore_keeps_the_old_endpoint_identity() {
    let dir = Sandbox::new();
    let mut c = dir.engine(false);
    let incoming = dir.0.join("legacy.ron");
    fs::write(&incoming, r#"(version:1,devices:[(id:7,name:"Legacy",enabled:true,volume:0.6,muted:false,sources:[],monitors:[],out_channels:1,out_names:["Voice"],wires:[])],active_id:7,next_id:10)"#).unwrap();
    let preview = inspect(&mut c, &incoming);
    assert!(preview["created_at"].is_null());
    assert!(preview["product_version"].is_null());
    assert_eq!(preview["profiles"], json!([{"name":"Legacy","nodes":2}]));
    assert_eq!(preview["devices"], 1);
    let revision = c.saved.revision();
    let restored = restore(&mut c, &preview["token"]).unwrap();
    assert_eq!(restored["revision"], revision + 1);
    assert_eq!(c.model.id, 7);
    assert_eq!(c.model.device_id, None);
    assert_eq!(c.model.monitors[0].id, c.model.devices[0].io_uid());
    assert_eq!(c.model.devices[0].id, 7);
    assert_eq!(c.model.devices[0].io_uid(), "cuttlefish:virtual:7");
    assert!(!c.model.enabled);
    assert_eq!(c.model.next_id, 10);
    assert_eq!(c.model.out_names, ["Voice"]);
}

#[test]
fn backup_restore_conflicts_and_save_failures_preserve_the_live_and_persisted_state() {
    let dir = Sandbox::new();
    let mut c = dir.engine(true);
    settings(&mut c, None, false, 20);
    let incoming = create(&mut c);
    edit(
        &mut c,
        json!({"op":"profile.rename","id":1,"name":"Keep me running"}),
    )
    .unwrap();
    let preview = inspect(&mut c, &incoming);
    wait(|| frames(&mut c) > 256);
    let initial = c.status();
    let saved = c.saved.clone();
    let persisted = fs::read(dir.file()).unwrap();
    let count = listing(&mut c)["items"].as_array().unwrap().len();
    assert!(c.request(json!({"op":"backup.restore","token":preview["token"],"expected_revision":saved.revision()+1})).unwrap_err().contains("修订号"));
    assert_eq!(listing(&mut c)["items"].as_array().unwrap().len(), count);
    let external = Boards::parse(
        &saved
            .to_ron()
            .unwrap()
            .replace("Keep me running", "External rewrite with the same revision"),
    )
    .unwrap();
    assert_eq!(external.revision(), saved.revision());
    external.save(&dir.file()).unwrap();
    assert!(restore(&mut c, &preview["token"])
        .unwrap_err()
        .contains("其他写入者"));
    assert_eq!(Boards::load(&dir.file()).unwrap().unwrap(), external);
    assert_eq!(c.status(), initial);
    assert_eq!(listing(&mut c)["items"].as_array().unwrap().len(), count);
    fs::write(dir.file(), &persisted).unwrap();
    let temporary = dir
        .file()
        .with_extension(format!("{}.tmp", std::process::id()));
    fs::create_dir(&temporary).unwrap();
    let start = frames(&mut c);
    assert!(restore(&mut c, &preview["token"])
        .unwrap_err()
        .contains("无法保存存档"));
    assert_eq!(c.status(), initial);
    assert_eq!(c.saved, saved);
    assert_eq!(fs::read(dir.file()).unwrap(), persisted);
    assert_eq!(
        listing(&mut c)["items"].as_array().unwrap().len(),
        count + 1
    );
    wait(|| frames(&mut c) > start + 256);
    fs::remove_dir(temporary).unwrap();
    assert!(restore(&mut c, &preview["token"]).is_ok());
}

#[test]
fn backup_safety_failure_blocks_restore_even_when_automatic_backups_are_disabled() {
    let dir = Sandbox::new();
    let mut c = dir.engine(true);
    let incoming = create(&mut c);
    let shared = dir.0.join("shared-folder");
    settings(&mut c, Some(&shared), false, 20);
    let preview = inspect(&mut c, &incoming);
    let initial = c.status();
    let persisted = fs::read(dir.file()).unwrap();
    fs::remove_dir(&shared).unwrap();
    fs::write(&shared, "folder became a file").unwrap();
    wait(|| frames(&mut c) > 256);
    let start = frames(&mut c);
    assert!(restore(&mut c, &preview["token"])
        .unwrap_err()
        .contains("备份目录"));
    assert_eq!(c.status(), initial);
    assert_eq!(fs::read(dir.file()).unwrap(), persisted);
    wait(|| frames(&mut c) > start + 256);
    assert_eq!(fs::read_to_string(&shared).unwrap(), "folder became a file");
}

#[test]
fn backup_automatic_policy_snapshots_saved_once_per_day_and_never_backs_up_first_launch() {
    let empty = Sandbox::new();
    let mut first = Controller::open(&empty.file(), false).unwrap();
    assert_eq!(listing(&mut first)["items"], json!([]));
    assert!(!empty.0.join("Backups").exists());
    assert!(!empty.0.join("backup-settings.json").exists());
    edit(&mut first, json!({"op":"quit"})).unwrap();
    assert!(!empty.0.join("Backups").exists());
    drop(first);

    let dir = Sandbox::new();
    let mut c = dir.engine(false);
    let initial = c.saved.clone();
    let name = c.model.name.clone();
    edit(&mut c, json!({"op":"profile.rename","id":1,"name":name})).unwrap();
    assert!(edit(&mut c, json!({"op":"profile.rename","id":1,"name":""})).is_err());
    assert!(!dir.0.join("Backups").exists());
    edit(
        &mut c,
        json!({"op":"profile.rename","id":1,"name":"First edit"}),
    )
    .unwrap();
    let status = listing(&mut c);
    assert_eq!(status["items"].as_array().unwrap().len(), 1);
    let path = PathBuf::from(status["items"][0]["path"].as_str().unwrap());
    assert_eq!(backed_up(&path), initial);
    let envelope: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(envelope["kind"], "automatic");
    edit(
        &mut c,
        json!({"op":"profile.rename","id":1,"name":"Second edit"}),
    )
    .unwrap();
    assert_eq!(listing(&mut c)["items"].as_array().unwrap().len(), 1);
    drop(c);
    let mut reopened = Controller::open(&dir.file(), false).unwrap();
    edit(
        &mut reopened,
        json!({"op":"profile.rename","id":1,"name":"After restart"}),
    )
    .unwrap();
    assert_eq!(listing(&mut reopened)["items"].as_array().unwrap().len(), 1);
    let shared = dir.0.join("exchange");
    settings(&mut reopened, Some(&shared), true, 20);
    edit(
        &mut reopened,
        json!({"op":"profile.rename","id":1,"name":"Different folder same day"}),
    )
    .unwrap();
    assert_eq!(listing(&mut reopened)["items"], json!([]));
}

#[test]
fn backup_automatic_uses_local_calendar_days_and_keeps_utc_metadata() {
    let dir = Sandbox::new();
    let boards = Boards::from_model(&Model::new());
    let mut backups = Backups::open(&dir.file()).unwrap();
    let before_midnight = Local
        .with_ymd_and_hms(2026, 10, 4, 23, 59, 0)
        .unwrap()
        .with_timezone(&Utc);
    let after_midnight = Local
        .with_ymd_and_hms(2026, 10, 5, 0, 1, 0)
        .unwrap()
        .with_timezone(&Utc);
    let later_same_day = Local
        .with_ymd_and_hms(2026, 10, 5, 12, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    backups.automatic_at(&boards, before_midnight);
    assert_eq!(backups.status()["items"].as_array().unwrap().len(), 1);
    backups.automatic_at(&boards, after_midnight);
    let status = backups.status();
    assert_eq!(status["items"].as_array().unwrap().len(), 2);
    let newest = &status["items"][0];
    assert_eq!(
        newest["created_at"],
        after_midnight.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
    );
    assert!(newest["name"].as_str().unwrap().starts_with(&format!(
        "cuttlefish-backup-automatic-{}-",
        after_midnight.format("%Y%m%dT%H%M%S%fZ")
    )));
    backups.automatic_at(&boards, later_same_day);
    assert_eq!(backups.status()["items"], status["items"]);
    let saved_settings: Value =
        serde_json::from_slice(&fs::read(dir.0.join("backup-settings.json")).unwrap()).unwrap();
    assert_eq!(saved_settings["last_automatic_day"], "2026-10-05");

    // Rebuild the local daily marker from UTC backup timestamps after losing the settings.
    fs::remove_file(dir.0.join("backup-settings.json")).unwrap();
    let mut recovered = Backups::open(&dir.file()).unwrap();
    recovered.automatic_at(&boards, later_same_day);
    assert_eq!(recovered.status()["items"], status["items"]);
}

#[test]
fn backup_retention_removes_only_valid_generated_automatic_files() {
    let dir = Sandbox::new();
    let boards = Boards::from_model(&Model::new());
    let mut backups = Backups::open(&dir.file()).unwrap();
    backups.configure(None, true, 5).unwrap();
    let manual = backups.create(&boards, Kind::Manual).unwrap();
    let safety = backups.create(&boards, Kind::Safety).unwrap();
    let directory = dir.0.join("Backups");
    let external = directory.join("external.json");
    let pretender =
        directory.join("cuttlefish-backup-automatic-20000101T000000000000000Z-1-1.json");
    fs::write(&external, "external content").unwrap();
    fs::write(&pretender, "external content with a generated-looking name").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&manual, directory.join("cuttlefish-backup-symlink.json")).unwrap();
    for day in 1..=9 {
        let now = Local
            .with_ymd_and_hms(2026, 10, day, 12, 0, 0)
            .unwrap()
            .with_timezone(&Utc);
        backups.automatic_at(&boards, now);
        backups.automatic_at(&boards, now);
        assert!(backups.status()["error"].is_null());
    }
    let status = backups.status();
    assert_eq!(status["items"].as_array().unwrap().len(), 7);
    assert!(manual.exists() && safety.exists() && external.exists() && pretender.exists());
    let mut times = vec![];
    for entry in status["items"].as_array().unwrap() {
        let envelope: Value =
            serde_json::from_slice(&fs::read(entry["path"].as_str().unwrap()).unwrap()).unwrap();
        if envelope["kind"] == "automatic" {
            times.push(envelope["created_at"].as_str().unwrap().to_owned());
        }
    }
    assert_eq!(times.len(), 5);
    assert!(times.iter().all(|time| {
        chrono::DateTime::parse_from_rfc3339(time)
            .unwrap()
            .with_timezone(&Local)
            .date_naive()
            >= chrono::NaiveDate::from_ymd_opt(2026, 10, 5).unwrap()
    }));
    assert!(times.windows(2).all(|pair| pair[0] > pair[1]));
    let mut reopened = Backups::open(&dir.file()).unwrap();
    reopened.automatic_at(
        &boards,
        Local
            .with_ymd_and_hms(2026, 10, 9, 18, 0, 0)
            .unwrap()
            .with_timezone(&Utc),
    );
    assert_eq!(reopened.status()["items"], status["items"]);
    fs::remove_file(dir.0.join("backup-settings.json")).unwrap();
    let mut recovered = Backups::open(&dir.file()).unwrap();
    recovered.automatic_at(
        &boards,
        Local
            .with_ymd_and_hms(2026, 10, 9, 18, 0, 0)
            .unwrap()
            .with_timezone(&Utc),
    );
    assert_eq!(recovered.status()["items"], status["items"]);
}

#[test]
fn backup_automatic_failure_is_reported_and_does_not_hide_edit_errors() {
    let dir = Sandbox::new();
    let mut c = dir.engine(false);
    let shared = dir.0.join("exchange");
    settings(&mut c, Some(&shared), true, 20);
    fs::remove_dir(&shared).unwrap();
    fs::write(&shared, "not a folder").unwrap();
    let revision = c.saved.revision();
    let response = edit(
        &mut c,
        json!({"op":"profile.rename","id":1,"name":"Saved despite backup failure"}),
    )
    .unwrap();
    assert_eq!(response["revision"], revision + 1);
    assert_eq!(Boards::load(&dir.file()).unwrap().unwrap(), c.saved);
    assert!(listing(&mut c)["error"].as_str().unwrap().contains("备份"));
    fs::remove_file(&shared).unwrap();
    fs::create_dir(&shared).unwrap();
    edit(
        &mut c,
        json!({"op":"profile.rename","id":1,"name":"No repeated attempt today"}),
    )
    .unwrap();
    assert_eq!(listing(&mut c)["items"], json!([]));
    assert!(listing(&mut c)["error"].is_string());

    let other = Sandbox::new();
    let mut c = other.engine(true);
    let shared = other.0.join("exchange");
    settings(&mut c, Some(&shared), true, 20);
    fs::remove_dir(&shared).unwrap();
    fs::write(&shared, "not a folder").unwrap();
    let initial = c.status();
    let persisted = fs::read(other.file()).unwrap();
    let temporary = other
        .file()
        .with_extension(format!("{}.tmp", std::process::id()));
    fs::create_dir(&temporary).unwrap();
    assert!(edit(
        &mut c,
        json!({"op":"profile.rename","id":1,"name":"Cannot save"})
    )
    .unwrap_err()
    .contains("无法保存存档"));
    assert_eq!(c.status(), initial);
    assert_eq!(fs::read(other.file()).unwrap(), persisted);
    assert!(listing(&mut c)["error"].is_string());
    fs::remove_dir(&temporary).unwrap();
}

#[test]
fn backup_directory_settings_persist_and_failed_configuration_rolls_back() {
    let dir = Sandbox::new();
    let mut c = dir.engine(false);
    let shared = dir.0.join("folder managed by sync");
    let initial = c.status();
    settings(&mut c, Some(&shared), false, 5);
    let path = create(&mut c);
    assert_eq!(path.parent(), Some(shared.as_path()));
    assert_eq!(c.status(), initial);
    drop(c);
    let mut c = Controller::open(&dir.file(), false).unwrap();
    let status = listing(&mut c);
    assert_eq!(status["directory"], json!(settings::display_path(&shared)));
    assert_eq!(status["automatic"], false);
    assert_eq!(status["keep"], 5);
    let persisted = fs::read(dir.0.join("backup-settings.json")).unwrap();
    let bad = dir.0.join("not-a-directory");
    fs::write(&bad, "keep").unwrap();
    for request in [
        json!({"op":"backup.configure","directory":"relative","automatic":true,"keep":20}),
        json!({"op":"backup.configure","directory":null,"automatic":true,"keep":4}),
        json!({"op":"backup.configure","directory":null,"automatic":true,"keep":101}),
        json!({"op":"backup.configure","directory":bad,"automatic":true,"keep":20}),
    ] {
        assert!(c.request(request).is_err());
        assert_eq!(listing(&mut c), status);
        assert_eq!(
            fs::read(dir.0.join("backup-settings.json")).unwrap(),
            persisted
        );
    }
    let temporary = dir
        .0
        .join(format!("backup-settings.{}.tmp", std::process::id()));
    fs::create_dir(&temporary).unwrap();
    assert!(c
        .request(json!({"op":"backup.configure","directory":null,"automatic":true,"keep":100}))
        .is_err());
    assert_eq!(listing(&mut c), status);
    assert_eq!(
        fs::read(dir.0.join("backup-settings.json")).unwrap(),
        persisted
    );
    fs::remove_dir(&temporary).unwrap();
    let reset = settings(&mut c, None, true, 100);
    assert_eq!(reset["directory"], reset["default_directory"]);
    assert_eq!(reset["automatic"], true);
    assert_eq!(reset["keep"], 100);
    assert_eq!(c.status(), initial);
}

#[test]
fn backup_preview_instances_only_read_status_and_inspection() {
    let source = Sandbox::new();
    let incoming = source.0.join("Boards.ron");
    Boards::from_model(&Model::new()).save(&incoming).unwrap();
    let dir = Sandbox::new();
    let mut c = Controller::preview(&dir.file()).unwrap();
    assert_eq!(listing(&mut c)["items"], json!([]));
    let token = inspect(&mut c, &incoming)["token"].clone();
    for request in [
        json!({"op":"backup.create"}),
        json!({"op":"backup.configure","directory":null,"automatic":true,"keep":20}),
        json!({"op":"backup.restore","token":token,"expected_revision":0}),
    ] {
        assert!(c.request(request).unwrap_err().contains("只读"));
    }
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
}
