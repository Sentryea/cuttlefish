use super::*;
use crate::profile::{Effect, Wire};
use Endpoint::*;

fn info(callback: f64, ring: f64) -> StreamInfo {
    StreamInfo {
        state: StreamState::Running,
        target: Some(Target::Device("fixture".into())),
        channels: Some(2),
        sample_rate: Some(48_000),
        buffer_frames: Some(48),
        latency: Some(StreamBuffer {
            callback_ms: callback,
            ring_ms: ring,
            ..Default::default()
        }),
        ..Default::default()
    }
}
fn effect(id: u64) -> Effect {
    Effect {
        id,
        channels: 2,
        bypass: false,
        kind: EffectKind::Builtin(Stage::Limiter {
            ceiling_db: 0.0,
            lookahead_ms: 5.0,
            release_ms: 50.0,
        }),
    }
}
fn wire(from: Endpoint, to: Endpoint) -> Wire {
    Wire { from, to }
}
fn close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-9, "{actual} != {expected}");
}

#[test]
fn parallel_paths_take_the_longest_whole_route_and_ignore_disconnected_nodes() {
    let graph = Graph {
        effects: vec![effect(1), effect(2), effect(99)],
        out_channels: 2,
        wires: vec![
            wire(
                Source {
                    device: 0,
                    channel: 0,
                },
                EffectIn { id: 1, channel: 0 },
            ),
            wire(
                Source {
                    device: 0,
                    channel: 0,
                },
                EffectIn { id: 2, channel: 0 },
            ),
            wire(EffectOut { id: 1, channel: 0 }, OutputIn { channel: 0 }),
            wire(EffectOut { id: 2, channel: 0 }, OutputIn { channel: 0 }),
            wire(
                Output { channel: 0 },
                Monitor {
                    device: 0,
                    channel: 0,
                },
            ),
            // A disconnected long processor must not inflate this route.
            wire(
                Source {
                    device: 1,
                    channel: 0,
                },
                EffectIn { id: 99, channel: 0 },
            ),
        ],
        ..Default::default()
    };
    let shared = Shared {
        sources: vec![info(2., 3.), StreamInfo::default()],
        monitors: vec![info(4., 5.)],
        ..Default::default()
    };
    let effects = [
        EffectLatency {
            id: 1,
            frames: Some(240),
            unknown: None,
        },
        EffectLatency {
            id: 2,
            frames: Some(480),
            unknown: None,
        },
    ];
    let report = estimate(&graph, &shared, &effects, 48_000, 5.);
    assert_eq!(report.status, "estimated");
    close(report.total_ms.unwrap(), 29.);
    assert_eq!(
        (
            report.input_ms,
            report.nodes_ms,
            report.output_ms,
            report.scheduling_ms
        ),
        (5., 10., 9., 5.)
    );
    assert_eq!(
        report.path,
        [
            Node::Source(0),
            Node::Effect(2),
            Node::Bus,
            Node::Monitor(0)
        ]
    );
    assert!(report.unknowns.is_empty());
}

#[test]
fn an_unknown_parallel_branch_cannot_be_hidden_behind_a_known_longer_branch() {
    let graph = Graph {
        out_channels: 2,
        wires: vec![
            wire(
                Source {
                    device: 0,
                    channel: 0,
                },
                OutputIn { channel: 0 },
            ),
            wire(
                Source {
                    device: 1,
                    channel: 0,
                },
                OutputIn { channel: 0 },
            ),
            wire(
                Output { channel: 0 },
                Monitor {
                    device: 0,
                    channel: 0,
                },
            ),
        ],
        ..Default::default()
    };
    let shared = Shared {
        sources: vec![
            info(2., 3.),
            StreamInfo {
                state: StreamState::Failed,
                ..Default::default()
            },
        ],
        monitors: vec![info(4., 5.)],
        ..Default::default()
    };
    let report = estimate(&graph, &shared, &[], 48_000, 0.);
    assert_eq!(report.status, "partial");
    assert!(report.total_ms.is_none());
    close(report.known_ms.unwrap(), 14.);
    assert_eq!(
        report.unknowns,
        [Unknown {
            node: Node::Source(1),
            reason: "stream-failed"
        }]
    );
}

