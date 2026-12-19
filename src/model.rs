//! The routing model: devices, channels, wires and the rules that fill them.

use crate::audio::{self, media, DeviceInfo, Target};
pub use crate::profile::{Endpoint, Wire};
use crate::profile::{self, Effect, EffectKind, Node, Placement, PluginNode, PluginRuntime, PluginTarget};
use crate::virtual_audio::Format;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ops::{Deref, DerefMut};
use std::path::PathBuf;

pub fn default_rate() -> u32 { 44_100 }
pub fn valid_rate(rate: u32) -> bool { (44_100..=192_000).contains(&rate) }
/// Persist linear amplitude for compatibility; the interface displays dB.
pub fn valid_gain(gain: f32) -> bool { gain.is_finite() && (0.0..=15.848_932).contains(&gain) }
fn default_bus_name() -> String { "混音总线".into() }
fn legacy_bus() -> bool { true }

pub const MAX_DEVICES: usize = 16;
pub const MAX_PROFILES: usize = 64;
pub const MAX_CHANNELS: usize = 32;

/// The volume the playback device that is on the board at start has: the
/// state the reference picture was taken in.
pub const START_MONITOR_VOLUME: f32 = 0.8;

/// A tile that is added to the board is switched on at full volume, the way a
/// new tile of the original starts out (`-[LBTile init]`).
pub const NEW_TILE_VOLUME: f32 = 1.0;

/// What a place of the Sources column carries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SourceKind {
    /// A capture device of the machine.
    Device,
    /// Audio sent by other apps to this board's system output.
    PassThru,
    Application,
    System,
    File,
    Network,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub name: String,
    pub id: String,
    /// What the tile carries: a device of the machine or the audio of the
    /// system itself.
    pub kind: SourceKind,
    pub enabled: bool,
    pub channels: usize,
    pub volume: f32,
    pub muted: bool,
    pub options_open: bool,
    pub format: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Monitor {
    pub name: String,
    pub id: String,
    pub enabled: bool,
    pub channels: usize,
    pub volume: f32,
    pub muted: bool,
    pub options_open: bool,
    pub format: String,
}

#[derive(Clone, Copy)]
pub enum DeviceSlot { Input, Application, Output }

/// The fields replaced by a device selection. Faders, transport and canvas
/// coordinates belong to the tile and survive a change of endpoint.
struct DeviceChoice {
    id: String,
    name: String,
    channels: usize,
    format: String,
}

impl DeviceChoice {
    fn physical(d: &DeviceInfo) -> Self {
        Self { id: d.id.clone(), name: d.name.clone(), channels: d.channels.max(1),
            format: format_line(d.sample_rate, d.channels) }
    }

    fn application(id: &str, name: &str) -> Self {
        Self { id: id.into(), name: name.into(), channels: 2, format: "Application Audio".into() }
    }

    fn virtual_device(d: &VirtualDevice) -> Self {
        Self { id: d.io_uid(), name: d.name.clone(), channels: d.channels,
            format: format_line(d.format.sample_rate, d.channels) }
    }
}

/// OS-facing identity and format. A profile can change without renaming the endpoint.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VirtualDevice {
    pub id: u64,
    pub name: String,
    pub enabled: bool,
    pub channels: usize,
    pub format: Format,
}

// A graph device UID, separate from the public OS endpoint and from CPAL's host IDs.
const VIRTUAL_IO_PREFIX: &str = "cuttlefish:virtual:";

pub fn virtual_io_id(uid: &str) -> Option<u64> {
    uid.strip_prefix(VIRTUAL_IO_PREFIX)?.parse().ok()
}

impl VirtualDevice {
    pub fn io_uid(&self) -> String { format!("{VIRTUAL_IO_PREFIX}{}", self.id) }

    fn target(&self) -> Target {
        Target::Virtual { id: self.id, channels: self.channels, format: self.format }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    #[serde(default = "default_rate")]
    pub sample_rate: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_clock: Option<String>,
    pub id: u64,
    pub name: String,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<u64>,
    #[serde(default = "legacy_bus")]
    pub bus_present: bool,
    #[serde(default = "default_bus_name")]
    pub bus_name: String,
    #[serde(default)]
    pub local_bus_gain: bool,
    pub volume: f32,
    pub muted: bool,
    pub sources: Vec<Source>,
    pub monitors: Vec<Monitor>,
    /// Unbound I/O tiles use the same positional addresses as wires and placements.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending: Vec<Node>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, media::MediaInput>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub recorders: BTreeMap<String, media::MediaOutput>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub network: BTreeMap<String, audio::network::Settings>,
    pub out_channels: usize,
    pub out_names: Vec<String>,
    pub wires: Vec<Wire>,
    #[serde(default)]
    pub effects: Vec<Effect>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<PluginNode>,
    #[serde(default)]
    pub placements: Vec<Placement>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    Wire(usize),
    Source(usize),
    Monitor(usize),
    Bus,
    Effect(u64),
    Plugin(u64),
}

#[derive(Clone)]
pub struct Model {
    pub profiles: Vec<Profile>,
    pub devices: Vec<VirtualDevice>,
    pub active: usize,
    pub next_id: u64,
    /// Capture devices of the machine that may still be added to the board.
    pub available_sources: Vec<DeviceInfo>,
    /// Playback devices of the machine that may still be added to the board.
    pub available_monitors: Vec<DeviceInfo>,
    pub plugin_paths: Vec<PathBuf>,
    pub selection: Option<Selection>,
}

impl Deref for Model {
    type Target = Profile;

    fn deref(&self) -> &Self::Target {
        &self.profiles[self.active]
    }
}

impl DerefMut for Model {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.profiles[self.active]
    }
}

impl Profile {
    fn new(id: u64, name: String) -> Self {
        Self {
            id, name, sample_rate: default_rate(), output_clock: None, enabled: false, device_id: None, bus_present: false, bus_name: default_bus_name(), local_bus_gain: true,
            volume: 1.0, muted: false, pending: Vec::new(),
            sources: Vec::new(), monitors: Vec::new(), files: BTreeMap::new(), recorders: BTreeMap::new(), network:BTreeMap::new(), out_channels: 2,
            out_names: default_channel_names(2), wires: Vec::new(),
            effects: Vec::new(), placements: Vec::new(),
            plugins: Vec::new(),
        }
    }

    /// Present system playback devices only, not virtual bridges, network
    /// senders or recorders. A missing choice is retained so reconnecting the
    /// same device never silently changes the reference.
    pub fn output_clock_candidates(&self) -> impl Iterator<Item=(&str, &str)> {
        self.monitors.iter().enumerate()
            .filter(|(i, m)| !self.pending.contains(&Node::Monitor(*i))
                && virtual_io_id(&m.id).is_none() && !self.network.contains_key(&m.id)
                && !self.recorders.contains_key(&m.id))
            .map(|(_, m)| (m.id.as_str(), m.name.as_str()))
            .chain(self.plugins.iter().filter_map(|p| match (&p.runtime, &p.target) {
                (PluginRuntime::DeviceOutput, Some(PluginTarget::Device { uid })) => Some((uid.as_str(), p.name.as_str())),
                _ => None,
            }))
    }

