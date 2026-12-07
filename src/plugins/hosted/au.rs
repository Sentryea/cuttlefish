use crate::{parameter::catalog, Entry, Parameter, PluginKey};
use std::{
    ffi::{c_char, c_void, CStr},
    ptr::NonNull,
};
type ComponentCb = unsafe extern "C" fn(*mut c_void, u32, u32, u32, *const c_char);
type ParamCb =
    unsafe extern "C" fn(*mut c_void, u32, *const c_char, f32, f32, f32, f32, bool, bool);
extern "C" {
    fn sr_au_list(ctx: *mut c_void, add: ComponentCb) -> i32;
    fn sr_au_new(t: u32, sub: u32, maker: u32, out: *mut *mut c_void) -> i32;
    fn sr_au_free(unit: *mut c_void);
    fn sr_au_params(unit: *mut c_void, ctx: *mut c_void, add: ParamCb) -> i32;
    fn sr_au_configure(unit: *mut c_void, channels: u32, rate: u32, frames: u32) -> i32;
    fn sr_au_set(unit: *mut c_void, id: u32, value: f32) -> i32;
    fn sr_au_render(unit: *mut c_void, data: *mut f32, frames: u32) -> i32;
    fn sr_au_latency(unit: *mut c_void, seconds: *mut f64) -> i32;
}
fn check(status: i32, op: &str) -> Result<(), String> {
    if status == 0 {
        Ok(())
    } else {
        Err(format!("Audio Unit {op} failed (OSStatus {status})."))
    }
}
pub(crate) fn entries() -> Result<Vec<Entry>, String> {
    unsafe extern "C" fn add(
        ctx: *mut c_void,
        component_type: u32,
        subtype: u32,
        manufacturer: u32,
        name: *const c_char,
    ) {
        let full = CStr::from_ptr(name).to_string_lossy();
        let (vendor, name) = full.split_once(':').unwrap_or(("", &full));
        let key = PluginKey::AudioUnit {
            component_type,
            subtype,
            manufacturer,
        };
        let entries = &mut *ctx.cast::<Vec<Entry>>();
        if !entries.iter().any(|e| e.key == key) {
            entries.push(Entry {
                key,
                vendor: vendor.trim().into(),
                name: name.trim().into(),
            });
        }
    }
    let mut entries = Vec::<Entry>::new();
    check(
        unsafe { sr_au_list((&mut entries as *mut Vec<Entry>).cast(), add) },
        "enumeration",
    )?;
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(entries)
}
pub(crate) struct Unit {
    raw: NonNull<c_void>,
    channels: usize,
}
// The C object has unique ownership and stable heap storage for its synchronous render callback.
// No parameter, render or disposal call races: every operation requires exclusive access.
unsafe impl Send for Unit {}
impl Unit {
    pub fn latency_seconds(&self) -> Option<f64> {
        let mut seconds = 0.0;
        (unsafe { sr_au_latency(self.raw.as_ptr(), &mut seconds) } == 0).then_some(seconds)
    }
    pub fn new(key: &PluginKey) -> Result<Self, String> {
        let PluginKey::AudioUnit {
            component_type,
            subtype,
            manufacturer,
        } = *key
        else {
            unreachable!()
        };
        let mut ptr = std::ptr::null_mut();
        check(
            unsafe { sr_au_new(component_type, subtype, manufacturer, &mut ptr) },
            "instantiation",
        )?;
        Ok(Self {
            raw: NonNull::new(ptr).ok_or("Audio Unit returned no instance.")?,
            channels: 0,
        })
    }
    pub fn parameters(&self) -> Result<Vec<Parameter>, String> {
        unsafe extern "C" fn add(
            ctx: *mut c_void,
            id: u32,
            name: *const c_char,
            min: f32,
            max: f32,
            default: f32,
            value: f32,
            stepped: bool,
            writable: bool,
        ) {
            let name = CStr::from_ptr(name).to_string_lossy().into_owned();
            (*ctx.cast::<Vec<Parameter>>()).push(Parameter {
                id,
                name,
                min: min.into(),
                max: max.into(),
                default: default.into(),
                value: value.into(),
                stepped,
                writable,
            });
        }
        let mut params = Vec::new();
        check(
            unsafe {
                sr_au_params(
                    self.raw.as_ptr(),
                    (&mut params as *mut Vec<Parameter>).cast(),
                    add,
                )
            },
            "parameter enumeration",
        )?;
        catalog(params)
    }
    pub fn configure(&mut self, channels: usize, rate: u32, frames: usize) -> Result<(), String> {
        check(
            unsafe { sr_au_configure(self.raw.as_ptr(), channels as u32, rate, frames as u32) },
            "stream configuration",
        )?;
        self.channels = channels;
        Ok(())
    }
    pub fn process(&mut self, data: &mut [f32], edits: &[(u32, f64)]) -> Result<(), String> {
        for &(id, v) in edits {
            check(
                unsafe { sr_au_set(self.raw.as_ptr(), id, v as f32) },
                "parameter edit",
            )?;
        }
        check(
            unsafe {
                sr_au_render(
                    self.raw.as_ptr(),
                    data.as_mut_ptr(),
                    (data.len() / self.channels) as u32,
                )
            },
            "render",
        )
    }
}
impl Drop for Unit {
    fn drop(&mut self) {
        unsafe { sr_au_free(self.raw.as_ptr()) }
    }
}
