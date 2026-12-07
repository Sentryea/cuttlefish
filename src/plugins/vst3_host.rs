use super::{
    is_audio_effect, loader::Module, nonempty, Discovery, Entry, Parameter, ParameterSnapshot,
    PluginKey,
};
#[path = "vst3_changes.rs"]
mod changes;
#[path = "vst3_controller.rs"]
mod controller;
use changes::InputChanges;
use std::ffi::{c_char, c_void};
use std::path::Path;
use std::ptr::null_mut;
use std::sync::{Mutex, OnceLock};
use vst3::Steinberg::Vst::{
    AudioBusBuffers, AudioBusBuffers__type0, BusDirection, BusDirections_, BusInfo, BusInfo_,
    BusTypes_, IAudioProcessor, IAudioProcessorTrait, IComponent, IComponentTrait, IComponent_iid,
    IHostApplication, IHostApplicationTrait, MediaType, MediaTypes_, ProcessContext,
    ProcessContext_, ProcessData, ProcessModes_, ProcessSetup, SpeakerArr, SpeakerArrangement,
    String128, SymbolicSampleSizes_,
};
use vst3::Steinberg::{
    kInvalidArgument, kNoInterface, kNotImplemented, kResultFalse, kResultOk, tresult, FUnknown,
    IPluginBaseTrait, IPluginFactory, IPluginFactory2, IPluginFactory2Trait, IPluginFactory3,
    IPluginFactory3Trait, IPluginFactoryTrait, PClassInfo, PClassInfo2, PClassInfoW, PFactoryInfo,
    TUID,
};
use vst3::{Class, ComPtr, ComWrapper};

const AUDIO: MediaType = MediaTypes_::kAudio as MediaType;
const INPUT: BusDirection = BusDirections_::kInput as BusDirection;
const OUTPUT: BusDirection = BusDirections_::kOutput as BusDirection;
const SAMPLE32: i32 = SymbolicSampleSizes_::kSample32 as i32;
const REALTIME: i32 = ProcessModes_::kRealtime as i32;

// Some VST3 modules share mutable factory and entry/exit state across instances.
// Serialize their control calls across mixers. The audio path takes no lock.
fn lifecycle<T>(f: impl FnOnce() -> T) -> T {
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    #[cfg(target_os = "macos")]
    let f = || super::loader::control_scope(f);
    f()
}

/// Run a trusted bundle's VST3 factory and list its exact effect classes.
/// A successful probe establishes the CID. DSP compatibility depends on `open`.
pub fn probe_classes(bundle: &Path) -> Result<Vec<Entry>, String> {
    lifecycle(|| {
        let path = bundle.canonicalize().map_err(|error| error.to_string())?;
        Factory::load(&path)?.effects(&path)
    })
    .map_err(|error| format!("{}: {error}", bundle.display()))
}

/// Open one effect outside the audio flow and enumerate its controller
/// parameters. Plugins without an edit controller return an empty list.
pub fn probe_parameters(key: &PluginKey) -> Result<Vec<Parameter>, String> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    super::loader::check_probe_thread()?;
    lifecycle(|| {
        let (factory, component) = Factory::open_effect(key)?;
        controller::probe(&factory.factory, &component.0)
    })
    .map_err(|error| format!("{}: {error}", key.name()))
}

pub(super) type GetFactory = unsafe extern "system" fn() -> *mut IPluginFactory;

struct Factory {
    // Drop order keeps every exported interface valid until it is released.
    factory: ComPtr<IPluginFactory>,
    _module: Module,
}

impl Factory {
    fn load(path: &Path) -> Result<Self, String> {
        let (module, get_factory) = Module::load(path)?;
        let factory =
            unsafe { ComPtr::from_raw(get_factory()) }.ok_or("VST3 factory is missing.")?;
        if let Some(factory3) = factory.cast::<IPluginFactory3>() {
            unsafe { factory3.setHostContext(host_context().as_ptr()) };
        }
        Ok(Self {
            factory,
            _module: module,
        })
    }

