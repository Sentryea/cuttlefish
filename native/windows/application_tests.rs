use super::*;
use crate::{config::Boards, control::Controller, model::Model};
use serde_json::json;
use std::{
    io::Read,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
};

#[test]
fn application_id_folds_case_and_distinguishes_executables_and_domains() {
    let digest = |domain: &[u8], text: &str| {
        stable_id(domain, &text.encode_utf16().collect::<Vec<_>>()).unwrap()
    };
    let original = digest(b"exe\0", r"C:\Apps\Äudio\player.exe");
    assert_eq!(original.len(), APP_PREFIX.len() + 64);
    assert_eq!(original, digest(b"exe\0", r"c:\apps\äUDIO\PLAYER.EXE"));
    assert_ne!(original, digest(b"exe\0", r"D:\Apps\Äudio\player.exe"));
    assert_ne!(original, digest(b"aumid\0", r"C:\Apps\Äudio\player.exe"));
    assert_eq!(application_resolve(&original).unwrap(), original);
}

#[test]
fn application_identity_rejects_unverified_pid_generations_and_resolves_restarts() {
    let first = IdentityFixture::start();
    let (legacy, stable) = test_identity(first.0.id());
    let (prefix, born) = legacy.rsplit_once(':').unwrap();
    let mismatched = format!("{prefix}:{}", born.parse::<u64>().unwrap() + 1);
    assert_eq!(application_resolve(&mismatched).unwrap_err(), EXPIRED);
    assert_eq!(application_resolve(&legacy).unwrap(), stable);
    drop(first);

    let unverified = IdentityFixture::start();
    let (expired, _) = test_identity(unverified.0.id());
    drop(unverified);
    let replacement = IdentityFixture::start();
    let (current, restarted) = test_identity(replacement.0.id());
    assert_ne!(current, legacy);
    assert_eq!(restarted, stable);
    assert_eq!(application_resolve(&legacy).unwrap(), stable);
    assert_eq!(application_resolve(&expired).unwrap_err(), EXPIRED);
    assert_eq!(application_resolve(&current).unwrap(), stable);
}

struct IdentityFixture(Child);

impl IdentityFixture {
    fn start() -> Self {
        Self(
            Command::new(std::env::current_exe().unwrap())
                .args(["application_identity_fixture", "--ignored"])
                .env("CUTTLEFISH_TEST_APP_ID_CHILD", "1")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        )
    }
}

impl Drop for IdentityFixture {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        assert!(self.0.wait().unwrap().success());
    }
}

#[test]
#[ignore = "subprocess fixture for application identity tests"]
fn application_identity_fixture() {
    if std::env::var_os("CUTTLEFISH_TEST_APP_ID_CHILD").is_some() {
        let _ = std::io::stdin().read(&mut [0u8]);
    }
}

struct TestConfig(PathBuf);

