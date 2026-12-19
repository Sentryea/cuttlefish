use super::*;
use crate::profile::{Endpoint, Node, PluginRuntime, PluginTarget};

fn extensions(dir: &Sandbox) {
    fs::create_dir(dir.0.join("Extensions")).unwrap();
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins/examples");
    for entry in fs::read_dir(examples).unwrap().flatten() {
        fs::copy(
            entry.path(),
            dir.0.join("Extensions").join(entry.file_name()),
        )
        .unwrap();
    }
}

fn add(c: &mut Controller, slug: &str, placed: bool) -> String {
    let previous = c.status();
    let mut req =
        json!({"op":"plugin.add","id":1,"plugin_id":format!("node:io.cuttlefish.example.{slug}")});
    if placed {
        req["position"] = json!({"x":-140.5,"y":270.25});
    }
    let state = edit(c, req).unwrap();
    state["profiles"][0]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| {
            !previous["profiles"][0]["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|old| old["id"] == node["id"])
        })
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn connect(
    c: &mut Controller,
    from: &str,
    out: usize,
    to: &str,
    input: usize,
) -> Result<Value, String> {
    edit(
        c,
        json!({"op":"wire.connect","id":1,"from":{"node":from,"channel":out},"to":{"node":to,"channel":input}}),
    )
}

#[test]
fn five_categories_edit_connect_and_restore_their_own_nodes_and_parameters() {
    let dir = Sandbox::new();
    extensions(&dir);
    let mut c = Controller::open(&dir.file(), false).unwrap();
    let library = catalog(&mut c);
    let entries: Vec<_> = library["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["kind"] == "node")
        .collect();
    assert_eq!(entries.len(), 5);
    for category in ["inputs", "outputs", "monitors", "network", "effects"] {
        assert_eq!(
            entries.iter().filter(|e| e["category"] == category).count(),
            1
        );
    }
    let input = add(&mut c, "microphone", true);
    let output = add(&mut c, "listening-output", false);
    let effect = add(&mut c, "voice-filter", true);
    let analyzer = add(&mut c, "loudness", false);
    let network = add(&mut c, "network-receive", false);
    assert!(!c.model.bus_present && c.model.device_id.is_none() && c.model.wires.is_empty());
    connect(&mut c, &input, 0, &effect, 0).unwrap();
    connect(&mut c, &network, 1, &effect, 1).unwrap();
    connect(&mut c, &effect, 0, &output, 1).unwrap();
    connect(&mut c, &effect, 1, &analyzer, 1).unwrap();
    let device = |id: &str, channels| audio::DeviceInfo {
        id: id.into(),
        name: id.into(),
        channels,
        sample_rate: 48000,
        is_default: false,
    };
    c.model.available_sources = vec![device("node-input", 2)];
    c.model.available_monitors = vec![device("node-output", 2)];
    edit(
        &mut c,
        json!({"op":"device.select","id":1,"node":input,"uid":"node-input"}),
    )
    .unwrap();
    edit(
        &mut c,
        json!({"op":"device.select","id":1,"node":output,"uid":"node-output"}),
    )
    .unwrap();
    edit(
        &mut c,
        json!({"op":"plugin.parameter","id":1,"node":input,"parameter":"gain","value":-6.0}),
    )
    .unwrap();
    edit(
        &mut c,
        json!({"op":"plugin.parameter","id":1,"node":effect,"parameter":"cutoff","value":120.0}),
    )
    .unwrap();
    assert_eq!(
        c.model.plugins[2].stages[0],
        crate::profile::Stage::HighPass { hz: 120.0 }
    );
    assert!((c.model.plugins[0].volume - 10.0_f32.powf(-6.0 / 20.0)).abs() < 1e-6);
    edit(&mut c, json!({"op":"network.update","id":1,"node":network,"settings":audio::network::Settings::default()})).unwrap();
    edit(
        &mut c,
        json!({"op":"node.update","id":1,"node":effect,"patch":{"bypass":true}}),
    )
    .unwrap();
    let state = c.status();
    let nodes = state["profiles"][0]["nodes"].as_array().unwrap();
    assert_eq!(
        nodes.iter().find(|n| n["id"] == input).unwrap()["position"],
        json!({"x":-140.5,"y":270.25})
    );
    assert!(nodes.iter().all(|n| n["kind"] == "plugin"));
    assert_eq!(
        nodes.iter().find(|n| n["id"] == input).unwrap()["pending"],
        false
    );
    let reloaded = Controller::preview(&dir.file()).unwrap();
    assert_eq!(reloaded.status()["profiles"], state["profiles"]);
    assert_eq!(reloaded.model.plugins, c.model.plugins);
    let rev = c.saved.revision();
    let mut stale = json!({"op":"plugin.parameter","id":1,"node":effect,"parameter":"cutoff","value":140.0,"expected_revision":rev-1});
    assert!(c.request(stale.clone()).unwrap_err().contains("修订号"));
    stale["expected_revision"] = json!(rev);
    c.request(stale).unwrap();
    edit(&mut c, json!({"op":"history.undo","id":1})).unwrap();
    assert_eq!(c.status()["profiles"], state["profiles"]);
    edit(&mut c, json!({"op":"node.remove","id":1,"node":effect})).unwrap();
    assert!(c.model.wires.is_empty());
    edit(&mut c, json!({"op":"history.undo","id":1})).unwrap();
    assert_eq!(c.status()["profiles"], state["profiles"]);
    fs::remove_file(dir.0.join("Extensions/voice-filter.srnode.ron")).unwrap();
    c.request(json!({"op":"plugins.scan"})).unwrap();
    assert!(
        !catalog(&mut c)["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == "node:io.cuttlefish.example.voice-filter")
    );
    assert_eq!(
        Controller::preview(&dir.file()).unwrap().status()["profiles"],
        state["profiles"]
    );
}

#[test]
fn invalid_edits_ports_feedback_and_failed_saves_never_reach_the_model() {
    let dir = Sandbox::new();
    extensions(&dir);
    let mut c = Controller::open(&dir.file(), false).unwrap();
    catalog(&mut c);
    let input = add(&mut c, "microphone", false);
    let output = add(&mut c, "listening-output", false);
    let a = add(&mut c, "voice-filter", false);
    let b = add(&mut c, "voice-filter", false);
    connect(&mut c, &a, 0, &b, 0).unwrap();
    let before = c.status();
    let bytes = fs::read(dir.file()).unwrap();
    for req in [
        json!({"op":"plugin.add","id":1,"plugin_id":"node:missing"}),
        json!({"op":"plugin.add","id":1,"plugin_id":"node:io.cuttlefish.example.voice-filter","position":{"x":1e100,"y":0}}),
        json!({"op":"plugin.parameter","id":1,"node":a,"parameter":"cutoff","value":2001}),
        json!({"op":"plugin.parameter","id":1,"node":a,"parameter":"missing","value":100}),
        json!({"op":"node.update","id":1,"node":a,"patch":{"volume":0.5}}),
        json!({"op":"node.update","id":1,"node":input,"patch":{"bypass":true}}),
        json!({"op":"node.update","id":1,"node":input,"patch":{"volume":16}}),
        json!({"op":"node.update","id":1,"node":a,"patch":{"stages":[{"Gain":{"db":1.0}}]}}),
        json!({"op":"network.update","id":1,"node":input,"settings":audio::network::Settings::default()}),
        json!({"op":"wire.connect","id":1,"from":{"node":output,"channel":0},"to":{"node":input,"channel":0}}),
        json!({"op":"wire.connect","id":1,"from":{"node":input,"channel":2},"to":{"node":a,"channel":0}}),
    ] {
        assert!(edit(&mut c, req.clone()).is_err(), "{req}");
        assert_eq!(c.status(), before);
        assert_eq!(fs::read(dir.file()).unwrap(), bytes);
    }
    assert!(connect(&mut c, &b, 0, &a, 0).is_err());
    assert!(connect(&mut c, &a, 0, &b, 0).is_err());
    let temporary = dir
        .file()
        .with_extension(format!("{}.tmp", std::process::id()));
    fs::create_dir(&temporary).unwrap();
    assert!(
        edit(
            &mut c,
            json!({"op":"plugin.parameter","id":1,"node":a,"parameter":"cutoff","value":160})
        )
        .is_err()
    );
    fs::remove_dir(temporary).unwrap();
    assert_eq!(c.status(), before);
    assert_eq!(fs::read(dir.file()).unwrap(), bytes);
}

#[test]
fn saved_plugin_graph_validates_definitions_ids_parameters_and_ports() {
    let dir = Sandbox::new();
    extensions(&dir);
    let mut c = Controller::open(&dir.file(), false).unwrap();
    catalog(&mut c);
    add(&mut c, "voice-filter", false);
    let original = c.model.clone();
    let invalid =
        |m: &Model| assert!(Boards::parse(&Boards::from_model(m).to_ron().unwrap()).is_err());
    let mut m = original.clone();
    let duplicate = m.plugins[0].clone();
    m.plugins.push(duplicate);
    invalid(&m);
    let mut m = original.clone();
    m.plugins[0].id = m.next_id;
    invalid(&m);
    let mut m = original.clone();
    m.plugins[0].output_channels = 33;
    invalid(&m);
    let mut m = original.clone();
    m.plugins[0].parameters[0].value = 20_000.0;
    invalid(&m);
    let mut m = original.clone();
    let duplicate = m.plugins[0].parameters[0].clone();
    m.plugins[0].parameters.push(duplicate);
    invalid(&m);
    let mut m = original.clone();
    m.plugins[0].runtime = PluginRuntime::DeviceInput;
    invalid(&m);
    let mut m = original.clone();
    m.plugins[0].target = Some(PluginTarget::Device {
        uid: "wrong-adapter".into(),
    });
    invalid(&m);
    let mut m = original.clone();
    let id = m.plugins[0].id;
    m.wires.push(crate::profile::Wire {
        from: Endpoint::PluginOut { id, channel: 2 },
        to: Endpoint::PluginIn { id, channel: 0 },
    });
    invalid(&m);
    let mut m = original.clone();
    m.placements.push(crate::profile::Placement {
        node: Node::Plugin(999),
        x: 0.,
        y: 0.,
    });
    invalid(&m);
    let mut m = original.clone();
    while m.plugins.len() <= crate::profile::MAX_NODE_PLUGINS {
        let mut plugin = m.plugins[0].clone();
        plugin.id += m.plugins.len() as u64;
        m.plugins.push(plugin);
    }
    m.next_id = 1000;
    invalid(&m);
}

#[test]
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn virtual_plugin_endpoints_trim_ports_and_reject_duplicate_direction_owners() {
    let dir = Sandbox::new();
    extensions(&dir);
    let mut c = Controller::open(&dir.file(), false).unwrap();
    catalog(&mut c);
    let input = add(&mut c, "microphone", false);
    let output = add(&mut c, "listening-output", false);
    assert!(
        c.request(json!({"op":"device.volume","id":1,"node":input}))
            .is_err()
    );
    let state = edit(
        &mut c,
        json!({"op":"device.create","patch":{"name":"节点端点","channels":4}}),
    )
    .unwrap();
    let device = state["devices"].as_array().unwrap().last().unwrap();
    let uid = device["io_uid"].clone();
    let id = device["id"].clone();
    for node in [&input, &output] {
        edit(
            &mut c,
            json!({"op":"device.select","id":1,"node":node,"uid":uid}),
        )
        .unwrap();
        assert!(
            c.request(json!({"op":"device.volume","id":1,"node":node,"volume":0.5}))
                .unwrap_err()
                .contains("虚拟设备")
        );
    }
    connect(&mut c, &input, 0, &output, 0).unwrap();
    connect(&mut c, &input, 3, &output, 3).unwrap();
    let before = c.status();
    for request in [
        json!({"op":"source.add","id":1,"source_kind":"device","uid":uid}),
        json!({"op":"monitor.add","id":1,"uid":uid}),
        json!({"op":"profile.bind","id":1,"device_id":id}),
    ] {
        assert!(edit(&mut c, request).is_err());
        assert_eq!(c.status(), before);
    }
    edit(&mut c, json!({"op":"preset.save","id":1,"name":"扩展端点"})).unwrap();
    edit(
        &mut c,
        json!({"op":"device.update","id":id,"patch":{"channels":2}}),
    )
    .unwrap();
    assert!(c.model.plugins.iter().all(|plugin| plugin.channels() == 2));
    assert_eq!(c.model.wires.len(), 1);
    let restored = edit(&mut c, json!({"op":"preset.create","preset":"扩展端点"})).unwrap();
    assert_eq!(
        restored["profiles"][1]["wires"].as_array().unwrap().len(),
        1
    );
    assert!(c.model.plugins.iter().all(|plugin| plugin.channels() == 2));
    let offline = edit(&mut c, json!({"op":"device.delete","id":id})).unwrap();
    assert_eq!(offline["profiles"][0]["wires"].as_array().unwrap().len(), 1);
    let plan = c.model.plan(|_| None);
    assert_eq!((plan.sources, plan.outputs), (vec![None], vec![None]));
    assert_eq!(
        Controller::preview(&dir.file()).unwrap().status()["profiles"],
        offline["profiles"]
    );
}

#[test]
fn compiled_plugin_streams_effects_and_analyzers_keep_the_editor_meter_identity() {
    let dir = Sandbox::new();
    extensions(&dir);
    let mut c = Controller::open(&dir.file(), false).unwrap();
    catalog(&mut c);
    edit(
        &mut c,
        json!({"op":"source.add","id":1,"source_kind":"device"}),
    )
    .unwrap();
    edit(&mut c, json!({"op":"monitor.add","id":1})).unwrap();
    edit(
        &mut c,
        json!({"op":"effect.add","id":1,"plugin_id":"builtin:gain"}),
    )
    .unwrap();
    let input = add(&mut c, "microphone", false);
    let output = add(&mut c, "listening-output", false);
    let effect = add(&mut c, "voice-filter", false);
    let analyzer = add(&mut c, "loudness", false);
    c.model.plugins[0].target = Some(PluginTarget::Device {
        uid: "meter-input".into(),
    });
    c.model.plugins[1].target = Some(PluginTarget::Device {
        uid: "meter-output".into(),
    });
    let mut profile = (*c.model).clone();
    profile.enabled = true;
    profile.bus_present = true;
    profile.device_id = Some(1);
    profile.migrate_io(&c.model.devices);
    let bindings = crate::plugins::nodes::bindings(&profile);
    let effect_id = match bindings[2].1 {
        Node::Effect(id) => id,
        _ => unreachable!(),
    };
    let analyzer_id = match bindings[3].1 {
        Node::Effect(id) => id,
        _ => unreachable!(),
    };
    let level = |peak| {
        vec![
            audio::Level {
                peak,
                ..Default::default()
            };
            2
        ]
    };
    let mut capture = audio::StreamInfo::default();
    capture.target = Some(audio::Target::Device("meter-input".into()));
    capture.state = audio::StreamState::Running;
    capture.source_levels = level(0.25);
    let mut playback = audio::StreamInfo::default();
    playback.target = Some(audio::Target::Device("meter-output".into()));
    playback.state = audio::StreamState::Running;
    playback.levels = level(0.5);
    let mut bus = audio::StreamInfo::default();
    bus.target = Some(audio::Target::Virtual {
        id: 1,
        channels: c.model.devices[0].channels,
        format: c.model.devices[0].format,
    });
    bus.state = audio::StreamState::Running;
    let mut snapshot = runtime::Snapshot::default();
    snapshot.profiles.insert(
        1,
        audio::Shared {
            scope: 1,
            sources: vec![Default::default(), capture],
            monitors: vec![Default::default(), bus, playback],
            effect_levels: vec![
                (profile.effects[0].id, level(0.125)),
                (effect_id, level(0.75)),
                (analyzer_id, level(0.5)),
            ],
            analyzers: vec![(
                analyzer_id,
                crate::analysis::Reading::Lufs {
                    momentary: Some(-12.0),
                    short_term: None,
                    integrated: Some(-13.0),
                },
            )],
            ..Default::default()
        },
    );
    let reading = view::telemetry(&profile, &c.model.devices, &snapshot, true, c.settings.modules());
    for (node, peak) in [
        (&input, 0.25),
        (&output, 0.5),
        (&effect, 0.75),
        (&analyzer, 0.5),
    ] {
        let meter = reading["node_levels"]
            .as_array()
            .unwrap()
            .iter()
            .find(|meter| meter["node"] == *node)
            .unwrap();
        assert_eq!(meter["levels"][0]["peak"], peak);
    }
    assert_eq!(reading["streams"][2]["direction"], "monitor");
    assert_eq!(reading["streams"][2]["state"], "running");
    assert_eq!(reading["analyzers"][0]["node"], analyzer);
    assert_eq!(reading["analyzers"][0]["reading"]["momentary"], -12.0);
    profile.plugins.remove(2);
    assert_eq!(
        crate::plugins::nodes::bindings(&profile)[2].1,
        Node::Effect(analyzer_id)
    );
    let reading = view::telemetry(&profile, &c.model.devices, &snapshot, true, c.settings.modules());
    assert_eq!(reading["analyzers"][0]["node"], analyzer);
    assert_eq!(reading["effect_errors"], json!([]));
    profile.plugins[0].enabled = false;
    let reading = view::telemetry(&profile, &c.model.devices, &snapshot, true, c.settings.modules());
    assert_eq!(reading["streams"][3]["state"], "idle");
    assert!(
        reading["node_levels"]
            .as_array()
            .unwrap()
            .iter()
            .find(|meter| meter["node"] == input)
            .unwrap()["levels"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}
