//! A native VST3 test plug-in with two distinct gain classes in one bundle.
#![allow(non_snake_case, non_upper_case_globals)]

use std::cell::Cell;
use std::ffi::{c_char, c_void};
use std::fs::OpenOptions;
use std::io::Write;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicUsize, Ordering};
use vst3::{uid, Class, ComRef, ComWrapper, Steinberg::Vst::*, Steinberg::*};

mod controller;
use controller::{GainController, GAIN, POLARITY};

const INPUT: BusDirection = BusDirections_::kInput as i32;
const OUTPUT: BusDirection = BusDirections_::kOutput as i32;
const AUDIO: MediaType = MediaTypes_::kAudio as i32;
const SAMPLE32: i32 = SymbolicSampleSizes_::kSample32 as i32;
const REALTIME: i32 = ProcessModes_::kRealtime as i32;

static MODULE_REFS: AtomicUsize = AtomicUsize::new(0);

fn trace(event: &str) {
    if let Some(path) = std::env::var_os("CUTTLEFISH_VST3_FIXTURE_TRACE") {
        if let Ok(mut file) = OpenOptions::new().append(true).create(true).open(path) {
            let _ = writeln!(file, "{event}");
        }
    }
}

#[no_mangle]
extern "C" fn bundleEntry(bundle: *mut c_void) -> bool {
    if bundle.is_null() {
        return false;
    }
    MODULE_REFS.fetch_add(1, Ordering::Relaxed);
    trace("entry");
    true
}

#[no_mangle]
extern "C" fn bundleExit() -> bool {
    MODULE_REFS.fetch_sub(1, Ordering::Relaxed);
    trace("exit");
    true
}

#[no_mangle]
extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    if MODULE_REFS.load(Ordering::Relaxed) == 0 {
        return null_mut();
    }
    ComWrapper::new(Factory)
        .to_com_ptr::<IPluginFactory>()
        .unwrap()
        .into_raw()
}

struct Info {
    cid: TUID,
    name: &'static str,
    category: &'static str,
    subcategories: &'static str,
    gain: f32,
    stereo_only: bool,
}

const AUDIO_CLASS: &str = "Audio Module Class";
const CLASSES: [Info; 4] = [
    Info {
        cid: uid(0xF071CAFE, 0x17754033, 0xA2E79704, 0x5B340002),
        name: "Fixture Gain Half",
        category: AUDIO_CLASS,
        subcategories: "Fx|Stereo",
        gain: 0.5,
        stereo_only: true,
    },
    Info {
        cid: uid(0xF071CAFE, 0x17754033, 0xA2E79704, 0x5B340001),
        name: "Fixture Gain Double",
        category: AUDIO_CLASS,
        subcategories: "Fx|Tools",
        gain: 2.0,
        stereo_only: false,
    },
    Info {
        cid: uid(0xF071CAFE, 0x17754033, 0xA2E79704, 0x5B340003),
        name: "Fixture Instrument",
        category: AUDIO_CLASS,
        subcategories: "Instrument|Synth",
        gain: 0.0,
        stereo_only: true,
    },
    Info {
        cid: uid(0xF071CAFE, 0x17754033, 0xA2E79704, 0x5B340004),
        name: "Fixture Controller",
        category: "Component Controller Class",
        subcategories: "",
        gain: 0.0,
        stereo_only: false,
    },
];

fn c_string(text: &str, dst: &mut [c_char]) {
    dst.fill(0);
    for (dest, src) in dst.iter_mut().zip(text.bytes()) {
        *dest = src as c_char;
    }
}

struct Factory;

impl Class for Factory {
    type Interfaces = (IPluginFactory2,);
}

impl Drop for Factory {
    fn drop(&mut self) {
        trace("factory released");
    }
}

impl IPluginFactoryTrait for Factory {
    unsafe fn getFactoryInfo(&self, info: *mut PFactoryInfo) -> tresult {
        c_string("cuttlefish Fixture", &mut (*info).vendor);
        kResultOk
    }

    unsafe fn countClasses(&self) -> i32 {
        CLASSES.len() as i32
    }

