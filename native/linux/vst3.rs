//! Linux VST3 packages place the ELF module in `Contents/<uname -m>-linux`.
use super::{host::GetFactory, is_bundle};
use libloading::os::unix::{Library, RTLD_LOCAL, RTLD_NOW};
use std::ffi::{c_void, CStr, OsStr, OsString};
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

type ModuleEntry = unsafe extern "C" fn(*mut c_void) -> bool;
type ModuleExit = unsafe extern "C" fn() -> bool;

fn executable(bundle: &Path) -> Result<PathBuf, String> {
    if !is_bundle(bundle) || !bundle.is_dir() {
        return Err("Expected a Linux .vst3 package directory.".into());
    }
    let mut system = MaybeUninit::<libc::utsname>::uninit();
    if unsafe { libc::uname(system.as_mut_ptr()) } != 0 {
        return Err(format!("uname: {}", std::io::Error::last_os_error()));
    }
    let system = unsafe { system.assume_init() };
    let machine = unsafe { CStr::from_ptr(system.machine.as_ptr()) };
    let mut arch = OsString::from(OsStr::from_bytes(machine.to_bytes()));
    arch.push("-linux");
    let mut binary = bundle.file_stem().unwrap().to_owned();
    binary.push(".so");
    Ok(bundle.join("Contents").join(arch).join(binary))
}

pub(super) fn check_probe_thread() -> Result<(), String> {
    if unsafe { libc::syscall(libc::SYS_gettid) == libc::c_long::from(libc::getpid()) } {
        Ok(())
    } else {
        Err("Read VST3 parameters on the probe process's main thread.".into())
    }
}

pub(super) struct Module {
    _library: Library,
    exit: ModuleExit,
}

impl Module {
    pub(super) fn load(bundle: &Path) -> Result<(Self, GetFactory), String> {
        let path = executable(bundle)?;
        // Resolve dependencies before opening a processor. Keep its symbols local.
        let library = unsafe { Library::open(Some(&path), RTLD_NOW | RTLD_LOCAL) }
            .map_err(|e| format!("{}: {e}", path.display()))?;
        unsafe {
            let entry = *library
                .get::<ModuleEntry>(b"ModuleEntry\0")
                .map_err(|e| e.to_string())?;
            let exit = *library
                .get::<ModuleExit>(b"ModuleExit\0")
                .map_err(|e| e.to_string())?;
            let factory = *library
                .get::<GetFactory>(b"GetPluginFactory\0")
                .map_err(|e| e.to_string())?;
            // ModuleEntry needs the actual dlopen handle. Re-adopt the same reference
            // before calling it so every path balances this load with one dlclose.
            let handle = library.into_raw();
            let module = Self {
                _library: Library::from_raw(handle),
                exit,
            };
            if !entry(handle) {
                return Err("VST3 ModuleEntry failed.".into());
            }
            Ok((module, factory))
        }
    }
}

impl Drop for Module {
    fn drop(&mut self) {
        // SDK entry points increment the module reference count before initialization.
        unsafe { (self.exit)() };
    }
}
