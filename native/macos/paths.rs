use std::{env, path::PathBuf};

pub fn config_root() -> Option<PathBuf> {
    crate::config::directory_root()
}

pub fn legacy_config_roots() -> Vec<PathBuf> {
    dirs::home_dir().map(|home| home.join("Library/Application Support")).into_iter().collect()
}

pub fn vst3_paths() -> Vec<PathBuf> {
    let mut paths = vec![PathBuf::from("/Library/Audio/Plug-Ins/VST3")];
    paths.extend(env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Audio/Plug-Ins/VST3")));
    paths
}

#[cfg(feature = "desktop")]
pub const OPEN_DIRECTORY: &str = "open";