    fn effects(&self, path: &Path) -> Result<Vec<Entry>, String> {
        let count = unsafe { self.factory.countClasses() };
        if !(0..=4096).contains(&count) {
            return Err(format!("Invalid VST3 factory class count ({count})."));
        }
        let mut factory_info: PFactoryInfo = unsafe { std::mem::zeroed() };
        let vendor = (unsafe { self.factory.getFactoryInfo(&mut factory_info) } == kResultOk)
            .then(|| nonempty(&narrow(&factory_info.vendor)))
            .flatten();
        let factory3 = self.factory.cast::<IPluginFactory3>();
        let factory2 = self.factory.cast::<IPluginFactory2>();
        let mut entries = Vec::new();
        let mut ids = std::collections::HashSet::new();
        for index in 0..count {
            let Some(class) =
                factory_class(&self.factory, factory2.as_ref(), factory3.as_ref(), index)
            else {
                continue;
            };
            let cid = cid_order(class.cid.map(|byte| byte as u8));
            if is_audio_effect(&class.category, std::iter::once(&*class.subcategories))
                && ids.insert(cid)
            {
                entries.push(Entry::new(
                    path,
                    Some(cid),
                    nonempty(&class.name),
                    nonempty(&class.vendor).or_else(|| vendor.clone()),
                    Discovery::Factory,
                ));
            }
        }
        entries.sort_by(|a, b| {
            a.name
                .cmp(&b.name)
                .then(a.key.class_id.cmp(&b.key.class_id))
        });
        Ok(entries)
    }

    fn component(&self, cid: [u8; 16]) -> Result<Component, String> {
        let cid = cid_order(cid).map(|byte| byte as c_char);
        let mut component = null_mut();
        check(
            unsafe {
                self.factory
                    .createInstance(cid.as_ptr(), IComponent_iid.as_ptr(), &mut component)
            },
            "create the requested audio component",
        )?;
        let raw: ComPtr<IComponent> = unsafe { ComPtr::from_raw(component.cast()) }
            .ok_or("VST3 factory returned no audio component.")?;
        check(
            unsafe { raw.initialize(host_context().as_ptr()) },
            "initialize the audio component",
        )?;
        Ok(Component(raw))
    }

    fn open_effect(key: &PluginKey) -> Result<(Self, Component), String> {
        let cid = key
            .class_id()
            .ok_or("Choose an exact VST3 class from the bundle before opening it.")?;
        let path = key.bundle().canonicalize().map_err(|e| e.to_string())?;
        let factory = Self::load(&path)?;
        if !factory
            .effects(&path)?
            .iter()
            .any(|entry| entry.key.class_id() == Some(cid))
        {
            return Err("The requested effect class no longer exists in this VST3 bundle.".into());
        }
        let component = factory.component(cid)?;
        Ok((factory, component))
    }
}

// moduleinfo.json uses the SDK's UID::toString(). A Windows TUID stores the
// first three GUID fields little-endian. This permutation is its own inverse.
fn cid_order(bytes: [u8; 16]) -> [u8; 16] {
    #[cfg(target_os = "windows")]
    {
        let mut bytes = bytes;
        bytes[..4].reverse();
        bytes[4..6].reverse();
        bytes[6..8].reverse();
        bytes
    }
    #[cfg(not(target_os = "windows"))]
    {
        bytes
    }
}

struct FactoryClass {
    cid: TUID,
    category: String,
    name: String,
    vendor: String,
    subcategories: String,
}

