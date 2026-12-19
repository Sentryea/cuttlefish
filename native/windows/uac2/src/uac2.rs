use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

use crate::audio::{BridgeStats, Duplex, SAMPLE_BYTES};
use crate::protocol::{IsoPacket, SPEED_FULL, SPEED_HIGH};

pub const DESCRIPTOR_DEVICE: u8 = 0x01;
pub const DESCRIPTOR_CONFIGURATION: u8 = 0x02;
const DESCRIPTOR_DEVICE_QUALIFIER: u8 = 0x06;
const DESCRIPTOR_OTHER_SPEED_CONFIGURATION: u8 = 0x07;
pub const DESCRIPTOR_STRING: u8 = 0x03;
pub const DESCRIPTOR_INTERFACE: u8 = 0x04;
pub const DESCRIPTOR_ENDPOINT: u8 = 0x05;
pub const DESCRIPTOR_INTERFACE_ASSOCIATION: u8 = 0x0B;
pub const DESCRIPTOR_CS_INTERFACE: u8 = 0x24;
pub const DESCRIPTOR_CS_ENDPOINT: u8 = 0x25;

pub const PRODUCT_ID: u16 = 0xC7F0;

/// The audio function's interface protocol: USB Audio 2.0.
const IP_VERSION_02_00: u8 = 0x20;

/// Entity IDs in the audio function's topology. Playback: USB streaming input
/// terminal, feature unit, speaker. Recording: microphone, feature unit, USB
/// streaming output terminal. Every terminal runs on the one clock source.
const CLOCK_SOURCE: u8 = 9;
const PLAYBACK_INPUT_TERMINAL: u8 = 1;
const PLAYBACK_FEATURE_UNIT: u8 = 2;
const PLAYBACK_OUTPUT_TERMINAL: u8 = 3;
const RECORDING_INPUT_TERMINAL: u8 = 4;
const RECORDING_FEATURE_UNIT: u8 = 5;
const RECORDING_OUTPUT_TERMINAL: u8 = 6;

/// The cable's only sample rate.
pub const SAMPLE_RATE: u32 = 48000;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelLayout {
    Stereo = 2,
    Quad = 4,
    Surround = 8,
}

impl ChannelLayout {
    pub fn from_channels(channels: usize) -> Option<Self> {
        match channels {
            2 => Some(Self::Stereo),
            4 => Some(Self::Quad),
            8 => Some(Self::Surround),
            _ => None,
        }
    }

    pub fn channels(self) -> usize {
        self as usize
    }

    pub fn channel_mask(self) -> u32 {
        match self {
            Self::Stereo => 0x0003,
            Self::Quad => 0x0033,
            Self::Surround => 0x063f,
        }
    }

    pub(crate) fn usb_speed(self) -> u32 {
        match self {
            Self::Stereo => SPEED_FULL,
            Self::Quad | Self::Surround => SPEED_HIGH,
        }
    }

    pub(crate) fn packets_per_bus_frame(self) -> u32 {
        if self.usb_speed() == SPEED_HIGH { 8 } else { 1 }
    }

    pub(crate) fn frame_bytes(self) -> usize {
        self.channels() * SAMPLE_BYTES
    }

    pub(crate) fn packet_bytes(self) -> usize {
        self.frame_bytes() * (SAMPLE_RATE / 1000 / self.packets_per_bus_frame()) as usize
    }
}

/// Describes one USB Audio Class 2.0 cable.
pub struct Descriptors {
    pub device: Vec<u8>,
    pub config: Vec<u8>,
    pub strings: HashMap<u8, Vec<u8>>,
    other_speed: Option<Vec<u8>>,
}

impl Descriptors {
    fn named(serial: &str, name: &str, layout: ChannelLayout) -> Result<Descriptors, String> {
        if name.encode_utf16().count() > 126 {
            return Err("USB 设备名称不能超过 126 个 UTF-16 代码单元。".into());
        }
        let mut strings = HashMap::new();
        strings.insert(0, vec![4, DESCRIPTOR_STRING, 0x09, 0x04]); // en-US
        strings.insert(1, string_descriptor("cuttlefish"));
        strings.insert(2, string_descriptor(name));
        strings.insert(3, string_descriptor(serial));
        let other_speed = (layout.usb_speed() == SPEED_HIGH).then(|| {
            let mut descriptor = configuration_descriptor(ChannelLayout::Stereo);
            descriptor[1] = DESCRIPTOR_OTHER_SPEED_CONFIGURATION;
            descriptor
        });
        let d = Descriptors {
            device: device_descriptor(),
            config: configuration_descriptor(layout),
            strings,
            other_speed,
        };
        d.validate()?;
        Ok(d)
    }

