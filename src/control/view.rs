use super::library;
use crate::audio::{self, Shared, StreamInfo, StreamState, Target};
use crate::model::{virtual_io_id, Profile, SourceKind, VirtualDevice};
use crate::profile::{Endpoint, Node, PluginTarget};
use crate::{runtime, virtual_audio};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

fn source_type(kind: &SourceKind) -> &'static str {
    match kind {
        SourceKind::Device => "device",
        SourceKind::PassThru => "passthru",
        SourceKind::Application => "application",
        SourceKind::System => "system",
        SourceKind::Network => "network",
        SourceKind::File => "file",
    }
}

fn node_id(p: &Profile, node: Node) -> String {
    // Sources and monitors in Boards.ron use positional wire indices. Expose their
    // actual identities so removing tile 0 does not rename all the other tiles.
    let (id, duplicate) = match node {
        Node::Bus => return "bus".into(),
        Node::Effect(id) if p.is_mix(id) => return format!("bus:{id}"),
        Node::Effect(id) => return format!("effect:{id}"),
        Node::Plugin(id) => return format!("plugin:{id}"),
        Node::Source(i) => {
            let s = &p.sources[i];
            (
                format!("source:{}:{}", source_type(&s.kind), s.id),
                p.sources[..i]
                    .iter()
                    .filter(|n| n.kind == s.kind && n.id == s.id)
                    .count(),
            )
        }
        Node::Monitor(i) => (
            format!("monitor:{}", p.monitors[i].id),
            p.monitors[..i]
                .iter()
                .filter(|n| n.id == p.monitors[i].id)
                .count(),
        ),
    };
    if duplicate == 0 {
        id
    } else {
        format!("duplicate:{duplicate}:{id}")
    }
}

pub(super) fn resolve_node(p: &Profile, id: &str) -> Result<Node, String> {
    if id == "bus" {
        return p.bus_present.then_some(Node::Bus).ok_or_else(|| "方案没有输出总线。".into());
    }
    (0..p.sources.len())
        .map(Node::Source)
        .chain((0..p.monitors.len()).map(Node::Monitor))
        .chain(p.effects.iter().map(|e| Node::Effect(e.id)))
        .chain(p.plugins.iter().map(|n| Node::Plugin(n.id)))
        .find(|&node| node_id(p, node) == id)
        .ok_or_else(|| "节点不存在。".into())
}

#[derive(Deserialize, Serialize)]
pub(super) struct Port {
    node: String,
    channel: usize,
}

impl Port {
    fn new(p: &Profile, end: Endpoint) -> Self {
        Self {
            node: node_id(p, end.node()),
            channel: end.channel(),
        }
    }

    pub fn endpoint(&self, p: &Profile, sends: bool) -> Result<Endpoint, String> {
        let channel = self.channel;
        Ok(match (resolve_node(p, &self.node)?, sends) {
            (Node::Source(device), true) => Endpoint::Source { device, channel },
            (Node::Monitor(device), false) => Endpoint::Monitor { device, channel },
            (Node::Bus, true) => Endpoint::Output { channel },
            (Node::Bus, false) => Endpoint::OutputIn { channel },
            (Node::Effect(id), true) => Endpoint::EffectOut { id, channel },
            (Node::Effect(id), false) => Endpoint::EffectIn { id, channel },
            (Node::Plugin(id), true) => Endpoint::PluginOut { id, channel },
            (Node::Plugin(id), false) => Endpoint::PluginIn { id, channel },
            _ => return Err("端口方向无效。".into()),
        })
    }
}

