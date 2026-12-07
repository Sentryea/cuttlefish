use std::{
    collections::HashSet,
    env, fs,
    path::{Path, PathBuf},
};

pub fn default_clap_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(custom) = env::var_os("CLAP_PATH") {
        paths.extend(env::split_paths(&custom).filter(|p| !p.as_os_str().is_empty()));
    }
    let mut from_env = |key, suffix| {
        if let Some(root) = env::var_os(key) {
            paths.push(PathBuf::from(root).join(suffix));
        }
    };
    #[cfg(target_os = "macos")]
    {
        from_env("HOME", "Library/Audio/Plug-Ins/CLAP");
        paths.push("/Library/Audio/Plug-Ins/CLAP".into());
    }
    #[cfg(target_os = "windows")]
    {
        from_env("LOCALAPPDATA", "Programs/Common/CLAP");
        from_env("CommonProgramFiles", "CLAP");
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        from_env("HOME", ".clap");
        paths.extend([
            PathBuf::from("/usr/lib/clap"),
            PathBuf::from("/usr/lib64/clap"),
        ]);
    }
    paths
}
/// Filesystem-only discovery; a native factory is executed only by explicit probing/opening.
pub fn clap_candidates(roots: impl IntoIterator<Item = impl AsRef<Path>>) -> Vec<PathBuf> {
    let mut pending: Vec<_> = roots.into_iter().map(|p| p.as_ref().to_owned()).collect();
    let mut seen = HashSet::new();
    let mut bundles = Vec::new();
    while let Some(path) = pending.pop() {
        let Ok(path) = path.canonicalize() else {
            continue;
        };
        if !seen.insert(path.clone()) {
            continue;
        }
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("clap"))
        {
            bundles.push(path);
        } else if path.is_dir() {
            if let Ok(dir) = fs::read_dir(path) {
                pending.extend(dir.flatten().map(|e| e.path()));
            }
        }
    }
    bundles.sort();
    bundles
}
