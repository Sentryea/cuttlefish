use super::library;
use crate::audio::{self, Shared, StreamInfo, StreamState, Target};
use crate::model::{Profile, SourceKind, VirtualDevice};
use crate::profile::{Endpoint, Node};
use crate::{runtime, virtual_audio};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

fn source_type(kind: &SourceKind) -> &'static str {
    match kind {
        SourceKind::Device => "device",
        SourceKind::PassThru => "passthru",
        SourceKind::Application => "application",
    }
}

fn node_id(p: &Profile, node: Node) -> String {
    // Sources and monitors in Boards.ron use positional wire indices. Expose their
    // actual identities so removing tile 0 does not rename all the other tiles.
    let (id, duplicate) = match node {
        Node::Bus => return "bus".into(),
        Node::Effect(id) => return format!("effect:{id}"),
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
        return Ok(Node::Bus);
    }
    (0..p.sources.len())
        .map(Node::Source)
        .chain((0..p.monitors.len()).map(Node::Monitor))
        .chain(p.effects.iter().map(|e| Node::Effect(e.id)))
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
    let mut nodes = vec![
        json!({"id":"bus","kind":"bus","name":"主输出","channels":p.out_channels,"channel_names":p.out_names,
        "muted":p.muted,"volume":p.volume,"position":pos(Node::Bus)}),
    ];
    nodes.extend(p.sources.iter().enumerate().map(|(i,s)| json!({"id":node_id(p,Node::Source(i)),"kind":"source","source_kind":source_type(&s.kind),"uid":s.id,
        "name":s.name,"channels":s.channels,"enabled":s.enabled,"format":s.format,"volume":s.volume,"muted":s.muted,"position":pos(Node::Source(i))})));
    nodes.extend(p.monitors.iter().enumerate().map(|(i,m)| json!({"id":node_id(p,Node::Monitor(i)),"kind":"monitor","uid":m.id,
        "name":m.name,"channels":m.channels,"enabled":m.enabled,"format":m.format,"volume":m.volume,"muted":m.muted,"position":pos(Node::Monitor(i))})));
    nodes.extend(p.effects.iter().map(|e| {
        let (kind,id,stages) = library::describe(&e.kind);
        json!({"id":node_id(p,Node::Effect(e.id)),"kind":"effect","effect_kind":kind,"plugin_id":id,"name":e.kind.name(),
            "channels":e.channels,"bypass":e.bypass,"stages":stages,"position":pos(Node::Effect(e.id))})
    }));
    let wires: Vec<_> = p
        .wires
        .iter()
        .map(|w| json!({"from":Port::new(p,w.from),"to":Port::new(p,w.to)}))
        .collect();
    json!({"id":p.id,"name":p.name,"enabled":p.enabled,"device_id":p.device_id,"nodes":nodes,"wires":wires})
}

pub(super) fn telemetry(
    p: &Profile,
    devices: &[VirtualDevice],
    snapshot: &runtime::Snapshot,
    publish: bool,
) -> Value {
    let idle = Shared::default();
    let audio = snapshot
        .profiles
        .get(&p.id)
        .filter(|s| p.enabled && s.scope == p.id)
        .unwrap_or(&idle);
    let device = devices.iter().find(|d| Some(d.id) == p.device_id);
    let bridge = |target: &Option<Target>| match (target, device) {
        (
            Some(Target::Virtual {
                id,
                channels,
                format,
            }),
            Some(d),
        ) => *id == d.id && *channels == d.channels && *format == d.format && d.enabled,
        _ => false,
    };
    let mut streams = Vec::new();
    for (i, s) in p.sources.iter().enumerate() {
        let info = audio.sources.get(i).filter(|x| {
            s.enabled
                && match s.kind {
                    SourceKind::Device => {
                        matches!(&x.target,Some(Target::Device(id)) if *id == s.id)
                    }
                    SourceKind::Application => {
                        matches!(&x.target,Some(Target::Application(id)) if *id == s.id)
                    }
                    SourceKind::PassThru => bridge(&x.target),
                }
        });
        streams.push(stream(
            info,
            Some(node_id(p, Node::Source(i))),
            &s.name,
            "source",
        ));
    }
    for (i, m) in p.monitors.iter().enumerate() {
        let info = audio
            .monitors
            .get(i)
            .filter(|x| m.enabled && matches!(&x.target,Some(Target::Device(id)) if *id == m.id));
        streams.push(stream(
            info,
            Some(node_id(p, Node::Monitor(i))),
            &m.name,
            "monitor",
        ));
    }
    if let Some(d) = device {
        streams.push(stream(
            audio
                .monitors
                .get(p.monitors.len())
                .filter(|x| bridge(&x.target)),
            None,
            &d.name,
            "virtual",
        ));
    }
    let report = &audio.telemetry;
    let channels: Vec<_> = report
        .channels
        .iter()
        .take(p.out_channels)
        .map(|c| json!({"wave":c.wave,"peak":c.peak,"rms":c.rms,"clips":c.clips}))
        .collect();
    let errors: Vec<_> = audio
        .effect_errors
        .iter()
        .filter(|e| {
            p.effects
                .iter()
                .any(|effect| effect.id == e.id && !effect.bypass)
        })
        .map(|e| json!({"node":node_id(p,Node::Effect(e.id)),"error":e.error}))
        .collect();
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
            let (status, error) = match status {
                Checking => ("checking", None),
                Ready => ("ready", None),
                Disabled => ("disabled", None),
                Unavailable => ("unavailable", None),
                Failed(e) => ("failed", Some(e)),
            };
            json!({"id":d.id,"status":status,"error":error})
        })
        .collect();
    json!({"profile_id":p.id,"sample_rate":audio::ENGINE_RATE as u32,"bin_frames":audio::WAVE_BIN_FRAMES,"max_bins":audio::WAVE_BINS,
        "frames":report.frames,"channels":channels,"bus":&audio.bus[..audio.bus.len().min(p.out_channels)],"streams":streams,"effect_errors":errors,
        "device_statuses":statuses,"adjustable_format":snapshot.adjustable_format})
}

fn stream(info: Option<&StreamInfo>, node: Option<String>, name: &str, direction: &str) -> Value {
    let idle = StreamInfo::default();
    let i = info.unwrap_or(&idle);
    let state = match i.state {
        StreamState::Idle => "idle",
        StreamState::Running => "running",
        StreamState::Failed => "failed",
    };
    json!({"node":node,"name":name,"direction":direction,"state":state,"error":i.error,"frames":i.frames,"dropouts":i.dropouts,
        "levels":i.levels,"sample_rate":i.sample_rate,"buffer_frames":i.buffer_frames,"channels":i.channels})
}