    pub fn get_descriptor(&self, descriptor_type: u8, index: u8) -> Option<Vec<u8>> {
        match descriptor_type {
            DESCRIPTOR_DEVICE if index == 0 => Some(self.device.clone()),
            DESCRIPTOR_CONFIGURATION if index == 0 => Some(self.config.clone()),
            DESCRIPTOR_DEVICE_QUALIFIER if index == 0 && self.other_speed.is_some() => {
                let mut qualifier = vec![10, DESCRIPTOR_DEVICE_QUALIFIER];
                qualifier.extend_from_slice(&self.device[2..8]);
                qualifier.extend_from_slice(&[1, 0]);
                Some(qualifier)
            }
            DESCRIPTOR_OTHER_SPEED_CONFIGURATION if index == 0 => self.other_speed.clone(),
            DESCRIPTOR_STRING => self.strings.get(&index).cloned(),
            _ => None,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.device.len() != 18 || self.device[0] != 18 || self.device[1] != DESCRIPTOR_DEVICE {
            return Err("invalid device descriptor".into());
        }
        if self.config.len() < 9 || self.config[1] != DESCRIPTOR_CONFIGURATION {
            return Err("invalid configuration descriptor".into());
        }
        let total = u16::from_le_bytes([self.config[2], self.config[3]]) as usize;
        if total != self.config.len() {
            return Err(format!(
                "configuration wTotalLength={total}, actual={}",
                self.config.len()
            ));
        }
        let mut pos = 0;
        while pos < self.config.len() {
            let length = self.config[pos] as usize;
            if length < 2 || pos + length > self.config.len() {
                return Err(format!("invalid descriptor at offset {pos}"));
            }
            pos += length;
        }
        Ok(())
    }
}

fn device_descriptor() -> Vec<u8> {
    let mut b = vec![0u8; 18];
    b[0] = 18;
    b[1] = DESCRIPTOR_DEVICE;
    b[2..4].copy_from_slice(&0x0200u16.to_le_bytes());
    // Miscellaneous / common class / interface association: the audio
    // function's interfaces are grouped by an interface association
    // descriptor, which UAC2 needs because its AC header no longer lists them.
    b[4] = 0xEF;
    b[5] = 0x02;
    b[6] = 0x01;
    b[7] = 64; // EP0 packet size
    b[8..10].copy_from_slice(&0xFFFFu16.to_le_bytes()); // experimental local VID
    b[10..12].copy_from_slice(&PRODUCT_ID.to_le_bytes());
    b[12..14].copy_from_slice(&0x0001u16.to_le_bytes());
    b[14] = 1; // manufacturer
    b[15] = 2; // product
    b[16] = 3; // serial
    b[17] = 1; // configurations
    b
}

fn configuration_descriptor(layout: ChannelLayout) -> Vec<u8> {
    let mut b: Vec<u8> = Vec::new();
    let c = DESCRIPTOR_CS_INTERFACE;
    let le16 = |v: u16| v.to_le_bytes();
    let channel_count = layout as u8;
    let channel_mask = layout.channel_mask().to_le_bytes();

    // Configuration header; wTotalLength is patched after construction.
    b.extend_from_slice(&[9, DESCRIPTOR_CONFIGURATION, 0, 0, 3, 1, 0, 0x80, 50]);

    // Interface association: interfaces 0-2 form one audio function.
    b.extend_from_slice(&[
        8,
        DESCRIPTOR_INTERFACE_ASSOCIATION,
        0,
        3,
        0x01,
        0x00,
        IP_VERSION_02_00,
        0,
    ]);

    // AudioControl interface 0.
    b.extend_from_slice(&[
        9,
        DESCRIPTOR_INTERFACE,
        0,
        0,
        0,
        0x01,
        0x01,
        IP_VERSION_02_00,
        0,
    ]);
    let header = b.len();
    // AC header (ADC-2 4.7.2): ADC 2.0, category I/O box; wTotalLength is
    // patched below.
    b.extend_from_slice(&[9, c, 0x01, 0x00, 0x02, 0x08, 0, 0, 0x00]);
    // Clock source (4.7.2.1): internal fixed clock, synchronized to SOF, with
    // read-only frequency and validity controls.
    b.extend_from_slice(&[8, c, 0x0A, CLOCK_SOURCE, 0x05, 0x05, 0, 0]);
    // Playback: USB streaming input terminal (4.7.2.4) -> feature unit
    // (4.7.2.8) with master mute and volume -> speaker output terminal (4.7.2.5).
    b.extend_from_slice(&[17, c, 0x02, PLAYBACK_INPUT_TERMINAL]);
    b.extend_from_slice(&le16(0x0101));
    b.extend_from_slice(&[0, CLOCK_SOURCE, channel_count]);
    b.extend_from_slice(&channel_mask);
    b.extend_from_slice(&[0, 0, 0, 0]);
    b.extend_from_slice(&feature_unit(
        PLAYBACK_FEATURE_UNIT,
        PLAYBACK_INPUT_TERMINAL,
        channel_count,
    ));
    b.extend_from_slice(&[12, c, 0x03, PLAYBACK_OUTPUT_TERMINAL]);
    b.extend_from_slice(&le16(0x0301));
    b.extend_from_slice(&[0, PLAYBACK_FEATURE_UNIT, CLOCK_SOURCE, 0, 0, 0]);
    // Recording: microphone input terminal -> feature unit -> USB streaming
    // output terminal.
    b.extend_from_slice(&[17, c, 0x02, RECORDING_INPUT_TERMINAL]);
    b.extend_from_slice(&le16(0x0201));
    b.extend_from_slice(&[0, CLOCK_SOURCE, channel_count]);
    b.extend_from_slice(&channel_mask);
    b.extend_from_slice(&[0, 0, 0, 0]);
    b.extend_from_slice(&feature_unit(
        RECORDING_FEATURE_UNIT,
        RECORDING_INPUT_TERMINAL,
        channel_count,
    ));
    b.extend_from_slice(&[12, c, 0x03, RECORDING_OUTPUT_TERMINAL]);
    b.extend_from_slice(&le16(0x0101));
    b.extend_from_slice(&[0, RECORDING_FEATURE_UNIT, CLOCK_SOURCE, 0, 0, 0]);
    let ac_length = (b.len() - header) as u16;
    b[header + 6..header + 8].copy_from_slice(&le16(ac_length));

    // AudioStreaming interfaces: alternate setting 0 has no endpoint;
    // alternate setting 1 streams 24-bit PCM at 48 kHz.
    for (interface, terminal, endpoint) in [
        (1, PLAYBACK_INPUT_TERMINAL, 0x01),
        (2, RECORDING_OUTPUT_TERMINAL, 0x82),
    ] {
        b.extend_from_slice(&[
            9,
            DESCRIPTOR_INTERFACE,
            interface,
            0,
            0,
            0x01,
            0x02,
            IP_VERSION_02_00,
            0,
        ]);
        b.extend_from_slice(&[
            9,
            DESCRIPTOR_INTERFACE,
            interface,
            1,
            1,
            0x01,
            0x02,
            IP_VERSION_02_00,
            0,
        ]);
        // AS general (4.9.2): Type I PCM.
        b.extend_from_slice(&[16, c, 0x01, terminal, 0x00, 0x01]);
        b.extend_from_slice(&0x0000_0001u32.to_le_bytes());
        b.extend_from_slice(&[channel_count]);
        b.extend_from_slice(&channel_mask);
        b.extend_from_slice(&[0]);
        // Type I format (FMT-2 2.3.1.6): 3-byte subslots, 24 bits.
        b.extend_from_slice(&[6, c, 0x02, 0x01, 3, 24]);
        // Synchronous isochronous: one packet per frame or microframe.
        b.extend_from_slice(&[7, DESCRIPTOR_ENDPOINT, endpoint, 0x0D]);
        b.extend_from_slice(&le16(layout.packet_bytes() as u16));
        b.extend_from_slice(&[1]);
        // Class-specific endpoint (4.10.1.2).
        b.extend_from_slice(&[8, DESCRIPTOR_CS_ENDPOINT, 0x01, 0x00, 0x00, 0x00, 0, 0]);
    }

    let total = b.len() as u16;
    b[2..4].copy_from_slice(&total.to_le_bytes());
    b
}

/// A UAC2 feature unit (ADC-2 4.7.2.8), with host
/// programmable mute and volume on the master channel only.
fn feature_unit(id: u8, source: u8, channels: u8) -> Vec<u8> {
    let length = 10 + 4 * channels;
    let mut b = vec![length, DESCRIPTOR_CS_INTERFACE, 0x06, id, source];
    b.extend_from_slice(&0x0000_000Fu32.to_le_bytes()); // master: mute and volume
    b.resize(length as usize, 0);
    b
}

fn string_descriptor(s: &str) -> Vec<u8> {
    let encoded: Vec<u16> = s.encode_utf16().collect();
    let length = 2 + encoded.len() * 2;
    let mut b = vec![0u8; length];
    b[0] = length as u8;
    b[1] = DESCRIPTOR_STRING;
    for (i, v) in encoded.iter().enumerate() {
        b[2 + i * 2..4 + i * 2].copy_from_slice(&v.to_le_bytes());
    }
    b
}

pub const REQUEST_GET_STATUS: u8 = 0x00;
pub const REQUEST_CLEAR_FEATURE: u8 = 0x01;
pub const REQUEST_SET_FEATURE: u8 = 0x03;
pub const REQUEST_SET_ADDRESS: u8 = 0x05;
pub const REQUEST_GET_DESCRIPTOR: u8 = 0x06;
#[allow(dead_code)] // listed for completeness; stalled like any unsupported request
pub const REQUEST_SET_DESCRIPTOR: u8 = 0x07;
pub const REQUEST_GET_CONFIGURATION: u8 = 0x08;
pub const REQUEST_SET_CONFIGURATION: u8 = 0x09;
pub const REQUEST_GET_INTERFACE: u8 = 0x0A;
pub const REQUEST_SET_INTERFACE: u8 = 0x0B;
pub const REQUEST_SYNCH_FRAME: u8 = 0x0C;

/// UAC2 class requests (ADC-2 5.2.2); bmRequestType gives the direction.
pub const AUDIO_CUR: u8 = 0x01;
pub const AUDIO_RANGE: u8 = 0x02;

/// Clock source control selectors (ADC-2 A.17.1).
const CS_SAM_FREQ_CONTROL: u8 = 0x01;
const CS_CLOCK_VALID_CONTROL: u8 = 0x02;
/// Feature unit control selectors (ADC-2 A.17.7).
const FU_MUTE_CONTROL: u8 = 0x01;
const FU_VOLUME_CONTROL: u8 = 0x02;

/// EPIPE: the request is stalled.
const STALL: i32 = -32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SetupPacket {
    pub request_type: u8,
    pub request: u8,
    pub value: u16,
    pub index: u16,
    pub length: u16,
}

pub fn parse_setup(b: &[u8]) -> Result<SetupPacket, String> {
    if b.len() < 8 {
        return Err("setup packet too short".into());
    }
    Ok(SetupPacket {
        request_type: b[0],
        request: b[1],
        value: u16::from_le_bytes([b[2], b[3]]),
        index: u16::from_le_bytes([b[4], b[5]]),
        length: u16::from_le_bytes([b[6], b[7]]),
    })
}

pub struct Endpoint {
    pub(crate) number: u32,
    pub(crate) bus_id: String,
    pub(crate) descriptors: Descriptors,
    pub(crate) layout: ChannelLayout,
    state: Mutex<DeviceState>,
}

struct DeviceState {
    retired: bool,
    attached: bool,
    audio: Duplex,
    configuration: u8,
    alt_setting: HashMap<u8, u8>,
    /// The playback and recording feature units.
    features: [FeatureUnit; 2],
}

/// A feature unit's mute and volume controls, as Windows set them.
#[derive(Clone, Copy, Default)]
struct FeatureUnit {
    mute: bool,
    /// In 1/256 dB; `VOLUME_SILENT` is minus infinity.
    volume: i16,
}

/// The feature unit IDs in the descriptors: playback, then recording.
const FEATURE_UNITS: [u8; 2] = [PLAYBACK_FEATURE_UNIT, RECORDING_FEATURE_UNIT];
/// The volume range the feature units report, in 1/256 dB.
const VOLUME_MIN: i16 = -60 * 256;
const VOLUME_MAX: i16 = 0;
const VOLUME_RES: i16 = 256;
/// The volume value for silence (minus infinity dB).
const VOLUME_SILENT: i16 = i16::MIN;

impl Endpoint {
    pub(crate) fn new(
        number: u32,
        bus_id: String,
        serial: &str,
        name: &str,
        layout: ChannelLayout,
    ) -> Result<Self, String> {
        Ok(Self {
            number,
            bus_id,
            descriptors: Descriptors::named(serial, name, layout)?,
            layout,
            state: Mutex::new(DeviceState {
                retired: false,
                attached: false,
                audio: Duplex::new(layout.channels()),
                configuration: 0,
                alt_setting: HashMap::from([(0, 0), (1, 0), (2, 0)]),
                features: [FeatureUnit::default(); 2],
            }),
        })
    }

