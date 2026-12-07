//! Two native effects exercise combined and controllerless VST3 components.
#![allow(non_snake_case)]

use std::cell::Cell;
use std::ffi::{c_char, c_void};
use std::io::Write;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicUsize, Ordering};
use vst3::{uid, Class, ComRef, ComWrapper, Steinberg::Vst::*, Steinberg::*};

const GAIN: u32 = 73;
const CLASSES: [(TUID, &str); 2] = [
    (
        uid(0x10234567, 0x89ABCDEF, 0x81726354, 0xA1B2C3D4),
        "Adjustable",
    ),
    (uid(0x10234567, 0x89ABCDEF, 0x81726354, 0xA1B2C3D5), "Fixed"),
];
static LOADS: AtomicUsize = AtomicUsize::new(0);

fn trace(event: &str) {
    let path = std::env::var_os("CUTTLEFISH_VST3_PLATFORM_TRACE").unwrap();
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    writeln!(file, "{event}").unwrap();
}

#[cfg(not(all(windows, feature = "windows-factory-only")))]
fn enter() -> bool {
    LOADS.fetch_add(1, Ordering::SeqCst);
    trace("entry");
    std::env::var_os("CUTTLEFISH_VST3_FAIL_ENTRY").is_none()
}
#[cfg(not(all(windows, feature = "windows-factory-only")))]
fn exit() -> bool {
    trace("exit");
    LOADS.fetch_sub(1, Ordering::SeqCst) > 0
}

#[cfg(target_os = "macos")]
#[no_mangle]
extern "C" fn bundleEntry(bundle: *mut c_void) -> bool {
    !bundle.is_null() && enter()
}
#[cfg(target_os = "macos")]
#[no_mangle]
extern "C" fn bundleExit() -> bool {
    exit()
}

#[cfg(target_os = "linux")]
#[no_mangle]
unsafe extern "C" fn ModuleEntry(handle: *mut c_void) -> bool {
    !handle.is_null()
        && libc::dlsym(handle, c"GetPluginFactory".as_ptr()) == GetPluginFactory as *mut c_void
        && enter()
}
#[cfg(target_os = "linux")]
#[no_mangle]
extern "C" fn ModuleExit() -> bool {
    exit()
}

#[cfg(all(windows, not(feature = "windows-factory-only")))]
#[no_mangle]
extern "system" fn InitDll() -> bool {
    enter()
}
#[cfg(all(windows, not(feature = "windows-factory-only")))]
#[no_mangle]
extern "system" fn ExitDll() -> bool {
    exit()
}

#[no_mangle]
extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    if (!cfg!(all(windows, feature = "windows-factory-only")) && LOADS.load(Ordering::SeqCst) == 0)
        || std::env::var_os("CUTTLEFISH_VST3_NULL_FACTORY").is_some()
    {
        return null_mut();
    }
    ComWrapper::new(Factory)
        .to_com_ptr::<IPluginFactory>()
        .unwrap()
        .into_raw()
}

fn text(dst: &mut [c_char], value: &str) {
    for (dst, src) in dst.iter_mut().zip(value.bytes().chain([0])) {
        *dst = src as c_char;
    }
}

struct Factory;
impl Class for Factory {
    type Interfaces = (IPluginFactory,);
}
impl Drop for Factory {
    fn drop(&mut self) {
        trace("factory released");
    }
}

