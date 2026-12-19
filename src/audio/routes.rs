use super::{ClockReport, Graph, MixClock, Slot, Target, TICK};
use crate::profile::Node;
use std::collections::HashMap;
use std::time::Duration;

impl Graph {
    pub(super) fn same_routing(&self, plan: &super::Plan, sources: &[Slot], monitors: &[Slot]) -> bool {
        self.scope == plan.graph.scope
            && self.output_clock == plan.graph.output_clock
            && self.out_channels == plan.graph.out_channels
            && self.wires == plan.graph.wires
            && self.effects == plan.graph.effects
            && sources.iter().map(|slot| &slot.target).eq(&plan.sources)
            && monitors.iter().map(|slot| &slot.target).eq(&plan.outputs)
    }

    pub(super) fn connected_output_clock(&self) -> Option<usize> {
        self.output_clock.filter(|&index| self.wires.iter().any(|wire| wire.to.node() == Node::Monitor(index)))
    }
}

#[derive(Default)]
pub(super) struct Route {
    pub(super) sources: Vec<bool>,
    pub(super) monitors: Vec<bool>,
    pub(super) stages: Vec<bool>,
    pub(super) bus: bool,
    pub(super) candidates: Vec<usize>,
    pub(super) clock: MixClock,
    pub(super) frames: u64,
    pub(super) media: bool,
    pub(super) timed: bool,
    pub(super) mode: &'static str,
}

impl Route {
    pub(super) fn compile(graph: &Graph, sources: &[Slot], monitors: &[Slot], stages: &[Node], previous: &mut Vec<Self>) -> Vec<Self> {
        let mut adjacent = HashMap::<Node, Vec<Node>>::new();
        let mut link = |from, to| {
            adjacent.entry(from).or_default().push(to);
            adjacent.entry(to).or_default().push(from);
        };
        for wire in &graph.wires { link(wire.from.node(), wire.to.node()); }
        let mut timeline = None;
        for (slots, node) in [(sources, Node::Source as fn(usize) -> Node), (monitors, Node::Monitor)] {
            for (index, slot) in slots.iter().enumerate() {
                if slot.target.as_ref().and_then(Target::media_id).is_some() {
                    let endpoint = node(index);
                    link(*timeline.get_or_insert(endpoint), endpoint);
                }
            }
        }
        let mut groups = HashMap::new();
        let mut count = 0;
        let ordered = graph.connected_output_clock().map(Node::Monitor).into_iter().chain([Node::Bus])
            .chain(graph.wires.iter().map(|wire| wire.from.node())).chain(timeline);
        for node in ordered {
            if !adjacent.contains_key(&node) || groups.contains_key(&node) { continue; }
            let mut stack = vec![node];
            while let Some(current) = stack.pop() {
                if groups.insert(current, count).is_some() { continue; }
                stack.extend(&adjacent[&current]);
            }
            count += 1;
        }
        (0..count.max(1)).map(|index| {
            let belongs = |node| groups.get(&node).copied().unwrap_or(0) == index;
            let candidates = sources.iter().enumerate().filter_map(|(device, slot)| {
                let node = Node::Source(device);
                let can_clock = matches!(slot.target, Some(Target::Device(_) | Target::Virtual { .. }));
                (can_clock && belongs(node) && groups.contains_key(&node)).then_some(device)
            }).collect();
            let mut route = Self {
                candidates,
                sources: (0..sources.len()).map(|device| belongs(Node::Source(device))).collect(),
                monitors: (0..monitors.len()).map(|device| belongs(Node::Monitor(device))).collect(),
                stages: stages.iter().copied().map(belongs).collect(),
                bus: belongs(Node::Bus),
                media: timeline.is_some_and(belongs),
                ..Default::default()
            };
            if let Some(position) = previous.iter().position(|old| old.sources == route.sources && old.monitors == route.monitors) {
                let old = previous.swap_remove(position);
                route.clock = old.clock;
                route.frames = old.frames;
                route.mode = old.mode;
            }
            route
        }).collect()
    }

    pub(super) fn budget(&mut self, requested: usize, rate: u32, callback: f64, report: &mut ClockReport) -> usize {
        let limit = ((rate as usize / 40).max(callback.ceil() as usize)).min(rate as usize / 4);
        let frames = if self.media { requested } else { requested.min(limit) };
        report.skipped_frames += (requested - frames) as u64;
        self.frames += frames as u64;
        frames
    }
}

impl ClockReport {
    pub(super) fn tick(&mut self, interval: Duration, work: Duration, routes: &[Route], rate: u32) {
        let primary = &routes[0];
        if !self.mode.is_empty() && self.mode != primary.mode { self.switches += 1; }
        self.mode = primary.mode;
        self.frames = primary.frames;
        self.components = routes.len();
        self.max_interval_us = self.max_interval_us.max(interval.as_micros() as u64);
        self.max_mix_us = self.max_mix_us.max(work.as_micros() as u64);
        self.late_ticks += u64::from(interval >= 2 * TICK);
        self.skipped_frames += (interval.saturating_sub(Duration::from_millis(250)).as_secs_f64() * f64::from(rate)) as u64;
    }
}
