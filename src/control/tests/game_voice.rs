use super::*;
use crate::profile::Endpoint::{Monitor, Source};

fn fixture(dir: &Sandbox) -> (Controller, Value) {
    let mut c = Controller::open(&dir.file(), false).unwrap();
    let devices = edit(
        &mut c,
        json!({"op":"device.create","patch":{"name":"游戏麦","enabled":true}}),
    )
    .unwrap();
    let device = |id: &str, channels| audio::DeviceInfo {
        id: id.into(),
        name: id.into(),
        channels,
        sample_rate: 48000,
        is_default: false,
    };
    c.model.available_sources = vec![device("camera", 1), device("cuttlefish:default-input", 2)];
    c.model.available_monitors = vec![
        device("speakers", 8),
        device("cuttlefish:default-output", 2),
    ];
    let req = json!({
        "op": "preset.create", "template": "game-voice-isolation",
        "playback": devices["devices"][0]["io_uid"], "gameMic": devices["devices"][1]["io_uid"],
        "input": "camera", "output": "speakers",
    });
    (c, req)
}

#[test]
fn game_voice_routes_only_two_pairs_and_persists_stopped() {
    let dir = Sandbox::new();
    let (mut c, req) = fixture(&dir);
    let before = c.status();
    let after = edit(&mut c, req.clone()).unwrap();
    assert_eq!(before["devices"], after["devices"]);
    assert_eq!(before["profiles"][0], after["profiles"][0]);
    let p = &*c.model;
    assert!(!p.enabled && !p.bus_present && p.effects.is_empty());
    assert_eq!(
        (p.sources.len(), p.monitors.len(), p.wires.len()),
        (2, 2, 4)
    );
    assert_eq!(p.sources[0].id, req["playback"]);
    assert_eq!(p.monitors[0].id, "speakers");
    assert_eq!(p.sources[1].id, "camera");
    assert_eq!(p.monitors[1].id, req["gameMic"]);
    for channel in 0..2 {
        assert!(p
            .wires
            .iter()
            .any(|w| w.from == Source { device: 0, channel }
                && w.to == Monitor { device: 0, channel }));
        assert!(p.wires.iter().any(|w| w.from
            == Source {
                device: 1,
                channel: 0
            }
            && w.to == Monitor { device: 1, channel }));
    }
    assert_eq!(
        Controller::preview(&dir.file()).unwrap().status()["profiles"],
        after["profiles"]
    );
}

#[test]
fn game_voice_rejects_crossed_missing_dynamic_or_disabled_endpoints_atomically() {
    let dir = Sandbox::new();
    let (mut c, req) = fixture(&dir);
    let before = c.status();
    for (field, invalid) in [
        ("gameMic", req["playback"].clone()),
        ("gameMic", json!("speakers")),
        ("input", req["playback"].clone()),
        ("output", req["gameMic"].clone()),
        ("input", json!("cuttlefish:default-input")),
        ("output", json!("cuttlefish:default-output")),
        ("input", json!("missing-camera")),
        ("output", Value::Null),
    ] {
        let mut bad = req.clone();
        bad[field] = invalid;
        assert!(edit(&mut c, bad).is_err(), "{field}");
        assert_eq!(c.status()["profiles"], before["profiles"]);
        assert_eq!(c.status()["revision"], before["revision"]);
    }
    edit(
        &mut c,
        json!({"op":"device.update","id":before["devices"][1]["id"],"patch":{"enabled":false}}),
    )
    .unwrap();
    assert!(edit(&mut c, req).is_err());
}