    #[cfg(test)]
    pub fn plan<'a>(&self, published: impl Fn(u64) -> Option<&'a VirtualDevice>) -> audio::Plan {
        self.plan_with_modules(published, &crate::control::settings::BuiltinModules::default())
    }

    pub fn plan_with_modules<'a>(
        &self,
        published: impl Fn(u64) -> Option<&'a VirtualDevice>,
        modules: &crate::control::settings::BuiltinModules,
    ) -> audio::Plan {
        let bridge = |id| {
            if !modules.virtual_devices {
                return None;
            }
            published(id).map(VirtualDevice::target)
        };
        let device_target = |uid: &str| match virtual_io_id(uid) {
            Some(id) => bridge(id),
            None => Some(Target::Device(uid.to_owned())),
        };
        let sources: Vec<_> = self.sources.iter().enumerate().map(|(i, source)| {
            if !source.enabled || self.pending.contains(&Node::Source(i)) { return None; }
            match source.kind {
                SourceKind::Device => device_target(&source.id),
                SourceKind::Application => modules.capture.then(|| Target::Application(source.id.clone())),
                SourceKind::PassThru => None, // legacy input; converted before planning
                SourceKind::System => modules.capture.then_some(Target::System),
                SourceKind::Network => modules.network.then(|| self.network.get(&source.id).map(|s| Target::Network { id:source.id.clone(),settings:s.clone() })).flatten(),
                SourceKind::File => modules.media.then(|| self.files.get(&source.id).map(|file| Target::MediaInput { id: source.id.clone(), file: file.clone() })).flatten(),
            }
        }).collect();
        let outputs: Vec<_> = self.monitors.iter().enumerate().map(|(i, monitor)| {
            if !monitor.enabled || self.pending.contains(&Node::Monitor(i)) { return None; }
            if let Some(recorder) = self.recorders.get(&monitor.id) {
                return modules.media.then(|| Target::MediaOutput { id: monitor.id.clone(), recorder: recorder.clone() });
            }
            if let Some(settings) = self.network.get(&monitor.id) {
                return modules.network.then(|| Target::Network { id: monitor.id.clone(), settings: settings.clone() });
            }
            device_target(&monitor.id)
        }).collect();
        let bus_gain = if self.muted { 0.0 } else { self.volume };
        let effects: Vec<_> = self.effects.iter().cloned().map(|mut effect| {
            let enabled = match &effect.kind {
                EffectKind::Mix { .. } => true,
                EffectKind::Builtin(_) => modules.builtin_effects,
                EffectKind::Analyzer(_) => modules.analyzers,
                EffectKind::VoiceChanger(_) => modules.voice_changer,
                EffectKind::Extension { .. } => modules.local_extensions && modules.builtin_effects,
                EffectKind::Vst3 { .. } => modules.vst3_host,
                EffectKind::Hosted { key, .. } => match key {
                    soundrouter_hosted::PluginKey::Clap { .. } => modules.clap_host,
                    soundrouter_hosted::PluginKey::AudioUnit { .. } => modules.au_host,
                },
            };
            if !enabled {
                effect.bypass = true;
            }
            effect
        }).collect();
        let graph = audio::Graph {
            output_clock: None,
            scope: self.id,
            master: if !self.enabled { 0.0 } else if self.bus_present { bus_gain } else { 1.0 },
            out_channels: if self.bus_present { self.out_channels } else { 0 },
            source_gain: self.sources.iter().map(|s| if s.enabled && !s.muted { s.volume } else { 0.0 }).collect(),
            monitor_gain: self.monitors.iter().map(|m| if m.enabled && !m.muted { m.volume } else { 0.0 }).collect(),
            effects,
            wires: self.wires.clone(),
        };
        let mut plan = audio::Plan { graph, sources, outputs };
        crate::plugins::nodes::compile_with_modules(self, &mut plan, bridge, modules);
        if let Some(uid) = &self.output_clock {
            plan.graph.output_clock = plan.outputs.iter().position(|target|
                matches!(target, Some(Target::Device(device)) if device == uid));
        }
        if !self.enabled { plan.graph.monitor_gain.fill(0.0); }
        plan
    }

    pub fn valid_media(&self) -> bool {
        self.sources.iter().all(|s| match s.kind {
            SourceKind::Network => self.network.get(&s.id).is_some_and(|n| n.channels == s.channels),
            SourceKind::System => s.channels == 2,
            SourceKind::File => self.files.get(&s.id).is_some_and(|file| file.valid() && file.channels == s.channels),
            _ => true,
        }) && self.network.iter().all(|(id,n)| {
            let inputs=self.sources.iter().filter(|s|s.kind==SourceKind::Network && &s.id==id).count();
            let outputs=self.monitors.iter().filter(|m|&m.id==id && m.channels==n.channels).count();
            !self.recorders.contains_key(id) && inputs+outputs==1 && n.validate(if inputs==1 {audio::network::Direction::Receive} else {audio::network::Direction::Send}).is_ok()
        }) && self.files.keys().all(|id| self.sources.iter().filter(|s| s.kind == SourceKind::File && &s.id == id).count() == 1)
            && self.recorders.iter().all(|(id, r)| r.valid() && self.monitors.iter().filter(|m| &m.id == id).count() == 1
                && self.monitors.iter().any(|m| &m.id == id && m.channels == r.channels))
    }

    pub fn valid_endpoint(&self, endpoint: Endpoint) -> bool {
        let channel = endpoint.channel();
        match endpoint.node() {
            Node::Source(device) => self.sources.get(device).is_some_and(|s| channel < s.channels),
            Node::Monitor(device) => self.monitors.get(device).is_some_and(|m| channel < m.channels),
            Node::Bus => self.bus_present && channel < self.out_channels,
            Node::Effect(id) => self.effects.iter().any(|e| e.id == id && (channel < e.channels ||
                (channel == e.channels && matches!(endpoint, Endpoint::EffectIn { .. }) && matches!(&e.kind, EffectKind::Builtin(s) if s.accepts_sidechain())))),
            Node::Plugin(id) => self.plugins.iter().find(|p| p.id == id).is_some_and(|p| match endpoint {
                Endpoint::PluginIn { .. } => channel < p.input_channels,
                Endpoint::PluginOut { .. } => channel < p.output_channels,
                _ => false,
            }),
        }
    }

    pub fn contains_node(&self, node: Node) -> bool {
        match node {
            Node::Source(i) => i < self.sources.len(),
            Node::Monitor(i) => i < self.monitors.len(),
            Node::Bus => self.bus_present,
            Node::Effect(id) => self.effects.iter().any(|e| e.id == id),
            Node::Plugin(id) => self.plugins.iter().any(|p| p.id == id),
        }
    }

    pub fn device_slot(&self, node: Node) -> Option<DeviceSlot> {
        match node {
            Node::Plugin(id) => match self.plugins.iter().find(|p| p.id == id)?.runtime {
                PluginRuntime::DeviceInput => Some(DeviceSlot::Input),
                PluginRuntime::DeviceOutput => Some(DeviceSlot::Output),
                PluginRuntime::ApplicationInput => Some(DeviceSlot::Application),
                _ => None,
            },
            Node::Source(i) => match self.sources.get(i)?.kind {
                SourceKind::Device => Some(DeviceSlot::Input),
                SourceKind::Application => Some(DeviceSlot::Application),
                _ => None,
            },
            Node::Monitor(i) => {
                let id = &self.monitors.get(i)?.id;
                (!self.recorders.contains_key(id) && !self.network.contains_key(id)).then_some(DeviceSlot::Output)
            }
            _ => None,
        }
    }

    pub fn set_position(&mut self, node: Node, x: f32, y: f32) {
        let placement = Placement { node, x, y };
        if let Some(saved) = self.placements.iter_mut().find(|p| p.node == node) {
            *saved = placement;
        } else {
            self.placements.push(placement);
        }
    }
}

