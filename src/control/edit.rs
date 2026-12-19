//! Apply a command to a private candidate model. Only `profile.select`, create,
//! duplicate and deleting the selected profile change the editor's active ID.

use super::library::Library;
use super::view::{resolve_node, Port};
use super::{field, optional};
use crate::audio::media::{self, MediaInput, MediaOutput};
use crate::model::{DeviceSlot, Model, SourceKind, VirtualDevice, MAX_CHANNELS};
use crate::profile::{self, EffectKind, Endpoint, Node, PluginRuntime, PluginTarget, Stage, VoiceChangerConfig};
use crate::virtual_audio::{Application, Format};
use serde::Deserialize;
use serde_json::Value;
use std::path::PathBuf;

pub(super) fn apply(
    model: &mut Model,
    op: &str,
    req: &Value,
    plugins: &Library,
    apps: &[Application],
    runtime: Option<&crate::runtime::Service>,
    settings: &super::settings::EngineSettings,
) -> Result<(), String> {
    let modules = settings.modules();
    if matches!(op, "device.create" | "device.update" | "device.delete") {
        return device_edit(model, op, req);
    }
    if op == "plugins.path.add" {
        let text = field::<&str>(req, "path")?.trim();
        let path = if let Some(sub) = text.strip_prefix("~/") {
            let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
            PathBuf::from(home.ok_or("请输入插件目录的完整路径。")?).join(sub)
        } else {
            PathBuf::from(text)
        };
        if !path.is_absolute() || !path.is_dir() {
            return Err("请输入存在的插件目录的完整路径。".into());
        }
        let path = crate::control::settings::clean_path(
            &path.canonicalize().map_err(|e| e.to_string())?,
        );
        if model.plugin_paths.contains(&path) {
            return Err("这个插件目录已在列表中。".into());
        }
        model.plugin_paths.push(path);
        return Ok(());
    }
    if op == "plugins.path.remove" {
        let path: PathBuf = field(req, "path")?;
        let index = model
            .plugin_paths
            .iter()
            .position(|p| *p == path)
            .ok_or("插件目录不在列表中。")?;
        model.plugin_paths.remove(index);
        return Ok(());
    }

    let active_id = model.id;
    if op != "profile.create" {
        let id: u64 = field(req, "id")?;
        let index = model
            .profiles
            .iter()
            .position(|p| p.id == id)
            .ok_or("方案不存在。")?;
        model.select_profile(index);
    }
    let mut added = None;
    match op {
        "profile.create" | "profile.duplicate" => {
            if !model.add_profile(op == "profile.duplicate") {
                return Err("方案数量已达上限。".into());
            }
            if let Some(name) = optional(req, "name")? {
                model.rename_profile(name)?;
            }
            return Ok(());
        }
        "profile.select" => return Ok(()),
        "profile.delete" => {
            if !model.remove_profile() {
                return Err("至少保留一个方案。".into());
            }
        }
        "profile.start" | "profile.stop" => model.set_running(op == "profile.start"),
        "recording.start" | "recording.stop" => {
            if model.recorders.is_empty() { return Err("当前方案没有录音文件节点，请先添加并接线。".into()); }
            let start = op == "recording.start";
            for monitor in &model.monitors {
                if let Some(recorder) = model.recorders.get(&monitor.id) {
                    if start && (!model.enabled || !monitor.enabled) {
                        media::check_recording_ready(model.id, &monitor.id, &recorder.path)?;
                        recorder.check_destination()?;
                    }
                }
            }
            let ids: Vec<_> = model.recorders.keys().cloned().collect();
            for monitor in &mut model.monitors {
                if ids.contains(&monitor.id) { monitor.enabled = start; }
            }
            if start { model.set_running(true); }
        }
        "profile.rename" => model.rename_profile(field(req, "name")?)?,
        "profile.rate" => {
            let rate = field(req,"sample_rate")?;
            if !crate::model::valid_rate(rate) { return Err("方案采样率须在 44100–192000 Hz 之间。".into()); }
            if model.enabled { return Err("请先停止方案，再调整采样率。".into()); }
            model.sample_rate = rate;
        }
        "profile.clock" => {
            let uid: Option<String> = field(req, "uid")?;
            if model.output_clock != uid {
                if model.enabled { return Err("停止方案后可调整主输出时钟。".into()); }
                if uid.as_deref().is_some_and(|uid| !model.output_clock_candidates().any(|(device, _)| device == uid)) {
                    return Err("请选择方案中的播放设备。".into());
                }
                model.output_clock = uid;
            }
        }
        "profile.bind" => return Err("方案端点绑定已移除，请添加虚拟设备输出节点并接线。".into()),
        "canvas.reset" => model.placements.clear(),
        "bus.add" => {
            added = Some(model.add_mix().ok_or("总线和效果节点数量已达上限。")?);
        }
        "bus.resize" | "bus.channel.remove" | "bus.channel.rename" => {
            edit_bus(model, op, req)?;
        }
        "source.add" => {
            let index = model.sources.len();
            let inserted = match field::<&str>(req, "source_kind")? {
                "passthru" => return Err("请直接添加虚拟设备输入节点。".into()),
                "system" if !modules.capture => return Err("系统与应用音频捕获模块已关闭，请在插件页启用后再添加。".into()),
                "system" if crate::virtual_audio::system_capture_available() => model.add_system(),
                "system" => return Err("当前系统没有可用的混音捕获端点。".into()),
                "file" => {
                    if !modules.media { return Err("媒体文件与录音模块已关闭，请在插件页启用后再添加。".into()); }
                    let path: PathBuf = field(req, "path")?;
                    let file = MediaInput::inspect(&path, optional(req, "paused")?.unwrap_or(false), optional(req, "looped")?.unwrap_or(false))?;
                    model.add_file(file)?;
                    true
                }
                kind @ ("device" | "application") => {
                    if kind == "application" && !modules.capture {
                        return Err("系统与应用音频捕获模块已关闭，请在插件页启用后再添加。".into());
                    }
                    let slot = if kind == "device" { DeviceSlot::Input } else { DeviceSlot::Application };
                    model.add_io(slot, optional(req, "uid")?, apps)?;
                    true
                }
                _ => return Err("未知的输入类型。".into()),
            };
            if !inserted {
                return Err("此输入已在方案中。".into());
            }
            added = Some(Node::Source(index));
        }
        "network.add" => {
            if !modules.network { return Err("网络音频模块已关闭，请在插件页启用后再添加。".into()); }
            added = Some(model.add_network(field(req,"direction")?,field(req,"settings")?)?)
        }
        "network.update" => {
            use crate::audio::network::{Direction, Settings};
            let settings: Settings=field(req,"settings")?; let n=resolve_node(model,field(req,"node")?)?;
            if let Node::Plugin(id) = n {
                let plugin = model.plugins.iter_mut().find(|p| p.id == id).unwrap();
                let dir = match plugin.runtime {
                    PluginRuntime::NetworkReceive => Direction::Receive,
                    PluginRuntime::NetworkSend => Direction::Send,
                    _ => return Err("请选择网络节点。".into()),
                };
                settings.validate(dir)?;
                if dir == Direction::Receive { plugin.output_channels = settings.channels; }
                else { plugin.input_channels = settings.channels; }
                plugin.target = Some(PluginTarget::Network { settings: settings.clone() });
                model.trim_node_wires(n, settings.channels);
            } else {
            let (id,dir)=match n {Node::Source(i)=>(model.sources[i].id.clone(),Direction::Receive),Node::Monitor(i)=>(model.monitors[i].id.clone(),Direction::Send),_=>return Err("请选择网络节点。".into())};
            if !model.network.contains_key(&id) {return Err("请选择网络节点。".into())} settings.validate(dir)?;
            let name=format!("{}:{}",settings.address,settings.port); let format=format!("{} Hz · {} 通道",settings.sample_rate,settings.channels);
            match n {Node::Source(i)=>{let t=&mut model.sources[i]; t.name=name;t.format=format;t.channels=settings.channels;},Node::Monitor(i)=>{let t=&mut model.monitors[i]; t.name=name;t.format=format;t.channels=settings.channels;},_=>unreachable!()}
            model.trim_node_wires(n, settings.channels);
            model.network.insert(id,settings);
            }
        }
        "media.transport" => {
            let Node::Source(i) = resolve_node(model, field(req, "node")?)? else { return Err("请选择文件输入。".into()) };
            let id = model.sources[i].id.clone();
            let file = model.files.get_mut(&id).ok_or("请选择文件输入。")?;
            if let Some(v) = optional(req, "paused")? { file.paused = v; }
            if let Some(v) = optional(req, "looped")? { file.looped = v; }
            if let Some(ms) = optional(req, "position_ms")? {
                if file.duration_ms.is_some_and(|end| ms > end) || ms > u64::MAX / 192_000 {
                    return Err("跳转位置超出音频长度。".into());
                }
                file.position_ms = ms;
                file.seek_serial = file.seek_serial.checked_add(1).ok_or("跳转序号已用尽。")?;
            }
        }
        "recorder.add" => {
            if !modules.media { return Err("媒体文件与录音模块已关闭，请在插件页启用后再添加。".into()); }
            let path: PathBuf = field(req, "path")?;
            let channels = optional(req, "channels")?.unwrap_or(model.out_channels);
            let configured_dir = settings.recordings_dir();
            let recorder = MediaOutput::new_in(&path, channels, optional(req, "wav_encoding")?,
                optional(req, "append")?.unwrap_or(false), optional::<Option<u32>>(req, "sample_rate")?.flatten(), model.sample_rate,
                optional(req, "timestamped")?.unwrap_or(false), optional(req, "policy")?.unwrap_or_default(), configured_dir.as_deref())?;
            added = Some(Node::Monitor(model.monitors.len()));
            model.add_recorder(recorder)?;
        }
        "recorder.path" => {
            let Node::Monitor(i) = resolve_node(model, field(req, "node")?)? else { return Err("请选择录音节点。".into()) };
            let id = model.monitors[i].id.clone();
            let old = model.recorders.get(&id).ok_or("请选择录音节点。")?;
            if model.enabled && model.monitors[i].enabled { return Err("请先停止录音，再更改文件名。".into()); }
            let path: PathBuf = field(req, "path")?;
            let encoding = optional(req, "wav_encoding")?.or_else(|| (media::format(&path) == Ok("wav")).then_some(old.wav_encoding));
            let append = optional(req, "append")?.unwrap_or(path == old.path && old.append);
            let rate = optional::<Option<u32>>(req, "sample_rate")?.unwrap_or(old.sample_rate);
            let timestamped = optional(req, "timestamped")?.unwrap_or(old.timestamped);
            let policy = optional(req, "policy")?.unwrap_or_else(|| old.policy.clone());
            let configured_dir = settings.recordings_dir();
            let recorder = MediaOutput::new_in(&path, old.channels, encoding, append, rate, model.sample_rate, timestamped, policy, configured_dir.as_deref())?;
            if model.recorders.iter().any(|(other, r)| other != &id && r.path == recorder.path) {
                return Err("此方案已有录音节点使用该文件名。".into());
            }
            model.monitors[i].name = media::filename(&recorder.path);
            model.monitors[i].format = format!("{} · {} 通道", media::format(&recorder.path)?.to_uppercase(), recorder.channels);
            model.recorders.insert(id, recorder);
        }
        "monitor.add" => {
            added = Some(model.add_io(DeviceSlot::Output, optional(req, "uid")?, apps)?);
        }
        "device.select" => {
            let node = resolve_node(model, field(req, "node")?)?;
            model.select_io(node, field(req, "uid")?, apps)?;
        }
        "effect.add" => {
            let kind = plugins.effect(field(req, "plugin_id")?)?;
            let channels = optional(req, "channels")?.unwrap_or_else(|| {
                if matches!(kind, EffectKind::Vst3 { .. } | EffectKind::Hosted { .. } | EffectKind::VoiceChanger(_)) {
                    model.out_channels.min(2)
                } else {
                    model.out_channels
                }
            });
            let insert = optional(req, "insert_before_bus")?.unwrap_or(model.bus_present);
            let id = model.add_effect(kind, channels, insert).ok_or("效果数量或通道数超出支持范围。")?;
            added = Some(Node::Effect(id));
        }
        "effect.parameter" => {
            let Node::Effect(id) = resolve_node(model, field(req, "node")?)? else { return Err("请选择插件节点。".into()); };
            let rate = model.sample_rate;
            let effect = model.effects.iter_mut().find(|e| e.id == id).unwrap();
            plugins.set_parameter(&mut effect.kind, effect.channels, rate, field(req, "parameter")?, field(req, "normalized")?)?;
        }
        "plugin.add" => {
            let plugin = plugins.node(field(req, "plugin_id")?)?;
            if plugin.runtime == PluginRuntime::SystemInput && !crate::virtual_audio::system_capture_available() {
                return Err("当前平台没有可用的系统音频捕获端点。".into());
            }
            let id = model.add_plugin_node(plugin).ok_or("节点扩展数量或定义超出支持范围。")?;
            added = Some(Node::Plugin(id));
        }
        "plugin.parameter" => {
            let Node::Plugin(id) = resolve_node(model, field(req, "node")?)? else { return Err("请选择节点扩展。".into()); };
            model.plugins.iter_mut().find(|p| p.id == id).unwrap()
                .set_parameter(field(req, "parameter")?, field(req, "value")?)?;
        }
        "node.update" | "node.move" | "node.remove" => {
            let id = field(req, "node")?;
            if id == "bus" && op != "node.remove" { model.ensure_routed_bus(); }
            let node = resolve_node(model, id)?;
            match op {
                "node.update" => update_node(model, node, field(req, "patch")?)?,
                "node.move" => place(model, node, &req["position"])?,
                _ => remove_node(model, node),
            }
        }
        "nodes.move" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct MoveEntry {
                node: String,
                position: Value,
            }
            let moves: Vec<MoveEntry> = field(req, "moves")?;
            if moves.is_empty() {
                return Err("请至少选择一个节点。".into());
            }
            let mut resolved = Vec::with_capacity(moves.len());
            for entry in &moves {
                if entry.node == "bus" {
                    model.ensure_routed_bus();
                }
                let node = resolve_node(model, &entry.node)?;
                resolved.push((node, &entry.position));
            }
            for (node, position) in resolved {
                place(model, node, position)?;
            }
        }
        "nodes.update" => {
            let ids: Vec<String> = field(req, "nodes")?;
            if ids.is_empty() {
                return Err("请至少选择一个节点。".into());
            }
            let patch: NodePatch = field(req, "patch")?;
            let mut seen = std::collections::HashSet::new();
            let mut resolved = Vec::with_capacity(ids.len());
            for id in &ids {
                if id == "bus" {
                    model.ensure_routed_bus();
                }
                let node = resolve_node(model, id)?;
                if seen.insert(node) {
                    resolved.push(node);
                }
            }
            for node in resolved {
                update_node(model, node, patch.clone())?;
            }
        }
        "selection.remove" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct WireRef {
                from: Port,
                to: Port,
            }
            let node_ids: Vec<String> = optional(req, "nodes")?.unwrap_or_default();
            let wire_refs: Vec<WireRef> = optional(req, "wires")?.unwrap_or_default();
            if node_ids.is_empty() && wire_refs.is_empty() {
                return Err("请至少选择一个节点或一条接线。".into());
            }
            let mut seen = std::collections::HashSet::new();
            let mut nodes = Vec::with_capacity(node_ids.len());
            for id in &node_ids {
                let node = resolve_node(model, id)?;
                if seen.insert(node) {
                    nodes.push(node);
                }
            }
            let mut wires = Vec::with_capacity(wire_refs.len());
            for item in &wire_refs {
                let from = item.from.endpoint(model, true)?;
                let to = item.to.endpoint(model, false)?;
                wires.push((from, to));
            }
            // Disconnect explicitly selected wires first while positional node indices are intact.
            for (from, to) in wires {
                if let Some(index) = model.wires.iter().position(|w| w.from == from && w.to == to) {
                    model.disconnect(index);
                }
            }
            // Remove positional Source/Monitor entries in descending index order so earlier
            // indices stay valid as elements shift left.
            let mut sources: Vec<usize> = nodes
                .iter()
                .filter_map(|n| match *n {
                    Node::Source(i) => Some(i),
                    _ => None,
                })
                .collect();
            sources.sort_unstable_by(|a, b| b.cmp(a));
            let mut monitors: Vec<usize> = nodes
                .iter()
                .filter_map(|n| match *n {
                    Node::Monitor(i) => Some(i),
                    _ => None,
                })
                .collect();
            monitors.sort_unstable_by(|a, b| b.cmp(a));
            for i in sources {
                model.remove_source(i);
            }
            for i in monitors {
                model.remove_monitor(i);
            }
            for node in nodes {
                match node {
                    Node::Effect(id) => model.remove_effect(id),
                    Node::Plugin(id) => model.remove_plugin_node(id),
                    Node::Bus => model.remove_bus(),
                    Node::Source(_) | Node::Monitor(_) => {}
                }
            }
        }
        "application.route" => {
            let node: &str = field(req, "node")?;
            let output: &str = field(req, "output")?;
            let Node::Source(source) = resolve_node(model, node)? else { return Err("请选择应用音频节点。".into()); };
            if model.sources[source].kind != SourceKind::Application || model.pending.contains(&Node::Source(source)) {
                return Err("请选择应用音频节点。".into());
            }
            let output = resolve_node(model, output)?;
            let outputs = match output {
                Node::Bus if model.bus_present => model.out_channels,
                Node::Effect(id) if model.is_mix(id) => model.effects.iter().find(|e| e.id == id).unwrap().channels,
                Node::Monitor(index) => model.monitors[index].channels,
                Node::Plugin(id) => model.plugins.iter().find(|plugin| plugin.id == id && matches!(plugin.runtime, PluginRuntime::DeviceOutput | PluginRuntime::NetworkSend))
                    .map_or(0, |plugin| plugin.input_channels),
                _ => 0,
            };
            if outputs == 0 { return Err("请选择方案中的输出。".into()); }
            for channel in 0..outputs.min(model.sources[source].channels) {
                let from = Endpoint::Source { device: source, channel };
                let to = match output {
                    Node::Bus => Endpoint::OutputIn { channel },
                    Node::Effect(id) => Endpoint::EffectIn { id, channel },
                    Node::Monitor(device) => Endpoint::Monitor { device, channel },
                    Node::Plugin(id) => Endpoint::PluginIn { id, channel },
                    _ => unreachable!(),
                };
                if !model.has_wire(from, to) && !model.connect(from, to) {
                    return Err("无法接线：通道无效、接线已存在或会形成反馈回路。".into());
                }
            }
        }
        "wire.connect" | "wire.disconnect" => {
            if !model.bus_present && (req["from"]["node"] == "bus" || req["to"]["node"] == "bus") {
                if op == "wire.connect" {
                    // The explicit connection supplies its own mapping.
                    model.bus_present = true;
                } else {
                    model.ensure_routed_bus();
                }
            }
            let from = field::<Port>(req, "from")?.endpoint(model, true)?;
            let to = field::<Port>(req, "to")?.endpoint(model, false)?;
            if op == "wire.connect" {
                if model.enabled && (!model.valid_endpoint(from) || !model.valid_endpoint(to)) {
                    if let Some(runtime) = runtime {
                        let snapshot = runtime.snapshot();
                        super::asio_ports::adopt_port(model, from, &snapshot);
                        super::asio_ports::adopt_port(model, to, &snapshot);
                    }
                }
                if !model.connect(from, to) {
                    return Err("无法接线：通道无效、接线已存在或会形成反馈回路。".into());
                }
            } else {
                let index = model
                    .wires
                    .iter()
                    .position(|w| w.from == from && w.to == to)
                    .ok_or("接线不存在。")?;
                model.disconnect(index);
            }
        }
        _ => return Err(format!("未知操作：{op}。")),
    }
    if let (Some(node), Some(position)) = (added, req.get("position")) {
        place(model, node, position)?;
    }
    if let Some(index) = model.profiles.iter().position(|p| p.id == active_id) {
        model.select_profile(index);
    }
    Ok(())
}

