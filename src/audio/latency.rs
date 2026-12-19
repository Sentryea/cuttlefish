//! A software buffering budget, not an acoustic or hardware round-trip reading.
//! Ring targets include sinc lookahead; it must not be added a second time.
use super::{Graph, Shared, StreamInfo, StreamState, Target};
use crate::profile::{self, EffectKind, Endpoint, Node, Stage};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectLatency {
    pub id: u64,
    pub frames: Option<u64>,
    pub unknown: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RouteHop {
    pub node: Node,
    pub delay_ms: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RouteReport {
    pub status: &'static str,
    pub total_ms: Option<f64>,
    pub known_ms: f64,
    pub input_ms: f64,
    pub nodes_ms: f64,
    pub output_ms: f64,
    pub scheduling_ms: f64,
    pub path: Vec<Node>,
    pub hops: Vec<RouteHop>,
    pub unknowns: Vec<Unknown>,
    pub exclusions: Vec<&'static str>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Readings {
    pub graph: Option<Arc<Graph>>,
    pub rate: u32,
    pub effects: Vec<EffectLatency>,
    pub timed_outputs: Vec<bool>,
}

#[derive(Default)]
pub(super) struct Cache {
    readings: Readings,
    streams: Vec<(StreamState, Option<usize>, Option<StreamBuffer>)>,
    report: Report,
}

impl Cache {
    pub(super) fn resolve(&mut self, state: &Shared) -> Report {
        let current = &state.readings;
        if current.rate == 0 { return Report::default(); }
        let Some(graph) = &current.graph else { return Report::default() };
        let streams = || state.sources.iter().chain(&state.monitors);
        let unchanged = self.readings.graph.as_ref().is_some_and(|old| Arc::ptr_eq(old, graph))
            && self.readings.rate == current.rate
            && self.readings.effects == current.effects
            && self.readings.timed_outputs == current.timed_outputs
            && self.streams.len() == state.sources.len() + state.monitors.len()
            && streams().zip(&self.streams).all(|(stream, (state, channels, buffer))| {
                stream.state == *state && stream.channels == *channels && stream.latency == *buffer
            });
        if !unchanged {
            self.readings.clone_from(current);
            self.streams.clear();
            self.streams.extend(streams().map(|info| (info.state, info.channels, info.latency.clone())));
            self.report = estimate_by_output(graph, state, &current.effects, current.rate, |index| {
                if current.timed_outputs.get(index) == Some(&true) { super::TICK.as_secs_f64() * 1000.0 } else { 0.0 }
            });
        }
        self.report.clone()
    }
}

#[derive(Clone, Debug)]
pub struct Report {
    /// Guard positional stream indices while a saved edit is reaching the mixer.
    /// This is internal provenance, not a serialized protocol field.
    pub graph: Option<Arc<Graph>>,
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
    pub routes: Vec<RouteReport>,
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
            routes: Vec::new(),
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
    hops: Vec<RouteHop>,
    unknowns: Vec<Unknown>,
    exclusions: Vec<&'static str>,
}
impl Path {
    fn total(&self) -> f64 {
        self.input + self.nodes + self.output + self.scheduling
    }
    fn status(&self) -> &'static str {
        if self.unknowns.is_empty() {
            "estimated"
        } else if self.unknowns.iter().all(|i| {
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
        }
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
    fn append_hop(&mut self, node: Node, delay_ms: Option<f64>) {
        if self.path.last() != Some(&node) {
            self.path.push(node);
            self.hops.push(RouteHop { node, delay_ms });
        } else if let Some(last) = self.hops.last_mut() {
            last.delay_ms = match (last.delay_ms, delay_ms) {
                (Some(a), Some(b)) => Some(a + b),
                _ => None,
            };
        }
    }
    fn to_route_report(&self) -> RouteReport {
        let total = self.total();
        RouteReport {
            status: self.status(),
            total_ms: self.unknowns.is_empty().then_some(total),
            known_ms: total,
            input_ms: self.input,
            nodes_ms: self.nodes,
            output_ms: self.output,
            scheduling_ms: self.scheduling,
            path: self.path.clone(),
            hops: self.hops.clone(),
            unknowns: self.unknowns.clone(),
            exclusions: self.exclusions.clone(),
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
    let Some(info) = info else {
        path.append_hop(node, None);
        path.issue(node, "stream-unavailable");
        return;
    };
    if info.state != StreamState::Running {
        path.append_hop(node, None);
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
            path.append_hop(node, Some(0.0));
            path.exclude("file-codec-and-storage");
        }
        _ => {
            let Some(buffer) = &info.latency else {
                path.append_hop(node, None);
                path.issue(node, "callback-unobserved");
                return;
            };
            let delay = buffer.total();
            if input {
                path.input += delay;
            } else {
                path.output += delay;
            }
            path.append_hop(node, buffer.unknowns.is_empty().then_some(delay));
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
        EffectKind::Vst3 { .. } | EffectKind::Hosted { .. } | EffectKind::VoiceChanger(_) => true,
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
    estimate_by_output(graph, shared, effects, rate, |_| scheduling_ms)
}

fn estimate_by_output(
    graph: &Graph,
    shared: &Shared,
    effects: &[EffectLatency],
    rate: u32,
    scheduling: impl Fn(usize) -> f64,
) -> Report {
    const MAX_BRANCHES_PER_CHANNEL: usize = 32;
    const MAX_ROUTES: usize = 64;
    let mut values: HashMap<(Node, usize), Path> = HashMap::new();
    let mut branches: HashMap<(Node, usize), Vec<Path>> = HashMap::new();
    for wire in &graph.wires {
        if let Endpoint::Source { device, channel } = wire.from {
            values
                .entry((Node::Source(device), channel))
                .or_insert_with(|| {
                    let mut path = Path::default();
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
                        if let Some(last) = path.hops.last_mut() {
                            last.delay_ms = None;
                        }
                    }
                    path
                });
            if let Some(path) = values.get(&(Node::Source(device), channel)) {
                branches
                    .entry((Node::Source(device), channel))
                    .or_insert_with(|| vec![path.clone()]);
            }
        }
    }
    let Some(order) = profile::execution_order(&graph.effects, &graph.wires) else {
        return Report {
            graph: Some(Arc::new(graph.clone())),
            sample_rate: rate,
            status: "partial",
            ..Default::default()
        };
    };
    let apply_stage = |path: &mut Path, node: Node, effect: Option<&profile::Effect>| {
        if let Some(effect) = effect {
            if effect.bypass {
                path.append_hop(node, Some(0.0));
            } else {
                path.exclude("effect-tail-and-frequency-dependent-phase");
                match effects.iter().find(|e| e.id == effect.id) {
                    Some(delay) => {
                        let stage_ms = delay
                            .frames
                            .map(|frames| frames as f64 * 1000.0 / f64::from(rate));
                        if let Some(ms) = stage_ms {
                            path.nodes += ms;
                        }
                        if let Some(reason) = delay.unknown {
                            path.issue(node, reason);
                            path.append_hop(node, None);
                        } else {
                            path.append_hop(node, Some(stage_ms.unwrap_or(0.0)));
                        }
                    }
                    None => {
                        path.issue(node, "processor-not-ready");
                        path.append_hop(node, None);
                    }
                }
            }
        } else {
            path.append_hop(node, Some(0.0));
        }
    };
    let insert_branch = |list: &mut Vec<Path>, candidate: Path| {
        if let Some(existing) = list.iter_mut().find(|item| item.path == candidate.path) {
            if candidate.total() > existing.total() {
                *existing = candidate;
            } else {
                for issue in candidate.unknowns {
                    if !existing.unknowns.contains(&issue) {
                        existing.unknowns.push(issue);
                    }
                }
                for exclusion in candidate.exclusions {
                    existing.exclude(exclusion);
                }
            }
        } else if list.len() < MAX_BRANCHES_PER_CHANNEL {
            list.push(candidate);
        }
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
            let mut channel_branches: Vec<Path> = Vec::new();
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
                        matches!(e.kind, EffectKind::Vst3 { .. } | EffectKind::Hosted { .. } | EffectKind::VoiceChanger(_))
                    }) || incoming / 2 == channel / 2
                } else {
                    incoming == channel
                };
                if relevant {
                    if let Some(path) = values.get(&(wire.from.node(), wire.from.channel())) {
                        merge(&mut result, path.clone());
                    }
                    if let Some(upstream) = branches.get(&(wire.from.node(), wire.from.channel())) {
                        for path in upstream {
                            insert_branch(&mut channel_branches, path.clone());
                        }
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
                result = Some(Path::default());
                channel_branches.push(Path::default());
            }
            if let Some(mut path) = result {
                apply_stage(&mut path, node, effect);
                values.insert((node, channel), path);
            }
            if !channel_branches.is_empty() {
                for branch in &mut channel_branches {
                    apply_stage(branch, node, effect);
                }
                branches.insert((node, channel), channel_branches);
            }
        }
    }
    let mut longest = None;
    let mut collected_routes: Vec<Path> = Vec::new();
    for wire in &graph.wires {
        let Endpoint::Monitor { device, channel } = wire.to else {
            continue;
        };
        let info = shared.monitors.get(device);
        let sched = scheduling(device);
        if let Some(mut path) = values
            .get(&(wire.from.node(), wire.from.channel()))
            .cloned()
        {
            path.scheduling = sched;
            stream(&mut path, info, Node::Monitor(device), false);
            if info
                .and_then(|i| i.channels)
                .is_some_and(|width| channel >= width)
            {
                path.issue(Node::Monitor(device), "stream-unavailable");
                if let Some(last) = path.hops.last_mut() {
                    last.delay_ms = None;
                }
            }
            merge(&mut longest, path);
        }
        if let Some(upstream) = branches.get(&(wire.from.node(), wire.from.channel())) {
            for base in upstream {
                let mut route = base.clone();
                route.scheduling = sched;
                stream(&mut route, info, Node::Monitor(device), false);
                if info
                    .and_then(|i| i.channels)
                    .is_some_and(|width| channel >= width)
                {
                    route.issue(Node::Monitor(device), "stream-unavailable");
                    if let Some(last) = route.hops.last_mut() {
                        last.delay_ms = None;
                    }
                }
                if let Some(existing) = collected_routes.iter_mut().find(|r| r.path == route.path) {
                    if route.total() > existing.total() {
                        *existing = route;
                    } else {
                        for issue in route.unknowns {
                            if !existing.unknowns.contains(&issue) {
                                existing.unknowns.push(issue);
                            }
                        }
                        for exclusion in route.exclusions {
                            existing.exclude(exclusion);
                        }
                    }
                } else if collected_routes.len() < MAX_ROUTES {
                    collected_routes.push(route);
                }
            }
        }
    }
    let Some(path) = longest else {
        return Report {
            graph: Some(Arc::new(graph.clone())),
            sample_rate: rate,
            status: "no-path",
            ..Default::default()
        };
    };
    collected_routes.sort_by(|a, b| b.total().total_cmp(&a.total()));
    let routes = collected_routes
        .iter()
        .map(Path::to_route_report)
        .collect();
    let total = path.total();
    let status = path.status();
    Report {
        graph: Some(Arc::new(graph.clone())),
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
        routes,
    }
}

#[cfg(test)]
mod tests;
