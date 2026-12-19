//! An ASIO aggregate can change width without changing its device UID. Reading
//! telemetry never edits the board. Only a new wire may adopt a wider stream.
use crate::audio::{StreamInfo, StreamState, Target};
use crate::model::{Profile, MAX_CHANNELS};
use crate::profile::{Endpoint, Node, PluginTarget};
use crate::runtime::Snapshot;

pub(super) fn live_width(info: Option<&StreamInfo>) -> Option<usize> {
    let info = info?;
    if info.state != StreamState::Running
        || !matches!(&info.target, Some(Target::Device(uid)) if uid.starts_with("asio:"))
    {
        return None;
    }
    info.channels.filter(|width| (1..=MAX_CHANNELS).contains(width))
}

/// Called on the private edit candidate, before normal direction, bounds and
/// feedback checks. A stale gesture cannot invent a port from a cached label.
pub(super) fn adopt_port(p: &mut Profile, end: Endpoint, snapshot: &Snapshot) {
    if !p.enabled || p.valid_endpoint(end) || p.pending.contains(&end.node()) { return; }
    let Some(audio) = snapshot.profiles.get(&p.id).filter(|s| s.scope == p.id) else { return; };
    let compiled = match end.node() {
        Node::Plugin(id) => {
            let Some((_, slot)) = crate::plugins::nodes::bindings(p).into_iter().find(|(key, _)| *key == id)
                else { return; };
            slot
        }
        slot => slot,
    };
    let info = match compiled {
        Node::Source(i) if end.sends() => audio.sources.get(i),
        Node::Monitor(i) if !end.sends() => audio.monitors.get(i),
        _ => None,
    };
    let Some(width) = live_width(info).filter(|&width| end.channel() < width) else { return; };
    let Some(info) = info else { return; };
    let Some(Target::Device(uid)) = &info.target else { return; };
    if p.device_slot(end.node()).is_none() { return; }
    let (channels, format) = match end.node() {
        Node::Source(i) => {
            let s = &mut p.sources[i];
            if !s.enabled || &s.id != uid { return; }
            (&mut s.channels, &mut s.format)
        }
        Node::Monitor(i) => {
            let m = &mut p.monitors[i];
            if !m.enabled || &m.id != uid { return; }
            (&mut m.channels, &mut m.format)
        }
        Node::Plugin(id) => {
            let Some(plugin) = p.plugins.iter_mut().find(|n| n.id == id && n.enabled) else { return; };
            if !matches!(&plugin.target, Some(PluginTarget::Device { uid: bound }) if bound == uid) { return; }
            if end.sends() { plugin.output_channels = width; } else { plugin.input_channels = width; }
            return;
        }
        _ => return,
    };
    *channels = width;
    if let Some(rate) = info.sample_rate { *format = crate::model::format_line(rate, width); }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{audio::{DeviceInfo, Level, Shared}, model::Model};

    fn fixture() -> (Model, Snapshot) {
        let mut model = Model::new();
        let device = DeviceInfo { id: "asio:fixture".into(), name: "Fixture".into(),
            channels: 2, sample_rate: 44_100, is_default: false };
        assert!(model.add_source(&device, true));
        assert!(model.add_monitor(&device, 1.0, false));
        model.set_running(true);
        let mut stream = StreamInfo::default();
        stream.target = Some(Target::Device(device.id));
        stream.state = StreamState::Running;
        stream.channels = Some(4);
        stream.sample_rate = Some(48_000);
        stream.source_levels = vec![Level::default(); 4];
        stream.levels = vec![Level::default(); 4];
        let mut snap = Snapshot::default();
        snap.profiles.insert(model.id, Shared { scope: model.id, sources: vec![stream.clone()],
            monitors: vec![stream], ..Default::default() });
        (model, snap)
    }

    #[test]
    fn live_ports_are_metered_without_saving_and_new_wire_adopts_width() {
        let (mut model, mut snap) = fixture();
        let old = Endpoint::Source { device: 0, channel: 0 };
        let out = Endpoint::Monitor { device: 0, channel: 0 };
        assert!(model.connect(old, out));
        let value = super::super::view::telemetry(&model, &model.devices, &snap, false, &Default::default());
        for row in value["node_levels"].as_array().unwrap() {
            assert_eq!(row["levels"].as_array().unwrap().len(), 4);
        }
        assert_eq!(model.sources[0].channels, 2);
        let a = Endpoint::Source { device: 0, channel: 2 };
        let b = Endpoint::Monitor { device: 0, channel: 3 };
        assert!(!model.connect(a, b));
        adopt_port(&mut model, a, &snap);
        adopt_port(&mut model, b, &snap);
        assert!(model.connect(a, b));
        assert_eq!(model.sources[0].format, "48 kHz, 4 channels");
        assert_eq!(model.monitors[0].channels, 4);
        let live = snap.profiles.get_mut(&model.id).unwrap();
        live.sources[0].channels = Some(2);
        live.monitors[0].channels = Some(2);
        adopt_port(&mut model, a, &snap);
        adopt_port(&mut model, b, &snap);
        assert!(model.has_wire(old, out) && model.has_wire(a, b));
        assert!(model.valid_endpoint(a) && model.valid_endpoint(b));
        let value = super::super::view::telemetry(&model, &model.devices, &snap, false, &Default::default());
        assert_eq!(value["node_levels"][0]["levels"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn no_growth_from_stale_missing_oversized_or_unrelated_streams() {
        let (mut model, mut snap) = fixture();
        let id = model.id;
        let end = Endpoint::Source { device: 0, channel: 2 };
        for (scope, uid, state, width) in [
            (id + 1, "asio:fixture", StreamState::Running, Some(4)),
            (id, "asio:other", StreamState::Running, Some(4)),
            (id, "asio:fixture", StreamState::Failed, Some(4)),
            (id, "asio:fixture", StreamState::Running, Some(2)),
            (id, "asio:fixture", StreamState::Running, None),
            (id, "asio:fixture", StreamState::Running, Some(MAX_CHANNELS + 1)),
            (id, "wasapi:fixture", StreamState::Running, Some(4)),
        ] {
            let actual = snap.profiles.get_mut(&id).unwrap();
            actual.scope = scope;
            actual.sources[0].target = Some(Target::Device(uid.into()));
            actual.sources[0].state = state;
            actual.sources[0].channels = width;
            adopt_port(&mut model, end, &snap);
            assert_eq!(model.sources[0].channels, 2);
        }
    }
}