    pub fn bus_id(&self) -> &str {
        &self.bus_id
    }

    pub fn layout(&self) -> ChannelLayout {
        self.layout
    }

    pub fn is_attached(&self) -> bool {
        self.lock().attached
    }

    pub(crate) fn connect(&self) {
        self.lock().attached = true;
    }

    pub(crate) fn retire(&self) {
        let mut state = self.lock();
        state.retired = true;
        state.attached = false;
        state.audio.clear();
    }

    pub(crate) fn is_retired(&self) -> bool {
        self.lock().retired
    }

    pub(crate) fn disconnect(&self) {
        let mut state = self.lock();
        state.attached = false;
        state.configuration = 0;
        state.alt_setting.values_mut().for_each(|alt| *alt = 0);
        state.audio.clear();
    }

    pub fn exchange(
        &self,
        input: Option<&mut [f32]>,
        output: Option<&[f32]>,
    ) -> Result<(), String> {
        let mut state = self.lock();
        if state.retired {
            return Err("USB audio endpoint withdrawn".into());
        }
        self.check_frames(input.as_deref(), output)?;
        let recording = state.alt_setting[&2] == 1;
        state.audio.exchange(input, output.filter(|_| recording));
        Ok(())
    }

    pub fn set_subscriptions(&self, playback: bool, capture: bool) {
        self.lock().audio.set_subscriptions(playback, capture);
    }