impl Model {
    pub fn new() -> Self {
        Self {
            profiles: vec![Profile::new(1, "cuttlefish".to_owned())],
            devices: vec![VirtualDevice { id: 1, name: "cuttlefish".to_owned(), enabled: true,
                channels: 2, format: Format::default() }],
            active: 0,
            next_id: 2,
            available_sources: Vec::new(),
            available_monitors: Vec::new(),
            plugin_paths: Vec::new(),
            selection: None,
        }
    }

    /// True when a wire already runs between these two points.
    ///
    /// Mirrors `-[LBWireView _wireExistsThatIsnt:withSourceUID:andTargetUID:]`
    /// of the original: a second wire between the same pair is never created.
    pub fn has_wire(&self, from: Endpoint, to: Endpoint) -> bool {
        self.wires.iter().any(|w| w.from == from && w.to == to)
    }

    pub fn can_connect(&self, from: Endpoint, to: Endpoint) -> bool {
        from.sends() && !to.sends() && from.node() != to.node()
    }

    pub fn connect(&mut self, from: Endpoint, to: Endpoint) -> bool {
        if !self.can_connect(from, to) || !self.valid_endpoint(from) || !self.valid_endpoint(to) || self.has_wire(from, to) {
            return false;
        }
        self.wires.push(Wire { from, to });
        if profile::execution_order_with_plugins(&self.effects, &self.plugins, &self.wires).is_none() {
            self.wires.pop();
            return false;
        }
        self.selection = Some(Selection::Wire(self.wires.len() - 1));
        true
    }

    pub fn disconnect(&mut self, wire: usize) {
        if wire < self.wires.len() {
            self.wires.remove(wire);
            if let Some(Selection::Wire(selected)) = self.selection {
                self.selection = if selected == wire { None } else {
                    Some(Selection::Wire(selected - usize::from(selected > wire)))
                };
            }
        }
    }

    /// Fill the output bus from a capture device.
    ///
    /// Rule taken from the original's `-[LBDevice _autoMapChannelsForSource:]`
    /// (`0x100020480`). There the receiver is the output group and the
    /// argument is the capture device, so the wire runs from the capture
    /// channel to the bus channel.
    ///
    /// A capture device with more than one channel is mapped channel by
    /// channel: bus channel `i` takes capture channel `i`, and the mapping
    /// stops at the smaller of the two channel counts. A capture device with a
    /// single channel is the one exception, it is sent to the first two bus
    /// channels, so a mono microphone feeds both sides of a stereo bus.
    pub fn auto_map_source(&mut self, device: usize) {
        if !self.bus_present || self.effects.iter().any(|e| matches!(e.kind, EffectKind::Mix { .. })) { return; }
        let Some(src) = self.sources.get(device) else { return };
        let count = src.channels.max(1);
        let out = self.out_channels.max(1);
        let spread_mono = count == 1 && src.kind != SourceKind::PassThru;
        let last = if spread_mono { out.min(2) } else { out.min(count) };
        for channel in 0..last {
            // A mono capture device is sent to both of the first bus channels.
            let from = Endpoint::Source {
                device,
                channel: if spread_mono { 0 } else { channel },
            };
            let to = Endpoint::OutputIn { channel };
            if !self.has_wire(from, to) {
                self.wires.push(Wire { from, to });
            }
        }
    }

    /// Fill a playback device from the output bus.
    ///
    /// Rule taken from the original's `-[LBDevice _autoMapChannelsForMonitor:]`
    /// (`0x10002010c`). There the receiver is the output group again, so the
    /// wire runs from the bus channel to the playback channel: playback
    /// channel `i` takes bus channel `i`, and the mapping stops at the smaller
    /// of the two channel counts. There is no special case for a mono device
    /// on this side.
    pub fn auto_map_monitor(&mut self, device: usize) {
        if !self.bus_present || self.effects.iter().any(|e| matches!(e.kind, EffectKind::Mix { .. })) { return; }
        let Some(mon) = self.monitors.get(device) else { return };
        if virtual_io_id(&mon.id).is_some() { return; }
        let count = mon.channels.max(1);
        let out = self.out_channels.max(1);
        for channel in 0..count.min(out) {
            let from = Endpoint::Output { channel };
            let to = Endpoint::Monitor { device, channel };
            if !self.has_wire(from, to) {
                self.wires.push(Wire { from, to });
            }
        }
    }

    /// Add the next capture device of the machine that is not on the board yet.
    /// Returns true when one was added.
    #[cfg(test)]
    fn add_next_source(&mut self) -> bool {
        let next = self.available_sources.iter().find(|device| !self.has_source(SourceKind::Device, &device.id)).cloned();
        next.is_some_and(|device| self.add_source(&device, true))
    }

    pub fn has_source(&self, kind: SourceKind, id: &str) -> bool {
        self.sources.iter().any(|source| source.kind == kind && source.id == id)
    }

    #[cfg(test)]
    pub fn add_source(&mut self, device: &DeviceInfo, enabled: bool) -> bool {
        self.insert_io(DeviceSlot::Input, DeviceChoice::physical(device), enabled, NEW_TILE_VOLUME, false).is_ok()
    }

    pub fn add_application(&mut self, id: &str, name: &str) -> bool {
        self.insert_io(DeviceSlot::Application, DeviceChoice::application(id, name), true, NEW_TILE_VOLUME, false).is_ok()
    }

    fn lookup_io(&self, slot: DeviceSlot, uid: &str, apps: &[crate::virtual_audio::Application]) -> Result<DeviceChoice, String> {
        if !matches!(slot, DeviceSlot::Application) {
            if let Some(id) = virtual_io_id(uid) {
                if !cfg!(any(target_os = "macos", target_os = "linux", windows)) {
                    return Err("此平台请在系统设备列表选择音频端点。".into());
                }
                return self.devices.iter().find(|d| d.id == id).map(DeviceChoice::virtual_device)
                    .ok_or_else(|| "虚拟设备已移除，请选择其他设备。".into());
            }
        }
        match slot {
            DeviceSlot::Input => self.available_sources.iter().find(|d| d.id == uid).map(DeviceChoice::physical)
                .ok_or_else(|| "输入设备不存在，请刷新设备列表。".into()),
            DeviceSlot::Output => self.available_monitors.iter().find(|d| d.id == uid).map(DeviceChoice::physical)
                .ok_or_else(|| "监听设备不存在，请刷新设备列表。".into()),
            DeviceSlot::Application => apps.iter().find(|a| a.id == uid).map(|a| DeviceChoice::application(&a.id, &a.name))
                .ok_or_else(|| "应用不存在，请刷新设备列表。".into()),
        }
    }

