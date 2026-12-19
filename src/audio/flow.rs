use super::{Graph, PeakWindow, Shared};
#[cfg(test)]
use super::ENGINE_RATE;
use crate::plugins::vst3;
use crate::profile::{self, Effect, EffectKind, Endpoint, Node, Wire};

#[path = "dsp.rs"]
mod dsp;
use dsp::StageProcessor;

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
    active: bool,
    feeds: Vec<Feed>,
    samples: Vec<f32>,
    sidechain: Option<Vec<f32>>,
    effect: Option<Effect>,
    processor: Processor,
    meter: PeakWindow,
}

enum Processor {
    Dry,
    Mix(f32),
    Filters(Vec<StageProcessor>),
    VoiceChanger(Box<super::rvc::RvcProcessor>),
    Vst3(vst3::Processor),
    Loading(std::sync::mpsc::Receiver<Result<soundrouter_hosted::Processor, String>>),
    Hosted(soundrouter_hosted::Processor),
    Meter(Box<crate::analysis::Meter>),
    Failed(String),
}

impl Processor {
    fn open(effect: &Effect, rate: u32) -> Self {
        if effect.bypass {
            return Self::Dry;
        }
        match &effect.kind {
            EffectKind::Mix { volume, muted, .. } => Self::Mix(if *muted { 0.0 } else { *volume }),
            EffectKind::Builtin(stage) => {
                Self::Filters(vec![StageProcessor::at_rate(stage, effect.channels, rate)])
            }
            EffectKind::Analyzer(kind) => match crate::analysis::Meter::new(*kind, effect.channels, rate) {
                Ok(meter) => Self::Meter(Box::new(meter)),
                Err(e) => Self::Failed(e),
            },
            EffectKind::VoiceChanger(config) => match super::rvc::RvcProcessor::open(config, effect.channels, rate) {
                Ok(processor) => Self::VoiceChanger(Box::new(processor)),
                Err(e) => Self::Failed(e),
            },
            EffectKind::Extension { stages, .. } => Self::Filters(
                stages
                    .iter()
                    .map(|s| StageProcessor::at_rate(s, effect.channels, rate))
                    .collect(),
            ),
            EffectKind::Hosted { key, state, .. } => match crate::plugins::host_service::open(key.clone(), effect.channels, rate, state.clone()) {
                Ok(waiting) => Self::Loading(waiting), Err(e) => Self::Failed(e),
            },
            EffectKind::Vst3 { key, state, .. } => match vst3::Processor::open_with_state(
                key,
                effect.channels,
                rate,
                rate as usize / 4,
                Some(state),
            ) {
                Ok(processor) => Self::Vst3(processor),
                Err(error) => Self::Failed(error),
            },
        }
    }

    fn update(&mut self, old: &Effect, new: &Effect) -> bool {
        if let (Self::VoiceChanger(processor), EffectKind::VoiceChanger(old_cfg), EffectKind::VoiceChanger(new_cfg)) = (&mut *self, &old.kind, &new.kind) {
            return old.channels == new.channels && old.bypass == new.bypass && processor.update(old_cfg, new_cfg);
        }
        if let (Self::Hosted(p), EffectKind::Hosted{key,state,..},EffectKind::Hosted{key:b,state:n,..}) = (&mut *self,&old.kind,&new.kind) {
            return old.channels == new.channels && old.bypass == new.bypass && key == b && state.parameters.iter().all(|v|n.get(v.id).is_some()) &&
                n.parameters.iter().filter(|v|state.get(v.id)!=Some(v.normalized)).all(|v|p.set_parameter(v.id,v.normalized).is_ok());
        }
        let (Self::Vst3(processor), EffectKind::Vst3 { key, state, .. }, EffectKind::Vst3 { key: next_key, state: next, .. }) =
            (self, &old.kind, &new.kind) else { return false; };
        if old.channels != new.channels || old.bypass != new.bypass || key != next_key ||
            state.parameters.iter().any(|p| next.get(p.id).is_none()) { return false; }
        next.parameters.iter().filter(|p| state.get(p.id) != Some(p.normalized)).all(|p| processor.set_parameter(p.id, p.normalized).is_ok())
    }