fn edit_bus(model: &mut Model, op: &str, req: &Value) -> Result<(), String> {
    // Old CLI clients address the original bus by omitting the node.
    let key = optional::<&str>(req, "node")?;
    if key.is_none() && !model.bus_present { model.ensure_routed_bus(); }
    let node = resolve_node(model, key.unwrap_or("bus"))?;
    let profile = &mut **model;
    let (width, names) = match node {
        Node::Bus => (&mut profile.out_channels, &mut profile.out_names),
        Node::Effect(id) => {
            let e = profile.effects.iter_mut().find(|e| e.id == id).unwrap();
            let EffectKind::Mix { channel_names, .. } = &mut e.kind else { return Err("请选择混音总线。".into()) };
            (&mut e.channels, channel_names)
        }
        _ => return Err("请选择混音总线。".into()),
    };
    if op == "bus.channel.rename" {
        let channel: usize = field(req, "channel")?;
        let name: &str = field(req, "name")?;
        if name.chars().count() > 64 || name.chars().any(char::is_control) {
            return Err("通道名称最多 64 个字符，不能含有控制字符。".into());
        }
        *names.get_mut(channel).ok_or("通道不存在。")? = name.into();
    } else if op == "bus.resize" {
        let count: usize = field(req, "channels")?;
        if !(1..=MAX_CHANNELS).contains(&count) { return Err("总线通道数必须在 1–32 之间。".into()); }
        names.truncate(count);
        names.extend(crate::model::default_channel_names(count).into_iter().skip(*width));
        *width = count;
        profile.trim_node_wires(node, count);
    } else {
        let channel: usize = field(req, "channel")?;
        if channel >= *width || *width == 1 { return Err("不能移除此通道。".into()); }
        names.remove(channel);
        *width -= 1;
        let shift = |end: &mut Endpoint| {
            if end.node() != node { return true; }
            let slot = match end {
                Endpoint::OutputIn { channel } | Endpoint::Output { channel }
                | Endpoint::EffectIn { channel, .. } | Endpoint::EffectOut { channel, .. } => channel,
                _ => unreachable!(),
            };
            if *slot == channel { return false; }
            *slot -= usize::from(*slot > channel);
            true
        };
        profile.wires.retain_mut(|w| shift(&mut w.from) && shift(&mut w.to));
    }
    Ok(())
}