    pub fn add_io(&mut self, slot: DeviceSlot, uid: Option<&str>, apps: &[crate::virtual_audio::Application]) -> Result<Node, String> {
        if let Some(uid) = uid {
            let choice = self.lookup_io(slot, uid, apps)?;
            return self.insert_io(slot, choice, true, NEW_TILE_VOLUME, false);
        }
        let name = match slot {
            DeviceSlot::Input => "音频输入", DeviceSlot::Application => "应用音频", DeviceSlot::Output => "音频输出",
        };
        let id = format!("pending-{}", self.allocate_id().ok_or("节点编号已用尽。")?);
        let choice = DeviceChoice { id, name: name.into(), channels: 2, format: "".into() };
        let node = self.insert_io(slot, choice, true, NEW_TILE_VOLUME, false)?;
        self.pending.push(node);
        Ok(node)
    }

    fn insert_io(&mut self, slot: DeviceSlot, choice: DeviceChoice, enabled: bool, volume: f32, options_open: bool) -> Result<Node, String> {
        let DeviceChoice { id, name, channels, format } = choice;
        match slot {
            DeviceSlot::Input | DeviceSlot::Application => {
                let kind = if matches!(slot, DeviceSlot::Input) { SourceKind::Device } else { SourceKind::Application };
                let index = self.sources.len();
                self.add_source_tile(Source { id, name, channels, format, kind, enabled, volume, options_open, muted: false })
                    .then_some(Node::Source(index)).ok_or_else(|| "此输入已在方案中。".into())
            }
            DeviceSlot::Output => {
                if self.monitors.iter().any(|m| m.id == id) { return Err("此监听已在方案中。".into()); }
                let index = self.monitors.len();
                self.monitors.push(Monitor { id, name, channels, format, enabled, volume, options_open, muted: false });
                self.auto_map_monitor(index);
                Ok(Node::Monitor(index))
            }
        }
    }

    pub fn select_io(&mut self, node: Node, uid: &str, apps: &[crate::virtual_audio::Application]) -> Result<(), String> {
        let slot = match node {
            Node::Source(i) if self.sources.get(i).is_some_and(|s| s.kind == SourceKind::PassThru) => DeviceSlot::Input,
            _ => self.device_slot(node).ok_or("请在音频输入、音频输出或应用节点上选择设备。")?,
        };
        let DeviceChoice { id, name, channels, format } = self.lookup_io(slot, uid, apps)?;
        match node {
            Node::Plugin(plugin_id) => {
                if !(1..=MAX_CHANNELS).contains(&channels) { return Err("节点设备需要 1–32 个通道。".into()); }
                let plugin = self.plugins.iter_mut().find(|p| p.id == plugin_id).unwrap();
                plugin.target = Some(if matches!(slot, DeviceSlot::Application) {
                    PluginTarget::Application { id }
                } else if let Some(id) = virtual_io_id(&id) {
                    PluginTarget::Virtual { id }
                } else {
                    PluginTarget::Device { uid: id }
                });
                if plugin.runtime.is_source() { plugin.output_channels = channels; }
                else { plugin.input_channels = channels; }
            }
            Node::Source(i) => {
                let kind = if matches!(slot, DeviceSlot::Application) { SourceKind::Application } else { SourceKind::Device };
                if self.sources.iter().enumerate().any(|(j, s)| i != j && s.kind == kind && s.id == id) {
                    return Err("此输入已在方案中。".into());
                }
                let s = &mut self.sources[i];
                s.kind = kind;
                (s.id, s.name, s.channels, s.format) = (id, name, channels, format);
            }
            Node::Monitor(i) => {
                if self.monitors.iter().enumerate().any(|(j, m)| i != j && m.id == id) {
                    return Err("此监听已在方案中。".into());
                }
                let m = &mut self.monitors[i];
                (m.id, m.name, m.channels, m.format) = (id, name, channels, format);
            }
            _ => unreachable!(),
        }
        self.pending.retain(|n| *n != node);
        self.trim_node_wires(node, channels);
        Ok(())
    }

    pub fn add_system(&mut self) -> bool {
        self.add_source_tile(Source {
            id: "system".into(), kind: SourceKind::System, name: "系统混音".into(), format: "系统音频 · 2 通道".into(),
            channels: 2, enabled: true, muted: false, volume: NEW_TILE_VOLUME, options_open: false,
        })
    }

    pub fn add_file(&mut self, file: media::MediaInput) -> Result<(), String> {
        let id = format!("file-{}", self.allocate_id().ok_or("节点编号已用尽。")?);
        let added = self.add_source_tile(Source {
            name: media::filename(&file.path), id: id.clone(), kind: SourceKind::File, enabled: true,
            channels: file.channels, volume: NEW_TILE_VOLUME, muted: false, options_open: false,
            format: format!("{} · {}", media::format(&file.path)?.to_uppercase(), format_line(file.sample_rate, file.channels)),
        });
        if !added { return Err("文件节点编号已被使用。".into()); }
        self.files.insert(id, file);
        Ok(())
    }

    pub fn add_network(&mut self, dir:audio::network::Direction, settings:audio::network::Settings) -> Result<Node,String> {
        settings.validate(dir)?;
        let id=format!("udp-{}",self.allocate_id().ok_or("节点编号已用尽。")?);
        let format=format_line(settings.sample_rate,settings.channels);
        let name=format!("{}:{}",settings.address,settings.port);
        let node = if dir==audio::network::Direction::Receive {
            let index = self.sources.len();
            if !self.add_source_tile(Source {name,id:id.clone(),kind:SourceKind::Network,enabled:true,channels:settings.channels,volume:1.,muted:false,options_open:false,format}) {
                return Err("网络节点编号已被使用。".into());
            }
            Node::Source(index)
        } else {
            let index=self.monitors.len(); self.monitors.push(Monitor{name,id:id.clone(),enabled:true,channels:settings.channels,volume:1.,muted:false,options_open:false,format}); self.auto_map_monitor(index);
            Node::Monitor(index)
        };
        self.network.insert(id,settings); Ok(node)
    }

    pub fn add_recorder(&mut self, recorder: media::MediaOutput) -> Result<(), String> {
        if self.recorders.values().any(|r| r.path == recorder.path) { return Err("此方案已有录音节点使用该文件名。".into()); }
        let id = format!("take-{}", self.allocate_id().ok_or("节点编号已用尽。")?);
        if self.monitors.iter().any(|m| m.id == id) { return Err("录音节点编号已被使用。".into()); }
        let index = self.monitors.len();
        self.monitors.push(Monitor {
            name: media::filename(&recorder.path), id: id.clone(), enabled: false,
            channels: recorder.channels, volume: NEW_TILE_VOLUME, muted: false, options_open: false,
            format: format!("{} · {} 通道", media::format(&recorder.path)?.to_uppercase(), recorder.channels),
        });
        self.recorders.insert(id, recorder);
        self.auto_map_monitor(index);
        Ok(())
    }

