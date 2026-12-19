use super::*;
use crate::profile::Node;

#[cfg(all(windows, target_arch = "x86_64"))]
#[path = "windows_virtual.rs"]
mod windows_virtual;

fn first_profile(state: &Value) -> &Value {
    &state["profiles"][0]
}

fn tile<'a>(profile: &'a Value, id: &str) -> &'a Value {
    profile["nodes"].as_array().unwrap().iter().find(|n| n["id"] == id).unwrap()
}

#[test]
fn positive_db_node_gains_persist_without_reinterpreting_legacy_amplitudes() {
    let dir = Sandbox::new();
    let mut c = Controller::open(&dir.file(), false).unwrap();
    let src = add(&mut c, json!({"op":"source.add","source_kind":"device"}));
    assert_eq!(tile(first_profile(&c.status()), &src)["volume"], 1.0);
    for gain in [0.0, 0.5, 2.0, 15.848_932_f32] {
        edit(&mut c, json!({"op":"node.update","id":1,"node":src,"patch":{"volume":gain}})).unwrap();
        let reopened = Controller::preview(&dir.file()).unwrap();
        assert_eq!(reopened.model.sources[0].volume, gain);
    }
    for invalid in [-0.1, 16.0] {
        assert!(edit(&mut c, json!({"op":"node.update","id":1,"node":src,"patch":{"volume":invalid}})).is_err());
    }
}

fn add(c: &mut Controller, mut req: Value) -> String {
    req["id"] = json!(1);
    let before = c.status();
    let previous = first_profile(&before)["nodes"].as_array().unwrap();
    let after = edit(c, req).unwrap();
    first_profile(&after)["nodes"].as_array().unwrap().iter()
        .find(|n| !previous.iter().any(|old| old["id"] == n["id"]))
        .unwrap()["id"].as_str().unwrap().to_owned()
}

fn wire(c: &mut Controller, from: &str, send: usize, to: &str, receive: usize) -> Value {
    let wire = json!({"from":{"node":from,"channel":send},"to":{"node":to,"channel":receive}});
    let mut cmd = wire.clone();
    cmd["op"] = "wire.connect".into();
    cmd["id"] = 1.into();
    edit(c, cmd).unwrap();
    wire
}

#[test]
fn blank_canvas_explicit_bus_and_legacy_operations_preserve_direct_routes() {
    let dir = Sandbox::new();
    let mut c = Controller::open(&dir.file(), false).unwrap();
    assert_eq!(first_profile(&c.status())["nodes"], json!([]));
    let devices = c.model.devices.clone();
    let src = add(&mut c, json!({"op":"source.add","source_kind":"device"}));
    let out = add(&mut c, json!({"op":"monitor.add"}));
    add(&mut c, json!({"op":"effect.add","plugin_id":"builtin:gain"}));
    assert!(!c.model.bus_present && c.model.wires.is_empty());
    let direct = wire(&mut c, &src, 0, &out, 1);
    let explicit = wire(&mut c, &src, 1, "bus", 0);
    assert_eq!(first_profile(&c.status())["wires"], json!([direct, explicit]));
    assert!(add(&mut c, json!({"op":"bus.add"})).starts_with("bus:"));

    let position = json!({"x":-70.5,"y":20.25});
    edit(&mut c, json!({"op":"node.move","id":1,"node":"bus","position":position})).unwrap();
    assert!(edit(&mut c, json!({"op":"profile.bind","id":1,"device_id":1,"position":{"x":1,"y":2}})).is_err());
    assert_eq!(node(first_profile(&c.status()), "bus")["position"], position);
    edit(&mut c, json!({"op":"node.update","id":1,"node":"bus","patch":{"volume":0.25}})).unwrap();
    wire(&mut c, "bus", 1, &out, 0);
    let removed = edit(&mut c, json!({"op":"node.remove","id":1,"node":"bus"})).unwrap();
    assert_eq!(first_profile(&removed)["wires"], json!([direct]));
    assert!(!c.model.bus_present && c.model.device_id.is_none());
    assert!(c.model.placements.iter().all(|p| p.node != Node::Bus));
    assert_eq!(c.model.devices, devices);
    edit(&mut c, json!({"op":"profile.start","id":1})).unwrap();
    let plan = c.model.plan(|_| None);
    assert_eq!((plan.graph.master, plan.graph.out_channels), (1.0, 0));
    // A saved bus-less graph may still carry the previous bus's fader values.
    let mut old_blank = (*c.model).clone();
    old_blank.volume = 0.25;
    old_blank.muted = true;
    assert_eq!(old_blank.plan(|_| None).graph.master, 1.0);
    assert!(plan.sources.iter().chain(&plan.outputs).all(Option::is_none));
    assert_eq!(first_profile(&c.request(json!({"op":"sync"})).unwrap()["state"])["wires"], json!([direct]));

    let id = edit(&mut c, json!({"op":"profile.create"})).unwrap()["active_id"].clone();
    assert!(!c.model.bus_present && c.model.sources.is_empty() && c.model.effects.is_empty() && c.model.monitors.is_empty());
    edit(&mut c, json!({"op":"bus.resize","id":id,"channels":4})).unwrap();
    assert!(c.model.bus_present && c.model.out_channels == 4);
    edit(&mut c, json!({"op":"node.remove","id":id,"node":"bus"})).unwrap();
    edit(&mut c, json!({"op":"source.add","id":id,"source_kind":"application"})).unwrap();
    edit(&mut c, json!({"op":"bus.add","id":id})).unwrap();
    assert!(c.model.bus_present && c.model.out_channels == 2 && c.model.wires.is_empty());
    assert_eq!(Controller::preview(&dir.file()).unwrap().model.profiles, c.model.profiles);
}

