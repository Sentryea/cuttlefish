//! Compile saved declarative nodes into the established audio plan. Streams,
//! resampling, DSP and instruments retain their existing owners and clocks.
use crate::audio::{Plan, Target};
use crate::model::Profile;
use crate::profile::{Effect, EffectKind, Endpoint, Node, PluginNode, PluginRuntime, PluginTarget};

/// The stable editor identity and its position in the compiled stream/graph.
pub fn bindings(profile: &Profile) -> Vec<(u64, Node)> {
    let mut source = profile.sources.len();
    let mut monitor = profile.monitors.len();
    let mut effects: std::collections::HashSet<_> =
        profile.effects.iter().map(|effect| effect.id).collect();
    profile
        .plugins
        .iter()
        .map(|plugin| {
            let node = if plugin.runtime.is_source() {
                let node = Node::Source(source);
                source += 1;
                node
            } else if plugin.runtime.is_output() {
                let node = Node::Monitor(monitor);
                monitor += 1;
                node
            } else {
                // Internal effect IDs never enter the saved graph or JSON API.
                // Retain processor identity when another extension is removed so
                // queued telemetry and reusable DSP instances stay with their node.
                let mut effect = u64::MAX - plugin.id;
                while !effects.insert(effect) {
                    effect = effect.wrapping_sub(1);
                }
                Node::Effect(effect)
            };
            (plugin.id, node)
        })
        .collect()
}

pub fn target(
    plugin: &PluginNode,
    virtual_device: impl Fn(u64) -> Option<Target>,
) -> Option<Target> {
    if !plugin.enabled {
        return None;
    }
    match &plugin.target {
        Some(PluginTarget::Device { uid }) => Some(Target::Device(uid.clone())),
        Some(PluginTarget::Virtual { id }) => virtual_device(*id),
        Some(PluginTarget::Application { id }) => Some(Target::Application(id.clone())),
        Some(PluginTarget::System) => Some(Target::System),
        Some(PluginTarget::Network { settings }) => Some(Target::Network {
            id: format!("plugin-{}", plugin.id),
            settings: settings.clone(),
        }),
        None => None,
    }
}

pub fn compile_with_modules(
    profile: &Profile,
    plan: &mut Plan,
    virtual_device: impl Fn(u64) -> Option<Target>,
    modules: &crate::control::settings::BuiltinModules,
) {
    let mapping = bindings(profile);
    for (plugin, &(_, node)) in profile.plugins.iter().zip(&mapping) {
        let gain = if plugin.enabled && !plugin.muted {
            plugin.volume
        } else {
            0.0
        };
        let target_allowed = match plugin.runtime {
            PluginRuntime::ApplicationInput | PluginRuntime::SystemInput => modules.capture,
            PluginRuntime::NetworkReceive | PluginRuntime::NetworkSend => modules.network,
            _ => true,
        };
        match node {
            Node::Source(_) => {
                plan.sources.push(if target_allowed {
                    target(plugin, &virtual_device)
                } else {
                    None
                });
                plan.graph.source_gain.push(if target_allowed { gain } else { 0.0 });
            }
            Node::Monitor(_) => {
                plan.outputs.push(if target_allowed {
                    target(plugin, &virtual_device)
                } else {
                    None
                });
                plan.graph.monitor_gain.push(if target_allowed { gain } else { 0.0 });
            }
            Node::Effect(id) => {
                let (kind, module_enabled) = match plugin.runtime {
                    PluginRuntime::Analyzer(kind) => (EffectKind::Analyzer(kind), modules.analyzers),
                    PluginRuntime::Stages => (
                        EffectKind::Extension {
                            id: plugin.plugin_id.clone(),
                            name: plugin.name.clone(),
                            stages: plugin.stages.clone(),
                        },
                        modules.local_extensions && modules.builtin_effects,
                    ),
                    _ => unreachable!("validated processor adapter"),
                };
                plan.graph.effects.push(Effect {
                    id,
                    kind,
                    channels: plugin.channels(),
                    bypass: plugin.bypass || !module_enabled,
                });
            }
            _ => unreachable!("compiled node kind"),
        }
    }
    let resolve = |endpoint: Endpoint| {
        let (id, channel, sends) = match endpoint {
            Endpoint::PluginIn { id, channel } => (id, channel, false),
            Endpoint::PluginOut { id, channel } => (id, channel, true),
            _ => return endpoint,
        };
        match mapping
            .iter()
            .find(|(plugin, _)| *plugin == id)
            .map(|(_, node)| *node)
        {
            Some(Node::Source(device)) if sends => Endpoint::Source { device, channel },
            Some(Node::Monitor(device)) if !sends => Endpoint::Monitor { device, channel },
            Some(Node::Effect(id)) if sends => Endpoint::EffectOut { id, channel },
            Some(Node::Effect(id)) => Endpoint::EffectIn { id, channel },
            _ => unreachable!("validated plugin endpoint"),
        }
    };
    for wire in &mut plan.graph.wires {
        wire.from = resolve(wire.from);
        wire.to = resolve(wire.to);
    }
}
