//! Serializable patch nodes and the ordering shared by the editor and the mixer.

use crate::plugins::vst3::PluginKey;
use serde::{Deserialize, Serialize};

pub const MAX_EFFECTS: usize = 32;
pub const MAX_EXTENSION_STAGES: usize = 8;
pub const MAX_NODE_PLUGINS: usize = 64;
pub const MAX_PLUGIN_PARAMETERS: usize = 128;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Endpoint {
    Source { device: usize, channel: usize },
    OutputIn { channel: usize },
    Output { channel: usize },
    Monitor { device: usize, channel: usize },
    EffectIn { id: u64, channel: usize },
    EffectOut { id: u64, channel: usize },
    PluginIn { id: u64, channel: usize },
    PluginOut { id: u64, channel: usize },
}

impl Endpoint {
    pub fn sends(self) -> bool {
        matches!(
            self,
            Self::Source { .. } | Self::Output { .. } | Self::EffectOut { .. } | Self::PluginOut { .. }
        )
    }

    pub fn node(self) -> Node {
        match self {
            Self::Source { device, .. } => Node::Source(device),
            Self::Monitor { device, .. } => Node::Monitor(device),
            Self::OutputIn { .. } | Self::Output { .. } => Node::Bus,
            Self::EffectIn { id, .. } | Self::EffectOut { id, .. } => Node::Effect(id),
            Self::PluginIn { id, .. } | Self::PluginOut { id, .. } => Node::Plugin(id),
        }
    }

    pub fn channel(self) -> usize {
        match self {
            Self::Source { channel, .. }
            | Self::Monitor { channel, .. }
            | Self::OutputIn { channel }
            | Self::Output { channel }
            | Self::EffectIn { channel, .. }
            | Self::EffectOut { channel, .. }
            | Self::PluginIn { channel, .. }
            | Self::PluginOut { channel, .. } => channel,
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
    Plugin(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginCategory {
    Inputs,
    Outputs,
    Monitors,
    Network,
    Effects,
}

impl PluginCategory {
    pub fn key(self) -> &'static str {
        match self {
            Self::Inputs => "inputs",
            Self::Outputs => "outputs",
            Self::Monitors => "monitors",
            Self::Network => "network",
            Self::Effects => "effects",
        }
    }

    pub fn valid_ports(self, input: usize, output: usize) -> bool {
        let width = |channels| channels <= crate::model::MAX_CHANNELS;
        width(input) && width(output) && match self {
            Self::Inputs => input == 0 && output > 0,
            Self::Outputs | Self::Monitors => input > 0 && output == 0,
            Self::Network => input > 0 || output > 0,
            Self::Effects => input > 0 && output > 0,
        }
    }
}

/// The controlled runtime adapters available to a declarative node extension.
/// A manifest can describe a node without loading a third-party library in the
/// realtime mixer thread. Native plugin hosting remains represented by the
/// existing VST3/CLAP/AU effect entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginRuntime {
    DeviceInput,
    DeviceOutput,
    ApplicationInput,
    SystemInput,
    NetworkReceive,
    NetworkSend,
    Stages,
    Analyzer(crate::analysis::Kind),
}

impl Default for PluginRuntime {
    fn default() -> Self {
        Self::Stages
    }
}

impl PluginRuntime {
    pub fn key(self) -> &'static str {
        match self {
            Self::DeviceInput => "device_input",
            Self::DeviceOutput => "device_output",
            Self::ApplicationInput => "application_input",
            Self::SystemInput => "system_input",
            Self::NetworkReceive => "network_receive",
            Self::NetworkSend => "network_send",
            Self::Stages => "stages",
            Self::Analyzer(_) => "analyzer",
        }
    }

    pub fn is_source(self) -> bool {
        matches!(
            self,
            Self::DeviceInput
                | Self::ApplicationInput
                | Self::SystemInput
                | Self::NetworkReceive
        )
    }

    pub fn is_output(self) -> bool {
        matches!(self, Self::DeviceOutput | Self::NetworkSend)
    }

    pub fn is_processor(self) -> bool {
        matches!(self, Self::Stages | Self::Analyzer(_))
    }
}

/// A persisted target for a node adapter. `None` means the node is waiting for
/// the user to choose an endpoint in the node itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PluginTarget {
    Device { uid: String },
    Application { id: String },
    System,
    Virtual { id: u64 },
    Network { settings: crate::audio::network::Settings },
}

