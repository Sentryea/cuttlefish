use crate::profile::{self, EffectKind, Stage};
use serde::Deserialize;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u32,
    id: String,
    name: String,
    stages: Vec<Stage>,
}

pub fn scan(dir: &Path) -> (Vec<EffectKind>, Vec<String>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (Vec::new(), Vec::new())
        }
        Err(error) => return (Vec::new(), vec![format!("{} · {error}", dir.display())]),
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .is_some_and(|name| name.to_string_lossy().ends_with(".srfx.ron"))
        })
        .collect();
    paths.sort();
    let mut effects = Vec::new();
    let mut errors = Vec::new();
    let mut ids = std::collections::HashSet::new();
    for path in paths {
        match read(&path) {
            Ok(manifest) if ids.insert(manifest.id.clone()) => {
                effects.push(EffectKind::Extension {
                    id: manifest.id,
                    name: manifest.name,
                    stages: manifest.stages,
                })
            }
            Ok(manifest) => {
                errors.push(format!("{} · 扩展 ID {} 重复", path.display(), manifest.id))
            }
            Err(error) => errors.push(format!("{} · {error}", path.display())),
        }
    }
    (effects, errors)
}

fn read(path: &Path) -> Result<Manifest, String> {
    let mut text = String::new();
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("扩展必须是文件".into());
    }
    file.take(32_769)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() > 32_768 {
        return Err("扩展文件超过 32 KiB".into());
    }
    let manifest: Manifest = ron::from_str(&text).map_err(|e| e.to_string())?;
    if manifest.schema != 1
        || !profile::valid_extension(&manifest.id, &manifest.name, &manifest.stages)
    {
        return Err("扩展版本或参数超出支持范围".into());
    }
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_example_is_an_importable_effect() {
        let (effects, errors) =
            scan(&Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins/examples"));
        assert!(errors.is_empty(), "{errors:?}");
        assert!(
            matches!(effects.as_slice(), [EffectKind::Extension { stages, .. }] if stages.len() == 3)
        );
    }
}