    unsafe fn getClassInfo(&self, index: i32, info: *mut PClassInfo) -> tresult {
        let Some(class) = CLASSES.get(index as usize) else {
            return kInvalidArgument;
        };
        (*info).cid = class.cid;
        (*info).cardinality = i32::MAX;
        c_string(class.name, &mut (*info).name);
        c_string(class.category, &mut (*info).category);
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        cid: FIDString,
        iid: FIDString,
        object: *mut *mut c_void,
    ) -> tresult {
        *object = null_mut();
        if *cid.cast::<TUID>() == CLASSES[3].cid && *iid.cast::<TUID>() == IEditController_iid {
            *object = ComWrapper::new(GainController::default())
                .to_com_ptr::<IEditController>()
                .unwrap()
                .into_raw()
                .cast();
            return kResultOk;
        }
        if *iid.cast::<TUID>() != IComponent_iid {
            return kNoInterface;
        }
        let Some(class) = CLASSES[..2]
            .iter()
            .find(|class| class.cid == *cid.cast::<TUID>())
        else {
            return kInvalidArgument;
        };
        let component = ComWrapper::new(Gain::new(class))
            .to_com_ptr::<IComponent>()
            .unwrap();
        *object = component.into_raw().cast();
        kResultOk
    }
}

impl IPluginFactory2Trait for Factory {
    unsafe fn getClassInfo2(&self, index: i32, info: *mut PClassInfo2) -> tresult {
        let Some(class) = CLASSES.get(index as usize) else {
            return kInvalidArgument;
        };
        (*info).cid = class.cid;
        (*info).cardinality = i32::MAX;
        c_string(class.name, &mut (*info).name);
        c_string(class.category, &mut (*info).category);
        c_string(class.subcategories, &mut (*info).subCategories);
        kResultOk
    }
}

struct Gain {
    class: &'static Info,
    layout: Cell<SpeakerArrangement>,
    setup: Cell<Option<ProcessSetup>>,
    initialized: Cell<bool>,
    audio_buses: Cell<u8>,
    active: Cell<bool>,
    processing: Cell<bool>,
    sample_clock: Cell<i64>,
    gain: Cell<f64>,
    invert: Cell<bool>,
    connected: Cell<bool>,
}

impl Gain {
    fn new(class: &'static Info) -> Self {
        Self {
            class,
            gain: Cell::new(f64::from(class.gain)),
            invert: Cell::new(false),
            connected: Cell::new(false),
            layout: Cell::new(SpeakerArr::kStereo),
            setup: Cell::new(None),
            initialized: Cell::new(false),
            audio_buses: Cell::new(0),
            active: Cell::new(false),
            processing: Cell::new(false),
            sample_clock: Cell::new(0),
        }
    }
}

impl Drop for Gain {
    fn drop(&mut self) {
        trace("component released");
    }
}

impl Class for Gain {
    type Interfaces = (IComponent, IAudioProcessor, IConnectionPoint);
}

impl IPluginBaseTrait for Gain {
    unsafe fn initialize(&self, context: *mut FUnknown) -> tresult {
        let Some(host) = ComRef::from_raw(context).and_then(|host| host.cast::<IHostApplication>())
        else {
            return kNoInterface;
        };
        let mut name = [0; 128];
        if host.getName(&mut name) != kResultOk
            || !name
                .iter()
                .copied()
                .take_while(|&unit| unit != 0)
                .eq("cuttlefish".encode_utf16())
        {
            return kInvalidArgument;
        }
        self.initialized.set(true);
        trace("initialize");
        kResultOk
    }

    unsafe fn terminate(&self) -> tresult {
        if self.active.get() || self.connected.get() || !self.initialized.replace(false) {
            return kResultFalse;
        }
        trace("terminate");
        kResultOk
    }
}