fn factory_class(
    factory: &ComPtr<IPluginFactory>,
    factory2: Option<&ComPtr<IPluginFactory2>>,
    factory3: Option<&ComPtr<IPluginFactory3>>,
    index: i32,
) -> Option<FactoryClass> {
    if let Some(factory3) = factory3 {
        let mut info: PClassInfoW = unsafe { std::mem::zeroed() };
        if unsafe { factory3.getClassInfoUnicode(index, &mut info) } == kResultOk {
            return Some(FactoryClass {
                cid: info.cid,
                category: narrow(&info.category),
                name: wide(&info.name),
                vendor: wide(&info.vendor),
                subcategories: narrow(&info.subCategories),
            });
        }
    }
    if let Some(factory2) = factory2 {
        let mut info: PClassInfo2 = unsafe { std::mem::zeroed() };
        if unsafe { factory2.getClassInfo2(index, &mut info) } == kResultOk {
            return Some(FactoryClass {
                cid: info.cid,
                category: narrow(&info.category),
                name: narrow(&info.name),
                vendor: narrow(&info.vendor),
                subcategories: narrow(&info.subCategories),
            });
        }
    }
    let mut info: PClassInfo = unsafe { std::mem::zeroed() };
    (unsafe { factory.getClassInfo(index, &mut info) } == kResultOk).then(|| FactoryClass {
        cid: info.cid,
        category: narrow(&info.category),
        name: narrow(&info.name),
        vendor: String::new(),
        subcategories: String::new(),
    })
}

fn narrow(text: &[c_char]) -> String {
    let bytes: Vec<_> = text
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn wide(text: &[u16]) -> String {
    String::from_utf16_lossy(&text[..text.iter().position(|&c| c == 0).unwrap_or(text.len())])
}

struct Host;

fn host_context() -> &'static ComPtr<FUnknown> {
    // Several mixers can share the factory of one bundle. Keep its host pointer
    // valid for every instance, including after a different instance is dropped.
    static HOST: OnceLock<ComPtr<FUnknown>> = OnceLock::new();
    HOST.get_or_init(|| {
        ComWrapper::new(Host)
            .to_com_ptr::<IHostApplication>()
            .expect("the host implements IHostApplication")
            .upcast()
    })
}

impl Class for Host {
    type Interfaces = (IHostApplication,);
}

impl IHostApplicationTrait for Host {
    unsafe fn getName(&self, name: *mut String128) -> tresult {
        let Some(name) = (unsafe { name.as_mut() }) else {
            return kInvalidArgument;
        };
        *name = [0; 128];
        for (dst, src) in name.iter_mut().zip("cuttlefish".encode_utf16()) {
            *dst = src;
        }
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        _: *mut TUID,
        _: *mut TUID,
        object: *mut *mut c_void,
    ) -> tresult {
        let Some(object) = (unsafe { object.as_mut() }) else {
            return kInvalidArgument;
        };
        *object = null_mut();
        kNoInterface
    }
}

struct Component(ComPtr<IComponent>);

impl Drop for Component {
    fn drop(&mut self) {
        unsafe { self.0.terminate() };
    }
}

struct Instance {
    processor: ComPtr<IAudioProcessor>,
    component: Component,
    _factory: Factory,
    active: bool,
    processing: bool,
}

impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            if self.processing {
                self.processor.setProcessing(0);
            }
            if self.active {
                self.component.0.setActive(0);
            }
        }
    }
}

/// A native VST3 instance. Open, process and drop on its owning thread,
/// outside the physical audio I/O callbacks. Run only user-trusted bundles.
pub struct Processor {
    instance: Option<Instance>,
    input: Vec<f32>,
    output: Vec<f32>,
    inputs: BusBuffers,
    outputs: BusBuffers,
    channels: usize,
    rate: u32,
    max_frames: usize,
    samples: i64,
    changes: InputChanges,
}

impl Processor {
    /// Query the active audio processor on its owning mixer thread. No controller
    /// or new instance is created; re-read after parameter processing each report.
    pub fn latency_frames(&self) -> u32 {
        unsafe { self.instance.as_ref().expect("the VST3 instance is live").processor.getLatencySamples() }
    }
    pub fn open(
        key: &PluginKey,
        channels: usize,
        rate: u32,
        max_frames: usize,
    ) -> Result<Self, String> {
        Self::open_with_state(key, channels, rate, max_frames, None)
    }

