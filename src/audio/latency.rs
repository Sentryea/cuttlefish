//! A software buffering budget, not an acoustic or hardware round-trip reading.
//! Ring targets include sinc lookahead; it must not be added a second time.
use super::{Graph, Shared, StreamInfo, StreamState, Target};
use crate::profile::{self, EffectKind, Endpoint, Node, Stage};
use std::collections::HashMap;

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct StreamBuffer {
    /// One observed maximum callback period, as a callback-phase budget.
    pub callback_ms: f64,
    /// The elastic buffer's actual steady-state target, including lookahead.
    pub ring_ms: f64,
    /// A subset of ring_ms, supplied for explanation only.
    pub lookahead_ms: f64,
    pub extra_ms: f64,
    pub unknowns: Vec<&'static str>,
}

impl StreamBuffer {
    fn total(&self) -> f64 {
        self.callback_ms + self.ring_ms + self.extra_ms
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unknown {
    pub node: Node,
    pub reason: &'static str,
}

#[derive(Clone, Debug)]
pub struct EffectLatency {
    pub id: u64,
    pub frames: Option<u64>,
    pub unknown: Option<&'static str>,
}

#[derive(Clone, Debug)]
pub struct Report {
    /// Guard positional stream indices while a saved edit is reaching the mixer.
    /// This is internal provenance, not a serialized protocol field.
    pub graph: Option<Graph>,
    pub sample_rate: u32,
    pub status: &'static str,
    pub total_ms: Option<f64>,
    pub known_ms: Option<f64>,
    pub input_ms: f64,
    pub nodes_ms: f64,
    pub output_ms: f64,
    pub scheduling_ms: f64,
    pub path: Vec<Node>,
    pub unknowns: Vec<Unknown>,
    pub exclusions: Vec<&'static str>,
}

impl Default for Report {
    fn default() -> Self {
        Self {
            graph: None,
            sample_rate: 0,
            status: "idle",
            total_ms: None,
            known_ms: None,
            input_ms: 0.0,
            nodes_ms: 0.0,
            output_ms: 0.0,
            scheduling_ms: 0.0,
            path: Vec::new(),
            unknowns: Vec::new(),
            exclusions: Vec::new(),
        }
    }
}

#[derive(Clone, Default)]
struct Path {
    input: f64,
    nodes: f64,
    output: f64,
    scheduling: f64,
    path: Vec<Node>,
    unknowns: Vec<Unknown>,
    exclusions: Vec<&'static str>,
}
impl Path {
    fn total(&self) -> f64 {
        self.input + self.nodes + self.output + self.scheduling
    }
    fn issue(&mut self, node: Node, reason: &'static str) {
        let issue = Unknown { node, reason };
        if !self.unknowns.contains(&issue) {
            self.unknowns.push(issue);
        }
    }
    fn exclude(&mut self, reason: &'static str) {
        if !self.exclusions.contains(&reason) {
            self.exclusions.push(reason);
        }
    }
    fn append(&mut self, node: Node) {
        if self.path.last() != Some(&node) {
            self.path.push(node);
        }
    }
}

/// Retain the longest subtotal and the coverage of *every* merged branch.
/// An unmeasured shorter branch may ultimately be the longest one.
fn merge(into: &mut Option<Path>, mut candidate: Path) {
    let Some(current) = into else {
        *into = Some(candidate);
        return;
    };
    if candidate.total() > current.total() {
        std::mem::swap(current, &mut candidate);
    }
    for issue in candidate.unknowns {
        if !current.unknowns.contains(&issue) {
            current.unknowns.push(issue);
        }
    }
    for exclusion in candidate.exclusions {
        current.exclude(exclusion);
    }
}

fn stream(path: &mut Path, info: Option<&StreamInfo>, node: Node, input: bool) {
    path.append(node);
    let Some(info) = info else {
        path.issue(node, "stream-unavailable");
        return;
    };
    if info.state != StreamState::Running {
        path.issue(
            node,
            match info.state {
                StreamState::Failed => "stream-failed",
                _ if info.target.is_none() => "stream-unavailable",
                _ => "stream-not-ready",
            },
        );
        return;
    }
    match info.target {
        Some(Target::MediaInput { .. } | Target::MediaOutput { .. }) => {
            // Decode-ahead does not delay the file's sample timeline; async
            // encoding does not delay the timeline accepted by the recorder.
            path.exclude("file-codec-and-storage");
        }
        _ => {
            let Some(buffer) = &info.latency else {
                path.issue(node, "callback-unobserved");
                return;
            };
            if input {
                path.input += buffer.total();
            } else {
                path.output += buffer.total();
            }
            for &reason in &buffer.unknowns {
                path.issue(node, reason);
            }
            if matches!(info.target, Some(Target::Network { .. })) {
                path.exclude("network-transit-and-remote-endpoint");
            } else {
                path.exclude("device-and-system-queues");
            }
        }
    }
}

fn crosses_channels(kind: &EffectKind) -> bool {
    match kind {
        EffectKind::Builtin(Stage::Reverb { mix, .. }) => *mix > 0.0,
        EffectKind::Extension { stages, .. } => stages
            .iter()
            .any(|s| matches!(s,Stage::Reverb { mix, .. } if *mix > 0.0)),
        EffectKind::Vst3 { .. } | EffectKind::Hosted { .. } => true,
        _ => false,
    }
}

/// Channel-aware longest source→sink path. Bus channels are independent, as
/// are per-channel stages; sidechain cables never become program-audio paths.
pub fn estimate(
    graph: &Graph,
    shared: &Shared,
    effects: &[EffectLatency],
    rate: u32,
    scheduling_ms: f64,
) -> Report {
    let mut values: HashMap<(Node, usize), Path> = HashMap::new();
    for wire in &graph.wires {
        if let Endpoint::Source { device, channel } = wire.from {
            values
                .entry((Node::Source(device), channel))
                .or_insert_with(|| {
                    let mut path = Path {
                        scheduling: scheduling_ms,
                        ..Default::default()
                    };
                    stream(
                        &mut path,
                        shared.sources.get(device),
                        Node::Source(device),
                        true,
                    );
                    if shared
                        .sources
                        .get(device)
                        .and_then(|info| info.channels)
                        .is_some_and(|width| channel >= width)
                    {
                        path.issue(Node::Source(device), "stream-unavailable");
                    }
                    path
                });
        }
    }
    let Some(order) = profile::execution_order(&graph.effects, &graph.wires) else {
        return Report {
            graph: Some(graph.clone()),
            sample_rate: rate,
            status: "partial",
            ..Default::default()
        };
    };
    for node in order {
        let effect = match node {
            Node::Effect(id) => graph.effects.iter().find(|e| e.id == id),
            _ => None,
        };
        let width = effect.map_or(graph.out_channels, |e| e.channels);
        let cross = effect.is_some_and(|e| !e.bypass && crosses_channels(&e.kind));
        for channel in 0..width {
            let mut result = None;
            for wire in graph
                .wires
                .iter()
                .filter(|w| w.to.node() == node && w.to.channel() < width)
            {
                let incoming = wire.to.channel();
                let relevant = if cross {
                    // Built-in reverb mixes stereo pairs; third-party plugins
                    // may mix all channels in their negotiated main layout.
                    effect.is_some_and(|e| {
                        matches!(e.kind, EffectKind::Vst3 { .. } | EffectKind::Hosted { .. })
                    }) || incoming / 2 == channel / 2
                } else {
                    incoming == channel
                };
                if relevant {
                    if let Some(path) = values.get(&(wire.from.node(), wire.from.channel())) {
                        merge(&mut result, path.clone());
                    }
                }
            }
            // Native Fx classes can generate audio without an upstream input;
            // Flow deliberately executes an instance wired to a sink. Its
            // processing/output budget still exists on an output-only plan.
            if result.is_none()
                && effect.is_some_and(|e| {
                    !e.bypass
                        && matches!(e.kind, EffectKind::Vst3 { .. } | EffectKind::Hosted { .. })
                })
                && !graph
                    .wires
                    .iter()
                    .any(|w| w.to.node() == node && w.to.channel() < width)
                && graph.wires.iter().any(|w| w.from.node() == node)
            {
                result = Some(Path {
                    scheduling: scheduling_ms,
                    ..Default::default()
                });
            }
            if let Some(mut path) = result {
                path.append(node);
                if let Some(effect) = effect {
                    if !effect.bypass {
                        path.exclude("effect-tail-and-frequency-dependent-phase");
                        match effects.iter().find(|e| e.id == effect.id) {
                            Some(delay) => {
                                if let Some(frames) = delay.frames {
                                    path.nodes += frames as f64 * 1000.0 / f64::from(rate);
                                }
                                if let Some(reason) = delay.unknown {
                                    path.issue(node, reason);
                                }
                            }
                            None => path.issue(node, "processor-not-ready"),
                        }
                    }
                }
                values.insert((node, channel), path);
            }
        }
    }
    let mut longest = None;
    for wire in &graph.wires {
        let Endpoint::Monitor { device, channel } = wire.to else {
            continue;
        };
        let info = shared.monitors.get(device);
        if let Some(mut path) = values
            .get(&(wire.from.node(), wire.from.channel()))
            .cloned()
        {
            stream(&mut path, info, Node::Monitor(device), false);
            if info
                .and_then(|i| i.channels)
                .is_some_and(|width| channel >= width)
            {
                path.issue(Node::Monitor(device), "stream-unavailable");
            }
            merge(&mut longest, path);
        }
    }
    let Some(path) = longest else {
        return Report {
            graph: Some(graph.clone()),
            sample_rate: rate,
            status: "no-path",
            ..Default::default()
        };
    };
    let total = path.total();
    let status = if path.unknowns.is_empty() {
        "estimated"
    } else if path.unknowns.iter().all(|i| {
        matches!(
            i.reason,
            "stream-not-ready"
                | "callback-unobserved"
                | "processor-not-ready"
                | "network-packets-unobserved"
        )
    }) {
        "warming-up"
    } else {
        "partial"
    };
    Report {
        graph: Some(graph.clone()),
        sample_rate: rate,
        status,
        total_ms: path.unknowns.is_empty().then_some(total),
        known_ms: Some(total),
        input_ms: path.input,
        nodes_ms: path.nodes,
        output_ms: path.output,
        scheduling_ms: path.scheduling,
        path: path.path,
        unknowns: path.unknowns,
        exclusions: path.exclusions,
    }
}

#[cfg(test)]
mod tests;