pub(super) fn profile(p: &Profile) -> Value {
    let pos = |node| {
        p.placements
            .iter()
            .find(|t| t.node == node)
            .map(|t| json!({"x":t.x,"y":t.y}))
    };
    let mut nodes = Vec::new();
    if p.bus_present {
        nodes.push(json!({"id":"bus","kind":"bus","name":p.bus_name,"channels":p.out_channels,"channel_names":p.out_names,
            "muted":p.muted,"volume":p.volume,"position":pos(Node::Bus)}));
    }
    nodes.extend(p.sources.iter().enumerate().map(|(i,s)| {
        let mut node = json!({"id":node_id(p,Node::Source(i)),"kind":"source","source_kind":source_type(&s.kind),"uid":s.id,
            "name":s.name,"channels":s.channels,"enabled":s.enabled,"format":s.format,"volume":s.volume,"muted":s.muted,"position":pos(Node::Source(i))});
        if s.kind == SourceKind::Device {
            if let Some(id) = virtual_io_id(&s.id) { node["virtual_device_id"] = id.into(); }
        }
        if p.pending.contains(&Node::Source(i)) { node["pending"] = true.into(); node["uid"] = "".into(); }
        if let Some(settings)=p.network.get(&s.id) {node["network"]=json!(settings);}
        if s.kind == SourceKind::File {
            if let Some(file) = p.files.get(&s.id) {
                node["file"] = json!({"path":file.path,"paused":file.paused,"looped":file.looped,"position_ms":file.position_ms,"duration_ms":file.duration_ms,"sample_rate":file.sample_rate});
            }
        }
        node
    }));
    nodes.extend(p.monitors.iter().enumerate().map(|(i,m)| {
        let mut node = json!({"id":node_id(p,Node::Monitor(i)),"kind":"monitor","uid":m.id,
            "name":m.name,"channels":m.channels,"enabled":m.enabled,"format":m.format,"volume":m.volume,"muted":m.muted,"position":pos(Node::Monitor(i))});
        if let Some(id) = virtual_io_id(&m.id) { node["virtual_device_id"] = id.into(); }
        if p.pending.contains(&Node::Monitor(i)) { node["pending"] = true.into(); node["uid"] = "".into(); }
        if let Some(settings)=p.network.get(&m.id) {node["network"]=json!(settings);}
        if let Some(recorder) = p.recorders.get(&m.id) { node["recorder"] = json!({"path":recorder.path,"wav_encoding":recorder.wav_encoding,"append":recorder.append,"sample_rate":recorder.sample_rate,"timestamped":recorder.timestamped,"policy":recorder.policy}); }
        node
    }));
    nodes.extend(p.effects.iter().map(|e| {
        if let crate::profile::EffectKind::Mix { name, channel_names, volume, muted } = &e.kind {
            let node = Node::Effect(e.id);
            return json!({"id":node_id(p,node),"kind":"bus","name":name,"channels":e.channels,
                "channel_names":channel_names,"volume":volume,"muted":muted,"position":pos(node)});
        }
        let (kind,id,stages) = library::describe(&e.kind);
        let mut node = json!({"id":node_id(p,Node::Effect(e.id)),"kind":"effect","effect_kind":kind,"plugin_id":id,"name":e.kind.name(),
            "channels":e.channels,"bypass":e.bypass,"stages":stages,"position":pos(Node::Effect(e.id))});
        if let crate::profile::EffectKind::Vst3 { state, .. } = &e.kind { node["parameters"] = json!(state.parameters); }
        if let crate::profile::EffectKind::Hosted { state, .. } = &e.kind { node["parameters"] = json!(state.parameters); }
        if let crate::profile::EffectKind::VoiceChanger(config) = &e.kind { node["voice_changer"] = json!(config); }
        if matches!(&e.kind, crate::profile::EffectKind::Builtin(s) if s.accepts_sidechain()) { node["sidechain"] = true.into(); }
        node
    }));
    nodes.extend(p.plugins.iter().map(|plugin| {
        let mut node = json!({"id":node_id(p,Node::Plugin(plugin.id)),"kind":"plugin",
            "plugin_id":format!("node:{}",plugin.plugin_id),"name":plugin.name,"category":plugin.category.key(),
            "runtime":plugin.runtime.key(),"channels":plugin.channels(),"input_channels":plugin.input_channels,
            "output_channels":plugin.output_channels,"stages":plugin.stages,"parameters":plugin.parameters,
            "volume":plugin.volume,"muted":plugin.muted,"enabled":plugin.enabled,"bypass":plugin.bypass,
            "position":pos(Node::Plugin(plugin.id)),"pending":!plugin.runtime.is_processor() && plugin.target.is_none(),
            "uid":"","format":format!("{} 通道",plugin.channels())});
        match &plugin.target {
            Some(PluginTarget::Device { uid }) => node["uid"] = json!(uid),
            Some(PluginTarget::Application { id }) => node["uid"] = json!(id),
            Some(PluginTarget::Virtual { id }) => {
                node["virtual_device_id"] = json!(id);
                node["uid"] = json!(format!("cuttlefish:virtual:{id}"));
            }
            Some(PluginTarget::Network { settings }) => node["network"] = json!(settings),
            _ => (),
        }
        node
    }));
    let wires: Vec<_> = p
        .wires
        .iter()
        .map(|w| json!({"from":Port::new(p,w.from),"to":Port::new(p,w.to)}))
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    let clock_outputs: Vec<_> = p.output_clock_candidates().filter(|(uid, _)| seen.insert(*uid))
        .map(|(uid, name)| json!({"uid": uid, "name": name})).collect();
    json!({"id":p.id,"name":p.name,"sample_rate":p.sample_rate,"enabled":p.enabled,"device_id":p.device_id,
        "output_clock":p.output_clock,"clock_outputs":clock_outputs,"nodes":nodes,"wires":wires})
}

