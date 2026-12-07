use crate::{
    parameter::{catalog, MAX_PARAMS},
    Entry, Parameter, PluginKey,
};
use clack_extensions::{
    audio_ports::{AudioPortFlags, AudioPortInfoBuffer, PluginAudioPorts},
    latency::PluginLatency,
    params::{ParamInfoBuffer, ParamInfoFlags, PluginParams},
    thread_check::{HostThreadCheck, HostThreadCheckImpl},
};
use clack_host::{events::event_types::ParamValueEvent, prelude::*};
use std::{
    cell::Cell,
    collections::HashSet,
    ffi::{CStr, CString},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    thread::{self, ThreadId},
};

fn load(path: &Path) -> Result<PluginEntry, String> {
    // The engine only probes or opens explicitly trusted binaries. Clack owns entry init/deinit,
    // bundle executable resolution on macOS, and dynamic loading on Linux and Windows.
    unsafe { PluginEntry::load(path) }.map_err(|e| format!("{}: {e}", path.display()))
}
fn is_effect(d: &clack_host::plugin::PluginDescriptor) -> bool {
    // A hybrid instrument/effect explicitly advertising audio-effect can be used as an insert.
    d.features().any(|f| f.to_bytes() == b"audio-effect")
        || !d.features().any(|f| {
            matches!(
                f.to_bytes(),
                b"instrument" | b"note-effect" | b"note-detector"
            )
        })
}
pub(crate) fn entries(path: &Path) -> Result<Vec<Entry>, String> {
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    let entry = load(&path)?;
    let factory = entry
        .get_plugin_factory()
        .ok_or("Missing CLAP plugin factory.")?;
    if factory.plugin_count() > 4096 {
        return Err("Invalid CLAP class count.".into());
    }
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for d in factory.plugin_descriptors().filter(|d| is_effect(d)) {
        let id = d
            .id()
            .and_then(|s| s.to_str().ok())
            .ok_or("Invalid CLAP class ID.")?;
        if !seen.insert(id) {
            return Err(format!("Duplicate CLAP class ID {id}."));
        }
        result.push(Entry {
            key: PluginKey::Clap {
                path: path.clone(),
                plugin_id: id.into(),
            },
            name: d
                .name()
                .map(CStr::to_string_lossy)
                .map_or_else(|| id.into(), |s| s.into_owned()),
            vendor: d
                .vendor()
                .map(CStr::to_string_lossy)
                .unwrap_or_default()
                .into(),
        });
    }
    Ok(result)
}

