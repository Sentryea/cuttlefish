//! A block's read-only input queues: one point per changed ID at sample offset zero.
use super::super::{ParameterSnapshot, ParameterValue};
use std::ptr::null_mut;
use vst3::Steinberg::Vst::{
    IParamValueQueue, IParamValueQueueTrait, IParameterChanges, IParameterChangesTrait,
};
use vst3::Steinberg::{kInvalidArgument, kNotImplemented, kResultOk, tresult};
use vst3::{Class, ComWrapper};

#[derive(Default)]
pub(super) struct InputChanges {
    edits: Vec<ParameterValue>,
    queues: Option<ComWrapper<Changes>>,
    pending: bool,
}

impl InputChanges {
    pub fn restore(state: &ParameterSnapshot) -> Self {
        let mut changes = Self {
            edits: state.parameters.clone(),
            ..Self::default()
        };
        changes.prepare();
        changes
    }

    pub fn set(&mut self, value: ParameterValue) {
        if !self.pending {
            self.edits.clear();
        }
        if let Some(p) = self.edits.iter_mut().find(|p| p.id == value.id) {
            *p = value;
        } else {
            self.edits.push(value);
        }
        self.prepare();
    }

    // Build and retire COM objects only when applying a profile edit, never in process().
    fn prepare(&mut self) {
        self.pending = !self.edits.is_empty();
        self.queues = self.pending.then(|| {
            ComWrapper::new(Changes(
                self.edits
                    .iter()
                    .map(|&p| ComWrapper::new(Point(p)))
                    .collect(),
            ))
        });
    }

    pub fn as_ptr(&self) -> *mut IParameterChanges {
        self.queues
            .as_ref()
            .filter(|_| self.pending)
            .map_or(null_mut(), |c| {
                c.as_com_ref::<IParameterChanges>().unwrap().as_ptr()
            })
    }

    pub fn delivered(&mut self) {
        self.pending = false;
    }
}

struct Changes(Vec<ComWrapper<Point>>);
impl Class for Changes {
    type Interfaces = (IParameterChanges,);
}
impl IParameterChangesTrait for Changes {
    unsafe fn getParameterCount(&self) -> i32 {
        self.0.len() as i32
    }
    unsafe fn getParameterData(&self, index: i32) -> *mut IParamValueQueue {
        self.0.get(index as usize).map_or(null_mut(), |q| {
            q.as_com_ref::<IParamValueQueue>().unwrap().as_ptr()
        })
    }
    unsafe fn addParameterData(&self, _: *const u32, _: *mut i32) -> *mut IParamValueQueue {
        null_mut()
    }
}

struct Point(ParameterValue);
impl Class for Point {
    type Interfaces = (IParamValueQueue,);
}
impl IParamValueQueueTrait for Point {
    unsafe fn getParameterId(&self) -> u32 {
        self.0.id
    }
    unsafe fn getPointCount(&self) -> i32 {
        1
    }
    unsafe fn getPoint(&self, index: i32, offset: *mut i32, value: *mut f64) -> tresult {
        if index != 0 || offset.is_null() || value.is_null() {
            return kInvalidArgument;
        }
        *offset = 0;
        *value = self.0.normalized;
        kResultOk
    }
    unsafe fn addPoint(&self, _: i32, _: f64, _: *mut i32) -> tresult {
        kNotImplemented
    }
}