pub(super) fn telemetry(
    p: &Profile,
    devices: &[VirtualDevice],
    snapshot: &runtime::Snapshot,
    publish: bool,
    modules: &super::settings::BuiltinModules,
) -> Value {
    let idle = Shared::default();
    let audio = snapshot
        .profiles
        .get(&p.id)
        .filter(|s| p.enabled && s.scope == p.id)
        .unwrap_or(&idle);
    let bridge = |target: &Option<Target>, expected: Option<u64>| {
        let Some(Target::Virtual { id, channels, format }) = target else { return false };
        Some(*id) == expected && devices.iter().any(|d| d.id == *id && d.enabled && d.channels == *channels && d.format == *format)
    };
    let io_matches = |target: &Option<Target>, uid: &str| match virtual_io_id(uid) {
        Some(id) => bridge(target, Some(id)),
        None => matches!(target, Some(Target::Device(id)) if id == uid),
    };
    let mut streams = Vec::new();
    let mut node_levels = Vec::new();
    let mut levels = |node, values: &[audio::Level], width: usize| {
        node_levels.push(json!({"node":node_id(p, node), "levels":&values[..width.min(values.len())]}));
    };
    for (i, s) in p.sources.iter().enumerate() {
        let info = audio.sources.get(i).filter(|x| {
            s.enabled && !p.pending.contains(&Node::Source(i))
                && match s.kind {
                    SourceKind::Device => io_matches(&x.target, &s.id),
                    SourceKind::Application => {
                        matches!(&x.target,Some(Target::Application(id)) if *id == s.id)
                    }
                    SourceKind::Network => matches!(&x.target,Some(Target::Network{id,settings}) if id==&s.id && p.network.get(id)==Some(settings)),
                    SourceKind::System => matches!(x.target, Some(Target::System)),
                    SourceKind::File => matches!(&x.target, Some(Target::MediaInput { id, file }) if id == &s.id
                        && p.files.get(id).is_some_and(|configured|
                            file.path == configured.path
                                && file.channels == configured.channels
                                && file.sample_rate == configured.sample_rate
                                && file.duration_ms == configured.duration_ms)),
                    SourceKind::PassThru => bridge(&x.target, p.device_id),
                }
        });
        levels(Node::Source(i), info.filter(|s| s.state == StreamState::Running)
            .map_or(&[], |s| s.source_levels.as_slice()), super::asio_ports::live_width(info).unwrap_or(s.channels));
        streams.push(stream(
            info,
            Some(node_id(p, Node::Source(i))),
            &s.name,
            "source",
            (s.kind == SourceKind::Device).then_some(s.id.as_str()),
        ));
    }
    for (i, m) in p.monitors.iter().enumerate() {
        let recorder = p.recorders.get(&m.id);
        let info = audio.monitors.get(i).filter(|x| m.enabled && !p.pending.contains(&Node::Monitor(i)) && match (&x.target, recorder) {
            (Some(Target::MediaOutput { id, recorder: running }), Some(settings)) => id == &m.id && running == settings,
            (Some(Target::Network{id,settings}),None) => id==&m.id && p.network.get(id)==Some(settings),
            (_, None) => io_matches(&x.target, &m.id),
            _ => false,
        });
        levels(Node::Monitor(i), info.filter(|s| s.state == StreamState::Running)
            .map_or(&[], |s| s.levels.as_slice()), super::asio_ports::live_width(info).unwrap_or(m.channels));
        let last = if info.is_none() { recorder.and_then(|r| audio::media::last_take(p.id, &m.id, &r.path)) } else { None };
        streams.push(stream(
            info.or(last.as_ref()),
            Some(node_id(p, Node::Monitor(i))),
            &m.name,
            "monitor",
            (recorder.is_none() && !p.network.contains_key(&m.id)).then_some(m.id.as_str()),
        ));
    }
    for effect in &p.effects {
        let reading = audio.effect_levels.iter().find(|(id, _)| *id == effect.id);
        levels(Node::Effect(effect.id), reading.map_or(&[], |(_, v)| v.as_slice()), effect.channels);
    }
    let bindings = crate::plugins::nodes::bindings(p);
    for (plugin, &(_, compiled)) in p.plugins.iter().zip(&bindings) {
        let editor = Node::Plugin(plugin.id);
        let target = crate::plugins::nodes::target(plugin, |id| devices.iter().find(|d| d.id == id && d.enabled)
            .map(|d| Target::Virtual { id, channels:d.channels, format:d.format }));
        match compiled {
            Node::Source(index) | Node::Monitor(index) => {
                let input = matches!(compiled, Node::Source(_));
                let info = if input { audio.sources.get(index) } else { audio.monitors.get(index) }
                    .filter(|info| target.is_some() && info.target == target);
                let values = info.filter(|info| info.state == StreamState::Running)
                    .map_or(&[][..], |info| if input { info.source_levels.as_slice() } else { info.levels.as_slice() });
                levels(editor, values, super::asio_ports::live_width(info).unwrap_or_else(|| plugin.channels()));
                let uid = match &target { Some(Target::Device(uid)) => Some(uid.as_str()), _ => None };
                streams.push(stream(info, Some(node_id(p, editor)), &plugin.name, if input { "source" } else { "monitor" }, uid));
            }
            Node::Effect(id) => {
                let reading = audio.effect_levels.iter().find(|(effect, _)| *effect == id);
                levels(editor, reading.map_or(&[], |(_, values)| values.as_slice()), plugin.channels());
            }
            _ => unreachable!("compiled plugin binding"),
        }
    }
    let bus_width = if p.bus_present { p.out_channels } else { 0 };
    if p.bus_present { levels(Node::Bus, &audio.bus, bus_width); }
    let report = &audio.telemetry;
    let channels: Vec<_> = report
        .channels
        .iter()
        .take(bus_width)
        .map(|c| json!({"wave":c.wave,"peak":c.peak,"rms":c.rms,"clips":c.clips}))
        .collect();
    let effect_node = |id| p.effects.iter().find(|effect| effect.id == id && !effect.bypass)
        .map(|effect| Node::Effect(effect.id)).or_else(|| bindings.iter().find(|(_, node)| *node == Node::Effect(id))
            .and_then(|(id, _)| p.plugins.iter().find(|plugin| plugin.id == *id && !plugin.bypass).map(|plugin| Node::Plugin(plugin.id))));
    let errors: Vec<_> = audio
        .effect_errors
        .iter()
        .filter_map(|error| effect_node(error.id).map(|node| json!({"node":node_id(p,node),"error":error.error})))
        .collect();
    let analyzers: Vec<_> = audio.analyzers.iter()
        .filter_map(|(id, reading)| effect_node(*id).map(|node| json!({"node":node_id(p, node), "reading":reading}))).collect();
    let runtime = snapshot.runtimes.get(&p.id).filter(|_| p.enabled);
    let plan = p.plan_with_modules(|id| devices.iter().find(|d| d.id == id && d.enabled), modules);
    let latency_matches = audio.latency.sample_rate == p.sample_rate
        && audio.latency.graph.as_ref().is_some_and(|graph| graph.scope == plan.graph.scope
            && graph.wires == plan.graph.wires && graph.effects == plan.graph.effects
            && graph.out_channels == plan.graph.out_channels && graph.output_clock == plan.graph.output_clock)
        && audio.sources.iter().map(|i| &i.target).eq(plan.sources.iter())
        && audio.monitors.iter().map(|i| &i.target).eq(plan.outputs.iter());
    let fallback_latency;
    let latency = if !p.enabled {
        &idle.latency
    } else if latency_matches {
        &audio.latency
    } else {
        // Empty enabled canvases have a runtime clock but need no mixer.
        // A newly started nonempty graph reports coverage while I/O opens.
        let opening_stream = |target: &Option<Target>| {
            let mut info = StreamInfo::default();
            info.target = target.clone();
            if let Some(Target::Virtual { id, .. }) = target {
                if !publish || snapshot.devices.iter().any(|(device,status)| device == id && matches!(status,
                    virtual_audio::Status::Unavailable | virtual_audio::Status::Disabled | virtual_audio::Status::Failed(_))) {
                    info.target = None;
                }
            }
            info
        };
        let opening = Shared {
            sources:plan.sources.iter().map(&opening_stream).collect(),
            monitors:plan.outputs.iter().map(opening_stream).collect(),
            ..Default::default()
        };
        fallback_latency = audio::latency::estimate(&plan.graph, &opening, &[], p.sample_rate, 0.0);
        &fallback_latency
    };
    let latency_node = |node| {
        if let Some((id, _)) = bindings.iter().find(|(_, compiled)| *compiled == node) {
            return node_id(p, Node::Plugin(*id));
        }
        match node {
            Node::Monitor(index) if index >= p.monitors.len() => format!("virtual-output:{}", p.device_id.unwrap_or_default()),
            _ => node_id(p, node),
        }
    };
    let path: Vec<_> = latency.path.iter().map(|&node| latency_node(node)).collect();
    let unknowns: Vec<_> = latency.unknowns.iter().map(|i| json!({"node":latency_node(i.node), "reason":i.reason})).collect();
    let routes: Vec<_> = latency.routes.iter().map(|route| json!({
        "status": route.status,
        "total_ms": route.total_ms,
        "known_ms": route.known_ms,
        "input_ms": route.input_ms,
        "nodes_ms": route.nodes_ms,
        "output_ms": route.output_ms,
        "scheduling_ms": route.scheduling_ms,
        "path": route.path.iter().map(|&node| latency_node(node)).collect::<Vec<_>>(),
        "hops": route.hops.iter().map(|hop| json!({"node": latency_node(hop.node), "delay_ms": hop.delay_ms})).collect::<Vec<_>>(),
        "unknowns": route.unknowns.iter().map(|i| json!({"node": latency_node(i.node), "reason": i.reason})).collect::<Vec<_>>(),
        "exclusions": route.exclusions,
    })).collect();
    let latency = json!({"method":"buffer-estimate", "status":latency.status,
        "total_ms":latency.total_ms,"known_ms":latency.known_ms,"input_ms":latency.input_ms,
        "nodes_ms":latency.nodes_ms,"output_ms":latency.output_ms,"scheduling_ms":latency.scheduling_ms,
        "path":path,"unknowns":unknowns,"exclusions":latency.exclusions,"routes":routes});
    let statuses: Vec<_> = devices
        .iter()
        .map(|d| {
            use virtual_audio::Status::*;
            let fallback = if !d.enabled {
                Disabled
            } else if publish {
                Checking
            } else {
                Unavailable
            };
            let status = snapshot
                .devices
                .iter()
                .find(|(id, _)| *id == d.id)
                .map_or(&fallback, |(_, s)| s);
            let (status, error) = publication_status(status);
            json!({"id":d.id,"status":status,"error":error})
        })
        .collect();
    #[cfg(windows)]
    let driver_status = snapshot.driver_status.as_ref().map(|status| {
        let (status, error) = publication_status(status);
        json!({"status":status,"error":error})
    });
    #[cfg(not(windows))]
    let driver_status = Value::Null;
    json!({"profile_id":p.id,"sample_rate":p.sample_rate,"bin_frames":audio::WAVE_BIN_FRAMES,"max_bins":audio::WAVE_BINS,
        "frames":report.frames,"channels":channels,"bus":&audio.bus[..audio.bus.len().min(bus_width)],"streams":streams,"node_levels":node_levels,"effect_errors":errors,"analyzers":analyzers,
        "device_statuses":statuses,"driver_status":driver_status,"adjustable_format":snapshot.adjustable_format,"runtime":runtime,"latency":latency,
        "clock":audio.clock.started().then_some(&audio.clock),
        "last_run":snapshot.last_runs.get(&p.id).filter(|_| !p.enabled),
        "output_clock_active":p.enabled && audio.active_output_clock.is_some()
            && audio.active_output_clock == plan.graph.output_clock
            && plan.graph.output_clock.is_some_and(|i| audio.monitors.get(i).is_some_and(|stream| stream.target == plan.outputs[i]))})
}

