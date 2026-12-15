use super::{field, optional};
use crate::model::{checked_name, DeviceSlot, Model, Profile, MAX_PROFILES, START_MONITOR_VOLUME};
use crate::profile::{EffectKind, Endpoint, Stage};
use serde_json::Value;

pub(super) fn effect<'a>(
    p: &'a Profile,
    req: &Value,
) -> Result<&'a crate::profile::Effect, String> {
    let crate::profile::Node::Effect(id) = super::view::resolve_node(p, field(req, "node")?)?
    else {
        return Err("请选择效果节点。".into());
    };
    p.effects
        .iter()
        .find(|e| e.id == id)
        .ok_or_else(|| "效果节点不存在。".into())
}

/// A preset stores a patch, not ownership of a live endpoint or a command to start audio.
pub fn edit(
    presets: &mut Vec<Profile>,
    model: &mut Model,
    op: &str,
    req: &Value,
    apps: &[crate::virtual_audio::Application],
) -> Result<(), String> {
    match op {
        "preset.save" => {
            let id: u64 = field(req, "id")?;
            let name = checked_name(field(req, "name")?)?;
            if presets.iter().any(|p| p.name == name) {
                return Err("已有同名预设。".into());
            }
            if presets.len() >= MAX_PROFILES {
                return Err("预设数量已达上限。".into());
            }
            let mut preset = model
                .profiles
                .iter()
                .find(|p| p.id == id)
                .ok_or("方案不存在。")?
                .clone();
            preset.name = name.to_owned();
            preset.enabled = false;
            preset.device_id = None;
            presets.push(preset);
        }
        "preset.delete" => {
            let name: &str = field(req, "preset")?;
            let i = presets
                .iter()
                .position(|p| p.name == name)
                .ok_or("预设不存在。")?;
            presets.remove(i);
        }
        "preset.create" => {
            if !model.add_profile(false) {
                return Err("方案数量已达上限。".into());
            }
            if let Some(name) = optional(req, "name")? {
                model.rename_profile(name)?;
            }
            if let Some(saved) = optional::<&str>(req, "preset")? {
                let mut p = presets
                    .iter()
                    .find(|p| p.name == saved)
                    .ok_or("预设不存在。")?
                    .clone();
                p.id = model.id;
                p.name.clone_from(&model.name);
                for device in &model.devices { p.refresh_virtual_io(device); }
                **model = p;
            } else {
                create_template(model, req, apps)?;
            }
        }
        _ => unreachable!(),
    }
    Ok(())
}