#[test]
fn dropping_each_kind_validates_and_saves_its_position_in_one_undo_step() {
    let dir = Sandbox::new();
    let mut c = Controller::open(&dir.file(), false).unwrap();
    let network = audio::network::Settings::default();
    let mut commands = vec![
        json!({"op":"source.add","source_kind":"device"}),
        json!({"op":"monitor.add"}), json!({"op":"bus.add"}),
        json!({"op":"effect.add","plugin_id":"builtin:gain"}),
        json!({"op":"network.add","direction":"send","settings":network}),
        json!({"op":"network.add","direction":"receive","settings":network}),
    ];
    if audio::media::capabilities().ffmpeg {
        commands.push(json!({"op":"recorder.add","path":dir.0.join("drop.wav")}));
    }
    let pos = json!({"x":-123.25,"y":40.5});
    for mut cmd in commands {
        let rev = c.saved.revision();
        cmd["id"] = 1.into();
        cmd["position"] = json!({"x":1e100,"y":0});
        assert!(edit(&mut c, cmd.clone()).is_err());
        assert_eq!(c.saved.revision(), rev);
        cmd["position"] = pos.clone();
        let state = edit(&mut c, cmd).unwrap();
        assert_eq!(state["revision"], rev + 1);
        let nodes = first_profile(&state)["nodes"].as_array().unwrap();
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0]["position"], pos);
        assert_eq!(first_profile(&state)["wires"], json!([]));
        assert_eq!(Controller::preview(&dir.file()).unwrap().model.placements, c.model.placements);
        let undo = edit(&mut c, json!({"op":"history.undo","id":1})).unwrap();
        assert_eq!(first_profile(&undo)["nodes"], json!([]));
        assert_eq!(undo["history"]["can_undo"], false);
        let redo = edit(&mut c, json!({"op":"history.redo","id":1})).unwrap();
        assert_eq!(first_profile(&state), first_profile(&redo));
        edit(&mut c, json!({"op":"history.undo","id":1})).unwrap();
    }
}

fn inventory(c: &mut Controller) {
    let device = |id: &str, channels| audio::DeviceInfo {
        id: id.into(), name: id.into(), channels, is_default: false, sample_rate: 48000,
    };
    c.model.available_sources = vec![device("four-in", 4), device("one-in", 1)];
    c.model.available_monitors = vec![device("two-out", 2), device("one-out", 1)];
    c.apps = vec![virtual_audio::Application { id: "app-uid".into(), name: "Player".into(), icon: None }];
}

#[test]
fn application_quick_route_preserves_other_tracks_and_is_idempotent() {
    let dir = Sandbox::new();
    let mut c = Controller::open(&dir.file(), false).unwrap();
    inventory(&mut c);
    c.apps.push(virtual_audio::Application { id: "other-player".into(), name: "Other player".into(), icon: None });
    let left = add(&mut c, json!({"op":"source.add","source_kind":"application","uid":"app-uid"}));
    let right = add(&mut c, json!({"op":"source.add","source_kind":"application","uid":"other-player"}));
    let output = add(&mut c, json!({"op":"monitor.add","uid":"two-out"}));
    let route = |node: &str, output: &str| json!({"op":"application.route","id":1,"node":node,"output":output});
    let before = c.saved.revision();
    assert!(edit(&mut c, route(&left, &right)).is_err());
    assert_eq!(c.saved.revision(), before);
    let first = edit(&mut c, route(&left, &output)).unwrap();
    assert_eq!(first["revision"], before + 1);
    assert_eq!(first_profile(&first)["wires"], json!([
        {"from":{"node":left,"channel":0},"to":{"node":output,"channel":0}},
        {"from":{"node":left,"channel":1},"to":{"node":output,"channel":1}}
    ]));
    let second = edit(&mut c, route(&right, &output)).unwrap();
    assert_eq!(first_profile(&second)["wires"].as_array().unwrap().len(), 4);
    let repeated = edit(&mut c, route(&right, &output)).unwrap();
    assert_eq!(repeated["revision"], second["revision"]);
    let undone = edit(&mut c, json!({"op":"history.undo","id":1})).unwrap();
    assert_eq!(first_profile(&undone)["wires"], first_profile(&first)["wires"]);
}