    /// Restore this effect's saved host edits on the first nonempty audio block.
    /// With no overrides this has the same requirements as `open`.
    pub fn open_with_state(
        key: &PluginKey,
        channels: usize,
        rate: u32,
        max_frames: usize,
        state: Option<&ParameterSnapshot>,
    ) -> Result<Self, String> {
        let speaker = match channels {
            1 => SpeakerArr::kMono,
            2 => SpeakerArr::kStereo,
            _ => return Err("VST3 effects require a mono or stereo layout.".to_owned()),
        };
        let max_samples =
            i32::try_from(max_frames).map_err(|_| "VST3 block size exceeds i32 range.")?;
        if rate == 0 || max_samples == 0 {
            return Err("VST3 sample rate and block size must be positive.".to_owned());
        }

        let changes = if let Some(state) = state {
            state.validate()?;
            InputChanges::restore(state)
        } else {
            InputChanges::default()
        };
        lifecycle(|| {
            let (factory, component) = Factory::open_effect(key)?;
            let processor = component
                .0
                .cast::<IAudioProcessor>()
                .ok_or("Missing VST3 audio processor interface.")?;
            let mut instance = Instance {
                processor,
                component,
                _factory: factory,
                active: false,
                processing: false,
            };
            check(
                unsafe { instance.processor.canProcessSampleSize(SAMPLE32) },
                "use 32-bit float audio",
            )?;
            let (inputs, outputs) = instance.configure_buses(channels, speaker)?;
            let mut setup = ProcessSetup {
                processMode: REALTIME,
                symbolicSampleSize: SAMPLE32,
                maxSamplesPerBlock: max_samples,
                sampleRate: f64::from(rate),
            };
            let input = audio_buffer(channels * max_frames)?;
            let output = audio_buffer(channels * max_frames)?;
            check(
                unsafe { instance.processor.setupProcessing(&mut setup) },
                "configure realtime processing",
            )?;
            let component = &instance.component.0;
            check(
                unsafe { component.activateBus(AUDIO, INPUT, 0, 1) },
                "activate the main input",
            )?;
            check(
                unsafe { component.activateBus(AUDIO, OUTPUT, 0, 1) },
                "activate the main output",
            )?;
            check(
                unsafe { component.setActive(1) },
                "activate the audio component",
            )?;
            instance.active = true;
            // Steinberg's AudioEffect base returns kNotImplemented for this hook.
            let started = unsafe { instance.processor.setProcessing(1) };
            if started != kNotImplemented {
                check(started, "start processing")?;
            }
            instance.processing = true;
            Ok(Self {
                instance: Some(instance),
                input,
                output,
                inputs,
                outputs,
                channels,
                rate,
                max_frames,
                samples: 0,
                changes,
            })
        })
        .map_err(|error: String| format!("{}: {error}", key.name()))
    }

    /// Queue a value from the class's validated profile snapshot, before the next block.
    /// The mixer never creates or calls an edit controller.
    pub fn set_parameter(&mut self, id: u32, normalized: f64) -> Result<(), String> {
        super::parameters::validate_value(normalized)?;
        self.changes.set(super::ParameterValue { id, normalized });
        Ok(())
    }

