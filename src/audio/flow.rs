use super::{Graph, ENGINE_RATE, MAX_TICK_FRAMES};
use crate::plugins::vst3;
use crate::profile::{self, Effect, EffectKind, Endpoint, Node, Stage, Wire};

#[derive(Clone, Debug)]
pub struct EffectReport {
    pub id: u64,
    pub error: String,
}

struct Feed {
    from: Port,
    to: usize,
}

enum Port {
    Source { device: usize, channel: usize },
    Stage { index: usize, channel: usize },
}

struct Block {
    width: usize,
    feeds: Vec<Feed>,
    samples: Vec<f32>,
    effect: Option<Effect>,
    processor: Processor,
}

enum Processor {
    Dry,
    Filters(Vec<Filter>),
    Vst3(vst3::Processor),
    Failed(String),
}

impl Processor {
    fn open(effect: &Effect) -> Self {
        if effect.bypass {
            return Self::Dry;
        }
        match &effect.kind {
            EffectKind::Builtin(stage) => Self::Filters(vec![Filter::new(stage, effect.channels)]),
            EffectKind::Extension { stages, .. } => Self::Filters(
                stages
                    .iter()
                    .map(|s| Filter::new(s, effect.channels))
                    .collect(),
            ),
            EffectKind::Vst3 { key, .. } => match vst3::Processor::open(
                key,
                effect.channels,
                ENGINE_RATE as u32,
                MAX_TICK_FRAMES,
            ) {
                Ok(processor) => Self::Vst3(processor),
                Err(error) => Self::Failed(error),
            },
        }
    }

    fn process(&mut self, samples: &mut [f32], width: usize) {
        match self {
            Self::Filters(filters) => {
                for filter in filters {
                    filter.process(samples, width);
                }
            }
            Self::Vst3(plugin) => {
                if let Err(error) = plugin.process(samples) {
                    *self = Self::Failed(error);
                }
            }
            Self::Dry | Self::Failed(_) => {}
        }
    }
}

#[derive(Default)]
pub struct Flow {
    scope: u64,
    width: usize,
    wires: Vec<Wire>,
    effects: Vec<Effect>,
    blocks: Vec<Block>,
    bus: usize,
    monitors: Vec<Vec<Feed>>,
}

impl Flow {
    pub fn prepare(&mut self, graph: &Graph, monitors: usize) {
        if !self.blocks.is_empty()
            && self.scope == graph.scope
            && self.width == graph.out_channels
            && self.monitors.len() == monitors
            && self.wires == graph.wires
            && self.effects == graph.effects
        {
            return;
        }
        let mut previous = if self.scope == graph.scope {
            std::mem::take(&mut self.blocks)
        } else {
            Vec::new()
        };
        self.scope = graph.scope;
        self.width = graph.out_channels;
        self.wires.clone_from(&graph.wires);
        self.effects.clone_from(&graph.effects);
        let order = profile::execution_order(&graph.effects, &graph.wires)
            .unwrap_or_else(|| vec![Node::Bus]);
        let mut needed = Vec::with_capacity(order.len());
        for &node in order.iter().rev() {
            if node == Node::Bus
                || graph.wires.iter().any(|wire| {
                    wire.from.node() == node
                        && (matches!(wire.to.node(), Node::Monitor(_))
                            || needed.contains(&wire.to.node()))
                })
            {
                needed.push(node);
            }
        }
        let port = |end: Endpoint| match end {
            Endpoint::Source { device, channel } => Some(Port::Source { device, channel }),
            Endpoint::EffectOut { .. } | Endpoint::Output { .. } => order
                .iter()
                .position(|node| *node == end.node())
                .map(|index| Port::Stage {
                    index,
                    channel: end.channel(),
                }),
            _ => None,
        };
        let feeds = |node: Node| {
            graph
                .wires
                .iter()
                .filter(|wire| wire.to.node() == node)
                .filter_map(|wire| {
                    Some(Feed {
                        from: port(wire.from)?,
                        to: wire.to.channel(),
                    })
                })
                .collect()
        };
        self.bus = order.iter().position(|&node| node == Node::Bus).unwrap();
        self.monitors = (0..monitors).map(|i| feeds(Node::Monitor(i))).collect();
        self.blocks = order
            .iter()
            .map(|&node| {
                let effect = match node {
                    Node::Effect(id) => graph.effects.iter().find(|effect| effect.id == id),
                    _ => None,
                };
                let width = effect.map_or(graph.out_channels.max(1), |effect| effect.channels);
                let old = previous
                    .iter()
                    .position(|block| block.effect.as_ref() == effect)
                    .map(|i| previous.swap_remove(i));
                let (samples, mut reuse) = old.map_or((Vec::new(), Processor::Dry), |block| {
                    (block.samples, block.processor)
                });
                if let Some(effect) = effect.filter(|_| needed.contains(&node)) {
                    if matches!(reuse, Processor::Dry) {
                        reuse = Processor::open(effect);
                    }
                } else {
                    reuse = Processor::Dry;
                }
                Block {
                    width,
                    feeds: feeds(node),
                    samples,
                    effect: effect.cloned(),
                    processor: reuse,
                }
            })
            .collect();
    }