    fn process(&mut self, samples: &mut [f32], width: usize, sidechain: Option<&[f32]>) {
        if let Self::Loading(rx) = self {
            use std::sync::mpsc::TryRecvError::*;
            *self = match rx.try_recv() { Ok(Ok(p))=>Self::Hosted(p), Ok(Err(e))=>Self::Failed(e), Err(Empty)=>return, Err(Disconnected)=>Self::Failed("原生宿主未返回实例。".into()) };
        }
        match self {
            Self::Mix(gain) => samples.iter_mut().for_each(|sample| *sample *= *gain),
            Self::Loading(_) => unreachable!(),
            Self::Hosted(p) => { if let Err(e)=p.process(samples) { *self=Self::Failed(e); } },
            Self::Filters(filters) => {
                for filter in filters {
                    filter.process(samples, width, sidechain);
                }
            }
            Self::VoiceChanger(processor) => processor.process(samples, width),
            Self::Meter(meter) => meter.observe(samples, width),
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
    sample_rate: Option<std::num::NonZeroU32>,
    scope: u64,
    width: usize,
    wires: Vec<Wire>,
    effects: Vec<Effect>,
    blocks: Vec<Block>,
    bus: usize,
    monitors: Vec<Vec<Feed>>,
}

impl Flow {
    pub(super) fn scope(&self) -> u64 { self.scope }

    #[cfg(test)]
    pub fn latencies(&self) -> Vec<super::latency::EffectLatency> {
        let mut result = Vec::new();
        self.read_latencies(&mut result);
        result
    }

    pub(super) fn read_latencies(&self, result: &mut Vec<super::latency::EffectLatency>) {
        result.clear();
        result.extend(self.blocks.iter().filter_map(|block| {
            let effect = block.effect.as_ref()?;
            let (frames, unknown) = match &block.processor {
                Processor::Dry | Processor::Mix(_) | Processor::Meter(_) => (Some(0), None),
                Processor::Filters(filters) => {
                    let mut frames = 0;
                    let mut unknown = None;
                    for filter in filters {
                        match filter.latency_frames(block.width) {
                            Some(delay) => frames += delay,
                            None => unknown = Some("effect-dependent-delay"),
                        }
                    }
                    (Some(frames), unknown)
                }
                Processor::Vst3(plugin) => (Some(u64::from(plugin.latency_frames())), None),
                Processor::VoiceChanger(processor) => processor.latency_frames(),
                Processor::Hosted(plugin) => match plugin.latency_frames() {
                    Some(frames) => (Some(frames), None),
                    None => (None, Some("plugin-latency-unreported")),
                },
                Processor::Loading(_) => (None, Some("processor-not-ready")),
                Processor::Failed(_) => (None, Some("processor-failed")),
            };
            Some(super::latency::EffectLatency { id:effect.id, frames, unknown })
        }));
    }
    pub fn at_rate(rate: u32) -> Self {
        Self { sample_rate: std::num::NonZeroU32::new(rate), ..Default::default() }
    }
    pub fn rate(&self) -> u32 { self.sample_rate.map_or(crate::model::default_rate(), |r| r.get()) }

    pub(super) fn stages(&self) -> Vec<Node> {
        self.blocks.iter().map(|block| block.effect.as_ref().map_or(Node::Bus, |effect| Node::Effect(effect.id))).collect()
    }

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
        let feeds = |node: Node| -> Vec<Feed> {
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
        let rate = self.rate();
        self.blocks = order
            .iter()
            .map(|&node| {
                let effect = match node {
                    Node::Effect(id) => graph.effects.iter().find(|effect| effect.id == id),
                    _ => None,
                };
                let width = effect.map_or(graph.out_channels, |effect| effect.channels);
                let feeds = feeds(node);
                // A wired effect is observable even when its output has no cable.
                // Generators wired to a sink and analyzer-only branches also run.
                let active = match effect {
                    None => width > 0,
                    Some(e) => !feeds.is_empty() || graph.wires.iter().any(|w| w.from.node() == node)
                        || (!e.bypass && matches!(e.kind, EffectKind::Analyzer(_))),
                };
                let old = previous
                    .iter()
                    .position(|block| block.effect.as_ref().map(|e|e.id) == effect.map(|e|e.id))
                    .map(|i| previous.swap_remove(i));
                let (samples, mut reuse, meter) = old.map_or_else(|| (Vec::new(), Processor::Dry, PeakWindow::default()), |mut block| {
                    if let (Some(old), Some(new)) = (&block.effect, effect) {
                        if old != new && !block.processor.update(old, new) { block.processor = Processor::Dry; }
                    }
                    let meter = if active && block.width == width { block.meter } else { PeakWindow::default() };
                    (block.samples, block.processor, meter)
                });
                if let Some(effect) = effect.filter(|_| active) {
                    if matches!(reuse, Processor::Dry) {
                        reuse = Processor::open(effect, rate);
                    }
                } else {
                    reuse = Processor::Dry;
                }
                let keyed = effect.is_some_and(|effect| {
                    !effect.bypass
                        && matches!(&effect.kind, EffectKind::Builtin(s) if s.accepts_sidechain())
                }) && feeds.iter().any(|feed| feed.to == width);
                Block {
                    width,
                    active,
                    feeds,
                    samples,
                    sidechain: keyed.then(|| Vec::with_capacity(rate as usize / 4)),
                    effect: effect.cloned(),
                    processor: reuse,
                    meter,
                }
            })
            .collect();
    }

    #[cfg(test)]
    pub fn render(&mut self, graph: &Graph, input: &Input<'_>, frames: usize) {
        self.render_route(graph, input, frames, None);
    }

    pub(super) fn render_route(&mut self, graph: &Graph, input: &Input<'_>, frames: usize, route: Option<&super::Route>) {
        for i in 0..self.blocks.len() {
            if route.is_some_and(|route| !route.stages[i]) { continue; }
            let (ready, upcoming) = self.blocks.split_at_mut(i);
            let block = &mut upcoming[0];
            block.samples.clear();
            if !block.active { continue; }
            block.samples.resize(frames * block.width, 0.0);
            if frames == 0 {
                continue;
            }
            if let Some(key) = &mut block.sidechain {
                key.clear();
                key.resize(frames, 0.0);
            }
            for feed in &block.feeds {
                let Some((source, width, gain)) = signal(&feed.from, graph, input, ready) else {
                    continue;
                };
                let (dest, stride) = if feed.to < block.width {
                    (&mut block.samples[feed.to..], block.width)
                } else if feed.to == block.width {
                    let Some(key) = block.sidechain.as_deref_mut() else {
                        continue;
                    };
                    (key, 1)
                } else {
                    continue;
                };
                for (to, from) in dest
                    .iter_mut()
                    .step_by(stride)
                    .zip(source.iter().step_by(width))
                {
                    *to += from * gain;
                }
            }
            block
                .processor
                .process(&mut block.samples, block.width, block.sidechain.as_deref());
            let gain = if block.effect.is_some() { 1.0 } else { graph.master };
            block.meter.observe(&block.samples, block.width, 0, block.width, gain);
        }
    }

    /// Each bus applies its own gain at its output, never to unrelated branches.
    pub fn monitor(
        &self,
        graph: &Graph,
        input: &Input<'_>,
        index: usize,
        width: usize,
        samples: &mut [f32],
    ) {
        let master = graph.monitor_gain.get(index).copied().unwrap_or(0.0);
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

    pub fn publish_levels(&mut self, shared: &mut Shared, dt: f32) {
        self.blocks[self.bus].meter.publish(dt, &mut shared.bus);
        shared.effect_levels.resize_with(self.effects.len(), Default::default);
        for (block, (id, levels)) in self.blocks.iter_mut().filter(|b| b.effect.is_some()).zip(&mut shared.effect_levels) {
            *id = block.effect.as_ref().unwrap().id;
            block.meter.publish(dt, levels);
        }
    }

    pub fn analyzers(&mut self) -> Vec<(u64, crate::analysis::Reading)> {
        self.blocks.iter_mut().filter_map(|b| match (&b.effect, &mut b.processor) {
            (Some(effect), Processor::Meter(m)) => Some((effect.id, m.read())),
            _ => None,
        }).collect()
    }

    pub fn errors(&self) -> Vec<EffectReport> {
        self.blocks
            .iter()
            .filter_map(|block| match (&block.effect, &block.processor) {
                (Some(effect), Processor::Failed(error)) => Some(EffectReport {
                    id: effect.id,
                    error: error.clone(),
                }),
                (Some(effect), Processor::VoiceChanger(processor)) => {
                    processor.error().map(|error| EffectReport {
                        id: effect.id,
                        error,
                    })
                }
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
            let gain = if block.effect.is_none() { graph.master } else { 1.0 };
            Some((block.samples.get(channel..)?, block.width, gain))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::Stage;
    use Endpoint::*;

    #[test]
    fn local_mix_gains_do_not_mute_direct_or_parallel_routes() {
        let mut graph = Graph {
            master: 0.5, out_channels: 1, source_gain: vec![1.0], monitor_gain: vec![1.0],
            effects: vec![Effect { id: 1, channels: 1, bypass: false, kind: EffectKind::Mix {
                name: "B".into(), channel_names: vec!["B1".into()], volume: 0.25, muted: false,
            }}],
            wires: vec![
                Wire { from: Source { device: 0, channel: 0 }, to: OutputIn { channel: 0 } },
                Wire { from: Source { device: 0, channel: 0 }, to: EffectIn { id: 1, channel: 0 } },
                Wire { from: Output { channel: 0 }, to: Monitor { device: 0, channel: 0 } },
                Wire { from: EffectOut { id: 1, channel: 0 }, to: Monitor { device: 0, channel: 1 } },
                Wire { from: Source { device: 0, channel: 0 }, to: Monitor { device: 0, channel: 2 } },
            ], ..Default::default()
        };
        let input = Input { samples: &[0.5], stride: 1, widths: &[1], offsets: &[0] };
        let mut flow = Flow::default();
        let mut render = |g: &Graph| {
            flow.prepare(g, 1);
            flow.render(g, &input, 1);
            let mut out = [0.; 3];
            flow.monitor(g, &input, 0, 3, &mut out);
            out
        };
        assert_eq!(render(&graph), [0.25, 0.125, 0.5]);
        graph.master = 0.;
        assert_eq!(render(&graph), [0., 0.125, 0.5]);
        if let EffectKind::Mix { muted, .. } = &mut graph.effects[0].kind { *muted = true; }
        assert_eq!(render(&graph), [0., 0., 0.5]);
    }

    #[test]
    fn serial_stages_report_fixed_sample_delay_and_do_not_count_echo_tails() {
        let graph = Graph { effects:vec![Effect { id:1, channels:2, bypass:false,
            kind:EffectKind::Extension { id:"latency-fixture".into(),name:"Fixture".into(),stages:vec![
                Stage::Limiter {ceiling_db:0.,lookahead_ms:5.,release_ms:50.},
                Stage::Declick {sensitivity:0.5,max_width_ms:3.},
                Stage::Delay {time_ms:500.,feedback:0.5,mix:0.5},
            ] } }], source_gain:vec![1.], out_channels:2,
            wires:vec![Wire {from:Source {device:0,channel:0},to:EffectIn {id:1,channel:0}}], ..Default::default() };
        let mut flow = Flow::at_rate(48_000);
        flow.prepare(&graph,0);
        let delay = flow.latencies();
        assert_eq!(delay.len(),1);
        assert_eq!(delay[0].frames,Some(384)); // 240 lookahead + 144 repair, not 500 ms of echo
        assert!(delay[0].unknown.is_none());
    }

    #[test]
    fn declarative_adapters_render_actual_audio_and_keep_editor_meters_distinct() {
        use crate::profile::{PluginCategory, PluginRuntime};
        let (_, definitions, errors) = crate::plugins::extension::scan_all(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins/examples"));
        assert!(errors.is_empty());
        let get = |category| definitions.iter().find(|p| p.category == category).unwrap().clone();
        let mut m = crate::model::Model::new();
        let mic = m.add_plugin_node(get(PluginCategory::Inputs).instantiate()).unwrap();
        let out = m.add_plugin_node(get(PluginCategory::Outputs).instantiate()).unwrap();
        let mut effect = get(PluginCategory::Effects);
        effect.stages = vec![Stage::Gain { db:6.0206 }]; effect.parameters.clear();
        let fx = m.add_plugin_node(effect.instantiate()).unwrap();
        let mut analyzer = get(PluginCategory::Monitors);
        analyzer.runtime = PluginRuntime::Analyzer(crate::analysis::Kind::Level);
        let meter = m.add_plugin_node(analyzer.instantiate()).unwrap();
        let builtin = m.add_effect(EffectKind::Builtin(Stage::Gain { db:-6.0206 }),2,false).unwrap();
        m.plugins[0].set_parameter("gain",-6.0206).unwrap();
        m.plugins[1].volume = 0.5;
        assert!(m.connect(PluginOut { id:mic,channel:0 },EffectIn { id:builtin,channel:0 }));
        assert!(m.connect(EffectOut { id:builtin,channel:0 },PluginIn { id:fx,channel:0 }));
        assert!(m.connect(PluginOut { id:fx,channel:0 },PluginIn { id:out,channel:1 }));
        assert!(m.connect(PluginOut { id:fx,channel:0 },PluginIn { id:meter,channel:0 }));
        m.set_running(true);
        let mapping=crate::plugins::nodes::bindings(&m);
        let plan=m.plan(|_|None);
        assert!(profile::execution_order(&plan.graph.effects,&plan.graph.wires).is_some());
        assert!(plan.graph.wires.iter().all(|w| !matches!(w.from,PluginOut {..}) && !matches!(w.to,PluginIn {..})));
        let input=Input { samples:&[0.5,0.,-0.5,0.],stride:2,offsets:&[0],widths:&[2] };
        let mut flow=Flow::default(); flow.prepare(&plan.graph,plan.outputs.len()); flow.render(&plan.graph,&input,2);
        let mut output=[0.;4]; flow.monitor(&plan.graph,&input,0,2,&mut output);
        assert_eq!([output[0],output[2]],[0.,0.]);
        assert!((output[1]-0.125).abs()<1e-5 && (output[3]+0.125).abs()<1e-5);
        let meter_id=mapping.iter().find_map(|(id,node)| (*id==meter).then_some(*node)).unwrap();
        let Node::Effect(meter_id)=meter_id else { panic!("expected analyzer processor") };
        let readings=flow.analyzers();
        let (_,crate::analysis::Reading::Level { peaks,rms })=readings.iter().find(|(id,_)| *id==meter_id).unwrap() else { panic!("expected level") };
        assert!((peaks[0]-0.25).abs()<1e-5 && (rms[0]-0.25).abs()<1e-5 && peaks[1]==0.);
        let mut snapshot=Shared::default(); flow.publish_levels(&mut snapshot,0.032);
        assert_eq!(snapshot.effect_levels.len(),3);
        assert!(snapshot.effect_levels.iter().all(|(_,levels)| levels.len()==2));
        m.plugins.iter_mut().find(|p|p.id==fx).unwrap().bypass=true;
        let plan=m.plan(|_|None); flow.prepare(&plan.graph,plan.outputs.len()); flow.render(&plan.graph,&input,2);
        let mut output=[0.;4]; flow.monitor(&plan.graph,&input,0,2,&mut output);
        assert!((output[1]-0.0625).abs()<1e-5);
    }

    #[test]
    fn terminal_gain_reports_a_one_frame_clip_between_quiet_blocks() {
        let mut graph = Graph {
            scope: 1, source_gain: vec![0.5], out_channels: 2, master: 0.25,
            effects: vec![Effect { id: 7, channels: 2, kind: EffectKind::Builtin(Stage::Gain { db: 12.0 }), bypass: false }],
            wires: vec![
                Wire { from: Source { device: 0, channel: 1 }, to: EffectIn { id: 7, channel: 0 } },
                Wire { from: Source { device: 0, channel: 1 }, to: OutputIn { channel: 1 } },
            ], ..Default::default()
        };
        let mut flow = Flow::default();
        let mut report = Shared::default();
        let mut impulse = [0.0; 256 * 2];
        impulse[133 * 2 + 1] = -0.75;
        flow.prepare(&graph, 0);
        for samples in [&impulse[..], &[0.0; 512][..], &[]] {
            flow.render(&graph, &Input { samples, stride: 2, offsets: &[0], widths: &[2] }, samples.len() / 2);
        }
        flow.publish_levels(&mut report, 0.032);
        let (id, fx) = &report.effect_levels[0];
        assert_eq!((*id, fx[0].peak, fx[0].hold, fx[0].clip), (7, 1., 1., 1.));
        assert_eq!((fx[1].peak, fx[1].clip), (0., 0.));
        assert_eq!((report.bus[0].peak, report.bus[1].peak), (0., 0.09375));
        // The next report releases the peak according to the existing meter law.
        flow.publish_levels(&mut report, 0.032);
        let clip = report.effect_levels[0].1[0].clip;
        assert!((clip - (1.0 - 0.032 * super::super::CLIP_FADE)).abs() < 1e-6);

        // A different running profile can reuse both the slot and effect ID.
        graph.scope += 1;
        flow.prepare(&graph, 0);
        flow.render(&graph, &Input { samples: &[0.; 512], stride: 2, offsets: &[0], widths: &[2] }, 256);
        flow.publish_levels(&mut report, 0.032);
        assert!(report.effect_levels[0].1.iter().chain(&report.bus).all(|l| l.peak == 0. && l.hold == 0. && l.clip == 0.));
        graph.wires.clear();
        flow.prepare(&graph, 0);
        let isolated = flow.blocks.iter().find(|b| b.effect.is_some()).unwrap();
        assert!(!isolated.active && matches!(isolated.processor, Processor::Dry));
    }

    #[test]
    fn meter_on_an_unsunk_branch_observes_upstream_gain() {
        let mono = |id, kind| Effect { id, channels: 1, kind, bypass: false };
        let graph = Graph {
            out_channels: 1, source_gain: vec![1.0], master: 1.0,
            effects: vec![mono(1, EffectKind::Builtin(Stage::Gain { db: -6.0206 })), mono(2, EffectKind::Analyzer(crate::analysis::Kind::Level))],
            wires: vec![Wire { from: Source { device:0, channel:0 }, to: EffectIn { id:1, channel:0 } }, Wire { from: EffectOut { id:1, channel:0 }, to: EffectIn { id:2, channel:0 } }], ..Default::default()
        };
        let mut flow = Flow::default();
        flow.prepare(&graph, 0);
        flow.render(&graph, &Input { samples:&[0.5,-0.5], stride:1, offsets:&[0], widths:&[1] }, 2);
        assert_eq!(flow.bus(), [0.0, 0.0]);
        let [(2, crate::analysis::Reading::Level { peaks, rms })] = &flow.analyzers()[..] else {panic!("missing meter")};
        assert!((peaks[0]-0.25).abs()<1e-6 && (rms[0]-0.25).abs()<1e-6);
    }

    #[test]
    fn sidechain_controls_linked_gain_without_entering_the_program() {
        fn render(stage: Stage, key: Option<f32>, bypass: bool) -> [f32; 2] {
            let mut graph = Graph {
                effects: vec![Effect {
                    id: 1,
                    channels: 2,
                    kind: EffectKind::Builtin(stage),
                    bypass,
                }],
                source_gain: vec![1.0],
                out_channels: 2,
                ..Graph::default()
            };
            graph.wires.push(Wire {
                from: Source {
                    device: 0,
                    channel: 0,
                },
                to: EffectIn { id: 1, channel: 0 },
            });
            for channel in 0..2 {
                graph.wires.push(Wire {
                    from: EffectOut { id: 1, channel },
                    to: OutputIn { channel },
                });
            }
            if key.is_some() {
                // Two separately wired key signals sum; they never feed either output.
                for channel in 1..=2 {
                    graph.wires.push(Wire {
                        from: Source { device: 0, channel },
                        to: EffectIn { id: 1, channel: 2 },
                    });
                }
            }
            let half_key = key.unwrap_or_default() * 0.5;
            let samples = [0.25, half_key, half_key].repeat(4096);
            let input = Input {
                samples: &samples,
                stride: 3,
                offsets: &[0],
                widths: &[3],
            };
            let mut flow = Flow::default();
            flow.prepare(&graph, 0);
            flow.render(&graph, &input, samples.len() / 3);
            flow.bus()[flow.bus().len() - 2..].try_into().unwrap()
        }
        let comp = Stage::Compressor {
            threshold_db: -24.0,
            ratio: 4.0,
            attack_ms: 1.0,
            release_ms: 10.0,
            knee_db: 0.0,
            makeup_db: 0.0,
        };
        assert_eq!(render(comp.clone(), Some(0.0), false), [0.25, 0.0]);
        let [ducked, right] = render(comp.clone(), Some(1.0), false);
        assert!((0.030..0.033).contains(&ducked));
        assert_eq!(right, 0.0);
        assert!((0.088..0.091).contains(&render(comp.clone(), None, false)[0]));
        assert_eq!(render(comp, Some(1.0), true), [0.25, 0.0]);
        let gate = Stage::NoiseGate {
            threshold_db: -3.0,
            range_db: -40.0,
            attack_ms: 1.0,
            hold_ms: 0.0,
            release_ms: 10.0,
        };
        assert!(render(gate.clone(), None, false)[0] < 0.003);
        assert!(render(gate, Some(1.0), false)[0] > 0.249);
    }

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
                output_clock: None,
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