    /// Process one interleaved block. Every error leaves the caller's samples intact.
    pub fn process(&mut self, interleaved: &mut [f32]) -> Result<(), String> {
        if interleaved.len() % self.channels != 0 {
            return Err("The VST3 block ends in a partial audio frame.".to_owned());
        }
        let frames = interleaved.len() / self.channels;
        if frames > self.max_frames {
            return Err("The VST3 block exceeds the configured frame count.".to_owned());
        }
        if frames == 0 {
            return Ok(());
        }

        let mut input_channels = [null_mut(); 2];
        let mut output_channels = [null_mut(); 2];
        let mut input_silence = 0;
        for (channel, (input, output)) in self
            .input
            .chunks_exact_mut(self.max_frames)
            .zip(self.output.chunks_exact_mut(self.max_frames))
            .enumerate()
        {
            let mut nonzero = false;
            for (sample, frame) in input[..frames]
                .iter_mut()
                .zip(interleaved.chunks_exact(self.channels))
            {
                *sample = frame[channel];
                nonzero |= *sample != 0.0;
            }
            if !nonzero {
                input_silence |= 1 << channel;
            }
            output[..frames].fill(0.0);
            input_channels[channel] = input.as_mut_ptr();
            output_channels[channel] = output.as_mut_ptr();
        }

        let mut context: ProcessContext = unsafe { std::mem::zeroed() };
        use ProcessContext_::StatesAndFlags_::{kContTimeValid, kPlaying};
        context.state = (kContTimeValid | kPlaying) as u32;
        context.sampleRate = f64::from(self.rate);
        context.projectTimeSamples = self.samples;
        context.continousTimeSamples = self.samples;
        let mut data = ProcessData {
            processMode: REALTIME,
            symbolicSampleSize: SAMPLE32,
            numSamples: frames as i32,
            numInputs: self.inputs.raw.len() as i32,
            numOutputs: self.outputs.raw.len() as i32,
            inputs: self
                .inputs
                .prepare(&mut input_channels[..self.channels], input_silence),
            outputs: self
                .outputs
                .prepare(&mut output_channels[..self.channels], 0),
            inputParameterChanges: self.changes.as_ptr(),
            outputParameterChanges: null_mut(),
            inputEvents: null_mut(),
            outputEvents: null_mut(),
            processContext: &mut context,
        };
        // The stack descriptors and all pointed-to buffers are live for this call.
        // The plug-in sees only scratch samples until its result is accepted.
        let instance = self.instance.as_ref().expect("the VST3 instance is live");
        let result = unsafe { instance.processor.process(&mut data) };
        self.samples = self.samples.saturating_add(frames as i64);
        check(result, "process the audio block")?;
        self.changes.delivered();

        let silence = self.outputs.raw[0].silenceFlags;
        for (channel, output) in self.output.chunks_exact_mut(self.max_frames).enumerate() {
            if silence & (1 << channel) != 0 {
                output[..frames].fill(0.0);
            } else if output[..frames].iter().any(|sample| !sample.is_finite()) {
                return Err("VST3 plug-in produced non-finite audio samples.".to_owned());
            }
        }
        for (channel, output) in self.output.chunks_exact(self.max_frames).enumerate() {
            for (frame, sample) in interleaved
                .chunks_exact_mut(self.channels)
                .zip(&output[..frames])
            {
                frame[channel] = *sample;
            }
        }
        Ok(())
    }
}

impl Drop for Processor {
    fn drop(&mut self) {
        lifecycle(|| drop(self.instance.take()));
    }
}

impl Instance {
    fn configure_buses(
        &self,
        channels: usize,
        speaker: SpeakerArrangement,
    ) -> Result<(BusBuffers, BusBuffers), String> {
        let mut inputs = self.requested_arrangements(INPUT, speaker)?;
        let mut outputs = self.requested_arrangements(OUTPUT, speaker)?;
        let result = unsafe {
            self.processor.setBusArrangements(
                inputs.as_mut_ptr(),
                inputs.len() as i32,
                outputs.as_mut_ptr(),
                outputs.len() as i32,
            )
        };
        // Fixed-layout processors can keep the requested layout even when they
        // decline the full negotiation. Check the layout they actually report.
        if result != kResultFalse && result != kNotImplemented {
            check(result, "negotiate audio buses")?;
        }
        Ok((
            self.buffers(INPUT, channels, speaker)?,
            self.buffers(OUTPUT, channels, speaker)?,
        ))
    }

    fn bus_count(&self, direction: BusDirection) -> Result<i32, String> {
        let count = unsafe { self.component.0.getBusCount(AUDIO, direction) };
        if (1..=128).contains(&count) {
            Ok(count)
        } else {
            Err(format!(
                "Unsupported VST3 {} bus count ({count}).",
                direction_name(direction)
            ))
        }
    }