    pub fn add_passthru(&mut self) -> bool {
        let channels = self.out_channels;
        self.add_source_tile(Source {
            name: "Pass-Thru".to_owned(), id: String::new(), kind: SourceKind::PassThru,
            enabled: true, channels, volume: NEW_TILE_VOLUME, muted: false,
            options_open: false, format: "Virtual Device Playback".to_owned(),
        })
    }

    fn add_source_tile(&mut self, source: Source) -> bool {
        if self.has_source(source.kind.clone(), &source.id) { return false; }
        let index = self.sources.len();
        self.sources.push(source);
        self.auto_map_source(index);
        true
    }

    /// Add the next playback device of the machine that is not on the board yet.
    #[cfg(test)]
    fn add_next_monitor(&mut self) -> bool {
        let next = self.available_monitors.iter().find(|device| !self.monitors.iter().any(|m| m.id == device.id)).cloned();
        next.is_some_and(|device| self.add_monitor(&device, NEW_TILE_VOLUME, false))
    }

    #[cfg(test)]
    pub fn add_monitor(&mut self, device: &DeviceInfo, volume: f32, options_open: bool) -> bool {
        self.insert_io(DeviceSlot::Output, DeviceChoice::physical(device), true, volume, options_open).is_ok()
    }

    /// Take a capture device off the board. The wires that touch it go with
    /// it and the devices after it move up one place.
    pub fn remove_source(&mut self, index: usize) {
        if index >= self.sources.len() {
            return;
        }
        let removed = self.sources.remove(index);
        self.network.remove(&removed.id);
        if removed.kind == SourceKind::File { self.files.remove(&removed.id); }
        self.wires.retain(|w| {
            !matches!(w.from, Endpoint::Source { device, .. } if device == index)
                && !matches!(w.to, Endpoint::Source { device, .. } if device == index)
        });
        for wire in &mut self.wires {
            if let Endpoint::Source { device, .. } = &mut wire.from {
                if *device > index {
                    *device -= 1;
                }
            }
        }
        self.forget_node(Node::Source(index));
        self.selection = None;
    }

    /// Take a playback device off the board.
    pub fn remove_monitor(&mut self, index: usize) {
        if index >= self.monitors.len() {
            return;
        }
        let removed = self.monitors.remove(index);
        self.network.remove(&removed.id);
        self.recorders.remove(&removed.id);
        self.wires.retain(|w| {
            !matches!(w.from, Endpoint::Monitor { device, .. } if device == index)
                && !matches!(w.to, Endpoint::Monitor { device, .. } if device == index)
        });
        for wire in &mut self.wires {
            if let Endpoint::Monitor { device, .. } = &mut wire.from {
                if *device > index {
                    *device -= 1;
                }
            }
            if let Endpoint::Monitor { device, .. } = &mut wire.to {
                if *device > index {
                    *device -= 1;
                }
            }
        }
        self.forget_node(Node::Monitor(index));
        self.selection = None;
    }

    fn allocate_id(&mut self) -> Option<u64> {
        let id = self.next_id;
        self.next_id = id.checked_add(1)?;
        Some(id)
    }

    pub fn add_profile(&mut self, duplicate: bool) -> bool {
        if self.profiles.len() >= MAX_PROFILES { return false; }
        let Some(id) = self.allocate_id() else { return false; };
        let taken = |name: &str| self.profiles.iter().any(|p| p.name == name);
        let name = if duplicate {
            (1..).map(|i| {
                let suffix = if i == 1 { " 副本".into() } else { format!(" 副本 ({i})") };
                self.name.chars().take(64 - suffix.chars().count()).collect::<String>() + &suffix
            }).find(|name| !taken(name)).unwrap()
        } else {
            (1..).map(|i| format!("方案 {i}")).find(|name| !taken(name)).unwrap()
        };
        let mut profile = if duplicate { (**self).clone() } else { Profile::new(id, name.clone()) };
        profile.name = name;
        profile.id = id;
        profile.enabled = false;
        self.profiles.push(profile);
        self.active = self.profiles.len() - 1;
        self.selection = None;
        true
    }

    pub fn remove_profile(&mut self) -> bool {
        if self.profiles.len() <= 1 { return false; }
        self.profiles.remove(self.active);
        self.active = self.active.min(self.profiles.len() - 1);
        self.selection = None;
        true
    }

    pub fn select_profile(&mut self, index: usize) {
        if index < self.profiles.len() {
            self.active = index;
            self.selection = None;
        }
    }

    pub fn rename_profile(&mut self, name: &str) -> Result<(), &'static str> {
        let name = checked_name(name)?;
        if self.profiles.iter().any(|profile| profile.id != self.id && profile.name == name) {
            return Err("已有同名方案。");
        }
        self.name = name.to_owned();
        Ok(())
    }

    pub fn set_running(&mut self, running: bool) {
        if running {
            let outputs: Vec<_> = self.virtual_outputs().collect();
            for profile in &mut self.profiles {
                if profile.virtual_outputs().any(|id| outputs.contains(&id)) { profile.enabled = false; }
            }
        }
        self.enabled = running;
    }

    pub fn add_mix(&mut self) -> Option<Node> {
        if !self.bus_present {
            self.bus_present = true;
            return Some(Node::Bus);
        }
        let name = (2..).map(|n| format!("混音总线 {n}"))
            .find(|name| name != &self.bus_name && !self.effects.iter().any(|e| e.kind.name() == name))?;
        let kind = EffectKind::Mix { name, channel_names: default_channel_names(2), volume: 1., muted: false };
        self.add_effect(kind, 2, false).map(Node::Effect)
    }

    pub fn add_device(&mut self) -> Option<u64> {
        if self.devices.len() >= MAX_DEVICES { return None; }
        let id = self.allocate_id()?;
        let name = unique_name(format!("cuttlefish {id}"), |name| self.devices.iter().any(|d| d.name == name));
        self.devices.push(VirtualDevice { id, name, enabled: true, channels: 2, format: Format::default() });
        Some(id)
    }

    pub fn update_device(&mut self, device: &VirtualDevice) -> Result<(), &'static str> {
        let name = checked_name(&device.name)?;
        if self.devices.iter().any(|d| d.id != device.id && d.name == name) {
            return Err("已有同名虚拟设备。");
        }
        if !(1..=MAX_CHANNELS).contains(&device.channels) || !device.format.valid() {
            return Err("设备格式超出支持范围。");
        }
        let Some(current) = self.devices.iter_mut().find(|d| d.id == device.id) else { return Err("设备已移除。") };
        *current = device.clone();
        current.name = name.to_owned();
        for profile in &mut self.profiles {
            profile.refresh_virtual_io(current);
        }
        self.selection = None;
        Ok(())
    }

    pub fn remove_device(&mut self, id: u64) {
        self.devices.retain(|device| device.id != id);
    }

    pub fn add_effect(&mut self, kind: EffectKind, channels: usize, insert_before_bus: bool) -> Option<u64> {
        if self.effects.len() >= profile::MAX_EFFECTS || !kind.valid_width(channels) { return None; }
        let id = self.effects.iter().map(|effect| effect.id).max().unwrap_or(0).checked_add(1)?;
        self.effects.push(Effect { id, kind, channels, bypass: false });
        if insert_before_bus {
            self.ensure_routed_bus();
            let inserts = channels.min(self.out_channels);
            for wire in &mut self.wires {
                if let Endpoint::OutputIn { channel } = wire.to {
                    if channel < inserts { wire.to = Endpoint::EffectIn { id, channel }; }
                }
            }
            for channel in 0..inserts {
                self.wires.push(Wire { from: Endpoint::EffectOut { id, channel }, to: Endpoint::OutputIn { channel } });
            }
        }
        self.selection = Some(Selection::Effect(id));
        Some(id)
    }

    pub fn add_plugin_node(&mut self, mut plugin: PluginNode) -> Option<u64> {
        plugin.id = self.next_id;
        if self.plugins.len() >= profile::MAX_NODE_PLUGINS || !plugin.valid() {
            return None;
        }
        let id = self.allocate_id()?;
        plugin.id = id;
        self.plugins.push(plugin);
        self.selection = Some(Selection::Plugin(id));
        Some(id)
    }

    pub fn remove_plugin_node(&mut self, id: u64) {
        self.plugins.retain(|plugin| plugin.id != id);
        self.wires.retain(|wire| wire.from.node() != Node::Plugin(id) && wire.to.node() != Node::Plugin(id));
        self.placements.retain(|p| p.node != Node::Plugin(id));
        self.selection = None;
    }

    pub fn remove_effect(&mut self, id: u64) {
        self.effects.retain(|effect| effect.id != id);
        self.wires.retain(|wire| wire.from.node() != Node::Effect(id) && wire.to.node() != Node::Effect(id));
        self.placements.retain(|p| p.node != Node::Effect(id));
        self.selection = None;
    }

    pub fn remove_bus(&mut self) {
        self.bus_name = default_bus_name();
        self.out_channels = 2;
        self.out_names = default_channel_names(2);
        self.bus_present = false;
        self.volume = 1.0;
        self.muted = false;
        self.wires.retain(|w| w.from.node() != Node::Bus && w.to.node() != Node::Bus);
        self.forget_node(Node::Bus);
        self.selection = None;
    }

    pub fn delete_selection(&mut self) {
        match self.selection.take() {
            Some(Selection::Wire(i)) => self.disconnect(i),
            Some(Selection::Source(i)) => self.remove_source(i),
            Some(Selection::Monitor(i)) => self.remove_monitor(i),
            Some(Selection::Effect(id)) => self.remove_effect(id),
            Some(Selection::Plugin(id)) => self.remove_plugin_node(id),
            Some(Selection::Bus) => self.remove_bus(),
            None => {}
        }
    }
}