/// First build the program (app) branch, then add the microphone. The detector
/// is a dedicated input; a key signal must never leak into the program channels.
fn create_template(
    m: &mut Model,
    req: &Value,
    apps: &[crate::virtual_audio::Application],
) -> Result<(), String> {
    let template = field::<&str>(req, "template")?;
    if template == "game-voice-isolation" {
        return game_voice(m, req, apps);
    }
    m.bus_present = true;
    let mut detector = None;
    if matches!(
        template,
        "safe-game-audio" | "voice-ducking" | "full-voice-and-ducking"
    ) {
        let app_id: &str = field(req, "application")?;
        let app = apps
            .iter()
            .find(|a| a.id == app_id)
            .ok_or("请选择正在播放的应用。")?;
        m.add_application(&app.id, &app.name);
        if template != "safe-game-audio" {
            detector = Some(insert(
                m,
                Stage::Compressor {
                    threshold_db: -35.,
                    ratio: 5.,
                    attack_ms: 15.,
                    release_ms: 450.,
                    knee_db: 0.,
                    makeup_db: 0.,
                },
            )?);
        }
        if template != "voice-ducking" {
            insert(
                m,
                Stage::Limiter {
                    ceiling_db: -1.,
                    lookahead_ms: 5.,
                    release_ms: 100.,
                },
            )?;
        }
    }
    if template != "safe-game-audio" {
        let uid: &str = field(req, "input")?;
        let mic = m.sources.len();
        m.add_io(DeviceSlot::Input, Some(uid), apps)?;
        match template {
            "voice" => {
                insert(m, Stage::HighPass { hz: 85. })?;
                insert(
                    m,
                    Stage::PeakEq {
                        hz: 280.,
                        db: -3.,
                        q: 0.9,
                    },
                )?;
            }
            "clean-mic" => {
                insert(
                    m,
                    Stage::Declick {
                        sensitivity: 0.5,
                        max_width_ms: 2.,
                    },
                )?;
                insert(
                    m,
                    Stage::NoiseGate {
                        threshold_db: -40.,
                        range_db: -40.,
                        attack_ms: 1.,
                        hold_ms: 50.,
                        release_ms: 200.,
                    },
                )?;
            }
            "push-to-talk" => {
                insert(m, Stage::Mute { muted: true })?;
            }
            "swap" if m.sources[mic].channels >= 2 => {
                m.wires.clear();
                for ch in 0..2 {
                    m.connect(
                        Endpoint::Source {
                            device: mic,
                            channel: ch,
                        },
                        Endpoint::OutputIn { channel: 1 - ch },
                    );
                }
            }
            "swap" => return Err("左右互换需要双通道输入。".into()),
            "voice-ducking" | "full-voice-and-ducking" => {
                let stage = if template == "voice-ducking" {
                    Stage::Mute { muted: false }
                } else {
                    Stage::NoiseSuppressor {
                        attenuation_limit_db: 24.,
                    }
                };
                let voice = m
                    .add_effect(EffectKind::Builtin(stage), 2, false)
                    .ok_or("无法创建人声支路。")?;
                for w in &mut m.wires {
                    if matches!(w.from, Endpoint::Source { device, .. } if device == mic) {
                        w.to = Endpoint::EffectIn {
                            id: voice,
                            channel: w.to.channel(),
                        };
                    }
                }
                for channel in 0..2 {
                    m.connect(
                        Endpoint::EffectOut { id: voice, channel },
                        Endpoint::OutputIn { channel },
                    );
                }
                if !m.connect(
                    Endpoint::EffectOut {
                        id: voice,
                        channel: 0,
                    },
                    Endpoint::EffectIn {
                        id: detector.unwrap(),
                        channel: 2,
                    },
                ) {
                    return Err("无法连接人声侧链。".into());
                }
            }
            _ => return Err("未知的接线模板。".into()),
        }
    }
    if let Some(uid) = optional::<&str>(req, "output")? {
        let output = m.monitors.len();
        m.add_io(DeviceSlot::Output, Some(uid), apps)?;
        m.monitors[output].volume = START_MONITOR_VOLUME;
    }
    Ok(())
}
fn insert(m: &mut Model, s: Stage) -> Result<u64, String> {
    m.add_effect(EffectKind::Builtin(s), 2, true)
        .ok_or_else(|| "无法创建效果链。".into())
}

/// Route an actual playback endpoint, not a process loopback (which would also
/// keep playing through its original destination). Never enable the mix bus.
fn game_voice(
    m: &mut Model,
    req: &Value,
    apps: &[crate::virtual_audio::Application],
) -> Result<(), String> {
    let playback: &str = field(req, "playback")?;
    let game_mic: &str = field(req, "gameMic")?;
    let input: &str = field(req, "input")?;
    let output: &str = field(req, "output")?;
    if playback == game_mic
        || ![playback, game_mic].iter().all(|&uid| {
            m.devices.iter().any(|d| d.enabled && d.io_uid() == uid)
        })
    {
        return Err("请选择两个不同且已启用的虚拟设备。".into());
    }
    if [input, output].iter().any(|uid| {
        uid.starts_with("cuttlefish:") || crate::audio::advanced_windows_device(uid)
    }) {
        return Err("请选择固定的系统麦克风和监听设备。".into());
    }

    for (device, (source, monitor)) in [(playback, output), (input, game_mic)].into_iter().enumerate() {
        m.add_io(DeviceSlot::Input, Some(source), apps)?;
        m.add_io(DeviceSlot::Output, Some(monitor), apps)?;
        let channels = m.sources[device].channels;
        for channel in 0..m.monitors[device].channels.min(2) {
            if !m.connect(
                Endpoint::Source { device, channel: if channels == 1 { 0 } else { channel } },
                Endpoint::Monitor { device, channel },
            ) {
                return Err("无法连接游戏语音支路。".into());
            }
        }
    }
    m.monitors[0].volume = START_MONITOR_VOLUME;
    Ok(())
}
