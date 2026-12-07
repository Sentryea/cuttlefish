use super::*;

pub(super) const GAIN: u32 = 0x4711;
pub(super) const POLARITY: u32 = 91;
const METER: u32 = 17;

pub(super) struct GainController {
    initialized: Cell<bool>,
    handler: Cell<bool>,
    connected: Cell<bool>,
    gain: Cell<f64>,
}
impl Default for GainController {
    fn default() -> Self {
        Self {
            initialized: Cell::new(false),
            handler: Cell::new(false),
            connected: Cell::new(false),
            gain: Cell::new(0.25),
        }
    }
}
impl Class for GainController {
    type Interfaces = (IEditController, IConnectionPoint);
}
impl IPluginBaseTrait for GainController {
    unsafe fn initialize(&self, host: *mut FUnknown) -> tresult {
        if objc2::MainThreadMarker::new().is_none()
            || self.initialized.replace(true)
            || ComRef::from_raw(host)
                .and_then(|h| h.cast::<IHostApplication>())
                .is_none()
        {
            return kResultFalse;
        }
        trace("controller initialized");
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        if !self.initialized.replace(false) || self.connected.get() || self.handler.get() {
            return kResultFalse;
        }
        trace("controller terminated");
        kResultOk
    }
}
impl Drop for GainController {
    fn drop(&mut self) {
        trace("controller released");
    }
}
impl IConnectionPointTrait for GainController {
    unsafe fn connect(&self, other: *mut IConnectionPoint) -> tresult {
        if other.is_null() || !self.handler.get() || self.connected.replace(true) {
            return kResultFalse;
        }
        trace("controller connected");
        kResultOk
    }
    unsafe fn disconnect(&self, _: *mut IConnectionPoint) -> tresult {
        if !self.connected.replace(false) {
            return kResultFalse;
        }
        trace("controller disconnected");
        kResultOk
    }
    unsafe fn notify(&self, _: *mut IMessage) -> tresult {
        kNotImplemented
    }
}
fn wide(text: &str) -> String128 {
    let mut result = [0; 128];
    for (to, from) in result.iter_mut().zip(text.encode_utf16()) {
        *to = from;
    }
    result
}
impl IEditControllerTrait for GainController {
    unsafe fn setComponentState(&self, stream: *mut IBStream) -> tresult {
        if !self.connected.get() {
            return kResultFalse;
        }
        let Some(stream) = ComRef::from_raw(stream) else {
            return kInvalidArgument;
        };
        let mut bytes = [0u8; 8];
        let mut count = 0;
        if stream.read(bytes.as_mut_ptr().cast(), 8, &mut count) != kResultOk || count != 8 {
            return kInvalidArgument;
        }
        self.gain.set(f64::from_le_bytes(bytes));
        trace("controller synchronized");
        kResultOk
    }
    unsafe fn setState(&self, _: *mut IBStream) -> tresult {
        kNotImplemented
    }
    unsafe fn getState(&self, _: *mut IBStream) -> tresult {
        kNotImplemented
    }
    unsafe fn getParameterCount(&self) -> i32 {
        if self.connected.get() && self.handler.get() {
            3
        } else {
            -1
        }
    }
    unsafe fn getParameterInfo(&self, index: i32, info: *mut ParameterInfo) -> tresult {
        use ParameterInfo_::ParameterFlags_::*;
        let (id, title, units, steps, default, flags) = match index {
            0 => (GAIN, "Gain 增益", "×", 0, 0.25, kCanAutomate),
            1 => (POLARITY, "Invert polarity", "", 1, 0.0, kCanAutomate),
            2 => (METER, "Level", "", 0, 0.0, kIsReadOnly),
            _ => return kInvalidArgument,
        };
        *info = ParameterInfo {
            id,
            title: wide(title),
            shortTitle: wide(title),
            units: wide(units),
            stepCount: steps,
            defaultNormalizedValue: default,
            unitId: 0,
            flags,
        };
        kResultOk
    }
    unsafe fn getParamNormalized(&self, id: u32) -> f64 {
        if id == GAIN {
            self.gain.get()
        } else {
            0.0
        }
    }
    unsafe fn normalizedParamToPlain(&self, id: u32, value: f64) -> f64 {
        if id == GAIN {
            value * 4.0
        } else {
            value
        }
    }
    unsafe fn plainParamToNormalized(&self, id: u32, value: f64) -> f64 {
        if id == GAIN {
            value / 4.0
        } else {
            value
        }
    }
    unsafe fn getParamStringByValue(&self, _: u32, _: f64, _: *mut String128) -> tresult {
        kNotImplemented
    }
    unsafe fn getParamValueByString(&self, _: u32, _: *mut TChar, _: *mut f64) -> tresult {
        kNotImplemented
    }
    unsafe fn setParamNormalized(&self, id: u32, value: f64) -> tresult {
        if id != GAIN {
            return kInvalidArgument;
        }
        self.gain.set(value);
        kResultOk
    }
    unsafe fn setComponentHandler(&self, handler: *mut IComponentHandler) -> tresult {
        self.handler.set(!handler.is_null());
        kResultOk
    }
    unsafe fn createView(&self, _: FIDString) -> *mut IPlugView {
        null_mut()
    }
}