impl Profile {
    pub fn is_mix(&self, id: u64) -> bool {
        self.effects.iter().any(|e| e.id == id && matches!(e.kind, EffectKind::Mix { .. }))
    }

    fn virtual_outputs(&self) -> impl Iterator<Item=u64> + '_ {
        self.monitors.iter().filter(|m| m.enabled).filter_map(|m| virtual_io_id(&m.id))
            .chain(self.plugins.iter().filter_map(|p| match p.target {
                Some(PluginTarget::Virtual { id }) if p.enabled && p.runtime.is_output() => Some(id),
                _ => None,
            }))
    }

    /// Preserve addresses by replacing old inputs in place and appending the
    /// former hidden sink after all existing monitors. Never auto-map other I/O.
    pub fn migrate_io(&mut self, devices: &[VirtualDevice]) -> bool {
        let device = self.device_id.take().and_then(|id| devices.iter().find(|d| d.id == id));
        let mut changed = !self.local_bus_gain;
        let (old_gain, old_mute) = (self.volume, self.muted);
        // Old master applied *after* all processing, even to direct routes.
        // When a branch bypasses the bus (or has downstream DSP), move the
        // master to every sink, keeping its former position and mute semantics.
        if !self.local_bus_gain && self.bus_present && (self.muted || self.volume != 1.0)
            && self.wires.iter().any(|w| match w.to.node() {
                Node::Monitor(_) => w.from.node() != Node::Bus,
                Node::Plugin(id) => w.from.node() != Node::Bus
                    && self.plugins.iter().any(|p| p.id == id && p.runtime.is_output()),
                _ => false,
            })
        {
            for monitor in &mut self.monitors {
                monitor.muted |= self.muted;
                monitor.volume = (monitor.volume * self.volume).min(15.848_932);
            }
            for plugin in self.plugins.iter_mut().filter(|p| p.runtime.is_output()) {
                plugin.muted |= self.muted;
                let gain = (plugin.volume * self.volume).min(15.848_932);
                if let Some(param) = plugin.parameters.iter_mut().find(|p| matches!(
                    p.binding, profile::PluginParameterBinding::GainDb
                )) {
                    // A declared range may be narrower than the old master.
                    // Never make a quiet route louder just to meet its minimum.
                    let db = 20.0 * gain.log10();
                    plugin.muted |= db < param.min;
                    param.value = db.clamp(param.min, param.max);
                    plugin.volume = 10.0_f32.powf(param.value / 20.0);
                } else {
                    plugin.volume = gain;
                }
            }
            self.volume = 1.0;
            self.muted = false;
        }
        self.local_bus_gain = true;
        for (i, source) in self.sources.iter_mut().enumerate() {
            if source.kind != SourceKind::PassThru { continue; }
            changed = true;
            source.kind = SourceKind::Device;
            if let Some(d) = device {
                source.id = d.io_uid();
                source.name.clone_from(&d.name);
                source.format = format_line(d.format.sample_rate, d.channels);
            } else {
                source.id = format!("pending-legacy-{i}");
                source.name = "音频输入".into();
                source.format.clear();
                self.pending.push(Node::Source(i));
            }
        }
        let Some(d) = device else { return changed };
        let index = self.monitors.len();
        self.monitors.push(Monitor {
            name: d.name.clone(), id: d.io_uid(), enabled: true, channels: d.channels,
            muted: old_mute && !self.muted,
            volume: if self.volume == 1.0 { old_gain } else { 1.0 },
            options_open: false, format: format_line(d.format.sample_rate, d.channels),
        });
        self.wires.extend((0..self.out_channels).map(|channel| Wire {
            from: Endpoint::Output { channel }, to: Endpoint::Monitor { device: index, channel },
        }));
        true
    }

    pub fn check_bus_io(&self) -> Result<(), &'static str> {
        let mut inputs = std::collections::HashSet::new();
        let mut outputs = std::collections::HashSet::new();
        for plugin in &self.plugins {
            let Some(PluginTarget::Virtual { id }) = plugin.target else { continue };
            let (seen, duplicate) = if plugin.runtime.is_source() {
                (&mut inputs, self.sources.iter().any(|s| s.kind == SourceKind::Device && virtual_io_id(&s.id) == Some(id))
                    || self.device_id == Some(id) && self.sources.iter().any(|s| s.kind == SourceKind::PassThru))
            } else {
                (&mut outputs, self.monitors.iter().any(|m| virtual_io_id(&m.id) == Some(id)) || self.device_id == Some(id))
            };
            if duplicate || !seen.insert(id) {
                return Err("同一方向的虚拟设备已在方案中，请从已有节点分线。" );
            }
        }
        let Some(bound) = self.device_id else { return Ok(()) };
        if self.monitors.iter().any(|m| virtual_io_id(&m.id) == Some(bound)) {
            return Err("总线和输出节点选了同一虚拟设备，请在总线上解除绑定或选择其他输出。");
        }
        if self.sources.iter().any(|s| s.kind == SourceKind::PassThru)
            && self.sources.iter().any(|s| s.kind == SourceKind::Device && virtual_io_id(&s.id) == Some(bound)) {
            return Err("Pass-Thru 已接收这台虚拟设备，请从已有输入分线。");
        }
        Ok(())
    }

    /// A device can change while a patch is in the undo history or saved as a preset.
    /// Retain tile identity and surviving connections when bringing its ports up to date.
    pub fn refresh_virtual_io(&mut self, device: &VirtualDevice) {
        let mut resized = Vec::new();
        let mut refresh = |node, name: &mut String, channels: &mut usize, format: &mut String| {
            name.clone_from(&device.name);
            *format = format_line(device.format.sample_rate, device.channels);
            if *channels > device.channels { resized.push(node); }
            *channels = device.channels;
        };
        for (i, s) in self.sources.iter_mut().enumerate() {
            if s.kind == SourceKind::Device && virtual_io_id(&s.id) == Some(device.id) {
                refresh(Node::Source(i), &mut s.name, &mut s.channels, &mut s.format);
            }
        }
        for (i, m) in self.monitors.iter_mut().enumerate() {
            if virtual_io_id(&m.id) == Some(device.id) {
                refresh(Node::Monitor(i), &mut m.name, &mut m.channels, &mut m.format);
            }
        }
        for plugin in &mut self.plugins {
            if matches!(plugin.target, Some(PluginTarget::Virtual { id }) if id == device.id) {
                if plugin.channels() > device.channels { resized.push(Node::Plugin(plugin.id)); }
                if plugin.runtime.is_source() { plugin.output_channels = device.channels; }
                else { plugin.input_channels = device.channels; }
            }
        }
        for node in resized { self.trim_node_wires(node, device.channels); }
    }

    fn forget_node(&mut self, removed: Node) {
        let shift = |node: &mut Node| {
            if *node == removed { return false; }
            match (node, removed) {
                (Node::Source(i), Node::Source(at)) | (Node::Monitor(i), Node::Monitor(at)) if *i > at => *i -= 1,
                _ => (),
            }
            true
        };
        self.placements.retain_mut(|p| shift(&mut p.node));
        self.pending.retain_mut(shift);
    }

    pub fn trim_node_wires(&mut self, node: Node, channels: usize) {
        let valid = |end: Endpoint| end.node() != node || end.channel() < channels;
        self.wires.retain(|w| valid(w.from) && valid(w.to));
    }

    /// Explicit legacy bus operations materialize the original channel mapping.
    pub fn ensure_routed_bus(&mut self) {
        if !self.bus_present { self.set_out_channels(self.out_channels); }
    }

    pub fn remove_channel(&mut self, channel: usize) {
        if self.out_channels <= 1 || channel >= self.out_channels { return; }
        let pass = self.sources.iter().position(|source| source.kind == SourceKind::PassThru);
        let shift = |endpoint: &mut Endpoint| {
            let slot = match endpoint {
                Endpoint::OutputIn { channel } | Endpoint::Output { channel } => channel,
                Endpoint::Source { device, channel } if Some(*device) == pass => channel,
                _ => return true,
            };
            if *slot == channel { return false; }
            *slot -= usize::from(*slot > channel);
            true
        };
        self.wires.retain_mut(|wire| shift(&mut wire.from) && shift(&mut wire.to));
        self.out_channels -= 1;
        self.out_names.remove(channel);
        if let Some(index) = pass { self.sources[index].channels -= 1; }
    }

    pub fn set_out_channels(&mut self, count: usize) {
        let count = count.clamp(1, MAX_CHANNELS);
        let had_bus = self.bus_present;
        self.bus_present = true;
        while self.out_channels > count {
            self.remove_channel(self.out_channels - 1);
        }
        let previous = self.out_channels;
        if had_bus && count == previous { return; }
        self.out_channels = count;
        self.out_names.extend(default_channel_names(count).into_iter().skip(previous));
        if let Some(pass) = self.sources.iter_mut().find(|source| source.kind == SourceKind::PassThru) {
            pass.channels = count;
        }
        // Auto-map only the new channels. Manually removed links stay removed.
        for channel in (if had_bus { previous } else { 0 })..count {
            for device in 0..self.sources.len() {
                let source = &self.sources[device];
                let mapped = if source.channels == 1 && source.kind != SourceKind::PassThru && channel < 2 {
                    Some(0)
                } else { (channel < source.channels).then_some(channel) };
                if let Some(mapped) = mapped {
                    self.wires.push(Wire { from: Endpoint::Source { device, channel: mapped }, to: Endpoint::OutputIn { channel } });
                }
            }
            for device in 0..self.monitors.len() {
                if channel < self.monitors[device].channels {
                    self.wires.push(Wire { from: Endpoint::Output { channel }, to: Endpoint::Monitor { device, channel } });
                }
            }
        }
    }
}

