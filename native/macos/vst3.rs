//! Mach-O VST3 modules use CFBundle to resolve the bundle's declared executable.
use super::{host::GetFactory, nonempty, read_metadata};
use core_foundation::base::{CFType, TCFType};
use core_foundation::bundle::{CFBundle, CFBundleLoadExecutableAndReturnError, CFBundleRef};
use core_foundation::data::CFData;
use core_foundation::dictionary::CFDictionary;
use core_foundation::error::CFError;
use core_foundation::propertylist::{create_with_data, kCFPropertyListImmutable};
use core_foundation::string::CFString;
use core_foundation::url::CFURL;
use std::ffi::c_void;
use std::path::Path;
use std::ptr::null_mut;

pub(super) fn control_scope<T>(f: impl FnOnce() -> T) -> T {
    objc2::rc::autoreleasepool(|_| f())
}

pub(super) fn check_probe_thread() -> Result<(), String> {
    objc2::MainThreadMarker::new()
        .map(|_| ())
        .ok_or_else(|| "Read VST3 parameters on the probe process's main thread.".into())
}

pub(super) fn bundle_display_name(bundle: &Path) -> Option<String> {
    let bytes = read_metadata(&bundle.join("Contents/Info.plist"))?;
    let (property_list, _) =
        create_with_data(CFData::from_buffer(&bytes), kCFPropertyListImmutable).ok()?;
    // `create_with_data` returns an owned Core Foundation property list.
    let plist = unsafe { CFType::wrap_under_create_rule(property_list) };
    let dictionary = plist.downcast_into::<CFDictionary>()?;
    ["CFBundleDisplayName", "CFBundleName"]
        .into_iter()
        .find_map(|key| {
            let key = CFString::from_static_string(key);
            let value = dictionary.find(key.as_CFTypeRef())?;
            let string =
                unsafe { CFType::wrap_under_get_rule(*value) }.downcast_into::<CFString>()?;
            nonempty(&string.to_string())
        })
}

type BundleEntry = unsafe extern "C" fn(CFBundleRef) -> bool;
type BundleExit = unsafe extern "C" fn() -> bool;

pub(super) struct Module {
    _bundle: CFBundle,
    exit: BundleExit,
}

impl Drop for Module {
    fn drop(&mut self) {
        // Release the factory and all its interfaces before exiting the module.
        unsafe { (self.exit)() };
    }
}

impl Module {
    pub(super) fn load(path: &Path) -> Result<(Self, GetFactory), String> {
        let url = CFURL::from_path(path, true).ok_or("Invalid VST3 bundle path.")?;
        let bundle = CFBundle::new(url).ok_or("Cannot open the VST3 bundle.")?;
        let bundle_ref = bundle.as_concrete_TypeRef();
        let mut error = null_mut();
        if unsafe { CFBundleLoadExecutableAndReturnError(bundle_ref, &mut error) } == 0 {
            return if error.is_null() {
                Err("Cannot load the VST3 executable.".into())
            } else {
                Err(unsafe { CFError::wrap_under_create_rule(error) }.to_string())
            };
        }

        let symbol = |name: &'static str| {
            let address = bundle.function_pointer_for_name(CFString::from_static_string(name));
            if address.is_null() {
                Err(format!("VST3 bundle does not export {name}."))
            } else {
                Ok(address)
            }
        };
        // These names and signatures are the macOS VST3 module entry points.
        let (entry, exit, get_factory) = unsafe {
            (
                std::mem::transmute::<*const c_void, BundleEntry>(symbol("bundleEntry")?),
                std::mem::transmute::<*const c_void, BundleExit>(symbol("bundleExit")?),
                std::mem::transmute::<*const c_void, GetFactory>(symbol("GetPluginFactory")?),
            )
        };
        let module = Module {
            _bundle: bundle,
            exit,
        };
        if !unsafe { entry(bundle_ref) } {
            // The SDK's bundleEntry takes a reference before calling module init.
            return Err("VST3 bundle initialization failed.".into());
        }
        Ok((module, get_factory))
    }
}