#[cfg(windows)]
#[test]
fn io_list_reports_windows_application_capture_requirement() {
    let dir = Sandbox::new();
    let mut c = Controller::preview(&dir.file()).unwrap();
    let io = c.request(json!({"op":"io.list"})).unwrap();
    assert_eq!(io["system_capture"], virtual_audio::system_capture_available());
    if windows_version::OsVersion::current().build < 19041 {
        assert_eq!(io["applications"], json!([]));
        let error = virtual_audio::Stream::application("wasapi-process:1:1", |_, _| {})
            .err()
            .expect("this Windows build must reject process loopback");
        assert_eq!(error, "进程音频采集需要 Windows build 19041 或更新版本。");
        assert_eq!(io["application_capture_error"], error);
    } else {
        assert!(io["application_capture_error"].is_null());
    }
}

#[test]
fn selecting_io_reuses_the_tile_and_only_trims_out_of_range_ports() {
    let dir = Sandbox::new();
    let mut c = Controller::open(&dir.file(), false).unwrap();
    let mic = json!({"op":"source.add","source_kind":"device"});
    let output = json!({"op":"monitor.add"});
    let previous = add(&mut c, mic.clone());
    let src = add(&mut c, mic.clone());
    let app = add(&mut c, json!({"op":"source.add","source_kind":"application"}));
    let out = add(&mut c, output.clone());
    assert_ne!(previous, src);
    edit(&mut c, json!({"op":"node.remove","id":1,"node":previous})).unwrap();
    let state = c.status();
    for (id, name) in [(&src, "音频输入"), (&app, "应用音频"), (&out, "音频输出")] {
        let node = tile(first_profile(&state), id);
        assert_eq!(node["channels"], 2);
        assert_eq!(node["name"], name);
        assert_eq!(node["pending"], true);
        assert_eq!(node["uid"], "");
        assert!(c.request(json!({"op":"device.volume","id":1,"node":id})).is_err());
    }
    let position = json!({"x":4.25,"y":-19.75});
    for id in [&src, &out] {
        edit(&mut c, json!({"op":"node.move","id":1,"node":id,"position":position})).unwrap();
        edit(&mut c, json!({"op":"node.update","id":1,"node":id,"patch":{"volume":0.5,"muted":true,"enabled":false}})).unwrap();
    }
    wire(&mut c, &src, 0, &out, 0);
    wire(&mut c, &src, 1, &out, 0);
    wire(&mut c, &app, 0, &out, 1);
    let before = c.status();
    drop(c);
    let mut c = Controller::open(&dir.file(), false).unwrap();
    assert_eq!(c.status()["profiles"], before["profiles"]);
    let plan = c.model.plan(|_| None);
    assert!(plan.sources.iter().chain(&plan.outputs).all(Option::is_none));
    inventory(&mut c);
    let select = |id: &str, uid| json!({"op":"device.select","id":1,"node":id,"uid":uid});
    let mut stale = select(&src, "one-in");
    stale["expected_revision"] = json!(c.saved.revision() - 1);
    assert!(c.request(stale).unwrap_err().contains("修订号"));
    for (id, wrong) in [(&src, "two-out"), (&out, "four-in"), (&app, "one-in")] {
        assert!(edit(&mut c, select(id, wrong)).is_err());
    }
    assert_eq!(c.status()["revision"], before["revision"]);
    edit(&mut c, select(&src, "four-in")).unwrap();
    edit(&mut c, select(&out, "two-out")).unwrap();
    let selected = edit(&mut c, select(&app, "app-uid")).unwrap();
    for (id, width) in [("source:device:four-in", 4), ("monitor:two-out", 2)] {
        let tile = tile(first_profile(&selected), id);
        assert_eq!(tile["channels"], width);
        assert_eq!(tile["position"], position);
        assert_eq!(tile["volume"], 0.5);
        assert_eq!(tile["enabled"], false);
        assert_eq!(tile["muted"], true);
        assert!(tile.get("pending").is_none());
    }
    assert_eq!(first_profile(&selected)["wires"].as_array().unwrap().len(), 3);
    assert_eq!(c.model.plan(|_| None).sources[1], Some(audio::Target::Application("app-uid".into())));
    for (cmd, uid) in [(mic, "four-in"), (output, "two-out"), (json!({"op":"source.add","source_kind":"application"}), "app-uid")] {
        let other = add(&mut c, cmd);
        assert!(edit(&mut c, select(&other, uid)).unwrap_err().contains("已在方案"));
    }
    edit(&mut c, select("source:device:four-in", "one-in")).unwrap();
    let state = edit(&mut c, select("monitor:two-out", "one-out")).unwrap();
    assert_eq!(first_profile(&state)["wires"], json!([{
        "from":{"node":"source:device:one-in","channel":0},"to":{"node":"monitor:one-out","channel":0}
    }]));
    let undo = edit(&mut c, json!({"op":"history.undo"})).unwrap();
    assert_eq!(first_profile(&undo)["wires"].as_array().unwrap().len(), 2);
    edit(&mut c, json!({"op":"history.redo"})).unwrap();
    assert_eq!(Controller::preview(&dir.file()).unwrap().status()["profiles"], state["profiles"]);
}