pub fn checked_name(name: &str) -> Result<&str, &'static str> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
        return Err("名称须为 1–64 个字符。");
    }
    Ok(name)
}

fn unique_name(base: String, taken: impl Fn(&str) -> bool) -> String {
    if !taken(&base) { return base; }
    (2..).map(|suffix| format!("{base} ({suffix})")).find(|name| !taken(name)).unwrap()
}

pub(crate) fn default_channel_names(channels: usize) -> Vec<String> {
    (0..channels).map(|i| match (channels, i) {
        (1, _) => "Channel 1 (Mono)".to_owned(),
        (_, 0) => "Channel 1 (L)".to_owned(),
        (_, 1) => "Channel 2 (R)".to_owned(),
        _ => format!("Channel {}", i + 1),
    }).collect()
}

/// One end of a wire, as it is named on the board.
pub fn endpoint(endpoint: Endpoint) -> String {
    match endpoint {
        Endpoint::Source { device, channel } => format!("source {device} channel {channel}"),
        Endpoint::OutputIn { channel } => format!("bus input {channel}"),
        Endpoint::Output { channel } => format!("bus output {channel}"),
        Endpoint::Monitor { device, channel } => format!("monitor {device} channel {channel}"),
        Endpoint::EffectIn { id, channel } => format!("effect {id} input {channel}"),
        Endpoint::EffectOut { id, channel } => format!("effect {id} output {channel}"),
        Endpoint::PluginIn { id, channel } => format!("plugin {id} input {channel}"),
        Endpoint::PluginOut { id, channel } => format!("plugin {id} output {channel}"),
    }
}

/// How a device is described under its name.
pub(crate) fn format_line(sample_rate: u32, channels: usize) -> String {
    format!(
        "{} kHz, {} channel{}",
        sample_rate as f64 / 1000.0,
        channels,
        if channels == 1 { "" } else { "s" }
    )
}

#[cfg(test)]
pub(crate) mod tests {
    //! The mechanics sheet is checked against the running model here: the
    //! sheet says what the rules are, these tests say what the program does.

