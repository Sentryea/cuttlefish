//! A Windows VST3 is a package containing a matching PE, or a legacy .vst3 DLL.
use super::{host::GetFactory, is_bundle};
use libloading::os::windows::{
    Library, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
};
use std::path::{Path, PathBuf};

type DllHook = unsafe extern "system" fn() -> bool;

fn executable(bundle: &Path) -> Result<PathBuf, String> {
    if !is_bundle(bundle) {
        return Err("Expected a Windows .vst3 package or file.".into());
    }
    if bundle.is_file() {
        return Ok(bundle.to_owned());
    }
    let dirs: &[&str] = match std::env::consts::ARCH {
        "x86_64" => &["x86_64-win"],
        "x86" => &["x86-win"],
        "aarch64" => &["arm64-win", "arm64x-win"],
        "arm64ec" => &["arm64ec-win", "arm64x-win", "x86_64-win"],
        "arm" => &["arm-win"],
        arch => return Err(format!("Unsupported VST3 package architecture: {arch}.")),
    };
    let contents = bundle.join("Contents");
    let filename = bundle.file_name().unwrap();
    dirs.iter()
        .map(|dir| contents.join(dir).join(filename))
        .find(|path| path.is_file())
        .ok_or_else(|| {
            format!(
                "Missing {} in {} under {}.",
                filename.to_string_lossy(),
                dirs.join(" or "),
                contents.display()
            )
        })
}

pub(super) struct Module {
    _library: Library,
    exit: Option<DllHook>,
}

impl Module {
    pub(super) fn load(bundle: &Path) -> Result<(Self, GetFactory), String> {
        let path = executable(bundle)?;
        unsafe {
            // Let packaged dependencies resolve beside this DLL. Never change the
            // process-wide search path or search the caller's current directory.
            let library = Library::load_with_flags(
                &path,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            )
            .map_err(|e| format!("{}: {e}", path.display()))?;
            let factory = *library
                .get::<GetFactory>(b"GetPluginFactory\0")
                .map_err(|e| format!("VST3 GetPluginFactory: {e}"))?;
            let entry = library.get::<DllHook>(b"InitDll\0").ok().map(|f| *f);
            let exit = library.get::<DllHook>(b"ExitDll\0").ok().map(|f| *f);
            let module = Self {
                _library: library,
                exit,
            };
            if let Some(entry) = entry {
                if !entry() {
                    return Err("VST3 InitDll failed.".into());
                }
            }
            Ok((module, factory))
        }
    }
}

impl Drop for Module {
    fn drop(&mut self) {
        if let Some(exit) = self.exit {
            unsafe { exit() };
        }
    }
}
