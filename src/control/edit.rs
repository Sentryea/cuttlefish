//! Apply a command to a private candidate model. Only `profile.select`, create,
//! duplicate and deleting the selected profile change the editor's active ID.

use super::library::Library;
use super::view::{resolve_node, Port};
use super::{field, optional};
use crate::model::{Model, VirtualDevice, MAX_CHANNELS};
use crate::profile::{self, EffectKind, Node, Stage};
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
) -> Result<(), String> {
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
        let path = path.canonicalize().map_err(|e| e.to_string())?;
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
        "profile.rename" => model.rename_profile(field(req, "name")?)?,
        "profile.bind" => {
            let id: Option<u64> = field(req, "device_id")?;
            if id.is_some_and(|id| !model.devices.iter().any(|d| d.id == id)) {
                return Err("虚拟设备不存在。".into());
            }
            model.bind_device(id);
        }
        "canvas.reset" => model.placements.clear(),
        "bus.resize" | "bus.channel.remove" => {
            if model.device_id.is_some() {
                return Err("请在绑定的虚拟设备上调整通道数。".into());
            }
            if op == "bus.resize" {
                let width = field(req, "channels")?;
                if !(1..=MAX_CHANNELS).contains(&width) {
                    return Err("总线通道数必须在 1–32 之间。".into());
                }
                model.set_out_channels(width);
            } else {
                let channel = field(req, "channel")?;
                if channel >= model.out_channels || model.out_channels == 1 {
                    return Err("不能移除此通道。".into());
                }
                model.remove_channel(channel);
            }
        }
        "bus.channel.rename" => {
            let channel: usize = field(req, "channel")?;
            let name: &str = field(req, "name")?;
            if name.chars().count() > 64 || name.chars().any(char::is_control) {
                return Err("通道名称最多 64 个字符，不能含有控制字符。".into());
            }
            *model.out_names.get_mut(channel).ok_or("通道不存在。")? = name.into();
        }
        "source.add" => {
            let added = match field::<&str>(req, "source_kind")? {
                "passthru" if model.device_id.is_some() => model.add_passthru(),
                "passthru" => return Err("先为方案绑定虚拟设备，再添加 Pass-Thru。".into()),
                "device" => {
                    let uid: &str = field(req, "uid")?;
                    let input = model
                        .available_sources
                        .iter()
                        .find(|d| d.id == uid)
                        .cloned()
                        .ok_or("输入设备不存在，请刷新设备列表。")?;
                    model.add_source(&input, true)
                }
                "application" => {
                    let uid: &str = field(req, "uid")?;
                    let app = apps
                        .iter()
                        .find(|a| a.id == uid)
                        .ok_or("应用不存在，请刷新设备列表。")?;
                    model.add_application(&app.id, &app.name)
                }
                _ => return Err("未知的输入类型。".into()),
            };
            if !added {
                return Err("此输入已在方案中。".into());
            }
        }
        "monitor.add" => {
            let uid: &str = field(req, "uid")?;
            let output = model
                .available_monitors
                .iter()
                .find(|d| d.id == uid)
                .cloned()
                .ok_or("监听设备不存在，请刷新设备列表。")?;
            if !model.add_monitor(&output, 1.0, false) {
                return Err("此监听已在方案中。".into());
            }
        }
        "effect.add" => {
            let kind = plugins.effect(field(req, "plugin_id")?)?;
            let channels = optional(req, "channels")?.unwrap_or_else(|| {
                if matches!(kind, EffectKind::Vst3 { .. }) {
                    model.out_channels.min(2)
                } else {
                    model.out_channels
                }
            });
            let insert = optional(req, "insert_before_bus")?.unwrap_or(true);
            if model.add_effect(kind, channels, insert).is_none() {
                return Err("效果数量或通道数超出支持范围。".into());
            }
        }
        "node.update" | "node.move" | "node.remove" => {
            let node = resolve_node(model, field(req, "node")?)?;
            match op {
                "node.update" => update_node(model, node, field(req, "patch")?)?,
                "node.move" => {
                    let pos = &req["position"];
                    let (x, y): (f32, f32) = (field(pos, "x")?, field(pos, "y")?);
                    if !x.is_finite() || !y.is_finite() {
                        return Err("节点位置必须是有限坐标。".into());
                    }
                    model.set_position(node, x, y);
                }
                _ => match node {
                    Node::Source(i) => model.remove_source(i),
                    Node::Monitor(i) => model.remove_monitor(i),
                    Node::Effect(id) => model.remove_effect(id),
                    Node::Bus => return Err("不能移除主输出。".into()),
                },
            }
        }
        "wire.connect" | "wire.disconnect" => {
            let from = field::<Port>(req, "from")?.endpoint(model, true)?;
            let to = field::<Port>(req, "to")?.endpoint(model, false)?;
            if op == "wire.connect" {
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
    if let Some(index) = model.profiles.iter().position(|p| p.id == active_id) {
        model.select_profile(index);
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NodePatch {
    volume: Option<f32>,
    muted: Option<bool>,
    enabled: Option<bool>,
    bypass: Option<bool>,
    stages: Option<Vec<Stage>>,
}

fn update_node(model: &mut Model, node: Node, patch: NodePatch) -> Result<(), String> {
    let NodePatch {
        volume,
        muted,
        enabled,
        bypass,
        stages,
    } = patch;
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
    } else {
        if bypass.is_some() || stages.is_some() {
            return Err("此节点没有效果参数。".into());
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
            Node::Effect(_) => unreachable!(),
        };
        if let Some(v) = volume {
            if !(0.0..=1.0).contains(&v) {
                return Err("增益必须在 0 到 1 之间。".into());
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