pub(crate) struct Handlers;
// Use an instance token so a symbolic audio thread for A does not masquerade as B's.
thread_local! { static AUDIO: Cell<usize> = const { Cell::new(0) }; }
pub(crate) struct Shared {
    main: ThreadId,
    callback: AtomicBool,
    restart: AtomicBool,
}
impl SharedHandler<'_> for Shared {
    fn request_restart(&self) {
        self.restart.store(true, Ordering::Release);
    }
    fn request_process(&self) {} // This host supplies every nonempty block, even after CLAP_PROCESS_SLEEP.
    fn request_callback(&self) {
        self.callback.store(true, Ordering::Release);
    }
}
impl HostThreadCheckImpl for Shared {
    fn is_main_thread(&self) -> bool {
        self.main == thread::current().id()
    }
    fn is_audio_thread(&self) -> bool {
        AUDIO.get() == self as *const _ as usize
    }
}
impl HostHandlers for Handlers {
    type Shared<'a> = Shared;
    type MainThread<'a> = ();
    type AudioProcessor<'a> = ();
    fn declare_extensions(b: &mut HostExtensions<Self>, _: &Shared) {
        b.register::<HostThreadCheck>();
    }
}
type Instance = PluginInstance<Handlers>;
pub(crate) fn instantiate(path: &Path, id: &str) -> Result<Instance, String> {
    let entry = load(path)?;
    let id = CString::new(id).map_err(|e| e.to_string())?;
    let factory = entry
        .get_plugin_factory()
        .ok_or("Missing CLAP plugin factory.")?;
    if factory.plugin_count() > 4096 {
        return Err("Invalid CLAP class count.".into());
    }
    if !factory
        .plugin_descriptors()
        .any(|d| d.id() == Some(&id) && is_effect(d))
    {
        return Err(format!("No matching CLAP audio effect: {id:?}."));
    }
    let info = HostInfo::new("cuttlefish", "cuttlefish", "", env!("CARGO_PKG_VERSION")).unwrap();
    PluginInstance::new(
        |_| Shared {
            main: thread::current().id(),
            callback: false.into(),
            restart: false.into(),
        },
        |_| (),
        &entry,
        &id,
        &info,
    )
    .map_err(|e| e.to_string())
}
pub(crate) fn parameters(instance: &mut Instance) -> Result<Vec<Parameter>, String> {
    let plugin = instance.plugin_handle();
    let Some(ext) = plugin.get_extension::<PluginParams>() else {
        return Ok(vec![]);
    };
    let count = ext.count(&plugin) as usize;
    if count > MAX_PARAMS {
        return Err("Invalid CLAP parameter count.".into());
    }
    let mut params = Vec::with_capacity(count);
    let mut buf = ParamInfoBuffer::new();
    for i in 0..count {
        let p = ext
            .get_info(&plugin, i as u32, &mut buf)
            .ok_or("Invalid CLAP parameter info.")?;
        let value = ext
            .get_value(&plugin, p.id)
            .ok_or("Cannot read CLAP parameter value.")?;
        params.push(Parameter {
            id: p.id.get(),
            name: String::from_utf8_lossy(p.name).into(),
            min: p.min_value,
            max: p.max_value,
            default: p.default_value,
            value,
            stepped: p.flags.contains(ParamInfoFlags::IS_STEPPED),
            writable: !p
                .flags
                .intersects(ParamInfoFlags::IS_READONLY | ParamInfoFlags::IS_HIDDEN),
        });
    }
    catalog(params)
}

