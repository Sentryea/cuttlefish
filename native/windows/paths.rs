use std::{env, path::PathBuf};

pub fn config_root() -> Option<PathBuf> {
    env::var_os("APPDATA").map(PathBuf::from)
}

pub fn vst3_paths() -> Vec<PathBuf> {
    let system = env::var_os("CommonProgramFiles").map(|base| PathBuf::from(base).join("VST3"));
    let user = env::var_os("LOCALAPPDATA").map(|base| PathBuf::from(base).join("Programs/Common/VST3"));
    system.into_iter().chain(user).collect()
}

#[cfg(feature = "desktop")]
pub const OPEN_DIRECTORY: &str = "explorer";
