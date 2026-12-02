//! The routing model: devices, channels, wires and the rules that fill them.

use crate::audio::{self, DeviceInfo, Target};
pub use crate::profile::{Endpoint, Wire};
use crate::profile::{self, Effect, EffectKind, Node, Placement};
use crate::virtual_audio::Format;
use serde::{Deserialize, Serialize};
use std::ops::{Deref, DerefMut};
use std::path::PathBuf;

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

/// OS-facing identity and format. A profile can change without renaming the endpoint.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VirtualDevice {
    pub id: u64,
    pub name: String,
    pub enabled: bool,
    pub channels: usize,
    pub format: Format,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub id: u64,
    pub name: String,
    pub enabled: bool,
    #[serde(default)]
    pub device_id: Option<u64>,
    pub volume: f32,
    pub muted: bool,
    pub sources: Vec<Source>,
    pub monitors: Vec<Monitor>,
    pub out_channels: usize,
    pub out_names: Vec<String>,
    pub wires: Vec<Wire>,
    #[serde(default)]
    pub effects: Vec<Effect>,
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
            id, name, enabled: false, device_id: None, volume: 1.0, muted: false,
            sources: Vec::new(), monitors: Vec::new(), out_channels: 2,
            out_names: default_channel_names(2), wires: Vec::new(),
            effects: Vec::new(), placements: Vec::new(),
        }
    }

    pub fn plan(&self, published: Option<&VirtualDevice>) -> audio::Plan {
        let bridge = published.map(|device| Target::Virtual {
            id: device.id, channels: device.channels, format: device.format,
        });
        let sources: Vec<_> = self.sources.iter().map(|source| {
            if !source.enabled { return None; }
            match source.kind {
                SourceKind::Device => Some(Target::Device(source.id.clone())),
                SourceKind::Application => Some(Target::Application(source.id.clone())),
                SourceKind::PassThru => bridge.clone(),
            }
        }).collect();
        let mut outputs: Vec<_> = self.monitors.iter().map(|monitor| {
            monitor.enabled.then(|| Target::Device(monitor.id.clone()))
        }).collect();
        let mut graph = audio::Graph {
            scope: self.id,
            master: if self.enabled && !self.muted { self.volume } else { 0.0 },
            out_channels: self.out_channels,
            source_gain: self.sources.iter().map(|s| if s.enabled && !s.muted { s.volume } else { 0.0 }).collect(),
            monitor_gain: self.monitors.iter().map(|m| if m.enabled && !m.muted { m.volume } else { 0.0 }).collect(),
            effects: self.effects.clone(),
            wires: self.wires.clone(),
        };
        if let Some(bridge) = bridge {
            let monitor = outputs.len();
            outputs.push(Some(bridge));
            graph.monitor_gain.push(1.0);
            graph.wires.extend((0..self.out_channels).map(|channel| Wire {
                from: Endpoint::Output { channel }, to: Endpoint::Monitor { device: monitor, channel },
            }));
        }
        audio::Plan { graph, sources, outputs }
    }

    pub fn valid_endpoint(&self, endpoint: Endpoint) -> bool {
        let channel = endpoint.channel();
        match endpoint.node() {
            Node::Source(device) => self.sources.get(device).is_some_and(|s| channel < s.channels),
            Node::Monitor(device) => self.monitors.get(device).is_some_and(|m| channel < m.channels),
            Node::Bus => channel < self.out_channels,
            Node::Effect(id) => self.effects.iter().any(|e| e.id == id && channel < e.channels),
        }
    }

    pub fn contains_node(&self, node: Node) -> bool {
        match node {
            Node::Source(i) => i < self.sources.len(),
            Node::Monitor(i) => i < self.monitors.len(),
            Node::Bus => true,
            Node::Effect(id) => self.effects.iter().any(|e| e.id == id),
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
        let mut profile = Profile::new(1, "cuttlefish".to_owned());
        profile.enabled = true;
        profile.device_id = Some(1);
        Self {
            profiles: vec![profile],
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
        if profile::execution_order(&self.effects, &self.wires).is_none() {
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
        let Some(mon) = self.monitors.get(device) else { return };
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

    pub fn add_source(&mut self, device: &DeviceInfo, enabled: bool) -> bool {
        self.add_source_tile(Source {
            name: device.name.clone(), id: device.id.clone(), kind: SourceKind::Device,
            enabled, channels: device.channels.max(1), volume: NEW_TILE_VOLUME,
            muted: false, options_open: false, format: format_line(device.sample_rate, device.channels),
        })
    }

    pub fn add_application(&mut self, id: &str, name: &str) -> bool {
        self.add_source_tile(Source {
            name: name.to_owned(), id: id.to_owned(), kind: SourceKind::Application,
            enabled: true, channels: 2, volume: NEW_TILE_VOLUME, muted: false,
            options_open: false, format: "Application Audio".to_owned(),
        })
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

    pub fn add_monitor(&mut self, device: &DeviceInfo, volume: f32, options_open: bool) -> bool {
        if self.monitors.iter().any(|monitor| monitor.id == device.id) { return false; }
        let index = self.monitors.len();
        self.monitors.push(Monitor {
            name: device.name.clone(),
            id: device.id.clone(),
            enabled: true,
            channels: device.channels.max(1),
            volume,
            muted: false,
            options_open,
            format: format_line(device.sample_rate, device.channels),
        });
        self.auto_map_monitor(index);
        true
    }

    /// Take a capture device off the board. The wires that touch it go with
    /// it and the devices after it move up one place.
    pub fn remove_source(&mut self, index: usize) {
        if index >= self.sources.len() {
            return;
        }
        self.sources.remove(index);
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
        self.placements.retain_mut(|placement| match &mut placement.node {
            Node::Source(device) if *device == index => false,
            Node::Source(device) if *device > index => { *device -= 1; true }
            _ => true,
        });
        self.selection = None;
    }

    /// Take a playback device off the board.
    pub fn remove_monitor(&mut self, index: usize) {
        if index >= self.monitors.len() {
            return;
        }
        self.monitors.remove(index);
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
        self.placements.retain_mut(|placement| match &mut placement.node {
            Node::Monitor(device) if *device == index => false,
            Node::Monitor(device) if *device > index => { *device -= 1; true }
            _ => true,
        });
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
        let name = unique_name(format!("方案 {id}"), |name| self.profiles.iter().any(|p| p.name == name));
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
        if let Some(device_id) = self.device_id.filter(|_| running) {
            for profile in &mut self.profiles {
                if profile.device_id == Some(device_id) { profile.enabled = false; }
            }
        }
        self.enabled = running;
    }

    pub fn bind_device(&mut self, id: Option<u64>) {
        if self.device_id == id { return; }
        if let Some(id) = id {
            let Some(channels) = self.devices.iter().find(|device| device.id == id).map(|d| d.channels) else { return; };
            self.set_out_channels(channels);
        }
        self.device_id = id;
        self.selection = None;
        // Select the endpoint while editing, then start the preset explicitly.
        self.enabled = false;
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
        for profile in self.profiles.iter_mut().filter(|p| p.device_id == Some(device.id)) {
            profile.set_out_channels(device.channels);
        }
        self.selection = None;
        Ok(())
    }

    pub fn remove_device(&mut self, id: u64) {
        self.devices.retain(|device| device.id != id);
        for profile in self.profiles.iter_mut().filter(|p| p.device_id == Some(id)) {
            profile.device_id = None;
            profile.enabled = false;
        }
    }

    pub fn add_effect(&mut self, kind: EffectKind, channels: usize, insert_before_bus: bool) -> Option<u64> {
        if self.effects.len() >= profile::MAX_EFFECTS || !kind.valid_width(channels) { return None; }
        let id = self.effects.iter().map(|effect| effect.id).max().unwrap_or(0).checked_add(1)?;
        self.effects.push(Effect { id, kind, channels, bypass: false });
        if insert_before_bus {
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

    pub fn remove_effect(&mut self, id: u64) {
        self.effects.retain(|effect| effect.id != id);
        self.wires.retain(|wire| wire.from.node() != Node::Effect(id) && wire.to.node() != Node::Effect(id));
        self.placements.retain(|p| p.node != Node::Effect(id));
        self.selection = None;
    }

    pub fn delete_selection(&mut self) {
        match self.selection.take() {
            Some(Selection::Wire(i)) => self.disconnect(i),
            Some(Selection::Source(i)) => self.remove_source(i),
            Some(Selection::Monitor(i)) => self.remove_monitor(i),
            Some(Selection::Effect(id)) => self.remove_effect(id),
            None | Some(Selection::Bus) => {}
        }
    }
}

impl Profile {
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
        while self.out_channels > count {
            self.remove_channel(self.out_channels - 1);
        }
        let previous = self.out_channels;
        if count == previous { return; }
        self.out_channels = count;
        self.out_names.extend(default_channel_names(count).into_iter().skip(previous));
        if let Some(pass) = self.sources.iter_mut().find(|source| source.kind == SourceKind::PassThru) {
            pass.channels = count;
        }
        // Auto-map only the new channels. Manually removed links stay removed.
        for channel in previous..count {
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

fn default_channel_names(channels: usize) -> Vec<String> {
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
    }
}

/// How a device is described under its name.
fn format_line(sample_rate: u32, channels: usize) -> String {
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