    pub fn bridge_stats(&self) -> BridgeStats {
        self.lock().audio.stats(Instant::now())
    }

    pub fn exchange_bridge(
        &self,
        before: &BridgeStats,
        input: Option<&mut [f32]>,
        output: Option<&[f32]>,
        late: bool,
        catch_up: bool,
    ) -> Result<(), String> {
        self.check_frames(input.as_deref(), output)?;
        let mut state = self.lock();
        if !state.attached {
            return Err("USB audio endpoint disconnected".into());
        }
        state.audio.exchange_bridge(before, input, output, late, catch_up);
        Ok(())
    }

    fn check_frames(&self, input: Option<&[f32]>, output: Option<&[f32]>) -> Result<(), String> {
        let channels = self.layout.channels();
        if input.is_some_and(|buf| buf.len() % channels != 0)
            || output.is_some_and(|buf| buf.len() % channels != 0)
        {
            return Err("expected whole interleaved audio frames".into());
        }
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, DeviceState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Processes the standard requests and the UAC2 class requests
    /// usbaudio2.sys makes (Microsoft documents the subset it uses).
    pub fn handle_control(&self, setup: SetupPacket, out: &[u8]) -> (Vec<u8>, i32) {
        let mut d = self.lock();

        let standard = setup.request_type & 0x60 == 0x00;
        if standard {
            return match setup.request {
                REQUEST_GET_DESCRIPTOR => {
                    let typ = (setup.value >> 8) as u8;
                    let idx = setup.value as u8;
                    match self.descriptors.get_descriptor(typ, idx) {
                        Some(v) => (truncate(v, setup.length), 0),
                        None => (Vec::new(), STALL),
                    }
                }
                REQUEST_SET_ADDRESS => (Vec::new(), 0),
                REQUEST_SET_CONFIGURATION => {
                    let configuration = setup.value as u8;
                    if configuration > 1 {
                        return (Vec::new(), STALL);
                    }
                    d.configuration = configuration;
                    // Selecting a configuration resets every interface to alternate 0.
                    for iface in 0..3 {
                        d.alt_setting.insert(iface, 0);
                    }
                    d.audio.clear();
                    (Vec::new(), 0)
                }
                REQUEST_GET_CONFIGURATION => (truncate(vec![d.configuration], setup.length), 0),
                REQUEST_SET_INTERFACE => {
                    let iface = setup.index as u8;
                    let alt = setup.value as u8;
                    if d.configuration != 1 || iface > 2 || alt > 1 || (iface == 0 && alt != 0) {
                        return (Vec::new(), STALL);
                    }
                    d.alt_setting.insert(iface, alt);
                    match iface {
                        1 => d.audio.clear_playback(),
                        2 => d.audio.clear_capture(),
                        _ => {}
                    }
                    (Vec::new(), 0)
                }
                REQUEST_GET_INTERFACE => {
                    let iface = setup.index as u8;
                    match d.alt_setting.get(&iface) {
                        Some(&alt) => (truncate(vec![alt], setup.length), 0),
                        None => (Vec::new(), STALL),
                    }
                }
                REQUEST_GET_STATUS => (truncate(vec![0, 0], setup.length), 0),
                // A stable zero frame is sufficient for this synthetic device and is
                // preferable to stalling a host-side synchronization query.
                REQUEST_SYNCH_FRAME => (truncate(vec![0, 0], setup.length), 0),
                REQUEST_CLEAR_FEATURE if setup.request_type == 2 && setup.value == 0 => {
                    match setup.index {
                        0x01 => d.audio.clear_playback(),
                        0x82 => d.audio.clear_capture(),
                        _ => {}
                    }
                    (Vec::new(), 0)
                }
                REQUEST_CLEAR_FEATURE | REQUEST_SET_FEATURE => (Vec::new(), 0),
                _ => (Vec::new(), STALL),
            };
        }

        // UAC2 class requests go to an entity: wIndex is the entity ID and
        // the AudioControl interface, wValue the control selector and channel.
        let recipient = setup.request_type & 0x1f;
        let get = setup.request_type & 0x80 != 0;
        let entity_id = (setup.index >> 8) as u8;
        let interface_number = setup.index as u8;
        let control = (setup.value >> 8) as u8;
        let channel = setup.value as u8;
        if setup.request_type & 0x60 != 0x20
            || recipient != 0x01
            || interface_number != 0
            || channel != 0
        {
            return (Vec::new(), STALL);
        }
        let reply = |value: Vec<u8>| (truncate(value, setup.length), 0);

        // The fixed 48 kHz clock: its frequency, and that it is valid.
        if entity_id == CLOCK_SOURCE {
            return match (control, setup.request, get) {
                (CS_SAM_FREQ_CONTROL, AUDIO_CUR, true) => reply(SAMPLE_RATE.to_le_bytes().to_vec()),
                (CS_SAM_FREQ_CONTROL, AUDIO_RANGE, true) => {
                    // One discrete subrange: MIN = MAX = 48000, RES = 0.
                    let mut range = 1u16.to_le_bytes().to_vec();
                    for value in [SAMPLE_RATE, SAMPLE_RATE, 0] {
                        range.extend_from_slice(&value.to_le_bytes());
                    }
                    reply(range)
                }
                // The frequency is read-only, but setting the one it has is harmless.
                (CS_SAM_FREQ_CONTROL, AUDIO_CUR, false)
                    if out.get(..4) == Some(&SAMPLE_RATE.to_le_bytes()) =>
                {
                    (Vec::new(), 0)
                }
                (CS_CLOCK_VALID_CONTROL, AUDIO_CUR, true) => reply(vec![1]),
                _ => (Vec::new(), STALL),
            };
        }

        // Feature-unit mute and volume. Windows treats them as hardware
        // controls, applied independently to the corresponding stream.
        let Some(unit) = FEATURE_UNITS.iter().position(|&id| id == entity_id) else {
            return (Vec::new(), STALL);
        };
        let feature = d.features[unit];
        match (control, setup.request, get) {
            (FU_MUTE_CONTROL, AUDIO_CUR, true) => reply(vec![feature.mute as u8]),
            (FU_MUTE_CONTROL, AUDIO_CUR, false) => {
                if let Some(&first) = out.first() {
                    d.features[unit].mute = first != 0;
                }
                (Vec::new(), 0)
            }
            // Signed 1/256 dB.
            (FU_VOLUME_CONTROL, AUDIO_CUR, true) => reply(feature.volume.to_le_bytes().to_vec()),
            (FU_VOLUME_CONTROL, AUDIO_CUR, false) => {
                if out.len() >= 2 {
                    let volume = i16::from_le_bytes([out[0], out[1]]);
                    d.features[unit].volume = if volume == VOLUME_SILENT {
                        volume
                    } else {
                        volume.clamp(VOLUME_MIN, VOLUME_MAX)
                    };
                }
                (Vec::new(), 0)
            }
            (FU_VOLUME_CONTROL, AUDIO_RANGE, true) => {
                let mut range = 1u16.to_le_bytes().to_vec();
                for value in [VOLUME_MIN, VOLUME_MAX, VOLUME_RES] {
                    range.extend_from_slice(&value.to_le_bytes());
                }
                reply(range)
            }
            _ => (Vec::new(), STALL),
        }
    }

    pub(crate) fn submit_transfer(&self, capture: bool) -> Option<u64> {
        let mut state = self.lock();
        let interface = if capture { 2 } else { 1 };
        (state.alt_setting[&interface] == 1 && !state.retired)
            .then(|| state.audio.submit(capture, Instant::now()))
    }

    pub(crate) fn cancel_transfer(&self, capture: bool, generation: u64) {
        self.lock().audio.finish(capture, generation, None);
    }

    pub(crate) fn complete_transfer(
        &self,
        capture: bool,
        generation: u64,
        data: &mut [u8],
        packets: &[IsoPacket],
    ) {
        let mut state = self.lock();
        if !state.audio.current(capture, generation) {
            return;
        }
        if capture {
            let gain = state.features[1].gain();
            state.audio.pop_capture(data, gain);
        } else {
            let gain = state.features[0].gain();
            for packet in packets {
                let offset = packet.offset as usize;
                state.audio.push_playback(&data[offset..offset + packet.length as usize], gain);
            }
        }
        state.audio.finish(capture, generation, Some(Instant::now()));
    }
}

impl FeatureUnit {
    fn gain(self) -> f32 {
        if self.mute || self.volume == VOLUME_SILENT {
            0.0
        } else if self.volume == 0 {
            1.0
        } else {
            10f32.powf(f32::from(self.volume) / (256.0 * 20.0))
        }
    }
}

fn truncate(mut b: Vec<u8>, n: u16) -> Vec<u8> {
    b.truncate(n as usize);
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn le16(b: &[u8]) -> u16 {
        u16::from_le_bytes([b[0], b[1]])
    }

    /// Every descriptor in the configuration, in order.
    fn descriptors(d: &Descriptors) -> Vec<&[u8]> {
        let mut found = Vec::new();
        let mut pos = 0;
        while pos < d.config.len() {
            let length = d.config[pos] as usize;
            found.push(&d.config[pos..pos + length]);
            pos += length;
        }
        found
    }

    #[test]
    fn descriptors_validate() {
        let d = Descriptors::named("test-serial", "Studio", ChannelLayout::Stereo).unwrap();
        d.validate().unwrap();
        assert_eq!(le16(&d.config[2..4]) as usize, d.config.len());
        assert_eq!(le16(&d.device[2..4]), 0x0200, "bcdUSB");
        assert_eq!(
            &d.device[4..7],
            &[0xEF, 0x02, 0x01],
            "interface association device class"
        );
    }

    /// Windows binds usbaudio2.sys to audio interfaces with protocol 0x20, and
    /// needs the interface association to see them as one function.
    #[test]
    fn audio_function_is_uac2() {
        let d = Descriptors::named("test-serial", "Studio", ChannelLayout::Stereo).unwrap();
        let all = descriptors(&d);
        let association = all[1];
        assert_eq!(
            association[1], DESCRIPTOR_INTERFACE_ASSOCIATION,
            "IAD follows the configuration"
        );
        assert_eq!(&association[2..7], &[0, 3, 0x01, 0x00, IP_VERSION_02_00]);
        let interfaces: Vec<_> = all
            .iter()
            .filter(|b| b[1] == DESCRIPTOR_INTERFACE)
            .collect();
        assert_eq!(
            interfaces.len(),
            5,
            "AC, and two alternate settings for each AS interface"
        );
        for interface in interfaces {
            assert_eq!(
                (interface[5], interface[7]),
                (0x01, IP_VERSION_02_00),
                "audio class, UAC2 protocol"
            );
        }
    }

    /// The AC header's total length covers every class-specific AC descriptor,
    /// and every terminal is clocked by the one clock source.
    #[test]
    fn audio_control_topology() {
        let d = Descriptors::named("test-serial", "Studio", ChannelLayout::Stereo).unwrap();
        let all = descriptors(&d);
        let start = all
            .iter()
            .position(|b| b[1] == DESCRIPTOR_CS_INTERFACE && b[2] == 0x01)
            .unwrap();
        let header = all[start];
        assert_eq!(le16(&header[3..5]), 0x0200, "bcdADC");
        let ac: Vec<_> = all[start..]
            .iter()
            .take_while(|b| b[1] == DESCRIPTOR_CS_INTERFACE)
            .collect();
        assert_eq!(
            le16(&header[6..8]) as usize,
            ac.iter().map(|b| b.len()).sum::<usize>()
        );
        let clock = ac.iter().find(|b| b[2] == 0x0A).expect("clock source");
        assert_eq!(clock[3], CLOCK_SOURCE);
        let input_terminals: Vec<_> = ac.iter().filter(|b| b[2] == 0x02).collect();
        let output_terminals: Vec<_> = ac.iter().filter(|b| b[2] == 0x03).collect();
        assert_eq!((input_terminals.len(), output_terminals.len()), (2, 2));
        for terminal in input_terminals {
            assert_eq!(
                (terminal.len(), terminal[7], terminal[8]),
                (17, CLOCK_SOURCE, 2),
                "clock and channels"
            );
        }
        for terminal in output_terminals {
            assert_eq!((terminal.len(), terminal[8]), (12, CLOCK_SOURCE));
        }
        assert_eq!(
            ac.iter().filter(|b| b[2] == 0x06 && b.len() == 18).count(),
            2,
            "feature units"
        );
    }

    #[test]
    fn audio_endpoint_descriptors() {
        let d = Descriptors::named("test-serial", "Studio", ChannelLayout::Stereo).unwrap();
        let endpoints: Vec<_> = descriptors(&d)
            .into_iter()
            .filter(|b| b[1] == DESCRIPTOR_ENDPOINT)
            .collect();
        assert_eq!(endpoints.len(), 2);
        assert_eq!(endpoints[0][2], 0x01, "playback endpoint");
        assert_eq!(endpoints[1][2], 0x82, "capture endpoint");
        for ep in endpoints {
            assert_eq!(ep.len(), 7, "standard endpoint descriptor");
            assert_eq!(ep[3], 0x0D, "isochronous, synchronous");
            assert_eq!(le16(&ep[4..6]), 288, "wMaxPacketSize");
            assert_eq!(ep[6], 1, "bInterval");
        }
    }

    #[test]
    fn audio_format_is_24bit_pcm() {
        let d = Descriptors::named("test-serial", "Studio", ChannelLayout::Stereo).unwrap();
        let all = descriptors(&d);
        let general: Vec<_> = all
            .iter()
            .filter(|b| b.len() == 16 && b[1] == DESCRIPTOR_CS_INTERFACE)
            .collect();
        let formats: Vec<_> = all
            .iter()
            .filter(|b| b.len() == 6 && b[1] == DESCRIPTOR_CS_INTERFACE)
            .collect();
        assert_eq!((general.len(), formats.len()), (2, 2));
        for g in general {
            assert_eq!(
                (g[5], &g[6..10], g[10]),
                (0x01, &[1, 0, 0, 0][..], 2),
                "Type I PCM, stereo"
            );
        }
        for f in formats {
            assert_eq!(
                (f[2], f[3], f[4], f[5]),
                (0x02, 0x01, 3, 24),
                "subslot size / bit resolution"
            );
        }
    }

    #[test]
    fn multichannel_terminals_match_streams_feature_units_and_packets() {
        for (layout, count, mask, bytes) in [
            (ChannelLayout::Quad, 4, 0x0033u32, 72),
            (ChannelLayout::Surround, 8, 0x063f_u32, 144),
        ] {
            let desc = Descriptors::named("test-serial", "Studio", layout).unwrap();
            let all = descriptors(&desc);
            let terminals: Vec<_> = all.iter().filter(|b| b[1..3] == [0x24, 0x02] && b.len() == 17).collect();
            let streams: Vec<_> = all.iter().filter(|b| b[1..3] == [0x24, 0x01] && b.len() == 16).collect();
            let features: Vec<_> = all.iter().filter(|b| b[1..3] == [0x24, 0x06]).collect();
            let endpoints: Vec<_> = all.iter().filter(|b| b[1] == DESCRIPTOR_ENDPOINT).collect();
            assert_eq!((terminals.len(), streams.len(), features.len(), endpoints.len()), (2, 2, 2, 2));
            for terminal in terminals {
                assert_eq!(terminal[8], count);
                assert_eq!(&terminal[9..13], &mask.to_le_bytes());
            }
            for stream in streams {
                assert_eq!(stream[10], count);
                assert_eq!(&stream[11..15], &mask.to_le_bytes());
            }
            for feature in features {
                assert_eq!(feature.len(), 10 + usize::from(count) * 4);
                assert_eq!(feature[5..9], [0x0f, 0, 0, 0]);
                assert!(feature[9..].iter().all(|&control| control == 0));
            }
            for ep in endpoints {
                assert_eq!((le16(&ep[4..6]), ep[6]), (bytes, 1));
            }
            let qualifier = desc.get_descriptor(DESCRIPTOR_DEVICE_QUALIFIER, 0).unwrap();
            assert_eq!(qualifier, [10, 6, 0, 2, 0xef, 2, 1, 64, 1, 0]);
            let other_speed = desc.get_descriptor(DESCRIPTOR_OTHER_SPEED_CONFIGURATION, 0).unwrap();
            assert_eq!(other_speed[1], DESCRIPTOR_OTHER_SPEED_CONFIGURATION);
            assert_eq!(le16(&other_speed[2..4]) as usize, other_speed.len());
        }
    }

    #[test]
    fn get_device_descriptor_and_stall_qualifier() {
        let d = Endpoint::new(1, "bus".into(), "test-serial", "Studio", ChannelLayout::Stereo).unwrap();
        let get = |kind: u8, length| {
            let setup = SetupPacket {
                request_type: 0x80,
                request: REQUEST_GET_DESCRIPTOR,
                value: (kind as u16) << 8,
                length,
                ..Default::default()
            };
            d.handle_control(setup, &[])
        };
        let (data, status) = get(DESCRIPTOR_DEVICE, 18);
        assert_eq!((status, data.len()), (0, 18));
        assert_eq!(
            get(0x06, 10).1,
            STALL,
            "a full-speed-only device has no device qualifier"
        );
    }

    #[test]
    fn set_and_get_interface() {
        let d = Endpoint::new(1, "bus".into(), "test-serial", "Studio", ChannelLayout::Stereo).unwrap();
        let control = |request_type, request, index, value, length| {
            d.handle_control(
                SetupPacket {
                    request_type,
                    request,
                    value,
                    index,
                    length,
                },
                &[],
            )
        };
        control(0x00, REQUEST_SET_CONFIGURATION, 0, 1, 0);
        control(0x01, REQUEST_SET_INTERFACE, 1, 1, 0);
        let (data, status) = control(0x81, REQUEST_GET_INTERFACE, 1, 0, 1);
        assert_eq!((status, data), (0, vec![1]));
    }

    /// The fixed 48 kHz clock answers GET CUR and GET RANGE, the requests
    /// usbaudio2.sys needs, and reports itself valid.
    #[test]
    fn clock_source_requests() {
        let d = Endpoint::new(1, "bus".into(), "test-serial", "Studio", ChannelLayout::Stereo).unwrap();
        let clock = (CLOCK_SOURCE as u16) << 8;
        let request = |request_type, request, control: u8, length, data: &[u8]| {
            let setup = SetupPacket {
                request_type,
                request,
                value: (control as u16) << 8,
                index: clock,
                length,
            };
            d.handle_control(setup, data)
        };
        assert_eq!(
            request(0xA1, AUDIO_CUR, CS_SAM_FREQ_CONTROL, 4, &[]),
            (48000u32.to_le_bytes().to_vec(), 0)
        );
        // usbaudio2.sys first reads the number of subranges, then all of them.
        assert_eq!(
            request(0xA1, AUDIO_RANGE, CS_SAM_FREQ_CONTROL, 2, &[]),
            (vec![1, 0], 0)
        );
        let (range, status) = request(0xA1, AUDIO_RANGE, CS_SAM_FREQ_CONTROL, 14, &[]);
        assert_eq!(status, 0);
        let field = |at: usize| u32::from_le_bytes(range[at..at + 4].try_into().unwrap());
        assert_eq!((field(2), field(6), field(10)), (48000, 48000, 0));
        assert_eq!(
            request(0xA1, AUDIO_CUR, CS_CLOCK_VALID_CONTROL, 1, &[]),
            (vec![1], 0)
        );
        assert_eq!(
            request(
                0x21,
                AUDIO_CUR,
                CS_SAM_FREQ_CONTROL,
                4,
                &48000u32.to_le_bytes()
            )
            .1,
            0
        );
        assert_eq!(
            request(
                0x21,
                AUDIO_CUR,
                CS_SAM_FREQ_CONTROL,
                4,
                &44100u32.to_le_bytes()
            )
            .1,
            STALL
        );
        assert_eq!(
            request(0xA1, 0x04, CS_SAM_FREQ_CONTROL, 4, &[]).1,
            STALL,
            "unknown request"
        );
    }
}