impl PluginTarget {
    pub fn valid(&self, runtime: PluginRuntime) -> bool {
        match self {
            Self::Device { uid } | Self::Application { id: uid } => {
                !uid.is_empty() && uid.len() <= 512 && !uid.chars().any(char::is_control)
            }
            Self::System => true,
            Self::Virtual { id } => *id > 0,
            Self::Network { settings } => settings
                .address
                .len()
                <= 128
                && !settings.address.chars().any(char::is_control)
                && settings.validate(if runtime == PluginRuntime::NetworkReceive {
                    crate::audio::network::Direction::Receive
                } else {
                    crate::audio::network::Direction::Send
                }).is_ok(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginParameter {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub unit: String,
    pub min: f32,
    pub max: f32,
    pub value: f32,
    #[serde(default = "default_parameter_step")]
    pub step: f32,
    pub binding: PluginParameterBinding,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginParameterBinding {
    GainDb,
    Stage { index: usize, field: String },
}

fn default_parameter_step() -> f32 { 0.1 }

impl PluginParameter {
    pub fn valid(&self) -> bool {
        !self.id.is_empty()
            && self.id.len() <= 64
            && self.id.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            && !self.name.trim().is_empty()
            && self.name.chars().count() <= 64
            && !self.name.chars().any(char::is_control)
            && self.unit.chars().count() <= 16
            && !self.unit.chars().any(char::is_control)
            && self.min.is_finite()
            && self.max.is_finite()
            && self.value.is_finite()
            && self.step.is_finite()
            && self.step > 0.0
            && self.step <= self.max - self.min
            && self.min < self.max
            && (self.min..=self.max).contains(&self.value)
    }
}

/// A saved snapshot of a declarative node extension. `library` identifies its
/// original manifest; the complete adapter and DSP definition stays with the
/// profile so a rescan cannot rewrite or remove a running node.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginNode {
    pub id: u64,
    pub plugin_id: String,
    pub name: String,
    pub library: std::path::PathBuf,
    pub category: PluginCategory,
    pub input_channels: usize,
    pub output_channels: usize,
    #[serde(default)]
    pub runtime: PluginRuntime,
    #[serde(default)]
    pub target: Option<PluginTarget>,
    #[serde(default)]
    pub stages: Vec<Stage>,
    #[serde(default = "default_plugin_gain")]
    pub volume: f32,
    #[serde(default)]
    pub muted: bool,
    #[serde(default = "default_plugin_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub bypass: bool,
    #[serde(default)]
    pub parameters: Vec<PluginParameter>,
}

impl PluginNode {
    pub fn valid(&self) -> bool {
        let shape = match self.runtime {
            PluginRuntime::DeviceInput | PluginRuntime::ApplicationInput | PluginRuntime::SystemInput =>
                self.category == PluginCategory::Inputs && self.input_channels == 0 && self.stages.is_empty()
                    && (self.runtime != PluginRuntime::SystemInput && self.runtime != PluginRuntime::ApplicationInput || self.output_channels == 2),
            PluginRuntime::DeviceOutput => self.category == PluginCategory::Outputs && self.stages.is_empty(),
            PluginRuntime::NetworkReceive => self.category == PluginCategory::Network && self.input_channels == 0 && self.stages.is_empty(),
            PluginRuntime::NetworkSend => self.category == PluginCategory::Network && self.output_channels == 0 && self.stages.is_empty(),
            PluginRuntime::Stages => {
                self.category == PluginCategory::Effects
                    && self.input_channels == self.output_channels
                    && (1..=MAX_EXTENSION_STAGES).contains(&self.stages.len())
                    && self.stages.iter().all(Stage::valid)
            }
            PluginRuntime::Analyzer(_) => {
                self.category == PluginCategory::Monitors && self.stages.is_empty()
            }
        };
        let target = match self.runtime {
            PluginRuntime::DeviceInput | PluginRuntime::DeviceOutput => self.target.as_ref().is_none_or(|t|
                matches!(t, PluginTarget::Device { .. } | PluginTarget::Virtual { .. }) && t.valid(self.runtime)),
            PluginRuntime::ApplicationInput => self.target.as_ref().is_none_or(|t| matches!(t, PluginTarget::Application { .. }) && t.valid(self.runtime)),
            PluginRuntime::SystemInput => self.target.as_ref().is_none_or(|t| matches!(t, PluginTarget::System)),
            PluginRuntime::NetworkReceive | PluginRuntime::NetworkSend => self.target.as_ref().is_none_or(|t|
                matches!(t, PluginTarget::Network { settings } if settings.channels == self.channels()) && t.valid(self.runtime)),
            PluginRuntime::Stages | PluginRuntime::Analyzer(_) => self.target.is_none(),
        };
        self.id > 0
            && valid_plugin_id(&self.plugin_id)
            && !self.name.trim().is_empty()
            && self.name.chars().count() <= 64
            && !self.name.chars().any(char::is_control)
            && self.library.is_absolute()
            && self.category.valid_ports(self.input_channels, self.output_channels)
            && shape
            && target
            && self.volume.is_finite()
            && (0.0..=15.848_932).contains(&self.volume)
            && (!self.runtime.is_processor() || self.enabled && !self.muted && self.volume == 1.0)
            && self.parameters.len() <= MAX_PLUGIN_PARAMETERS
            && self.parameters.iter().all(PluginParameter::valid)
            && self.parameters.iter().enumerate().all(|(i, p)| {
                self.parameters[..i].iter().all(|old| old.id != p.id && old.binding != p.binding)
                    && self.valid_parameter_binding(p)
            })
    }

    pub fn channels(&self) -> usize {
        self.input_channels.max(self.output_channels)
    }

    fn valid_parameter_binding(&self, parameter: &PluginParameter) -> bool {
        match &parameter.binding {
            PluginParameterBinding::GainDb => !self.runtime.is_processor()
                && parameter.min >= -48.0 && parameter.max <= 24.0
                && (10.0_f32.powf(parameter.value / 20.0) - self.volume).abs() < 1e-5,
            PluginParameterBinding::Stage { index, field } => self.runtime == PluginRuntime::Stages
                && self.stages.get(*index).is_some_and(|stage| {
                    stage_parameter(stage, field) == Some(parameter.value)
                        && [parameter.min, parameter.max].iter().all(|&value| with_stage_parameter(stage, field, value).is_ok())
                }),
        }
    }

    pub fn set_parameter(&mut self, id: &str, value: f32) -> Result<(), String> {
        let at = self.parameters.iter().position(|p| p.id == id).ok_or("找不到扩展参数。")?;
        let parameter = &self.parameters[at];
        if !value.is_finite() || !(parameter.min..=parameter.max).contains(&value) {
            return Err("扩展参数超出声明范围。".into());
        }
        match &parameter.binding {
            PluginParameterBinding::GainDb => self.volume = 10.0_f32.powf(value / 20.0),
            PluginParameterBinding::Stage { index, field } => {
                let stage = self.stages.get_mut(*index).ok_or("扩展效果绑定无效。")?;
                *stage = with_stage_parameter(stage, field, value)?;
            }
        }
        self.parameters[at].value = value;
        Ok(())
    }

    pub fn sync_parameters(&mut self) -> Result<(), String> {
        for parameter in &mut self.parameters {
            parameter.value = match &parameter.binding {
                PluginParameterBinding::GainDb => 20.0 * self.volume.log10(),
                PluginParameterBinding::Stage { index, field } => self.stages.get(*index)
                    .and_then(|stage| stage_parameter(stage, field)).ok_or("扩展效果绑定无效。")?,
            };
            if !parameter.valid() { return Err("节点参数超出扩展声明范围。".into()); }
        }
        Ok(())
    }
}

fn default_plugin_gain() -> f32 { 1.0 }
fn default_plugin_enabled() -> bool { true }

/// A node advertised by a `.srnode.ron` extension. It is kept separate from
/// the saved node so rescanning cannot silently rewrite an existing profile.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PluginDefinition {
    pub id: String,
    pub name: String,
    pub library: std::path::PathBuf,
    pub category: PluginCategory,
    pub input_channels: usize,
    pub output_channels: usize,
    #[serde(default)]
    pub runtime: PluginRuntime,
    #[serde(default)]
    pub stages: Vec<Stage>,
    #[serde(default)]
    pub parameters: Vec<PluginParameter>,
}

impl PluginDefinition {
    pub fn valid(&self) -> bool {
        let mut node = self.instantiate();
        node.id = 1;
        node.valid()
    }

    pub fn instantiate(&self) -> PluginNode {
        let mut node = PluginNode {
            id: 0,
            plugin_id: self.id.clone(),
            name: self.name.clone(),
            library: self.library.clone(),
            category: self.category,
            input_channels: self.input_channels,
            output_channels: self.output_channels,
            runtime: self.runtime,
            target: match self.runtime {
                PluginRuntime::SystemInput => Some(PluginTarget::System),
                _ => None,
            },
            stages: self.stages.clone(),
            volume: 1.0,
            muted: false,
            enabled: true,
            bypass: false,
            parameters: self.parameters.clone(),
        };
        // Parameter defaults are applied to the saved adapter, not just to its
        // controls. Inconsistent stage bindings are rejected by valid().
        if let Some(parameter) = node.parameters.iter().find(|p| p.binding == PluginParameterBinding::GainDb) {
            node.volume = 10.0_f32.powf(parameter.value / 20.0);
        }
        node
    }
}

fn stage_parameter(stage: &Stage, field: &str) -> Option<f32> {
    serde_json::to_value(stage).ok()?.as_object()?.values().next()?.get(field)?.as_f64().map(|v| v as f32)
}

fn with_stage_parameter(stage: &Stage, field: &str, value: f32) -> Result<Stage, String> {
    let mut data = serde_json::to_value(stage).map_err(|e| e.to_string())?;
    let scalar = data.as_object_mut().unwrap().values_mut().next().unwrap().get_mut(field)
        .filter(|v| v.is_number()).ok_or("扩展只能绑定已存在的数值效果参数。")?;
    *scalar = serde_json::json!(value);
    let stage: Stage = serde_json::from_value(data).map_err(|e| e.to_string())?;
    stage.valid().then_some(stage).ok_or_else(|| "扩展效果参数超出支持范围。".into())
}

pub fn valid_plugin_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 96
        && id.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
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
    Mute { muted: bool },
    ChannelBalance { left_gain_db: f32, right_gain_db: f32 },
    GraphicEq { gains_db: [f32; 10] },
    NoiseSuppressor { attenuation_limit_db: f32 },
    Compressor {
        threshold_db: f32,
        ratio: f32,
        attack_ms: f32,
        release_ms: f32,
        knee_db: f32,
        makeup_db: f32,
    },
    Limiter {
        ceiling_db: f32,
        lookahead_ms: f32,
        release_ms: f32,
    },
    NoiseGate {
        threshold_db: f32,
        range_db: f32,
        attack_ms: f32,
        hold_ms: f32,
        release_ms: f32,
    },
    Delay {
        time_ms: f32,
        feedback: f32,
        mix: f32,
    },
    Reverb {
        room_size: f32,
        damping: f32,
        width: f32,
        mix: f32,
    },
    Saturator {
        threshold_db: f32,
        drive_db: f32,
    },
    DeEsser {
        frequency: f32,
        threshold_db: f32,
        ratio: f32,
    },
    Declick {
        sensitivity: f32,
        max_width_ms: f32,
    },
}

impl Stage {
    /// The extra input at `channel == effect.channels` controls gain only.
    pub fn accepts_sidechain(&self) -> bool {
        matches!(self, Self::Compressor { .. } | Self::NoiseGate { .. })
    }

    pub fn valid(&self) -> bool {
        match *self {
            Self::HighPass { hz } => (20.0..=2_000.0).contains(&hz),
            Self::PeakEq { hz, db, q } => {
                (20.0..=18_000.0).contains(&hz)
                    && (-24.0..=24.0).contains(&db)
                    && (0.2..=12.0).contains(&q)
            }
            Self::Gain { db } => (-48.0..=18.0).contains(&db),
            Self::Mute { .. } => true,
            Self::ChannelBalance { left_gain_db, right_gain_db } => {
                [left_gain_db, right_gain_db].iter().all(|v| (-24.0..=24.0).contains(v))
            }
            Self::GraphicEq { gains_db } => gains_db.iter().all(|v| (-18.0..=18.0).contains(v)),
            Self::NoiseSuppressor { attenuation_limit_db } => (0.0..=100.0).contains(&attenuation_limit_db),
            Self::Compressor {
                threshold_db,
                ratio,
                attack_ms,
                release_ms,
                knee_db,
                makeup_db,
            } => {
                (-60.0..=0.0).contains(&threshold_db)
                    && (1.0..=20.0).contains(&ratio)
                    && (0.1..=100.0).contains(&attack_ms)
                    && (10.0..=1_000.0).contains(&release_ms)
                    && (0.0..=24.0).contains(&knee_db)
                    && (0.0..=24.0).contains(&makeup_db)
            }
            Self::Limiter {
                ceiling_db,
                lookahead_ms,
                release_ms,
            } => {
                (-12.0..=0.0).contains(&ceiling_db)
                    && (1.0..=20.0).contains(&lookahead_ms)
                    && (10.0..=500.0).contains(&release_ms)
            }
            Self::NoiseGate {
                threshold_db,
                range_db,
                attack_ms,
                hold_ms,
                release_ms,
            } => {
                (-80.0..=0.0).contains(&threshold_db)
                    && (-80.0..=0.0).contains(&range_db)
                    && (0.1..=50.0).contains(&attack_ms)
                    && (0.0..=500.0).contains(&hold_ms)
                    && (10.0..=1_000.0).contains(&release_ms)
            }
            Self::Delay {
                time_ms,
                feedback,
                mix,
            } => {
                (1.0..=2_000.0).contains(&time_ms)
                    && (0.0..=0.95).contains(&feedback)
                    && (0.0..=1.0).contains(&mix)
            }
            Self::Reverb {
                room_size,
                damping,
                width,
                mix,
            } => (0.0..=1.0).contains(&room_size)
                && (0.0..=1.0).contains(&damping)
                && (0.0..=1.0).contains(&width)
                && (0.0..=1.0).contains(&mix),
            Self::Saturator {
                threshold_db,
                drive_db,
            } => (-24.0..=0.0).contains(&threshold_db) && (0.0..=24.0).contains(&drive_db),
            Self::DeEsser {
                frequency,
                threshold_db,
                ratio,
            } => {
                (2_000.0..=16_000.0).contains(&frequency)
                    && (-80.0..=0.0).contains(&threshold_db)
                    && (1.0..=12.0).contains(&ratio)
            }
            Self::Declick {
                sensitivity,
                max_width_ms,
            } => (0.0..=1.0).contains(&sensitivity) && (0.3..=5.0).contains(&max_width_ms),
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::HighPass { .. } => "高通滤波",
            Self::PeakEq { .. } => "参数均衡",
            Self::Gain { .. } => "增益",
            Self::Mute { .. } => "静音",
            Self::ChannelBalance { .. } => "声道平衡",
            Self::GraphicEq { .. } => "十段均衡",
            Self::NoiseSuppressor { .. } => "自适应降噪",
            Self::Compressor { .. } => "压缩器",
            Self::Limiter { .. } => "限制器",
            Self::NoiseGate { .. } => "噪声门",
            Self::Delay { .. } => "延迟",
            Self::Reverb { .. } => "混响",
            Self::Saturator { .. } => "饱和器",
            Self::DeEsser { .. } => "去齿音",
            Self::Declick { .. } => "去点击",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceChangerConfig {
    /// `"managed"` spawns a local sidecar process and binds an ephemeral loopback port;
    /// `"external"` connects to an already running sidecar at `external_address`.
    #[serde(default = "default_rvc_sidecar_mode")]
    pub sidecar_mode: String,
    /// Optional Python executable path (defaults to `python` / `python3` in PATH).
    #[serde(default)]
    pub python_path: String,
    /// Optional path to `rvc_sidecar.py` (defaults to bundled `sidecar/rvc/rvc_sidecar.py`).
    #[serde(default)]
    pub sidecar_script: String,
    /// `host:port` used when `sidecar_mode == "external"`.
    #[serde(default = "default_rvc_external_address")]
    pub external_address: String,
    /// Path to RVC `.pth` or `.onnx` voice model (empty falls back to sidecar DSP preview).
    #[serde(default)]
    pub model_path: String,
    /// Optional path to Faiss `.index` feature file.
    #[serde(default)]
    pub index_path: String,
    /// `"auto"` | `"cuda"` | `"dml"` | `"mps"` | `"cpu"`.
    #[serde(default = "default_rvc_device")]
    pub device: String,
    /// `"rmvpe"` | `"fcpe"` | `"harvest"` | `"pm"`.
    #[serde(default = "default_rvc_f0_method")]
    pub f0_method: String,
    /// Pitch shift in semitones (`-24.0..=24.0`).
    #[serde(default)]
    pub pitch_semitones: f32,
    /// Formant shift (`-2.0..=2.0`).
    #[serde(default)]
    pub formant_shift: f32,
    /// Feature index retrieval ratio (`0.0..=1.0`).
    #[serde(default = "default_rvc_index_rate")]
    pub index_rate: f32,
    /// Input/output RMS envelope mix ratio (`0.0..=1.0`).
    #[serde(default = "default_rvc_rms_mix_rate")]
    pub rms_mix_rate: f32,
    /// Voiceless consonant protection (`0.0..=0.5`).
    #[serde(default = "default_rvc_protect")]
    pub protect: f32,
    /// Streaming block duration in ms (`40..=500`).
    #[serde(default = "default_rvc_block_ms")]
    pub block_ms: u32,
    /// SOLA overlap-add crossfade duration in ms (`10..=150`).
    #[serde(default = "default_rvc_crossfade_ms")]
    pub crossfade_ms: u32,
    /// Extra history context passed to the model in ms (`100..=2000`).
    #[serde(default = "default_rvc_extra_context_ms")]
    pub extra_context_ms: u32,
    /// Voice activity gate threshold in dBFS (`-80.0..=0.0`).
    #[serde(default = "default_rvc_vad_threshold_db")]
    pub vad_threshold_db: f32,
    /// Wet/dry mix (`0.0..=1.0`).
    #[serde(default = "default_rvc_mix")]
    pub mix: f32,
}

fn default_rvc_sidecar_mode() -> String { "managed".into() }
fn default_rvc_external_address() -> String { "127.0.0.1:18765".into() }
fn default_rvc_device() -> String { "auto".into() }
fn default_rvc_f0_method() -> String { "rmvpe".into() }
fn default_rvc_index_rate() -> f32 { 0.5 }
fn default_rvc_rms_mix_rate() -> f32 { 0.25 }
fn default_rvc_protect() -> f32 { 0.33 }
fn default_rvc_block_ms() -> u32 { 120 }
fn default_rvc_crossfade_ms() -> u32 { 40 }
fn default_rvc_extra_context_ms() -> u32 { 600 }
fn default_rvc_vad_threshold_db() -> f32 { -55.0 }
fn default_rvc_mix() -> f32 { 1.0 }

impl Default for VoiceChangerConfig {
    fn default() -> Self {
        Self {
            sidecar_mode: default_rvc_sidecar_mode(),
            python_path: String::new(),
            sidecar_script: String::new(),
            external_address: default_rvc_external_address(),
            model_path: String::new(),
            index_path: String::new(),
            device: default_rvc_device(),
            f0_method: default_rvc_f0_method(),
            pitch_semitones: 0.0,
            formant_shift: 0.0,
            index_rate: default_rvc_index_rate(),
            rms_mix_rate: default_rvc_rms_mix_rate(),
            protect: default_rvc_protect(),
            block_ms: default_rvc_block_ms(),
            crossfade_ms: default_rvc_crossfade_ms(),
            extra_context_ms: default_rvc_extra_context_ms(),
            vad_threshold_db: default_rvc_vad_threshold_db(),
            mix: default_rvc_mix(),
        }
    }
}

impl VoiceChangerConfig {
    fn valid_text(value: &str, max_len: usize) -> bool {
        value.len() <= max_len && !value.chars().any(char::is_control)
    }

    pub fn valid(&self) -> bool {
        let mode_ok = matches!(self.sidecar_mode.as_str(), "managed" | "external");
        let device_ok = matches!(self.device.as_str(), "auto" | "cuda" | "dml" | "mps" | "cpu");
        let f0_ok = matches!(self.f0_method.as_str(), "rmvpe" | "fcpe" | "harvest" | "pm");
        let addr_ok = if self.sidecar_mode == "external" {
            let trimmed = self.external_address.trim();
            !trimmed.is_empty() && Self::valid_text(trimmed, 128) && trimmed.contains(':')
        } else {
            Self::valid_text(&self.external_address, 128)
        };
        mode_ok
            && device_ok
            && f0_ok
            && addr_ok
            && Self::valid_text(&self.python_path, 1024)
            && Self::valid_text(&self.sidecar_script, 1024)
            && Self::valid_text(&self.model_path, 1024)
            && Self::valid_text(&self.index_path, 1024)
            && self.pitch_semitones.is_finite()
            && (-24.0..=24.0).contains(&self.pitch_semitones)
            && self.formant_shift.is_finite()
            && (-2.0..=2.0).contains(&self.formant_shift)
            && self.index_rate.is_finite()
            && (0.0..=1.0).contains(&self.index_rate)
            && self.rms_mix_rate.is_finite()
            && (0.0..=1.0).contains(&self.rms_mix_rate)
            && self.protect.is_finite()
            && (0.0..=0.5).contains(&self.protect)
            && (40..=500).contains(&self.block_ms)
            && (10..=150).contains(&self.crossfade_ms)
            && self.crossfade_ms <= self.block_ms
            && (100..=2_000).contains(&self.extra_context_ms)
            && self.vad_threshold_db.is_finite()
            && (-80.0..=0.0).contains(&self.vad_threshold_db)
            && self.mix.is_finite()
            && (0.0..=1.0).contains(&self.mix)
    }

    /// True when changing from `self` to `other` can be applied live over the existing
    /// sidecar connection without spawning/reconnecting the process.
    pub fn same_process_target(&self, other: &Self) -> bool {
        self.sidecar_mode == other.sidecar_mode
            && self.python_path == other.python_path
            && self.sidecar_script == other.sidecar_script
            && self.external_address == other.external_address
            && self.model_path == other.model_path
            && self.index_path == other.index_path
            && self.device == other.device
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum EffectKind {
    /// Additional buses participate in the same topological sort as processors.
    Mix { name: String, channel_names: Vec<String>, volume: f32, muted: bool },
    Builtin(Stage),
    Analyzer(crate::analysis::Kind),
    VoiceChanger(VoiceChangerConfig),
    Vst3 {
        name: String,
        key: PluginKey,
        #[serde(default)]
        state: crate::plugins::vst3::ParameterSnapshot,
    },
    Hosted { name: String, key: soundrouter_hosted::PluginKey, #[serde(default)] state: soundrouter_hosted::ParameterSnapshot },
    Extension {
        id: String,
        name: String,
        stages: Vec<Stage>,
    },
}

impl EffectKind {
    pub fn name(&self) -> &str {
        match self {
            Self::Mix { name, .. } => name,
            Self::Builtin(filter) => filter.name(),
            Self::Analyzer(kind) => kind.name(),
            Self::VoiceChanger(_) => "RVC 实时变声",
            Self::Vst3 { name, .. } | Self::Hosted { name, .. } | Self::Extension { name, .. } => name,
        }
    }

    pub fn valid_width(&self, channels: usize) -> bool {
        if !(1..=crate::model::MAX_CHANNELS).contains(&channels) {
            return false;
        }
        match self {
            Self::Mix { name, channel_names, volume, .. } => {
                crate::model::checked_name(name).is_ok() && crate::model::valid_gain(*volume)
                    && channel_names.len() == channels
                    && channel_names.iter().all(|s| s.chars().count() <= 64 && !s.chars().any(char::is_control))
            }
            Self::Builtin(stage) => stage.valid(),
            Self::Analyzer(_) => true,
            Self::VoiceChanger(config) => channels <= 2 && config.valid(),
            Self::Vst3 { name, state, .. } => channels <= 2 && !name.trim().is_empty() && state.validate().is_ok(),
            Self::Hosted {name, state, ..} => channels <= 2 && !name.trim().is_empty() && state.validate().is_ok(),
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
    execution_order_with_plugins(effects, &[], wires)
}

pub fn execution_order_with_plugins(effects: &[Effect], plugins: &[PluginNode], wires: &[Wire]) -> Option<Vec<Node>> {
    let mut stages = Vec::with_capacity(effects.len() + plugins.len() + 1);
    stages.push(Node::Bus);
    stages.extend(effects.iter().map(|effect| Node::Effect(effect.id)));
    // Input and output adapters are stream endpoints. Only processing and
    // analyzer nodes participate in the dependency graph and can introduce a
    // feedback cycle.
    stages.extend(
        plugins
            .iter()
            .filter(|plugin| plugin.runtime.is_processor())
            .map(|plugin| Node::Plugin(plugin.id)),
    );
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
