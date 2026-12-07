//! CLAP and Audio Unit effect hosting. See README.md for the engine/mixer thread contract.
#[cfg(target_os = "macos")]
mod au;
mod clap;
mod discovery;
mod parameter;
pub use discovery::{clap_candidates, default_clap_paths};
pub use parameter::{Parameter, ParameterSnapshot, ParameterValue};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
pub enum PluginKey {
    Clap {
        path: PathBuf,
        plugin_id: String,
    },
    AudioUnit {
        component_type: u32,
        subtype: u32,
        manufacturer: u32,
    },
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Entry {
    pub key: PluginKey,
    pub name: String,
    pub vendor: String,
}

/// Construct on the program's main thread. Keep alive until all mixers have stopped.
/// The mixer receives only `Processor`, never this owner or the CLAP plugin instance.
pub struct Host {
    instances: clap::Instances,
}
impl Host {
    pub fn new() -> Result<Self, String> {
        check_main()?;
        Ok(Self {
            instances: clap::Instances::default(),
        })
    }
    /// Load a user-trusted bundle's real factory. Run this in the probe child.
    pub fn probe_clap(&self, path: &Path) -> Result<Vec<Entry>, String> {
        check_main()?;
        clap::entries(path)
    }
    /// Discover registered synchronous `aufx` Audio Components, without instantiating them.
    pub fn audio_units(&self) -> Result<Vec<Entry>, String> {
        #[cfg(target_os = "macos")]
        {
            check_main()?;
            au::entries()
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err("Audio Units require macOS.".into())
        }
    }
    pub fn probe_parameters(&self, key: &PluginKey) -> Result<Vec<Parameter>, String> {
        check_main()?;
        match key {
            PluginKey::Clap { path, plugin_id } => {
                clap::parameters(&mut clap::instantiate(path, plugin_id)?)
            }
            #[cfg(target_os = "macos")]
            PluginKey::AudioUnit { .. } => au::Unit::new(key)?.parameters(),
            #[cfg(not(target_os = "macos"))]
            PluginKey::AudioUnit { .. } => Err("Audio Units require macOS.".into()),
        }
    }
    /// Read parameters in the format negotiated for this engine (some AU ranges depend on rate).
    pub fn probe_parameters_at(
        &self,
        key: &PluginKey,
        channels: usize,
        rate: u32,
        max_frames: usize,
    ) -> Result<Vec<Parameter>, String> {
        check_layout(channels, rate, max_frames)?;
        #[cfg(target_os = "macos")]
        if let PluginKey::AudioUnit { .. } = key {
            check_main()?;
            let mut unit = au::Unit::new(key)?;
            unit.configure(channels, rate, max_frames)?;
            return unit.parameters();
        }
        self.probe_parameters(key)
    }
    pub fn open(
        &mut self,
        key: &PluginKey,
        channels: usize,
        rate: u32,
        max_frames: usize,
        state: &ParameterSnapshot,
    ) -> Result<Processor, String> {
        check_main()?;
        check_layout(channels, rate, max_frames)?;
        state.validate()?;
        let (backend, params, pending) = match key {
            PluginKey::Clap { path, plugin_id } => {
                let mut instance = clap::instantiate(path, plugin_id)?;
                let params = clap::parameters(&mut instance)?;
                let pending = parameter::restored(&params, state)?;
                let dsp =
                    self.instances
                        .activate(instance, channels, rate, max_frames, params.len())?;
                (Backend::Clap(dsp), params, pending)
            }
            #[cfg(target_os = "macos")]
            PluginKey::AudioUnit { .. } => {
                let mut unit = au::Unit::new(key)?;
                unit.configure(channels, rate, max_frames)?;
                let params = unit.parameters()?;
                let pending = parameter::restored(&params, state)?;
                (Backend::AudioUnit(unit), params, pending)
            }
            #[cfg(not(target_os = "macos"))]
            PluginKey::AudioUnit { .. } => return Err("Audio Units require macOS.".into()),
        };
        Ok(Processor {
            backend,
            pending,
            params,
            channels,
            max_frames,
            #[cfg(target_os = "macos")]
            rate,
        })
    }
    /// Dispatch requested CLAP callbacks, deactivate and destroy instances released by the mixer.
    /// Returns the number of live CLAP instances; zero after the last mixer releases its handle.
    pub fn service(&mut self) -> usize {
        self.instances.service()
    }
}

fn check_layout(channels: usize, rate: u32, max_frames: usize) -> Result<(), String> {
    if !(1..=2).contains(&channels)
        || rate == 0
        || max_frames == 0
        || max_frames > i32::MAX as usize / channels
    {
        return Err(
            "Specify mono or stereo, a positive sample rate and a valid maximum block size.".into(),
        );
    }
    Ok(())
}

fn check_main() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    if objc2::MainThreadMarker::new().is_none() {
        return Err("Open/probe native effects on the process main thread.".into());
    }
    Ok(())
}

enum Backend {
    Clap(clap::Dsp),
    #[cfg(target_os = "macos")]
    AudioUnit(au::Unit),
}
/// Send to the mixer; processing and block-boundary edits require exclusive access.
pub struct Processor {
    backend: Backend,
    params: Vec<Parameter>,
    pending: Vec<(u32, f64)>, // unique ID + native (plain) value; reserved on open
    channels: usize,
    max_frames: usize,
    #[cfg(target_os = "macos")]
    rate: u32,
}
impl Processor {
    /// Reported fixed algorithmic delay, not reverb tails or an intentional
    /// echo parameter. Missing extension/property stays explicitly unknown.
    pub fn latency_frames(&self) -> Option<u64> {
        match &self.backend {
            Backend::Clap(dsp) => dsp.latency_frames().map(u64::from),
            #[cfg(target_os = "macos")]
            Backend::AudioUnit(dsp) => dsp.latency_seconds().map(|s| (s * f64::from(self.rate)).round() as u64),
        }
    }
    pub fn set_parameter(&mut self, id: u32, normalized: f64) -> Result<(), String> {
        let p = parameter::find(&self.params, id)?;
        let value = p.edit_value(normalized)?;
        if let Some(edit) = self.pending.iter_mut().find(|p| p.0 == id) {
            edit.1 = value;
        } else {
            self.pending.push((id, value));
        }
        Ok(())
    }
    /// Edits take effect at frame zero. Partial blocks and native errors preserve the dry input.
    pub fn process(&mut self, samples: &mut [f32]) -> Result<(), String> {
        if samples.len() % self.channels != 0 || samples.len() / self.channels > self.max_frames {
            return Err("Invalid native effect block length.".into());
        }
        if samples.is_empty() {
            return Ok(());
        }
        match &mut self.backend {
            Backend::Clap(dsp) => dsp.process(samples, &self.pending)?,
            #[cfg(target_os = "macos")]
            Backend::AudioUnit(dsp) => dsp.process(samples, &self.pending)?,
        };
        self.pending.clear();
        Ok(())
    }
}