fn publication_status(status: &virtual_audio::Status) -> (&'static str, Option<&str>) {
    use virtual_audio::Status::*;
    match status {
        Checking => ("checking", None),
        Ready => ("ready", None),
        Disabled => ("disabled", None),
        Unavailable => ("unavailable", None),
        Failed(error) => ("failed", Some(error)),
    }
}

fn stream(info: Option<&StreamInfo>, node: Option<String>, name: &str, direction: &str, _device_uid: Option<&str>) -> Value {
    let idle = StreamInfo::default();
    let i = info.unwrap_or(&idle);
    let state = match i.state {
        StreamState::Idle => "idle",
        #[cfg(all(windows, feature = "windows-asio"))]
        StreamState::Starting => "starting",
        StreamState::Running => "running",
        StreamState::Failed => "failed",
    };
    let mut row = json!({"node":node,"name":name,"direction":direction,"state":state,"error":i.error,"frames":i.frames,"dropouts":i.dropouts,
        "levels":i.levels,"sample_rate":i.sample_rate,"buffer_frames":i.buffer_frames,"channels":i.channels,"latency":i.latency});
    if let Some(media) = &i.media { row["media"] = json!(media); }
    if i.diagnostics.present() { row["diagnostics"] = json!(&i.diagnostics); }
    #[cfg(windows)]
    if let Some(usb) = i.usb {
        row["usb"] = json!({
            "generation":usb.generation, "subscribed":usb.subscribed,
            "usb_active":usb.usb_active, "primed":usb.primed,
            "usb_frames":usb.usb_frames, "pcm_frames":usb.pcm_frames,
            "capacity_frames":usb.capacity_frames, "queued_frames":usb.queued_frames,
            "min_queued_frames":usb.min_queued_frames, "max_queued_frames":usb.max_queued_frames,
            "prefill_frames":usb.prefill_frames, "zero_filled_frames":usb.zero_filled_frames,
            "overwritten_frames":usb.overwritten_frames, "late_exchanges":usb.late_exchanges,
            "catch_up_exchanges":usb.catch_up_exchanges
        });
    }
    #[cfg(all(windows, feature = "windows-asio"))]
    if let Some(names) = _device_uid.and_then(crate::audio::asio::cached_channels) {
        row["asio_channels"] = json!(names);
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{PluginCategory, Stage};

    #[cfg(all(windows, feature = "windows-asio"))]
    #[test]
    fn unprobed_devices_have_no_asio_channel_metadata() {
        let device = stream(None, Some("source:device".into()), "Device", "source", Some("wasapi:unprobed"));
        assert!(device.get("asio_channels").is_none());
        let asio = stream(None, Some("monitor:device".into()), "Driver", "monitor", Some("asio:unprobed-test-driver"));
        assert!(asio.get("asio_channels").is_none());
        assert_eq!(asio["state"], "idle");
    }

    #[test]
    fn enabled_empty_canvas_serializes_its_clock_without_opening_an_audio_engine() {
        let mut model = crate::model::Model::new();
        model.set_running(true);
        let mut snapshot = runtime::Snapshot::default();
        snapshot.runtimes.insert(model.id,runtime::ProfileRuntime {started_at_ms:1_800_000_000_000,elapsed_ms:1234});
        let value = telemetry(&model,&model.devices,&snapshot,false,&Default::default());
        assert_eq!(value["runtime"],json!({"started_at_ms":1_800_000_000_000u64,"elapsed_ms":1234}));
        assert_eq!(value["latency"]["status"],"no-path");
        assert!(value["latency"]["total_ms"].is_null());
        model.set_running(false);
        let value = telemetry(&model,&model.devices,&snapshot,false,&Default::default());
        assert!(value["runtime"].is_null());
        assert_eq!(value["latency"]["status"],"idle");
    }

    #[test]
    fn latency_uses_editor_plugin_ids_and_discards_positional_reports_after_a_graph_edit() {
        let (_, definitions, errors) = crate::plugins::extension::scan_all(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins/examples"));
        assert!(errors.is_empty());
        let get = |category| definitions.iter().find(|p|p.category == category).unwrap().instantiate();
        let mut model = crate::model::Model::new();
        let input = model.add_plugin_node(get(PluginCategory::Inputs)).unwrap();
        let output = model.add_plugin_node(get(PluginCategory::Outputs)).unwrap();
        let fx = model.add_plugin_node(get(PluginCategory::Effects)).unwrap();
        model.sample_rate = 48_000;
        model.plugins[0].target = Some(PluginTarget::Device {uid:"input-fixture".into()});
        model.plugins[1].target = Some(PluginTarget::Device {uid:"output-fixture".into()});
        model.plugins[2].stages = vec![Stage::Limiter {ceiling_db:0.,lookahead_ms:5.,release_ms:50.}];
        assert!(model.connect(Endpoint::PluginOut {id:input,channel:0},Endpoint::PluginIn {id:fx,channel:0}));
        assert!(model.connect(Endpoint::PluginOut {id:fx,channel:0},Endpoint::PluginIn {id:output,channel:0}));
        model.set_running(true);
        let plan = model.plan(|_|None);
        let info = |target| {
            let mut info = StreamInfo::default();
            info.state = StreamState::Running;
            info.target = target;
            info.channels = Some(2);
            info.latency = Some(audio::latency::StreamBuffer {callback_ms:1.,ring_ms:2.,..Default::default()});
            info
        };
        let mut shared = Shared {scope:model.id,
            sources:plan.sources.iter().cloned().map(&info).collect(),
            monitors:plan.outputs.iter().cloned().map(info).collect(),..Default::default()};
        let effect = plan.graph.effects[0].id;
        shared.latency = audio::latency::estimate(&plan.graph,&shared,
            &[audio::latency::EffectLatency {id:effect,frames:Some(240),unknown:Some("plugin-latency-unreported")}],48_000,0.);
        let mut snapshot = runtime::Snapshot::default();
        snapshot.profiles.insert(model.id,shared);
        let value = telemetry(&model,&model.devices,&snapshot,false,&Default::default());
        assert_eq!(value["latency"]["path"],json!([format!("plugin:{input}"),format!("plugin:{fx}"),format!("plugin:{output}")]));
        assert_eq!(value["latency"]["unknowns"],json!([{"node":format!("plugin:{fx}"),"reason":"plugin-latency-unreported"}]));
        model.plugins.clear();
        model.wires.clear();
        let value = telemetry(&model,&model.devices,&snapshot,false,&Default::default());
        assert_eq!(value["latency"]["status"],"no-path");
        assert_eq!(value["latency"]["path"],json!([]));
    }

    #[test]
    fn file_transport_updates_keep_the_running_stream_visible_until_the_engine_catches_up() {
        let mut model = crate::model::Model::new();
        model
            .add_file(audio::media::MediaInput {
                path: std::env::temp_dir().join("transport-preview.wav"),
                channels: 2,
                sample_rate: 44_100,
                duration_ms: Some(2000),
                paused: false,
                looped: false,
                position_ms: 0,
                seek_serial: 0,
            })
            .unwrap();
        model.set_running(true);
        let id = model.sources[0].id.clone();
        let mut info = StreamInfo::default();
        info.state = StreamState::Running;
        info.target = Some(Target::MediaInput {
            id: id.clone(),
            file: model.files[&id].clone(),
        });
        info.media = Some(audio::media::Progress {
            position_ms: 320,
            ..Default::default()
        });
        let mut snapshot = runtime::Snapshot::default();
        snapshot.profiles.insert(
            model.id,
            Shared {
                scope: model.id,
                sources: vec![info],
                ..Default::default()
            },
        );
        model.files.get_mut(&id).unwrap().paused = true;
        let value = telemetry(
            &model,
            &model.devices,
            &snapshot,
            false,
            &Default::default(),
        );
        let stream = value["streams"]
            .as_array()
            .unwrap()
            .iter()
            .find(|stream| stream["node"] == format!("source:file:{id}"))
            .unwrap();
        assert_eq!(stream["media"]["position_ms"], 320);
    }
}