#[derive(Default)]
pub(crate) struct Instances(Vec<Instance>);
impl Instances {
    pub fn activate(
        &mut self,
        mut instance: Instance,
        channels: usize,
        rate: u32,
        frames: usize,
        params: usize,
    ) -> Result<Dsp, String> {
        let plugin = instance.plugin_handle();
        let ports = plugin
            .get_extension::<PluginAudioPorts>()
            .ok_or("CLAP effect has no audio ports.")?;
        for input in [true, false] {
            if ports.count(&plugin, input) != 1 {
                return Err("CLAP requires one main input and one main output.".into());
            }
            let mut buf = AudioPortInfoBuffer::new();
            let p = ports
                .get(&plugin, 0, input, &mut buf)
                .ok_or("Missing CLAP port description.")?;
            if !p.flags.contains(AudioPortFlags::IS_MAIN) || p.channel_count as usize != channels {
                return Err(format!(
                    "CLAP main port does not match {channels}-channel layout."
                ));
            }
        }
        let processor = instance
            .activate(
                |_, _| (),
                PluginAudioConfiguration {
                    sample_rate: rate.into(),
                    min_frames_count: 1,
                    max_frames_count: frames as u32,
                },
            )
            .map_err(|e| e.to_string())?;
        let token = instance.access_shared_handler(|s| s as *const _ as usize);
        // CLAP latency is a main-thread query, valid after activation. The
        // specification allows changes only across deactivate/activate; a
        // restart already makes this processor fail and requires reopening.
        let plugin = instance.plugin_handle();
        let latency = plugin.get_extension::<PluginLatency>().map(|ext| ext.get(&plugin));
        self.0.push(instance);
        Ok(Dsp {
            processor: Some(PluginAudioProcessor::Stopped(processor)),
            token,
            latency,
            channels,
            time: 0,
            input: vec![vec![0.; frames]; channels],
            output: vec![vec![0.; frames]; channels],
            ins: AudioPorts::with_capacity(channels, 1),
            outs: AudioPorts::with_capacity(channels, 1),
            events: Vec::with_capacity(params),
        })
    }
    pub fn service(&mut self) -> usize {
        self.0.retain_mut(|p| {
            if p.try_deactivate().is_ok() {
                return false;
            } // mixer has returned its last handle
            if p.access_shared_handler(|s| s.callback.swap(false, Ordering::AcqRel)) {
                p.call_on_main_thread_callback();
            }
            true
        });
        self.0.len()
    }
}
struct AudioGuard(usize);
impl AudioGuard {
    fn enter(token: usize) -> Self {
        Self(AUDIO.replace(token))
    }
}
impl Drop for AudioGuard {
    fn drop(&mut self) {
        AUDIO.set(self.0);
    }
}
pub(crate) struct Dsp {
    processor: Option<PluginAudioProcessor<Handlers>>,
    token: usize,
    latency: Option<u32>,
    channels: usize,
    time: u64,
    input: Vec<Vec<f32>>,
    output: Vec<Vec<f32>>,
    ins: AudioPorts,
    outs: AudioPorts,
    events: Vec<ParamValueEvent>,
}
impl Dsp {
    pub fn latency_frames(&self) -> Option<u32> { self.latency }
    pub fn process(&mut self, samples: &mut [f32], edits: &[(u32, f64)]) -> Result<(), String> {
        let _audio = AudioGuard::enter(self.token);
        let processor = self.processor.as_mut().unwrap();
        if processor.access_shared_handler(|s| s.restart.load(Ordering::Acquire)) {
            return Err("CLAP requested a restart; reopen this effect.".into());
        }
        let processor = processor
            .ensure_processing_started()
            .map_err(|e| e.to_string())?;
        let frames = samples.len() / self.channels;
        for (i, frame) in samples.chunks_exact(self.channels).enumerate() {
            for (ch, &sample) in frame.iter().enumerate() {
                self.input[ch][i] = sample;
            }
        }
        self.events.clear();
        for &(id, value) in edits {
            self.events.push(ParamValueEvent::new(
                0,
                ClapId::new(id),
                Pckn::match_all(),
                value,
            ));
        }
        let inputs = self.ins.with_input_buffers([AudioPortBuffer {
            latency: 0,
            channels: AudioPortBufferType::f32_input_only(
                self.input
                    .iter_mut()
                    .map(|buf| InputChannel::variable(&mut buf[..frames])),
            ),
        }]);
        let mut outputs = self.outs.with_output_buffers([AudioPortBuffer {
            latency: 0,
            channels: AudioPortBufferType::f32_output_only(
                self.output.iter_mut().map(|b| &mut b[..frames]),
            ),
        }]);
        let result = processor.process(
            &inputs,
            &mut outputs,
            &InputEvents::from_buffer(&self.events),
            &mut OutputEvents::void(),
            Some(self.time),
            None,
        );
        self.time = self.time.wrapping_add(frames as u64);
        result.map_err(|e| e.to_string())?;
        let mask = outputs.as_raw_buffers()[0].constant_mask;
        for (ch, out) in self.output.iter_mut().enumerate() {
            if mask & (1 << ch) != 0 {
                let x = out[0];
                out[..frames].fill(x);
            }
            if out[..frames].iter().any(|s| !s.is_finite()) {
                return Err("CLAP returned non-finite audio.".into());
            }
        }
        for (i, frame) in samples.chunks_exact_mut(self.channels).enumerate() {
            for (ch, sample) in frame.iter_mut().enumerate() {
                *sample = self.output[ch][i];
            }
        }
        Ok(())
    }
}
impl Drop for Dsp {
    fn drop(&mut self) {
        let _audio = AudioGuard::enter(self.token);
        drop(self.processor.take().unwrap().into_stopped());
    }
}
