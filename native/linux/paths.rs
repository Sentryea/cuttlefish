use std::{env, path::PathBuf};

pub fn config_root() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME").map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
}

pub fn vst3_paths() -> Vec<PathBuf> {
    let mut paths = ["/usr/lib/vst3", "/usr/lib64/vst3", "/usr/local/lib/vst3", "/usr/local/lib64/vst3"]
        .map(PathBuf::from).to_vec();
    paths.extend(env::var_os("HOME").map(|home| PathBuf::from(home).join(".vst3")));
    paths
}

#[cfg(feature = "desktop")]
pub const OPEN_DIRECTORY: &str = "xdg-open";