    use super::*;
    use crate::audio::DeviceInfo;
    use crate::selftest;

    /// The sheet as a list of (name, value) pairs.
    ///
    /// The sheet is written by hand, so it is read with a small scanner
    /// instead of a library.
    pub(crate) fn sheet() -> Vec<(String, String)> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/mechanics.json");
        let text = std::fs::read_to_string(&path).expect("the mechanics sheet is there");
        let mut out = Vec::new();
        for piece in text.split("\"name\":").skip(1) {
            let piece = piece.trim_start();
            let Some(rest) = piece.strip_prefix('"') else {
                continue;
            };
            let Some(end) = rest.find('"') else { continue };
            let name = rest[..end].to_owned();
            let after = &rest[end..];
            let Some(at) = after.find("\"value\":") else {
                continue;
            };
            let tail = after[at + "\"value\":".len()..].trim_start();
            let value = if let Some(tail) = tail.strip_prefix('"') {
                match tail.find('"') {
                    Some(end) => tail[..end].to_owned(),
                    None => String::new(),
                }
            } else {
                tail.chars()
                    .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
                    .collect()
            };
            out.push((name, value));
        }
        out
    }

    /// The value the sheet gives to a name.
    fn value_of(name: &str) -> String {
        sheet()
            .into_iter()
            .find(|(n, _)| n == name)
            .map(|(_, value)| value)
            .unwrap_or_else(|| panic!("{name} is in the sheet"))
    }

    /// The wires of a model, as pairs of ends.
    fn wires(model: &Model) -> Vec<(Endpoint, Endpoint)> {
        model.wires.iter().map(|w| (w.from, w.to)).collect()
    }

    #[test]
    fn the_sheet_is_readable() {
        let values = sheet();
        assert!(values.len() > 40, "the sheet holds {} values", values.len());
        assert!(value_of("source_auto_map_rule").contains("one to one"));
    }

    #[test]
    fn default_profile_names_reuse_holes_while_ids_keep_advancing() {
        let mut m = Model::new();
        m.add_device().unwrap();
        m.add_io(DeviceSlot::Input, None, &[]).unwrap();
        assert!(m.add_profile(false));
        let first = m.id;
        assert_eq!(m.name, "方案 1");
        assert!(m.add_profile(false));
        assert_eq!(m.name, "方案 2");
        m.select_profile(1);
        m.rename_profile("录音").unwrap();
        assert!(m.add_profile(false));
        assert_eq!(m.name, "方案 1");
        assert!(m.id > first);
        m.select_profile(2);
        assert!(m.remove_profile());
        assert!(m.add_profile(false));
        assert_eq!(m.name, "方案 2");
        let original = m.active;
        for suffix in [" 副本", " 副本 (2)"] {
            m.select_profile(original);
            assert!(m.add_profile(true));
            assert_eq!(m.name, format!("方案 2{suffix}"));
        }
        m.rename_profile(&"声".repeat(64)).unwrap();
        assert!(m.add_profile(true));
        assert!(checked_name(&m.name).is_ok() && m.name.ends_with(" 副本"));
    }

    #[test]
    fn a_mono_source_feeds_the_first_two_bus_channels() {
        // the sheet says so
        assert!(value_of("source_auto_map_mono_rule").contains("first two"));
        // and so does the program
        let mut model = Model::new();
        model.set_out_channels(2);
        model.sources.push(Source {
            name: "Mic".to_owned(),
            id: "test-mic".to_owned(),
            kind: SourceKind::Device,
            enabled: true,
            channels: 1,
            volume: 1.0,
            muted: false,
            options_open: false,
            format: String::new(),
        });
        model.auto_map_source(0);
        assert_eq!(
            wires(&model),
            vec![
                (
                    Endpoint::Source {
                        device: 0,
                        channel: 0
                    },
                    Endpoint::OutputIn { channel: 0 }
                ),
                (
                    Endpoint::Source {
                        device: 0,
                        channel: 0
                    },
                    Endpoint::OutputIn { channel: 1 }
                ),
            ]
        );
    }

    #[test]
    fn a_source_is_mapped_channel_by_channel() {
        assert!(value_of("source_auto_map_rule").contains("one to one"));
        let cases = selftest::cases();
        let stereo = &cases[1];
        assert_eq!(
            stereo.wires,
            vec![
                "source 0 channel 0 -> bus input 0".to_owned(),
                "source 0 channel 1 -> bus input 1".to_owned(),
            ]
        );
    }

    #[test]
    fn a_long_source_is_cut_at_the_bus() {
        let cases = selftest::cases();
        let quad = &cases[2];
        assert_eq!(
            quad.wires,
            vec![
                "source 0 channel 0 -> bus input 0".to_owned(),
                "source 0 channel 1 -> bus input 1".to_owned(),
            ]
        );
    }

    #[test]
    fn a_monitor_takes_the_same_number_of_channels() {
        assert!(value_of("monitor_auto_map_rule").contains("min("));
        let cases = selftest::cases();
        // a mono monitor takes one bus channel, a stereo monitor takes two
        assert_eq!(
            cases[3].wires,
            vec!["bus output 0 -> monitor 0 channel 0".to_owned()]
        );
        assert_eq!(
            cases[4].wires,
            vec![
                "bus output 0 -> monitor 0 channel 0".to_owned(),
                "bus output 1 -> monitor 0 channel 1".to_owned(),
            ]
        );
    }

    #[test]
    fn the_same_wire_is_never_made_twice() {
        assert!(value_of("wire_uniqueness").contains("one wire per"));
        let cases = selftest::cases();
        let twice = &cases[6];
        assert_eq!(twice.wires.len(), 2);
    }

    #[test]
    fn the_numbers_of_the_sheet_are_the_numbers_of_the_code() {
        assert_eq!(
            value_of("default_sample_rate"),
            format!("{}", crate::audio::ENGINE_RATE as u32)
        );
        assert_eq!(
            value_of("monitor_start_volume"),
            format!("{}", START_MONITOR_VOLUME)
        );
        assert_eq!(value_of("tile_default_volume"), format!("{}", NEW_TILE_VOLUME));
    }

    #[test]
    fn a_new_tile_is_switched_on_at_full_volume() {
        // the sheet says so: a new tile is on, at 100 per cent
        assert_eq!(value_of("tile_default_enabled"), "on");
        // and so does the program, also for a device that is not the default one
        let mut model = Model::new();
        model.set_out_channels(2);
        let device = DeviceInfo {
            name: "Headphones".to_owned(),
            id: "test-headphones".to_owned(),
            channels: 2,
            is_default: false,
            sample_rate: 48_000,
        };
        model.available_sources = vec![device.clone()];
        model.available_monitors = vec![device];
        assert!(model.add_next_source());
        assert!(model.add_next_monitor());
        assert!(model.sources[0].enabled);
        assert!(model.monitors[0].enabled);
        assert_eq!(model.sources[0].volume, NEW_TILE_VOLUME);
        assert_eq!(model.monitors[0].volume, NEW_TILE_VOLUME);
        // the tile that is on the board at start keeps the volume of the picture
        assert_eq!(START_MONITOR_VOLUME, 0.8);
    }
}