impl TestConfig {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let folder = std::env::temp_dir().join(format!(
            "cuttlefish-application-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        std::fs::create_dir(&folder).unwrap();
        Self(folder)
    }

    fn path(&self) -> PathBuf {
        self.0.join("Boards.ron")
    }
}

impl Drop for TestConfig {
    fn drop(&mut self) {
        for entry in std::fs::read_dir(&self.0).unwrap().flatten() {
            if entry.file_type().unwrap().is_file() {
                std::fs::remove_file(entry.path()).unwrap();
            }
        }
        let _ = std::fs::remove_dir(&self.0);
    }
}

fn stored_model(path: &std::path::Path) -> (u64, Model, Boards) {
    let boards = Boards::load(path).unwrap().unwrap();
    let mut model = Model::new();
    boards.clone().apply(&mut model);
    (boards.revision(), model, boards)
}

#[test]
fn controller_persists_verified_app_uid_and_preserves_wires() {
    let config = TestConfig::new();
    let path = config.path();
    let live = IdentityFixture::start();
    let (legacy, stable) = test_identity(live.0.id());
    let expired = {
        let fixture = IdentityFixture::start();
        test_identity(fixture.0.id()).0
    };
    let remembered = {
        let fixture = IdentityFixture::start();
        let (uid, _) = test_identity(fixture.0.id());
        assert_eq!(application_resolve(&uid).unwrap(), stable);
        uid
    };
    let mut model = Model::new();
    model.set_out_channels(2);
    assert!(model.add_application(&legacy, "Verified"));
    assert!(model.add_application(&expired, "Expired"));
    let wires = model.wires.clone();
    assert!(!wires.is_empty());
    let mut preset = model.profiles[0].clone();
    preset.sources[0].id = remembered;
    let mut boards = Boards::from_model_with_revision(&model, 10);
    boards.presets.push(preset);
    boards.save(&path).unwrap();

    let mut preview = Controller::preview(&path).unwrap();
    assert!(preview
        .request(json!({"op": "application.volume", "uid": stable, "muted": false}))
        .is_err());
    assert_eq!(Boards::load(&path).unwrap(), Some(boards));
    drop(preview);

    let mut engine = Controller::open(&path, false).unwrap();
    let status = engine.request(json!({"op": "status"})).unwrap();
    assert_eq!(status["revision"], 11);
    let (revision, saved, boards) = stored_model(&path);
    assert_eq!(revision, 11);
    assert_eq!(saved.sources[0].id, stable);
    assert_eq!(saved.sources[1].id, expired);
    assert_eq!(saved.wires, wires);
    assert_eq!(boards.presets[0].sources[0].id, stable);
    assert_eq!(boards.presets[0].wires, wires);
    drop(engine);
    drop(live);
    let mut reopened = Controller::open(&path, false).unwrap();
    let noop = reopened.request(json!({"op": "status"})).unwrap();
    assert_eq!(noop["revision"], revision);
    assert_eq!(Boards::load(&path).unwrap(), Some(boards));
}

#[test]
fn controller_preserves_conflicting_legacy_app_uids() {
    let config = TestConfig::new();
    let path = config.path();
    let first = IdentityFixture::start();
    let second = IdentityFixture::start();
    let (legacy, stable) = test_identity(first.0.id());
    let (duplicate, _) = test_identity(second.0.id());
    let mut model = Model::new();
    model.set_out_channels(2);
    assert!(model.add_application(&legacy, "First"));
    assert!(model.add_application(&duplicate, "Second"));

    for add_stable in [false, true] {
        if add_stable {
            assert!(model.add_application(&stable, "Stable"));
        }
        let boards = Boards::from_model_with_revision(&model, 12);
        boards.save(&path).unwrap();
        let engine = Controller::open(&path, false).unwrap();
        assert_eq!(Boards::load(&path).unwrap(), Some(boards));
        drop(engine);
    }
}

#[test]
fn application_trees_share_the_highest_matching_root() {
    let root = ProcessKey { pid: 1, born: 10 };
    let helper = ProcessKey { pid: 2, born: 20 };
    let child = ProcessKey { pid: 3, born: 30 };
    let reused = ProcessKey { pid: 4, born: 40 };
    let parents = |pid| match pid {
        1 => Some((reused, true)),
        2 => Some((root, true)),
        3 => Some((helper, false)),
        _ => None,
    };
    assert_eq!(highest_root(root, parents), root);
    assert_eq!(highest_root(child, parents), root);
    assert_eq!(highest_root(reused, parents), reused);
}

#[test]
fn application_mix_aligns_overlapping_packets_and_discards_consumed_frames() {
    let start = MIX_FRAMES as u64 - 1;
    let mut mix = Mix::new(start);
    mix.add(start, &[1., 0., 1., 0.]);
    mix.add(start + 1, &[0., 2., 0., 2.]);
    let output = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&output);
    let mut callback = move |data: Option<&[f32]>, _: Option<&mut [f32]>| {
        recorded.lock().unwrap().extend_from_slice(data.unwrap());
    };
    mix.emit(start + 2, &mut callback);
    mix.add(start, &[6., 6.]);
    mix.emit(start + 4, &mut callback);
    assert_eq!(*output.lock().unwrap(), [1., 0., 1., 2., 0., 2., 0., 0.]);
}

#[test]
fn application_volume_reports_each_mixed_field_independently() {
    assert_eq!(summarize([]), ApplicationVolume::default());
    assert_eq!(
        summarize([(0.5, false), (0.5, true)]),
        ApplicationVolume {
            volume: Some(0.5),
            muted: None,
            sessions: 2,
            writable: true,
        }
    );
    assert_eq!(
        summarize([(0.1, true), (0.5, true)]),
        ApplicationVolume {
            volume: None,
            muted: Some(true),
            sessions: 2,
            writable: true,
        }
    );
}

#[test]
fn application_volume_rejects_malformed_uid_and_values_before_accessing_audio() {
    let uid = format!("{APP_PREFIX}{}", "0".repeat(64));
    for volume in [-0.01, 1.01, f32::NAN, f32::INFINITY] {
        assert_eq!(
            application_volume(&uid, Some(volume), None).unwrap_err(),
            "系统应用音量必须在 0–1 之间。"
        );
    }
    for malformed in [
        "unrelated",
        "wasapi-app:v1:1234",
        "wasapi-process:0:1",
        "wasapi-process:1:0",
    ] {
        assert_eq!(
            application_volume(malformed, None, Some(false)).unwrap_err(),
            ID_ERROR
        );
    }
}