#[test]
fn bus_and_per_channel_processors_do_not_invent_cross_channel_connections() {
    for middle in [None, Some(effect(1))] {
        let (input, output) = if middle.is_some() {
            (
                EffectIn { id: 1, channel: 0 },
                EffectOut { id: 1, channel: 1 },
            )
        } else {
            (OutputIn { channel: 0 }, Output { channel: 1 })
        };
        let graph = Graph {
            out_channels: 2,
            effects: middle.into_iter().collect(),
            wires: vec![
                wire(
                    Source {
                        device: 0,
                        channel: 0,
                    },
                    input,
                ),
                wire(
                    output,
                    Monitor {
                        device: 0,
                        channel: 0,
                    },
                ),
            ],
            ..Default::default()
        };
        let shared = Shared {
            sources: vec![info(1., 2.)],
            monitors: vec![info(1., 2.)],
            ..Default::default()
        };
        assert_eq!(estimate(&graph, &shared, &[], 48_000, 0.).status, "no-path");
    }
}

#[test]
fn sidechain_latency_does_not_enter_the_program_path_and_bypass_is_zero_delay() {
    let mut graph = Graph {
        effects: vec![effect(1)],
        wires: vec![
            wire(
                Source {
                    device: 0,
                    channel: 0,
                },
                EffectIn { id: 1, channel: 0 },
            ),
            wire(
                Source {
                    device: 1,
                    channel: 0,
                },
                EffectIn { id: 1, channel: 2 },
            ),
            wire(
                EffectOut { id: 1, channel: 0 },
                Monitor {
                    device: 0,
                    channel: 0,
                },
            ),
        ],
        ..Default::default()
    };
    let shared = Shared {
        sources: vec![info(2., 3.), StreamInfo::default()],
        monitors: vec![info(4., 5.)],
        ..Default::default()
    };
    let missing = [EffectLatency {
        id: 1,
        frames: None,
        unknown: Some("plugin-latency-unreported"),
    }];
    let report = estimate(&graph, &shared, &missing, 48_000, 0.);
    assert_eq!(
        report.unknowns,
        [Unknown {
            node: Node::Effect(1),
            reason: "plugin-latency-unreported"
        }]
    );
    graph.effects[0].bypass = true;
    let report = estimate(&graph, &shared, &missing, 48_000, 0.);
    assert_eq!(report.status, "estimated");
    assert_eq!(report.total_ms, Some(14.));
}

#[test]
fn opening_callbacks_are_unknown_and_an_empty_graph_has_no_latency() {
    let graph = Graph {
        wires: vec![wire(
            Source {
                device: 0,
                channel: 0,
            },
            Monitor {
                device: 0,
                channel: 0,
            },
        )],
        ..Default::default()
    };
    let shared = Shared {
        sources: vec![StreamInfo {
            state: StreamState::Running,
            ..Default::default()
        }],
        monitors: vec![StreamInfo {
            target: Some(Target::Device("opening".into())),
            ..Default::default()
        }],
        ..Default::default()
    };
    let report = estimate(&graph, &shared, &[], 48_000, 0.);
    assert_eq!(report.status, "warming-up");
    assert!(report.total_ms.is_none());
    assert_eq!(report.unknowns.len(), 2);
    assert_eq!(
        estimate(&Graph::default(), &Shared::default(), &[], 48_000, 0.).status,
        "no-path"
    );
}

#[test]
fn native_generators_wired_to_an_output_have_a_node_and_output_budget() {
    let key = crate::plugins::vst3::PluginKey::from_cid(
        "generator-fixture.vst3".into(),
        "F071CAFE17754033A2E797045B340001",
    )
    .unwrap();
    let graph = Graph {
        effects: vec![Effect {
            id: 1,
            channels: 2,
            bypass: false,
            kind: EffectKind::Vst3 {
                key,
                name: "Generator fixture".into(),
                state: Default::default(),
            },
        }],
        wires: vec![wire(
            EffectOut { id: 1, channel: 0 },
            Monitor {
                device: 0,
                channel: 0,
            },
        )],
        ..Default::default()
    };
    let shared = Shared {
        monitors: vec![info(4., 5.)],
        ..Default::default()
    };
    let report = estimate(
        &graph,
        &shared,
        &[EffectLatency {
            id: 1,
            frames: Some(480),
            unknown: None,
        }],
        48_000,
        5.,
    );
    assert_eq!(report.status, "estimated");
    assert_eq!(report.total_ms, Some(24.));
    assert_eq!(report.path, [Node::Effect(1), Node::Monitor(0)]);
}