impl IPluginFactoryTrait for Factory {
    unsafe fn getFactoryInfo(&self, info: *mut PFactoryInfo) -> tresult {
        text(&mut (*info).vendor, "cuttlefish");
        kResultOk
    }
    unsafe fn countClasses(&self) -> i32 {
        CLASSES.len() as i32
    }
    unsafe fn getClassInfo(&self, i: i32, info: *mut PClassInfo) -> tresult {
        let Some((cid, name)) = CLASSES.get(i as usize) else {
            return kInvalidArgument;
        };
        (*info).cid = *cid;
        (*info).cardinality = i32::MAX;
        text(&mut (*info).category, "Audio Module Class");
        text(&mut (*info).name, name);
        kResultOk
    }
    unsafe fn createInstance(
        &self,
        cid: FIDString,
        iid: FIDString,
        object: *mut *mut c_void,
    ) -> tresult {
        *object = null_mut();
        if *iid.cast::<TUID>() != IComponent_iid {
            return kNoInterface;
        }
        let component = if *cid.cast::<TUID>() == CLASSES[0].0 {
            ComWrapper::new(Gain::<true>::new()).to_com_ptr::<IComponent>()
        } else if *cid.cast::<TUID>() == CLASSES[1].0 {
            ComWrapper::new(Gain::<false>::new()).to_com_ptr::<IComponent>()
        } else {
            return kInvalidArgument;
        };
        *object = component.unwrap().into_raw().cast();
        kResultOk
    }
}

struct Gain<const EDITABLE: bool> {
    normalized: Cell<f64>,
    initialized: Cell<bool>,
    active: Cell<bool>,
    processing: Cell<bool>,
    has_handler: Cell<bool>,
}
impl<const E: bool> Gain<E> {
    fn new() -> Self {
        Self {
            normalized: Cell::new(if E { 0.5 } else { 0.125 }),
            initialized: Cell::new(false),
            active: Cell::new(false),
            processing: Cell::new(false),
            has_handler: Cell::new(false),
        }
    }
}
impl Class for Gain<true> {
    type Interfaces = (IComponent, IAudioProcessor, IEditController);
}
impl Class for Gain<false> {
    type Interfaces = (IComponent, IAudioProcessor);
}
impl<const E: bool> Drop for Gain<E> {
    fn drop(&mut self) {
        trace("component released");
    }
}

impl<const E: bool> IPluginBaseTrait for Gain<E> {
    unsafe fn initialize(&self, host: *mut FUnknown) -> tresult {
        if host.is_null() || self.initialized.replace(true) {
            return kResultFalse;
        }
        trace("initialize");
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        if self.active.get() || self.has_handler.get() || !self.initialized.replace(false) {
            return kResultFalse;
        }
        trace("terminate");
        kResultOk
    }
}

