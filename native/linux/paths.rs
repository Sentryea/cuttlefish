use std::{env, path::PathBuf};

pub fn config_root() -> Option<PathBuf> {
    crate::config::directory_root()
}

pub fn legacy_config_roots() -> Vec<PathBuf> {
    config_root().into_iter().collect()
}

pub fn vst3_paths() -> Vec<PathBuf> {
    let mut paths = ["/usr/lib/vst3", "/usr/lib64/vst3", "/usr/local/lib/vst3", "/usr/local/lib64/vst3"]
        .map(PathBuf::from).to_vec();
    paths.extend(env::var_os("HOME").map(|home| PathBuf::from(home).join(".vst3")));
    paths
}

#[cfg(feature = "desktop")]
pub const OPEN_DIRECTORY: &str = "xdg-open";