    fn requested_arrangements(
        &self,
        direction: BusDirection,
        main: SpeakerArrangement,
    ) -> Result<Vec<SpeakerArrangement>, String> {
        let count = self.bus_count(direction)?;
        let mut arrangements = Vec::with_capacity(count as usize);
        arrangements.push(main);
        for bus in 1..count {
            let mut arrangement = 0;
            check(
                unsafe {
                    self.processor
                        .getBusArrangement(direction, bus, &mut arrangement)
                },
                "read an auxiliary bus arrangement",
            )?;
            arrangements.push(arrangement);
        }
        Ok(arrangements)
    }

    fn buffers(
        &self,
        direction: BusDirection,
        channels: usize,
        speaker: SpeakerArrangement,
    ) -> Result<BusBuffers, String> {
        let count = self.bus_count(direction)?;
        let name = direction_name(direction);
        let mut aux = Vec::new();
        for index in 0..count {
            let mut info: BusInfo = unsafe { std::mem::zeroed() };
            check(
                unsafe {
                    self.component
                        .0
                        .getBusInfo(AUDIO, direction, index, &mut info)
                },
                "read audio bus info",
            )?;
            if index == 0 {
                let mut layout = 0;
                check(
                    unsafe {
                        self.processor
                            .getBusArrangement(direction, index, &mut layout)
                    },
                    "read the main bus arrangement",
                )?;
                if info.busType != BusTypes_::kMain as i32
                    || info.channelCount != channels as i32
                    || info.flags & BusInfo_::BusFlags_::kIsControlVoltage as u32 != 0
                    || layout != speaker
                {
                    return Err(format!("VST3 needs a {channels}-channel main audio {name} in the requested layout."));
                }
            } else {
                if info.busType != BusTypes_::kAux as i32 || !(0..=64).contains(&info.channelCount)
                {
                    return Err(format!("Unsupported additional VST3 audio {name} bus."));
                }
                aux.push(info.channelCount as usize);
            }
        }
        Ok(BusBuffers::new(aux))
    }
}

struct BusBuffers {
    aux: Vec<Vec<*mut f32>>,
    raw: Vec<AudioBusBuffers>,
}

impl BusBuffers {
    fn new(aux_sizes: Vec<usize>) -> Self {
        let raw = vec![bus_buffers(&mut [], 0); aux_sizes.len() + 1];
        let aux = aux_sizes
            .into_iter()
            .map(|size| vec![null_mut(); size])
            .collect();
        Self { aux, raw }
    }

    fn prepare(&mut self, main: &mut [*mut f32], silence: u64) -> *mut AudioBusBuffers {
        self.raw[0] = bus_buffers(main, silence);
        for (raw, channels) in self.raw[1..].iter_mut().zip(&mut self.aux) {
            // Inactive buses still have descriptors and one null pointer per channel.
            *raw = bus_buffers(channels, 0);
        }
        self.raw.as_mut_ptr()
    }
}

fn bus_buffers(channels: &mut [*mut f32], silence: u64) -> AudioBusBuffers {
    AudioBusBuffers {
        numChannels: channels.len() as i32,
        silenceFlags: silence,
        __field0: AudioBusBuffers__type0 {
            channelBuffers32: channels.as_mut_ptr(),
        },
    }
}

fn direction_name(direction: BusDirection) -> &'static str {
    if direction == INPUT {
        "input"
    } else {
        "output"
    }
}

fn audio_buffer(samples: usize) -> Result<Vec<f32>, String> {
    let mut buffer = Vec::new();
    buffer
        .try_reserve_exact(samples)
        .map_err(|_| "Cannot allocate VST3 audio buffers.")?;
    buffer.resize(samples, 0.0);
    Ok(buffer)
}

fn check(code: tresult, action: &str) -> Result<(), String> {
    if code == kResultOk {
        Ok(())
    } else {
        Err(format!("VST3 could not {action} (code {code})."))
    }
}
