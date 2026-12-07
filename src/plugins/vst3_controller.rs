//! Transient edit controller on the probe subprocess's main thread.
use super::super::{
    parameters::{validate_value, MAX_PARAMETERS},
    Parameter,
};
use super::{check, host_context, wide};
use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::c_void;
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::ptr::null_mut;
use vst3::Steinberg::Vst::{
    IComponent, IComponentHandler, IComponentHandlerTrait, IComponentTrait, IConnectionPoint,
    IConnectionPointTrait, IEditController, IEditControllerTrait, IEditController_iid,
    ParameterInfo,
};
use vst3::Steinberg::{
    kInvalidArgument, kNoInterface, kNotImplemented, kOutOfMemory, kResultFalse, kResultOk,
    tresult, IBStream, IBStreamTrait, IPluginBaseTrait, IPluginFactory, IPluginFactoryTrait,
};
use vst3::{Class, ComPtr, ComWrapper};

pub(super) fn probe(
    factory: &ComPtr<IPluginFactory>,
    component: &ComPtr<IComponent>,
) -> Result<Vec<Parameter>, String> {
    let Some(controller) = Controller::open(factory, component)? else {
        return Ok(Vec::new());
    };
    // Disconnect before dropping either object, including on enumeration failures.
    let _connection = if controller.separate {
        Connection::open(component, &controller.raw)?
    } else {
        None
    };
    if controller.separate {
        sync_initial_state(component, &controller.raw)?;
    }
    let count = unsafe { controller.raw.getParameterCount() };
    if count < 0 || count as usize > MAX_PARAMETERS {
        return Err(format!("Invalid VST3 parameter count ({count})."));
    }
    let mut ids = HashSet::with_capacity(count as usize);
    (0..count)
        .map(|index| {
            let mut info: ParameterInfo = unsafe { std::mem::zeroed() };
            check(
                unsafe { controller.raw.getParameterInfo(index, &mut info) },
                "read a parameter description",
            )?;
            if info.stepCount < 0 || !ids.insert(info.id) {
                return Err(format!(
                    "Invalid VST3 parameter description for ID {}.",
                    info.id
                ));
            }
            let normalized = unsafe { controller.raw.getParamNormalized(info.id) };
            validate_value(info.defaultNormalizedValue)?;
            validate_value(normalized)?;
            let plain = unsafe { controller.raw.normalizedParamToPlain(info.id, normalized) };
            if !plain.is_finite() {
                return Err(format!("Invalid VST3 plain value for ID {}.", info.id));
            }
            Ok(Parameter {
                id: info.id,
                title: wide(&info.title),
                short_title: wide(&info.shortTitle),
                units: wide(&info.units),
                step_count: info.stepCount,
                default_normalized_value: info.defaultNormalizedValue,
                flags: info.flags,
                normalized_value: normalized,
                plain_value: plain,
            })
        })
        .collect()
}

struct Controller {
    raw: ComPtr<IEditController>,
    separate: bool,
    handler: ComWrapper<ProbeHandler>,
}
impl Controller {
    fn open(
        factory: &ComPtr<IPluginFactory>,
        component: &ComPtr<IComponent>,
    ) -> Result<Option<Self>, String> {
        let (raw, separate) = if let Some(raw) = component.cast::<IEditController>() {
            // The component already initialized this combined instance.
            (raw, false)
        } else {
            let mut cid = [0; 16];
            let result = unsafe { component.getControllerClassId(&mut cid) };
            if [kResultFalse, kNotImplemented, kNoInterface].contains(&result) {
                return Ok(None);
            }
            check(result, "read the edit controller class")?;
            let mut object = null_mut();
            check(
                unsafe {
                    factory.createInstance(cid.as_ptr(), IEditController_iid.as_ptr(), &mut object)
                },
                "create the edit controller",
            )?;
            let raw = unsafe { ComPtr::<IEditController>::from_raw(object.cast()) }
                .ok_or("The VST3 factory returned no edit controller.")?;
            check(
                unsafe { raw.initialize(host_context().as_ptr()) },
                "initialize the edit controller",
            )?;
            (raw, true)
        };
        let controller = Self {
            raw,
            separate,
            handler: ComWrapper::new(ProbeHandler),
        };
        let handler = controller
            .handler
            .as_com_ref::<IComponentHandler>()
            .unwrap();
        check(
            unsafe { controller.raw.setComponentHandler(handler.as_ptr()) },
            "attach the edit controller's component handler",
        )?;
        Ok(Some(controller))
    }
}
impl Drop for Controller {
    fn drop(&mut self) {
        unsafe {
            self.raw.setComponentHandler(null_mut());
            if self.separate {
                self.raw.terminate();
            }
        }
    }
}

