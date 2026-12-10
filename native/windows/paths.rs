use std::{env, path::PathBuf};

pub fn config_root() -> Option<PathBuf> {
    crate::config::directory_root()
}

pub fn legacy_config_roots() -> Vec<PathBuf> {
    env::var_os("APPDATA").map(PathBuf::from).into_iter().collect()
}

#[cfg(feature = "windows-uac2-preview")]
pub fn usb_preview_config() -> Result<PathBuf, String> {
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|root| root.is_absolute())
        .map(|root| root.join("cuttlefish-uac2-preview").join("Boards.ron"))
        .ok_or_else(|| "找不到 LOCALAPPDATA，请指定 --config。".into())
}

pub fn vst3_paths() -> Vec<PathBuf> {
    let system = env::var_os("CommonProgramFiles").map(|base| PathBuf::from(base).join("VST3"));
    let user = env::var_os("LOCALAPPDATA").map(|base| PathBuf::from(base).join("Programs/Common/VST3"));
    system.into_iter().chain(user).collect()
}

#[cfg(feature = "desktop")]
pub const OPEN_DIRECTORY: &str = "explorer";