    pub fn render(&mut self, graph: &Graph, input: &Input<'_>, frames: usize) {
        for i in 0..self.blocks.len() {
            let (ready, upcoming) = self.blocks.split_at_mut(i);
            let block = &mut upcoming[0];
            block.samples.clear();
            block.samples.resize(frames * block.width, 0.0);
            if frames == 0 {
                continue;
            }
            for feed in block.feeds.iter().filter(|feed| feed.to < block.width) {
                let Some((source, width, gain)) = signal(&feed.from, graph, input, ready) else {
                    continue;
                };
                for (to, from) in block.samples[feed.to..]
                    .iter_mut()
                    .step_by(block.width)
                    .zip(source.iter().step_by(width))
                {
                    *to += from * gain;
                }
            }
            block.processor.process(&mut block.samples, block.width);
        }
    }

    /// Read a physical or virtual sink. Apply the profile master once, even if
    /// the sink was wired directly to a source rather than through the bus.
    pub fn monitor(
        &self,
        graph: &Graph,
        input: &Input<'_>,
        index: usize,
        width: usize,
        samples: &mut [f32],
    ) {
        let master = graph.master * graph.monitor_gain.get(index).copied().unwrap_or(0.0);
        if samples.is_empty() || master == 0.0 {
            return;
        }
        for feed in self.monitors[index].iter().filter(|feed| feed.to < width) {
            let Some((source, stride, gain)) = signal(&feed.from, graph, input, &self.blocks)
            else {
                continue;
            };
            for (to, from) in samples[feed.to..]
                .iter_mut()
                .step_by(width)
                .zip(source.iter().step_by(stride))
            {
                *to += from * (gain * master);
            }
        }
    }

    pub fn bus(&self) -> &[f32] {
        &self.blocks[self.bus].samples
    }

    pub fn errors(&self) -> Vec<EffectReport> {
        self.blocks
            .iter()
            .filter_map(|block| match (&block.effect, &block.processor) {
                (Some(effect), Processor::Failed(error)) => Some(EffectReport {
                    id: effect.id,
                    error: error.clone(),
                }),
                _ => None,
            })
            .collect()
    }
}

pub struct Input<'a> {
    pub samples: &'a [f32],
    pub stride: usize,
    pub offsets: &'a [usize],
    pub widths: &'a [usize],
}

fn signal<'a>(
    port: &Port,
    graph: &Graph,
    input: &Input<'a>,
    ready: &'a [Block],
) -> Option<(&'a [f32], usize, f32)> {
    match *port {
        Port::Source { device, channel } => {
            if channel >= *input.widths.get(device)? {
                return None;
            }
            let start = input.offsets[device] + channel;
            let gain = *graph.source_gain.get(device)?;
            Some((input.samples.get(start..)?, input.stride, gain))
        }
        Port::Stage { index, channel } => {
            let block = ready.get(index)?;
            if channel >= block.width {
                return None;
            }
            Some((block.samples.get(channel..)?, block.width, 1.0))
        }
    }
}

struct Filter {
    b: [f32; 3],
    a: [f32; 2],
    state: Vec<[f32; 2]>,
}