impl<const E: bool> IComponentTrait for Gain<E> {
    unsafe fn getControllerClassId(&self, _: *mut TUID) -> tresult {
        kNoInterface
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
    unsafe fn getState(&self, _: *mut IBStream) -> tresult {
        kNotImplemented
    }
    unsafe fn getBusCount(&self, media: MediaType, _: BusDirection) -> i32 {
        i32::from(media == MediaTypes_::kAudio as i32)
    }
    unsafe fn getBusInfo(
        &self,
        media: MediaType,
        direction: BusDirection,
        index: i32,
        info: *mut BusInfo,
    ) -> tresult {
        if index != 0 || media != MediaTypes_::kAudio as i32 {
            return kInvalidArgument;
        }
        *info = BusInfo {
            mediaType: media,
            direction,
            channelCount: 2,
            name: [0; 128],
            busType: BusTypes_::kMain as i32,
            flags: BusInfo_::BusFlags_::kDefaultActive as u32,
        };
        kResultOk
    }
    unsafe fn activateBus(&self, _: MediaType, _: BusDirection, _: i32, _: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setActive(&self, active: TBool) -> tresult {
        if !self.initialized.get() || self.processing.get() {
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

impl<const E: bool> IAudioProcessorTrait for Gain<E> {
    unsafe fn setBusArrangements(
        &self,
        inputs: *mut SpeakerArrangement,
        ni: i32,
        outputs: *mut SpeakerArrangement,
        no: i32,
    ) -> tresult {
        if ni == 1 && no == 1 && *inputs == SpeakerArr::kStereo && *outputs == SpeakerArr::kStereo {
            kResultOk
        } else {
            kResultFalse
        }
    }
    unsafe fn getBusArrangement(
        &self,
        _: BusDirection,
        index: i32,
        layout: *mut SpeakerArrangement,
    ) -> tresult {
        if index != 0 {
            return kInvalidArgument;
        }
        *layout = SpeakerArr::kStereo;
        kResultOk
    }
    unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
        if size == SymbolicSampleSizes_::kSample32 as i32 {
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
    unsafe fn setupProcessing(&self, _: *mut ProcessSetup) -> tresult {
        kResultOk
    }
    unsafe fn setProcessing(&self, processing: TBool) -> tresult {
        if !self.active.get() {
            return kResultFalse;
        }
        self.processing.set(processing != 0);
        trace(if processing != 0 { "start" } else { "stop" });
        kResultOk
    }
    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        let data = &*data;
        if !self.processing.get()
            || data.numInputs != 1
            || data.numOutputs != 1
            || data.numSamples <= 0
        {
            return kInvalidArgument;
        }
        if let Some(changes) = ComRef::from_raw(data.inputParameterChanges) {
            if !E || changes.getParameterCount() != 1 {
                return kInvalidArgument;
            }
            let Some(queue) = ComRef::from_raw(changes.getParameterData(0)) else {
                return kInvalidArgument;
            };
            let (mut offset, mut value) = (-1, -1.0);
            if queue.getParameterId() != GAIN
                || queue.getPointCount() != 1
                || queue.getPoint(0, &mut offset, &mut value) != kResultOk
                || offset != 0
            {
                return kInvalidArgument;
            }
            self.normalized.set(value);
        }
        let inputs = (*data.inputs).__field0.channelBuffers32;
        let outputs = (*data.outputs).__field0.channelBuffers32;
        let mut fail = false;
        for channel in 0..2 {
            for i in 0..data.numSamples as usize {
                let src = (*inputs.add(channel)).add(i);
                let dst = (*outputs.add(channel)).add(i);
                fail |= *src == -0.875;
                *dst = if *src == 0.625 {
                    f32::NAN
                } else {
                    *src * (self.normalized.get() * 4.0) as f32
                };
                *src = 123.0;
            }
        }
        if fail {
            kInternalError
        } else {
            kResultOk
        }
    }
}

impl IEditControllerTrait for Gain<true> {
    unsafe fn setComponentState(&self, _: *mut IBStream) -> tresult {
        kNotImplemented
    }
    unsafe fn setState(&self, _: *mut IBStream) -> tresult {
        kNotImplemented
    }
    unsafe fn getState(&self, _: *mut IBStream) -> tresult {
        kNotImplemented
    }
    unsafe fn getParameterCount(&self) -> i32 {
        if self.has_handler.get() {
            1
        } else {
            -1
        }
    }
    unsafe fn getParameterInfo(&self, index: i32, info: *mut ParameterInfo) -> tresult {
        if index != 0 {
            return kInvalidArgument;
        }
        let info = &mut *info;
        info.id = GAIN;
        for (unit, value) in info.title.iter_mut().zip("Gain".encode_utf16()) {
            *unit = value;
        }
        info.defaultNormalizedValue = 0.5;
        info.flags = ParameterInfo_::ParameterFlags_::kCanAutomate;
        kResultOk
    }
    unsafe fn getParamNormalized(&self, _: u32) -> f64 {
        self.normalized.get()
    }
    unsafe fn normalizedParamToPlain(&self, _: u32, value: f64) -> f64 {
        value * 4.0
    }
    unsafe fn plainParamToNormalized(&self, _: u32, value: f64) -> f64 {
        value / 4.0
    }
    unsafe fn getParamStringByValue(&self, _: u32, _: f64, _: *mut String128) -> tresult {
        kNotImplemented
    }
    unsafe fn getParamValueByString(&self, _: u32, _: *mut TChar, _: *mut f64) -> tresult {
        kNotImplemented
    }
    unsafe fn setParamNormalized(&self, _: u32, value: f64) -> tresult {
        self.normalized.set(value);
        kResultOk
    }
    unsafe fn setComponentHandler(&self, handler: *mut IComponentHandler) -> tresult {
        self.has_handler.set(!handler.is_null());
        kResultOk
    }
    unsafe fn createView(&self, _: FIDString) -> *mut IPlugView {
        null_mut()
    }
}