#[test]
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn virtual_devices_are_independent_io_nodes_and_keep_direction_and_meter_identity() {
    let dir = Sandbox::new();
    let mut c = Controller::open(&dir.file(), false).unwrap();
    let devices = edit(&mut c, json!({"op":"device.create","patch":{"name":"会议麦克风","channels":4}})).unwrap()["devices"].clone();
    let (a, b) = (&devices[0], &devices[1]);
    let input = add(&mut c, json!({"op":"source.add","source_kind":"device","uid":a["io_uid"]}));
    let output = add(&mut c, json!({"op":"monitor.add","uid":b["io_uid"],"position":{"x":40,"y":50}}));
    let direct = wire(&mut c, &input, 0, &output, 3);
    let first = c.status();
    assert_eq!(first_profile(&first)["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(first_profile(&first)["device_id"], Value::Null);
    assert_eq!(first_profile(&first)["wires"], json!([direct]));
    assert_eq!(tile(first_profile(&first), &input)["virtual_device_id"], a["id"]);
    assert_eq!(tile(first_profile(&first), &output)["virtual_device_id"], b["id"]);
    assert!(c.request(json!({"op":"device.volume","id":1,"node":output,"volume":0.5})).is_err());
    assert_eq!(c.request(json!({"op":"io.list"})).unwrap()["virtual_devices"], devices);

    let renamed = edit(&mut c, json!({"op":"device.update","id":b["id"],"patch":{"name":"录音端点"}})).unwrap();
    assert_eq!(renamed["devices"][1]["io_uid"], b["io_uid"]);
    assert_eq!(tile(first_profile(&renamed), &output)["name"], "录音端点");
    assert_eq!(first_profile(&renamed)["wires"], first_profile(&first)["wires"]);
    assert_eq!(Controller::preview(&dir.file()).unwrap().status()["profiles"], renamed["profiles"]);

    edit(&mut c, json!({"op":"profile.start","id":1})).unwrap();
    let plan = c.model.plan(|id| c.model.devices.iter().find(|d| d.id == id));
    let target = |d: &Value| audio::Target::Virtual { id: d["id"].as_u64().unwrap(), channels: d["channels"].as_u64().unwrap() as usize, format: virtual_audio::Format::default() };
    assert_eq!(plan.sources, vec![Some(target(a))]);
    assert_eq!(plan.outputs, vec![Some(target(b))]);
    assert_eq!((plan.graph.master, plan.graph.out_channels, plan.graph.wires.len()), (1., 0, 1));
    let unpublished = c.model.plan(|_| None);
    assert_eq!((unpublished.sources, unpublished.outputs), (vec![None], vec![None]));

    let mut snapshot = runtime::Snapshot::default();
    let mut source = audio::StreamInfo::default();
    source.target = Some(target(a)); source.state = audio::StreamState::Running;
    source.source_levels = vec![audio::Level { peak: 0.25, ..Default::default() }; 2];
    let mut monitor = audio::StreamInfo::default();
    monitor.target = Some(target(b)); monitor.state = audio::StreamState::Running;
    monitor.levels = vec![audio::Level { peak: 0.5, ..Default::default() }; 4];
    snapshot.profiles.insert(1, audio::Shared { scope: 1, sources: vec![source], monitors: vec![monitor], ..Default::default() });
    let telemetry = view::telemetry(&c.model, &c.model.devices, &snapshot, true, c.settings.modules());
    assert_eq!(telemetry["streams"].as_array().unwrap().len(), 2);
    for (index, id, peak) in [(0, &input, 0.25), (1, &output, 0.5)] {
        assert_eq!(telemetry["streams"][index]["node"], id.as_str());
        assert_eq!(telemetry["node_levels"][index]["levels"][0]["peak"], peak);
    }
    assert!(edit(&mut c, json!({"op":"monitor.add","id":1,"uid":b["io_uid"]})).is_err());
    edit(&mut c, json!({"op":"preset.save","id":1,"name":"端点接线"})).unwrap();
    let smaller = edit(&mut c, json!({"op":"device.update","id":b["id"],"patch":{"channels":2,"name":"通话"}})).unwrap();
    assert_eq!(tile(first_profile(&smaller), &output)["name"], "通话");
    assert_eq!(first_profile(&smaller)["wires"], json!([]));
    let preset = edit(&mut c, json!({"op":"preset.create","preset":"端点接线"})).unwrap();
    assert_eq!(preset["profiles"][1]["wires"], json!([]));
    assert_eq!(tile(&preset["profiles"][1], &output)["channels"], 2);
    let rebound = edit(&mut c, json!({"op":"device.select","id":1,"node":output,"uid":a["io_uid"]})).unwrap();
    assert_eq!(node(first_profile(&rebound), "monitor")["virtual_device_id"], a["id"]);
    let plan = c.model.profiles[0].plan(|id| c.model.devices.iter().find(|d| d.id == id));
    assert_eq!(plan.sources, plan.outputs, "both directions of the same bridge can be selected");
    let rebound_output = node(first_profile(&rebound), "monitor")["id"].as_str().unwrap();
    wire(&mut c, &input, 0, rebound_output, 0);
    let offline = edit(&mut c, json!({"op":"device.delete","id":a["id"]})).unwrap();
    assert_eq!(first_profile(&offline)["enabled"], true);
    assert_eq!(first_profile(&offline)["wires"].as_array().unwrap().len(), 1);
    assert_eq!(Controller::preview(&dir.file()).unwrap().status()["profiles"], offline["profiles"]);
    inventory(&mut c);
    let recovered = edit(&mut c, json!({"op":"device.select","id":1,"node":rebound_output,"uid":"two-out"})).unwrap();
    assert_eq!(node(first_profile(&recovered), "monitor")["position"], json!({"x":40.0,"y":50.0}));
    assert_eq!(first_profile(&recovered)["wires"][0]["to"]["node"], "monitor:two-out");
}

#[test]
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn legacy_bus_and_pass_thru_migrate_once_to_visible_independent_io() {
    let dir = Sandbox::new();
    let mut model = Model::new();
    model.bus_present = true;
    model.device_id = Some(1);
    model.add_passthru();
    model.set_position(Node::Source(0), 8., 9.);
    model.volume = 0.5;
    let uid = model.devices[0].io_uid();
    Boards::from_model(&model).save(&dir.file()).unwrap();
    let original = fs::read(dir.file()).unwrap();
    let preview = Controller::preview(&dir.file()).unwrap();
    assert_eq!(preview.model.monitors.len(), 1);
    assert_eq!(fs::read(dir.file()).unwrap(), original);
    let mut c = Controller::open(&dir.file(), false).unwrap();
    assert_eq!(fs::read(dir.file()).unwrap(), original);
    assert!(!dir.file().with_extension("v2.ron").exists());
    let mut stale = Controller::open(&dir.file(), false).unwrap();
    assert_eq!(c.model.device_id, None);
    assert_eq!(c.model.volume, 0.5);
    assert_eq!(c.model.monitors[0].volume, 1.0);
    assert_eq!(c.model.sources[0].id, uid);
    assert_eq!(node(first_profile(&c.status()), "source")["position"], json!({"x":8.0,"y":9.0}));
    let plan = c.model.plan(|_| c.model.devices.first());
    assert_eq!(plan.sources, plan.outputs);
    assert_eq!(plan.graph.wires.len(), 4);
    assert_eq!(Controller::preview(&dir.file()).unwrap().model.profiles, c.model.profiles);
    assert!(edit(&mut c, json!({"op":"source.add","source_kind":"device","id":1,"uid":uid})).is_err());
    assert!(edit(&mut c, json!({"op":"monitor.add","id":1,"uid":uid})).is_err());
    edit(&mut c, json!({"op":"node.remove","id":1,"node":format!("monitor:{uid}")})).unwrap();
    assert_eq!(fs::read(dir.file().with_extension("v2.ron")).unwrap(), original);
    assert!(edit(&mut stale, json!({"op":"bus.add","id":1})).is_err());
    assert!(!dir.file().with_extension("v2.1.ron").exists());
    assert_eq!(Controller::preview(&dir.file()).unwrap().model.profiles, c.model.profiles);
    let independent = c.model.plan(|_| c.model.devices.first());
    assert_eq!(independent.sources, plan.sources);
    assert!(independent.outputs.is_empty());
}

#[test]
fn muted_legacy_direct_and_bound_outputs_stay_muted_after_migration() {
    let mut model = Model::new();
    let source = model.add_io(crate::model::DeviceSlot::Input, None, &[]).unwrap();
    let output = model.add_io(crate::model::DeviceSlot::Output, None, &[]).unwrap();
    assert_eq!((source, output), (Node::Source(0), Node::Monitor(0)));
    assert!(model.connect(crate::profile::Endpoint::Source { device: 0, channel: 0 },
        crate::profile::Endpoint::Monitor { device: 0, channel: 0 }));
    model.bus_present = true;
    model.device_id = Some(1);
    model.local_bus_gain = false;
    model.volume = 0.25;
    model.muted = true;
    model.enabled = true;
    let boards = Boards::from_model(&model);
    assert!(boards.apply(&mut model));
    assert!(model.enabled && !model.muted);
    assert_eq!(model.volume, 1.);
    assert_eq!(model.monitors.len(), 2);
    assert!(model.monitors.iter().all(|m| m.muted && m.volume == 0.25));
    assert_eq!(model.plan(|_| None).graph.monitor_gain, vec![0., 0.]);
    assert!(!Boards::from_model(&model).apply(&mut model));
}

#[test]
fn multiple_buses_can_be_chained_resized_and_removed_independently() {
    let dir = Sandbox::new();
    let mut c = Controller::open(&dir.file(), false).unwrap();
    let a = add(&mut c, json!({"op":"bus.add"}));
    let b = add(&mut c, json!({"op":"bus.add","position":{"x":4,"y":6}}));
    let out = add(&mut c, json!({"op":"monitor.add"}));
    edit(&mut c, json!({"op":"node.update","id":1,"node":a,"patch":{"name":"游戏","volume":0.25}})).unwrap();
    edit(&mut c, json!({"op":"node.update","id":1,"node":b,"patch":{"name":"耳机","muted":true}})).unwrap();
    edit(&mut c, json!({"op":"bus.resize","id":1,"node":b,"channels":4})).unwrap();
    edit(&mut c, json!({"op":"bus.channel.rename","id":1,"node":b,"channel":3,"name":"Mic"})).unwrap();
    wire(&mut c, &a, 1, &b, 3);
    wire(&mut c, &b, 3, &out, 1);
    assert!(edit(&mut c, json!({"op":"wire.connect","id":1,"from":{"node":b,"channel":0},"to":{"node":a,"channel":0}})).is_err());
    let state = edit(&mut c, json!({"op":"bus.channel.remove","id":1,"node":b,"channel":1})).unwrap();
    let p = first_profile(&state);
    assert_eq!(tile(p,&a)["name"], "游戏");
    assert_eq!(tile(p,&a)["channels"], 2);
    assert_eq!(tile(p,&a)["muted"], false);
    assert_eq!(tile(p,&b)["name"], "耳机");
    assert_eq!(tile(p,&b)["muted"], true);
    assert_eq!(tile(p,&b)["channel_names"][2], "Mic");
    assert_eq!(p["wires"][0]["to"]["channel"], 2);
    assert_eq!(p["wires"][1]["from"]["channel"], 2);
    assert_eq!(Controller::preview(&dir.file()).unwrap().model.profiles, c.model.profiles);
    let state = edit(&mut c, json!({"op":"node.remove","id":1,"node":a})).unwrap();
    assert_eq!(first_profile(&state)["wires"][0]["from"]["node"], b);
    assert_eq!(tile(first_profile(&state),&b)["channels"], 3);
}

#[test]
fn main_output_clock_is_saved_and_rejects_changes_while_running() {
    let dir = Sandbox::new();
    let mut c = Controller::open(&dir.file(), false).unwrap();
    inventory(&mut c);
    assert!(edit(&mut c, json!({"op":"profile.clock","id":1,"uid":"missing"})).is_err());
    edit(&mut c, json!({"op":"monitor.add","id":1,"uid":"two-out"})).unwrap();
    let state = edit(&mut c, json!({"op":"profile.clock","id":1,"uid":"two-out"})).unwrap();
    assert_eq!(first_profile(&state)["output_clock"], "two-out");
    assert_eq!(first_profile(&state)["clock_outputs"][0]["uid"], "two-out");
    assert_eq!(c.model.profiles[0].plan(|_| None).graph.output_clock, Some(0));
    let saved = Controller::preview(&dir.file()).unwrap().status();
    assert_eq!(first_profile(&saved)["output_clock"], "two-out");
    edit(&mut c, json!({"op":"profile.start","id":1})).unwrap();
    assert!(edit(&mut c, json!({"op":"history.undo","id":1})).is_err());
    assert!(edit(&mut c, json!({"op":"profile.clock","id":1,"uid":null})).is_err());
    edit(&mut c, json!({"op":"profile.stop","id":1})).unwrap();
    let reset = edit(&mut c, json!({"op":"profile.clock","id":1,"uid":null})).unwrap();
    assert!(first_profile(&reset)["output_clock"].is_null());
    assert!(c.model.profiles[0].plan(|_| None).graph.output_clock.is_none());
}

#[test]
fn batch_move_update_and_selection_remove_commit_and_undo_atomically() {
    let dir = Sandbox::new();
    let mut c = Controller::open(&dir.file(), false).unwrap();
    let src_a = add(&mut c, json!({"op":"source.add","source_kind":"device"}));
    let src_b = add(&mut c, json!({"op":"source.add","source_kind":"device"}));
    let fx = add(&mut c, json!({"op":"effect.add","plugin_id":"builtin:gain"}));
    let out = add(&mut c, json!({"op":"monitor.add"}));
    let w1 = wire(&mut c, &src_a, 0, &fx, 0);
    let w2 = wire(&mut c, &fx, 0, &out, 0);
    let w3 = wire(&mut c, &src_b, 0, &out, 1);
    let rev = c.saved.revision();

    let moved = edit(
        &mut c,
        json!({"op":"nodes.move","id":1,"moves":[
            {"node":src_a,"position":{"x":10,"y":20}},
            {"node":src_b,"position":{"x":10,"y":120}},
            {"node":fx,"position":{"x":300,"y":20}}
        ]}),
    )
    .unwrap();
    assert_eq!(moved["revision"], rev + 1);
    assert_eq!(tile(first_profile(&moved), &src_a)["position"], json!({"x":10.0,"y":20.0}));
    assert_eq!(tile(first_profile(&moved), &src_b)["position"], json!({"x":10.0,"y":120.0}));
    assert_eq!(tile(first_profile(&moved), &fx)["position"], json!({"x":300.0,"y":20.0}));

    let muted = edit(
        &mut c,
        json!({"op":"nodes.update","id":1,"nodes":[src_a,src_b,out],"patch":{"muted":true}}),
    )
    .unwrap();
    for id in [&src_a, &src_b, &out] {
        assert_eq!(tile(first_profile(&muted), id)["muted"], true);
    }

    let bypassed = edit(
        &mut c,
        json!({"op":"nodes.update","id":1,"nodes":[fx],"patch":{"bypass":true}}),
    )
    .unwrap();
    assert_eq!(tile(first_profile(&bypassed), &fx)["bypass"], true);

    let removed = edit(
        &mut c,
        json!({"op":"selection.remove","id":1,"nodes":[src_a,src_b],"wires":[w2,w1]}),
    )
    .unwrap();
    let remaining_nodes = first_profile(&removed)["nodes"].as_array().unwrap();
    assert_eq!(remaining_nodes.len(), 2);
    assert!(remaining_nodes.iter().any(|n| n["id"] == fx));
    assert!(remaining_nodes.iter().any(|n| n["id"] == out));
    assert_eq!(first_profile(&removed)["wires"], json!([]));

    let undone = edit(&mut c, json!({"op":"history.undo","id":1})).unwrap();
    assert_eq!(first_profile(&undone)["nodes"].as_array().unwrap().len(), 4);
    assert_eq!(first_profile(&undone)["wires"], json!([w1, w2, w3]));
}

#[test]
fn engine_settings_customize_directories_and_toggle_builtin_modules() {
    let dir = Sandbox::new();
    let mut c = Controller::open(&dir.file(), false).unwrap();
    let initial = c.request(json!({"op":"settings.status"})).unwrap();
    assert!(initial["custom_extensions_dir"].is_null());
    assert!(initial["custom_recordings_dir"].is_null());
    assert_eq!(initial["modules"]["builtin_effects"], true);

    let custom_ext = dir.0.join("MyExtensions");
    let custom_rec = dir.0.join("MyRecordings");
    fs::create_dir(&custom_ext).unwrap();
    fs::write(
        custom_ext.join("voice.srfx.ron"),
        include_bytes!("../../../plugins/examples/voice-cleanup.srfx.ron"),
    )
    .unwrap();
    let updated = c
        .request(json!({
            "op":"settings.configure",
            "extensions_dir": custom_ext,
            "recordings_dir": custom_rec
        }))
        .unwrap();
    assert_eq!(updated["extensions_dir"], settings::display_path(&custom_ext));
    assert_eq!(updated["recordings_dir"], settings::display_path(&custom_rec));
    assert_eq!(c.status()["extensions_dir"], settings::display_path(&custom_ext));
    assert_eq!(c.status()["recordings_dir"], settings::display_path(&custom_rec));
    let entries = catalog(&mut c)["entries"].as_array().unwrap().clone();
    assert!(entries.iter().any(|e| e["name"] == "人声清理"));

    // Add a built-in effect, then disable the built-in effects module: saved graph stays,
    // runtime plan bypasses it, and adding new built-in effects is rejected until re-enabled.
    let fx = add(&mut c, json!({"op":"effect.add","plugin_id":"builtin:gain"}));
    c.request(json!({"op":"modules.configure","module":"builtin_effects","enabled":false}))
        .unwrap();
    assert_eq!(c.status()["modules"]["builtin_effects"], false);
    assert!(edit(&mut c, json!({"op":"effect.add","id":1,"plugin_id":"builtin:limiter"})).is_err());
    let plan = c.model.plan_with_modules(|_| None, c.settings.modules());
    assert_eq!(plan.graph.effects.len(), 1);
    assert!(plan.graph.effects[0].bypass);
    assert!(tile(first_profile(&c.status()), &fx)["bypass"] == false);

    // Persists across restart and can be reset to defaults.
    drop(c);
    let mut reopened = Controller::open(&dir.file(), false).unwrap();
    assert_eq!(reopened.status()["modules"]["builtin_effects"], false);
    assert_eq!(reopened.status()["extensions_dir"], settings::display_path(&custom_ext));
    reopened
        .request(json!({"op":"settings.configure","extensions_dir":null,"recordings_dir":null}))
        .unwrap();
    reopened
        .request(json!({"op":"modules.configure","module":"builtin_effects","enabled":true}))
        .unwrap();
    let after = reopened.request(json!({"op":"settings.status"})).unwrap();
    assert!(after["custom_extensions_dir"].is_null());
    assert!(after["custom_recordings_dir"].is_null());
    assert_eq!(after["modules"]["builtin_effects"], true);
}

#[test]
fn rvc_voice_changer_persists_validates_presets_and_respects_module_toggle() {
    let dir = Sandbox::new();
    let mut c = Controller::open(&dir.file(), false).unwrap();

    // Appears in catalog and can be added as a stereo effect.
    let entries = catalog(&mut c)["entries"].as_array().unwrap().clone();
    assert!(entries.iter().any(|e| e["id"] == "builtin:rvc-voice-changer" && e["kind"] == "voice_changer"));

    let rvc = add(&mut c, json!({"op":"effect.add","plugin_id":"builtin:rvc-voice-changer"}));
    let node = tile(first_profile(&c.status()), &rvc).clone();
    assert_eq!(node["effect_kind"], "voice_changer");
    assert_eq!(node["channels"], 2);
    assert_eq!(node["voice_changer"]["sidecar_mode"], "managed");
    assert_eq!(node["voice_changer"]["pitch_semitones"], 0.0);

    // Update parameters and verify persistence across reopen.
    let mut next_cfg = node["voice_changer"].clone();
    next_cfg["pitch_semitones"] = json!(6.5);
    next_cfg["formant_shift"] = json!(0.35);
    next_cfg["f0_method"] = json!("fcpe");
    next_cfg["sidecar_mode"] = json!("external");
    next_cfg["external_address"] = json!("127.0.0.1:19999");
    let updated = edit(
        &mut c,
        json!({"op":"node.update","id":1,"node":rvc,"patch":{"voice_changer":next_cfg}}),
    )
    .unwrap();
    assert_eq!(tile(first_profile(&updated), &rvc)["voice_changer"]["pitch_semitones"], 6.5);
    assert_eq!(tile(first_profile(&updated), &rvc)["voice_changer"]["f0_method"], "fcpe");

    // Out-of-range parameters are rejected without mutating revision.
    let rev = c.saved.revision();
    let mut invalid = next_cfg.clone();
    invalid["pitch_semitones"] = json!(36.0);
    assert!(edit(&mut c, json!({"op":"node.update","id":1,"node":rvc,"patch":{"voice_changer":invalid}})).is_err());
    let mut invalid_fade = next_cfg.clone();
    invalid_fade["block_ms"] = json!(60);
    invalid_fade["crossfade_ms"] = json!(80);
    assert!(edit(&mut c, json!({"op":"node.update","id":1,"node":rvc,"patch":{"voice_changer":invalid_fade}})).is_err());
    assert_eq!(c.saved.revision(), rev);

    // Effect presets work for voice_changer nodes.
    edit(&mut c, json!({"op":"effect.preset.save","id":1,"node":rvc,"name":"女声预设"})).unwrap();
    edit(&mut c, json!({"op":"effect.preset.factory","id":1,"node":rvc})).unwrap();
    assert_eq!(tile(first_profile(&c.status()), &rvc)["voice_changer"]["pitch_semitones"], 0.0);
    edit(&mut c, json!({"op":"effect.preset.apply","id":1,"node":rvc,"name":"女声预设"})).unwrap();
    assert_eq!(tile(first_profile(&c.status()), &rvc)["voice_changer"]["pitch_semitones"], 6.5);

    // Disabling voice_changer module hides it from new adds and bypasses in runtime plan while keeping saved node.
    c.request(json!({"op":"modules.configure","module":"voice_changer","enabled":false})).unwrap();
    assert!(edit(&mut c, json!({"op":"effect.add","id":1,"plugin_id":"builtin:rvc-voice-changer"})).is_err());
    let plan = c.model.plan_with_modules(|_| None, c.settings.modules());
    assert_eq!(plan.graph.effects.len(), 1);
    assert!(plan.graph.effects[0].bypass);

    // RON round-trip via preview reopen.
    let reopened = Controller::preview(&dir.file()).unwrap();
    assert_eq!(reopened.model.profiles, c.model.profiles);
}