// This host opens no editor. It enumerates the current state after connecting.
struct ProbeHandler;
impl Class for ProbeHandler {
    type Interfaces = (IComponentHandler,);
}
impl IComponentHandlerTrait for ProbeHandler {
    unsafe fn beginEdit(&self, _: u32) -> tresult {
        kNotImplemented
    }
    unsafe fn performEdit(&self, _: u32, _: f64) -> tresult {
        kNotImplemented
    }
    unsafe fn endEdit(&self, _: u32) -> tresult {
        kNotImplemented
    }
    unsafe fn restartComponent(&self, _: i32) -> tresult {
        kNotImplemented
    }
}

struct Connection {
    component: ComPtr<IConnectionPoint>,
    controller: ComPtr<IConnectionPoint>,
}
impl Connection {
    fn open(
        component: &ComPtr<IComponent>,
        controller: &ComPtr<IEditController>,
    ) -> Result<Option<Self>, String> {
        let (Some(component), Some(controller)) = (
            component.cast::<IConnectionPoint>(),
            controller.cast::<IConnectionPoint>(),
        ) else {
            return Ok(None);
        };
        check(
            unsafe { component.connect(controller.as_ptr()) },
            "connect the component to its controller",
        )?;
        let result = unsafe { controller.connect(component.as_ptr()) };
        if result != kResultOk {
            unsafe { component.disconnect(controller.as_ptr()) };
            return Err(format!(
                "Cannot connect the VST3 controller to its component (code {result})."
            ));
        }
        Ok(Some(Self {
            component,
            controller,
        }))
    }
}
impl Drop for Connection {
    fn drop(&mut self) {
        unsafe {
            self.controller.disconnect(self.component.as_ptr());
            self.component.disconnect(self.controller.as_ptr());
        }
    }
}

// The component may start on a factory preset different from the controller's
// defaults. Synchronize the initial state of the fresh probe, before enumeration.
fn sync_initial_state(
    component: &ComPtr<IComponent>,
    controller: &ComPtr<IEditController>,
) -> Result<(), String> {
    let stream = ComWrapper::new(StateStream::default());
    let ptr = stream.as_com_ref::<IBStream>().unwrap().as_ptr();
    let result = unsafe { component.getState(ptr) };
    if result == kResultFalse || result == kNotImplemented {
        return Ok(());
    }
    check(result, "read the component's initial state")?;
    stream.0.borrow_mut().set_position(0);
    let result = unsafe { controller.setComponentState(ptr) };
    if result == kResultFalse || result == kNotImplemented {
        return Ok(());
    }
    check(result, "synchronize the edit controller with its component")
}

#[derive(Default)]
struct StateStream(RefCell<Cursor<Vec<u8>>>);
const MAX_PROBE_STATE: u64 = 16 * 1024 * 1024;
impl Class for StateStream {
    type Interfaces = (IBStream,);
}
impl IBStreamTrait for StateStream {
    unsafe fn read(&self, buffer: *mut c_void, count: i32, read: *mut i32) -> tresult {
        if count < 0 || (count > 0 && buffer.is_null()) {
            return kInvalidArgument;
        }
        let n = if count == 0 {
            0
        } else {
            let target = std::slice::from_raw_parts_mut(buffer.cast::<u8>(), count as usize);
            let Ok(n) = self.0.borrow_mut().read(target) else {
                return kResultFalse;
            };
            n
        };
        if let Some(read) = read.as_mut() {
            *read = n as i32;
        }
        kResultOk
    }
    unsafe fn write(&self, buffer: *mut c_void, count: i32, written: *mut i32) -> tresult {
        if count < 0 || (count > 0 && buffer.is_null()) {
            return kInvalidArgument;
        }
        let mut stream = self.0.borrow_mut();
        if stream.position().saturating_add(count as u64) > MAX_PROBE_STATE {
            return kOutOfMemory;
        }
        if count > 0 {
            let source = std::slice::from_raw_parts(buffer.cast::<u8>(), count as usize);
            if stream.write_all(source).is_err() {
                return kOutOfMemory;
            }
        }
        if let Some(written) = written.as_mut() {
            *written = count;
        }
        kResultOk
    }
    unsafe fn seek(&self, pos: i64, mode: i32, result: *mut i64) -> tresult {
        let target = match mode {
            0 if pos >= 0 => SeekFrom::Start(pos as u64),
            1 => SeekFrom::Current(pos),
            2 => SeekFrom::End(pos),
            _ => return kInvalidArgument,
        };
        let Ok(next) = self.0.borrow_mut().seek(target) else {
            return kInvalidArgument;
        };
        if let Some(result) = result.as_mut() {
            *result = next as i64;
        }
        kResultOk
    }
    unsafe fn tell(&self, result: *mut i64) -> tresult {
        let Some(result) = result.as_mut() else {
            return kInvalidArgument;
        };
        *result = self.0.borrow().position() as i64;
        kResultOk
    }
}
