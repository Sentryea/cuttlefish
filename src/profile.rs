//! Serializable patch nodes and the ordering shared by the editor and the mixer.

use crate::plugins::vst3::PluginKey;
use serde::{Deserialize, Serialize};

pub const MAX_EFFECTS: usize = 32;
pub const MAX_EXTENSION_STAGES: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Endpoint {
    Source { device: usize, channel: usize },
    OutputIn { channel: usize },
    Output { channel: usize },
    Monitor { device: usize, channel: usize },
    EffectIn { id: u64, channel: usize },
    EffectOut { id: u64, channel: usize },
}

impl Endpoint {
    pub fn sends(self) -> bool {
        matches!(
            self,
            Self::Source { .. } | Self::Output { .. } | Self::EffectOut { .. }
        )
    }

    pub fn node(self) -> Node {
        match self {
            Self::Source { device, .. } => Node::Source(device),
            Self::Monitor { device, .. } => Node::Monitor(device),
            Self::OutputIn { .. } | Self::Output { .. } => Node::Bus,
            Self::EffectIn { id, .. } | Self::EffectOut { id, .. } => Node::Effect(id),
        }
    }

    pub fn channel(self) -> usize {
        match self {
            Self::Source { channel, .. }
            | Self::Monitor { channel, .. }
            | Self::OutputIn { channel }
            | Self::Output { channel }
            | Self::EffectIn { channel, .. }
            | Self::EffectOut { channel, .. } => channel,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Wire {
    pub from: Endpoint,
    pub to: Endpoint,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub enum Node {
    Source(usize),
    Bus,
    Effect(u64),
    Monitor(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    pub node: Node,
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Stage {
    HighPass { hz: f32 },
    PeakEq { hz: f32, db: f32, q: f32 },
    Gain { db: f32 },
}

impl Stage {
    pub fn valid(&self) -> bool {
        match *self {
            Self::HighPass { hz } => (20.0..=2_000.0).contains(&hz),
            Self::PeakEq { hz, db, q } => {
                (20.0..=18_000.0).contains(&hz)
                    && (-24.0..=24.0).contains(&db)
                    && (0.2..=12.0).contains(&q)
            }
            Self::Gain { db } => (-48.0..=18.0).contains(&db),
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::HighPass { .. } => "高通滤波",
            Self::PeakEq { .. } => "参数均衡",
            Self::Gain { .. } => "增益",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum EffectKind {
    Builtin(Stage),
    Vst3 {
        name: String,
        key: PluginKey,
    },
    Extension {
        id: String,
        name: String,
        stages: Vec<Stage>,
    },
}

impl EffectKind {
    pub fn name(&self) -> &str {
        match self {
            Self::Builtin(filter) => filter.name(),
            Self::Vst3 { name, .. } | Self::Extension { name, .. } => name,
        }
    }

    pub fn valid_width(&self, channels: usize) -> bool {
        if !(1..=crate::model::MAX_CHANNELS).contains(&channels) {
            return false;
        }
        match self {
            Self::Builtin(stage) => stage.valid(),
            Self::Vst3 { name, .. } => channels <= 2 && !name.trim().is_empty(),
            Self::Extension { id, name, stages } => valid_extension(id, name, stages),
        }
    }
}

pub fn valid_extension(id: &str, name: &str, stages: &[Stage]) -> bool {
    !id.is_empty()
        && id.len() <= 96
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        && !name.trim().is_empty()
        && name.chars().count() <= 64
        && !name.chars().any(char::is_control)
        && (1..=MAX_EXTENSION_STAGES).contains(&stages.len())
        && stages.iter().all(Stage::valid)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Effect {
    pub id: u64,
    pub kind: EffectKind,
    pub channels: usize,
    pub bypass: bool,
}

/// Sources and monitors sit outside the dependency graph. Only effects and the
/// bus consume one block and produce another. Parallel channel wires count once.
pub fn execution_order(effects: &[Effect], wires: &[Wire]) -> Option<Vec<Node>> {
    let mut stages = Vec::with_capacity(effects.len() + 1);
    stages.push(Node::Bus);
    stages.extend(effects.iter().map(|effect| Node::Effect(effect.id)));
    let mut successors = vec![Vec::new(); stages.len()];
    let mut waiting = vec![0; stages.len()];
    for wire in wires {
        let Some(from) = stages.iter().position(|node| *node == wire.from.node()) else {
            continue;
        };
        let Some(to) = stages.iter().position(|node| *node == wire.to.node()) else {
            continue;
        };
        if !successors[from].contains(&to) {
            successors[from].push(to);
            waiting[to] += 1;
        }
    }
    let mut ready: Vec<_> = waiting
        .iter()
        .enumerate()
        .filter_map(|(i, &n)| (n == 0).then_some(i))
        .collect();
    let mut order = Vec::with_capacity(stages.len());
    while let Some(i) = ready.pop() {
        order.push(stages[i]);
        for &next in &successors[i] {
            waiting[next] -= 1;
            if waiting[next] == 0 {
                ready.push(next);
            }
        }
    }
    (order.len() == stages.len()).then_some(order)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Model;
    use Endpoint::*;

    #[test]
    fn canvas_can_insert_effects_and_reject_feedback() {
        let mut model = Model::new();
        model.add_passthru();
        let hp = model
            .add_effect(EffectKind::Builtin(Stage::HighPass { hz: 100.0 }), 2, true)
            .unwrap();
        let eq = model
            .add_effect(
                EffectKind::Builtin(Stage::PeakEq {
                    hz: 1_000.0,
                    db: -6.0,
                    q: 1.0,
                }),
                2,
                true,
            )
            .unwrap();
        assert_eq!(
            execution_order(&model.effects, &model.wires),
            Some(vec![Node::Effect(hp), Node::Effect(eq), Node::Bus])
        );
        assert!(model.has_wire(
            EffectOut { id: hp, channel: 0 },
            EffectIn { id: eq, channel: 0 }
        ));
        assert!(!model.connect(Output { channel: 0 }, EffectIn { id: hp, channel: 1 }));
        assert_eq!(model.wires.len(), 6);
        model.remove_effect(eq);
        assert!(
            model
                .wires
                .iter()
                .all(|wire| wire.from.node() != Node::Effect(eq)
                    && wire.to.node() != Node::Effect(eq))
        );
    }
}