impl Filter {
    fn new(stage: &Stage, channels: usize) -> Self {
        use std::f32::consts::{SQRT_2, TAU};
        let (b, a0, a1, a2) = match *stage {
            Stage::HighPass { hz } => {
                let (sin, cos) = (TAU * hz / ENGINE_RATE).sin_cos();
                let alpha = sin / SQRT_2;
                let b = (1.0 + cos) * 0.5;
                ([b, -2.0 * b, b], 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
            }
            Stage::PeakEq { hz, db, q } => {
                let (sin, cos) = (TAU * hz / ENGINE_RATE).sin_cos();
                let alpha = sin / (2.0 * q);
                let a = 10.0_f32.powf(db / 40.0);
                (
                    [1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a],
                    1.0 + alpha / a,
                    -2.0 * cos,
                    1.0 - alpha / a,
                )
            }
            Stage::Gain { db } => ([10.0_f32.powf(db / 20.0), 0.0, 0.0], 1.0, 0.0, 0.0),
        };
        Self {
            b: b.map(|b| b / a0),
            a: [a1 / a0, a2 / a0],
            state: vec![[0.0; 2]; channels],
        }
    }

    fn process(&mut self, samples: &mut [f32], width: usize) {
        for frame in samples.chunks_exact_mut(width) {
            for (sample, z) in frame.iter_mut().zip(&mut self.state) {
                let input = if sample.is_finite() { *sample } else { 0.0 };
                let output = self.b[0] * input + z[0];
                z[0] = self.b[1] * input - self.a[0] * output + z[1];
                z[1] = self.b[2] * input - self.a[1] * output;
                *sample = output;
            }
        }
        for state in &mut self.state {
            for value in state {
                if value.abs() < 1e-20 || !value.is_finite() {
                    *value = 0.0;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Endpoint::*;

    #[test]
    fn high_pass_and_eq_change_the_rendered_monitor_without_crosstalk() {
        fn signal_at(hz: f32, bypass: bool) -> f32 {
            let frames = ENGINE_RATE as usize;
            let samples: Vec<_> = (0..frames)
                .flat_map(|n| {
                    [
                        (std::f32::consts::TAU * hz * n as f32 / ENGINE_RATE).sin() * 0.25,
                        0.0,
                    ]
                })
                .collect();
            let input = Input {
                samples: &samples,
                stride: 2,
                offsets: &[0],
                widths: &[2],
            };
            let graph = Graph {
                scope: 8,
                wires: vec![
                    Wire {
                        from: Source {
                            device: 0,
                            channel: 0,
                        },
                        to: EffectIn { id: 1, channel: 0 },
                    },
                    Wire {
                        from: EffectOut { id: 1, channel: 0 },
                        to: EffectIn { id: 2, channel: 0 },
                    },
                    Wire {
                        from: EffectOut { id: 2, channel: 0 },
                        to: OutputIn { channel: 0 },
                    },
                    Wire {
                        from: Output { channel: 0 },
                        to: Monitor {
                            device: 0,
                            channel: 1,
                        },
                    },
                ],
                effects: [
                    Stage::HighPass { hz: 300.0 },
                    Stage::PeakEq {
                        hz: 997.0,
                        db: 6.0,
                        q: 1.0,
                    },
                ]
                .into_iter()
                .enumerate()
                .map(|(i, stage)| Effect {
                    id: (i + 1) as u64,
                    kind: EffectKind::Builtin(stage),
                    channels: 2,
                    bypass,
                })
                .collect(),
                source_gain: vec![1.0],
                monitor_gain: vec![0.8],
                master: 1.0,
                out_channels: 2,
            };
            let mut flow = Flow::default();
            flow.prepare(&graph, 1);
            flow.render(&graph, &input, frames);
            let mut out = vec![0.0; frames * 2];
            flow.monitor(&graph, &input, 0, 2, &mut out);
            assert!(out.chunks_exact(2).all(|x| x[0] == 0.0));
            let power = out
                .chunks_exact(2)
                .skip(frames / 2)
                .map(|x| x[1].powi(2))
                .sum::<f32>();
            (power / (frames / 2) as f32).sqrt()
        }
        assert!(signal_at(100.0, false) / signal_at(100.0, true) < 0.13);
        assert!((1.95..2.04).contains(&(signal_at(997.0, false) / signal_at(997.0, true))));
    }
}