impl IComponentTrait for Gain {
    unsafe fn getControllerClassId(&self, cid: *mut TUID) -> tresult {
        if !self.initialized.get() || self.class.stereo_only {
            return kNotImplemented;
        }
        *cid = CLASSES[3].cid;
        kResultOk
    }
    unsafe fn setIoMode(&self, _: IoMode) -> tresult {
        kNotImplemented
    }
    unsafe fn getRoutingInfo(&self, _: *mut RoutingInfo, _: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }
    unsafe fn setState(&self, _: *mut IBStream) -> tresult {
        kNotImplemented
    }
    unsafe fn getState(&self, stream: *mut IBStream) -> tresult {
        if !self.connected.get() || self.active.get() {
            return kNotImplemented;
        }
        let Some(stream) = ComRef::from_raw(stream) else {
            return kInvalidArgument;
        };
        let mut bytes = (self.gain.get() / 4.0).to_le_bytes();
        stream.write(bytes.as_mut_ptr().cast(), 8, null_mut())
    }

    unsafe fn getBusCount(&self, media: MediaType, direction: BusDirection) -> i32 {
        if !self.initialized.get() || media != AUDIO {
            return 0;
        }
        match direction {
            INPUT => 2,
            OUTPUT => 1,
            _ => 0,
        }
    }

    unsafe fn getBusInfo(
        &self,
        media: MediaType,
        direction: BusDirection,
        index: i32,
        info: *mut BusInfo,
    ) -> tresult {
        if !(0..self.getBusCount(media, direction)).contains(&index) {
            return kInvalidArgument;
        }
        let mut layout = 0;
        self.getBusArrangement(direction, index, &mut layout);
        *info = BusInfo {
            mediaType: media,
            direction,
            channelCount: layout.count_ones() as i32,
            name: [0; 128],
            busType: if index == 0 {
                BusTypes_::kMain
            } else {
                BusTypes_::kAux
            } as i32,
            flags: BusInfo_::BusFlags_::kDefaultActive,
        };
        kResultOk
    }

    unsafe fn activateBus(
        &self,
        media: MediaType,
        direction: BusDirection,
        index: i32,
        state: TBool,
    ) -> tresult {
        if self.setup.get().is_none() || media != AUDIO || index != 0 || state == 0 {
            return kInvalidArgument;
        }
        self.audio_buses
            .set(self.audio_buses.get() | (1 << direction));
        kResultOk
    }

    unsafe fn setActive(&self, active: TBool) -> tresult {
        if self.processing.get() || self.audio_buses.get() != 3 {
            return kResultFalse;
        }
        self.active.set(active != 0);
        trace(if active != 0 {
            "activate"
        } else {
            "deactivate"
        });
        kResultOk
    }
}

impl IConnectionPointTrait for Gain {
    unsafe fn connect(&self, other: *mut IConnectionPoint) -> tresult {
        if other.is_null() || !self.initialized.get() || self.connected.replace(true) {
            return kResultFalse;
        }
        trace("component connected");
        kResultOk
    }
    unsafe fn disconnect(&self, _: *mut IConnectionPoint) -> tresult {
        if !self.connected.replace(false) {
            return kResultFalse;
        }
        trace("component disconnected");
        kResultOk
    }
    unsafe fn notify(&self, _: *mut IMessage) -> tresult {
        kNotImplemented
    }
}

impl IAudioProcessorTrait for Gain {
    unsafe fn setBusArrangements(
        &self,
        inputs: *mut SpeakerArrangement,
        n_in: i32,
        outputs: *mut SpeakerArrangement,
        n_out: i32,
    ) -> tresult {
        if n_in != 2 || n_out != 1 || *inputs != *outputs || *inputs.add(1) != SpeakerArr::kStereo {
            return kInvalidArgument;
        }
        if *inputs == SpeakerArr::kStereo && self.class.stereo_only {
            return kResultFalse; // Leave the valid, fixed stereo arrangement in place.
        }
        if *inputs != SpeakerArr::kStereo
            && (*inputs != SpeakerArr::kMono || self.class.stereo_only)
        {
            return kResultFalse;
        }
        self.layout.set(*inputs);
        kResultOk
    }

    unsafe fn getBusArrangement(
        &self,
        direction: BusDirection,
        index: i32,
        arrangement: *mut SpeakerArrangement,
    ) -> tresult {
        *arrangement = match (direction, index) {
            (INPUT | OUTPUT, 0) => self.layout.get(),
            (INPUT, 1) => SpeakerArr::kStereo,
            _ => return kInvalidArgument,
        };
        kResultOk
    }

    unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
        if size == SAMPLE32 {
            kResultOk
        } else {
            kResultFalse
        }
    }

    unsafe fn getLatencySamples(&self) -> u32 {
        0
    }
    unsafe fn getTailSamples(&self) -> u32 {
        0
    }

    unsafe fn setupProcessing(&self, setup: *mut ProcessSetup) -> tresult {
        let setup = *setup;
        if !self.initialized.get()
            || self.active.get()
            || setup.processMode != REALTIME
            || setup.symbolicSampleSize != SAMPLE32
            || setup.maxSamplesPerBlock < 1
            || setup.sampleRate <= 0.0
        {
            return kInvalidArgument;
        }
        self.setup.set(Some(setup));
        kResultOk
    }

    unsafe fn setProcessing(&self, state: TBool) -> tresult {
        if !self.active.get() {
            return kResultFalse;
        }
        self.processing.set(state != 0);
        trace(if state != 0 { "start" } else { "stop" });
        kResultOk
    }

    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        let data = &mut *data;
        let setup = self.setup.get().unwrap();
        let channels = self.layout.get().count_ones();
        if !self.processing.get()
            || data.processMode != REALTIME
            || data.symbolicSampleSize != SAMPLE32
            || !(1..=setup.maxSamplesPerBlock).contains(&data.numSamples)
            || data.numInputs != 2
            || data.numOutputs != 1
            || !data.inputEvents.is_null()
            || !data.outputEvents.is_null()
        {
            return kInvalidArgument;
        }
        let context = &*data.processContext;
        if context.sampleRate != setup.sampleRate
            || context.projectTimeSamples != self.sample_clock.get()
        {
            return kInvalidArgument;
        }
        self.sample_clock
            .set(self.sample_clock.get() + i64::from(data.numSamples));
        let (input, aux, output) = (&*data.inputs, &*data.inputs.add(1), &mut *data.outputs);
        if input.numChannels != channels as i32
            || output.numChannels != channels as i32
            || aux.numChannels != 2
            || !(*aux.__field0.channelBuffers32).is_null()
            || !(*aux.__field0.channelBuffers32.add(1)).is_null()
        {
            return kInvalidArgument;
        }

        if let Some(changes) = ComRef::from_raw(data.inputParameterChanges) {
            // Stereo-only Half has neither a controller nor any parameters.
            if self.class.stereo_only {
                return kInvalidArgument;
            }
            trace("parameter block");
            for i in 0..changes.getParameterCount() {
                let Some(queue) = ComRef::from_raw(changes.getParameterData(i)) else {
                    return kInvalidArgument;
                };
                let (mut offset, mut value) = (-1, -1.0);
                if queue.getPointCount() != 1
                    || queue.getPoint(0, &mut offset, &mut value) != kResultOk
                    || offset != 0
                    || !(0.0..=1.0).contains(&value)
                {
                    return kInvalidArgument;
                }
                match queue.getParameterId() {
                    GAIN => self.gain.set(value * 4.0),
                    POLARITY => self.invert.set(value == 1.0),
                    _ => return kInvalidArgument,
                }
            }
        }
        let multiplier = self.gain.get() as f32 * if self.invert.get() { -1.0 } else { 1.0 };
        let mut fail = false;
        output.silenceFlags = input.silenceFlags;
        for ch in 0..channels as usize {
            let input_ch = *input.__field0.channelBuffers32.add(ch);
            let output_ch = *output.__field0.channelBuffers32.add(ch);
            for i in 0..data.numSamples as usize {
                let sample = *input_ch.add(i);
                fail |= sample == -0.875;
                *output_ch.add(i) = if sample == 0.625 {
                    f32::NAN
                } else {
                    sample * multiplier
                };
                if input.silenceFlags & (1 << ch) != 0 {
                    *output_ch.add(i) = 123.0; // Declared silent, even with an unwritten/dirty sample.
                }
                *input_ch.add(i) = 999.0; // Also touch the host's input scratch before failure.
            }
        }
        if fail {
            kInternalError
        } else {
            kResultOk
        }
    }
}
