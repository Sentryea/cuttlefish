//! A run of the model with known inputs, written out as text.
//!
//! Every line is a measurement taken from the running code, so the mechanics
//! sheet can be compared with what the program actually does instead of with
//! what the source looks like.

use crate::model::{Endpoint, Model, Monitor, Source, SourceKind};

/// One measured case: what was put in, and which wires came out.
pub struct Case {
    /// What the case is about.
    pub name: &'static str,
    /// The input that was fed to the model.
    pub input: String,
    /// The wires the model ended up with.
    pub wires: Vec<String>,
}

/// Write one end of a wire as it is shown on the board.
fn endpoint_text(endpoint: &Endpoint) -> String {
    crate::model::endpoint(*endpoint)
}

/// A model with one capture device of the given channel count.
fn with_source(channels: usize, bus: usize) -> Model {
    let mut model = Model::new();
    model.set_out_channels(bus);
    model.sources.push(Source {
        name: "Test Capture".to_owned(),
            id: "test-test-capture".to_owned(),
        kind: SourceKind::Device,
        enabled: true,
        channels,
        volume: 1.0,
        muted: false,
        options_open: false,
        format: "44.1 kHz".to_owned(),
    });
    model.auto_map_source(0);
    model
}

/// A model with one playback device of the given channel count.
fn with_monitor(channels: usize, bus: usize) -> Model {
    let mut model = Model::new();
    model.set_out_channels(bus);
    model.monitors.push(Monitor {
        name: "Test Playback".to_owned(),
            id: "test-test-playback".to_owned(),
        enabled: true,
        channels,
        volume: 0.8,
        muted: false,
        options_open: false,
        format: "44.1 kHz".to_owned(),
    });
    model.auto_map_monitor(0);
    model
}

/// The cases that the mechanics sheet describes.
pub fn cases() -> Vec<Case> {
    let mut all = Vec::new();

    let mono = with_source(1, 2);
    all.push(Case {
        name: "mono source on a stereo bus",
        input: "1 source channel, 2 bus channels".to_owned(),
        wires: describe(&mono),
    });

    let stereo = with_source(2, 4);
    all.push(Case {
        name: "stereo source on a four channel bus",
        input: "2 source channels, 4 bus channels".to_owned(),
        wires: describe(&stereo),
    });

    let quad = with_source(4, 2);
    all.push(Case {
        name: "four channel source on a stereo bus",
        input: "4 source channels, 2 bus channels".to_owned(),
        wires: describe(&quad),
    });

    let mono_out = with_monitor(1, 2);
    all.push(Case {
        name: "mono monitor on a stereo bus",
        input: "1 monitor channel, 2 bus channels".to_owned(),
        wires: describe(&mono_out),
    });

    let stereo_out = with_monitor(2, 2);
    all.push(Case {
        name: "stereo monitor on a stereo bus",
        input: "2 monitor channels, 2 bus channels".to_owned(),
        wires: describe(&stereo_out),
    });

    // the bus grows after the device was put on the board
    let mut grown = with_source(2, 2);
    grown.set_out_channels(4);
    all.push(Case {
        name: "stereo source after the bus grew to four channels",
        input: "2 source channels, bus changed from 2 to 4 channels".to_owned(),
        wires: describe(&grown),
    });

    // the same pair of ends twice
    let mut twice = with_source(1, 2);
    let before = twice.wires.len();
    twice.auto_map_source(0);
    all.push(Case {
        name: "the same source mapped twice",
        input: format!("{} wires before, mapped a second time", before),
        wires: describe(&twice),
    });

    all
}

/// The wires of a model as text.
fn describe(model: &Model) -> Vec<String> {
    model
        .wires
        .iter()
        .map(|wire| {
            format!(
                "{} -> {}",
                endpoint_text(&wire.from),
                endpoint_text(&wire.to)
            )
        })
        .collect()
}

/// The whole measurement as a report.
pub fn report() -> String {
    let mut out = String::new();
    for case in cases() {
        out.push_str(&format!("{}\n  input: {}\n", case.name, case.input));
        if case.wires.is_empty() {
            out.push_str("  wires: none\n");
        }
        for wire in &case.wires {
            out.push_str(&format!("  wire:  {wire}\n"));
        }
    }
    out
}