fn place(model: &mut Model, node: Node, position: &Value) -> Result<(), String> {
    let (x, y): (f32, f32) = (field(position, "x")?, field(position, "y")?);
    if !x.is_finite() || !y.is_finite() { return Err("节点位置必须是有限坐标。".into()); }
    model.set_position(node, x, y);
    Ok(())
}

fn remove_node(model: &mut Model, node: Node) {
    match node {
        Node::Source(i) => model.remove_source(i),
        Node::Monitor(i) => model.remove_monitor(i),
        Node::Effect(id) => model.remove_effect(id),
        Node::Plugin(id) => model.remove_plugin_node(id),
        Node::Bus => model.remove_bus(),
    }
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct NodePatch {
    name: Option<String>,
    volume: Option<f32>,
    muted: Option<bool>,
    enabled: Option<bool>,
    bypass: Option<bool>,
    stages: Option<Vec<Stage>>,
    voice_changer: Option<VoiceChangerConfig>,
}

fn update_node(model: &mut Model, node: Node, patch: NodePatch) -> Result<(), String> {
    let NodePatch {
        name,
        volume,
        muted,
        enabled,
        bypass,
        stages,
        voice_changer,
    } = patch;
    let profile = &mut **model;
    let bus = match node {
        Node::Bus => Some((&mut profile.bus_name, &mut profile.volume, &mut profile.muted)),
        Node::Effect(id) => match &mut profile.effects.iter_mut().find(|e| e.id == id).unwrap().kind {
            EffectKind::Mix { name, volume, muted, .. } => Some((name, volume, muted)),
            _ => None,
        },
        _ => None,
    };
    if let Some((label, gain, mute)) = bus {
        if enabled.is_some() || bypass.is_some() || stages.is_some() || voice_changer.is_some() { return Err("混音总线只接受名称、增益和静音。".into()); }
        if let Some(value) = name { *label = crate::model::checked_name(&value)?.to_owned(); }
        if let Some(value) = volume {
            if !crate::model::valid_gain(value) { return Err("节点增益须在静音到 +24 dB 之间。".into()); }
            *gain = value;
        }
        if let Some(value) = muted { *mute = value; }
        return Ok(());
    }
    if name.is_some() { return Err("仅混音总线支持此重命名操作。".into()); }
    if let Node::Plugin(id) = node {
        let plugin = model.plugins.iter_mut().find(|p| p.id == id).unwrap();
        if voice_changer.is_some() {
            return Err("只有 RVC 实时变声节点支持变声参数。".into());
        }
        if plugin.runtime.is_processor() {
            if volume.is_some() || muted.is_some() || enabled.is_some() {
                return Err("处理与分析扩展只接受旁通和效果参数。".into());
            }
            if let Some(value) = bypass { plugin.bypass = value; }
            if let Some(stages) = stages {
                if plugin.runtime != PluginRuntime::Stages || stages.len() != plugin.stages.len()
                    || stages.iter().zip(&plugin.stages).any(|(new, old)| !new.valid() || std::mem::discriminant(old) != std::mem::discriminant(new)) {
                    return Err("扩展效果类型或参数不受支持。".into());
                }
                plugin.stages = stages;
            }
        } else {
            if bypass.is_some() || stages.is_some() { return Err("此扩展使用设备或网络参数。".into()); }
            if let Some(value) = volume {
                if !crate::model::valid_gain(value) { return Err("节点增益须在静音到 +24 dB 之间。".into()); }
                plugin.volume = value;
            }
            if let Some(value) = muted { plugin.muted = value; }
            if let Some(value) = enabled { plugin.enabled = value; }
        }
        plugin.sync_parameters()?;
        if !plugin.valid() { return Err("节点设置超出扩展支持范围。".into()); }
        return Ok(());
    }
    if let Node::Effect(id) = node {
        if volume.is_some() || muted.is_some() || enabled.is_some() {
            return Err("效果节点只接受旁通和效果参数。".into());
        }
        let effect = model.effects.iter_mut().find(|e| e.id == id).unwrap();
        if let Some(v) = bypass {
            effect.bypass = v;
        }
        if let Some(new) = stages {
            match &mut effect.kind {
                EffectKind::Builtin(old)
                    if new.len() == 1
                        && new[0].valid()
                        && std::mem::discriminant(old) == std::mem::discriminant(&new[0]) =>
                {
                    *old = new.into_iter().next().unwrap()
                }
                EffectKind::Extension { id, name, stages }
                    if profile::valid_extension(id, name, &new) =>
                {
                    *stages = new
                }
                _ => return Err("效果类型或参数不受支持。".into()),
            }
        }
        if let Some(config) = voice_changer {
            match &mut effect.kind {
                EffectKind::VoiceChanger(old) if config.valid() => *old = config,
                EffectKind::VoiceChanger(_) => return Err("RVC 变声参数超出支持范围。".into()),
                _ => return Err("只有 RVC 实时变声节点支持变声参数。".into()),
            }
        }
    } else {
        if bypass.is_some() || stages.is_some() || voice_changer.is_some() {
            return Err("此节点没有效果参数。".into());
        }
        if let Node::Monitor(i) = node {
            if enabled == Some(true) && !model.monitors[i].enabled {
                if let Some(recorder) = model.recorders.get(&model.monitors[i].id) {
                    media::check_recording_ready(model.id, &model.monitors[i].id, &recorder.path)?;
                    recorder.check_destination()?;
                }
            }
        }
        let profile = &mut **model;
        let (gain, mute, on) = match node {
            Node::Source(i) => {
                let n = &mut profile.sources[i];
                (&mut n.volume, &mut n.muted, Some(&mut n.enabled))
            }
            Node::Monitor(i) => {
                let n = &mut profile.monitors[i];
                (&mut n.volume, &mut n.muted, Some(&mut n.enabled))
            }
            Node::Bus => (&mut profile.volume, &mut profile.muted, None),
            Node::Effect(_) | Node::Plugin(_) => unreachable!(),
        };
        if let Some(v) = volume {
            if !crate::model::valid_gain(v) {
                return Err("节点增益须在静音到 +24 dB 之间。".into());
            }
            *gain = v;
        }
        if let Some(v) = muted {
            *mute = v;
        }
        if let Some(v) = enabled {
            *on.ok_or("主输出通过方案的启动和停止控制。")? = v;
        }
    }
    Ok(())
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct DevicePatch {
    name: Option<String>,
    enabled: Option<bool>,
    channels: Option<usize>,
    format: Option<DeviceFormat>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceFormat {
    sample_rate: u32,
    buffer_frames: u32,
}

fn device_edit(model: &mut Model, op: &str, req: &Value) -> Result<(), String> {
    let create = op == "device.create";
    let id = if create {
        model.add_device().ok_or("虚拟设备数量已达上限。")?
    } else {
        field(req, "id")?
    };
    let mut device: VirtualDevice = model
        .devices
        .iter()
        .find(|d| d.id == id)
        .cloned()
        .ok_or("虚拟设备不存在。")?;
    if op == "device.delete" {
        model.remove_device(id);
        return Ok(());
    }
    let patch: DevicePatch = if create {
        optional(req, "patch")?.unwrap_or_default()
    } else {
        field(req, "patch")?
    };
    if let Some(v) = patch.name {
        device.name = v;
    }
    if let Some(v) = patch.enabled {
        device.enabled = v;
    }
    if let Some(v) = patch.channels {
        device.channels = v;
    }
    if let Some(v) = patch.format {
        device.format = Format {
            sample_rate: v.sample_rate,
            buffer_frames: v.buffer_frames,
        };
    }
    model.update_device(&device).map_err(str::to_owned)
}
