use crate::profile::{
    self, EffectKind, PluginCategory, PluginDefinition, PluginParameter, PluginRuntime, Stage,
};
use serde::Deserialize;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EffectManifest {
    schema: u32,
    id: String,
    name: String,
    stages: Vec<Stage>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NodeManifest {
    schema: u32,
    id: String,
    name: String,
    category: PluginCategory,
    input_channels: usize,
    output_channels: usize,
    #[serde(default)]
    runtime: PluginRuntime,
    #[serde(default)]
    stages: Vec<Stage>,
    #[serde(default)]
    parameters: Vec<PluginParameter>,
}

pub fn scan_all(dir: &Path) -> (Vec<EffectKind>, Vec<PluginDefinition>, Vec<String>) {
    let dir = match std::path::absolute(dir) {
        Ok(dir) => dir,
        Err(error) => {
            return (
                Vec::new(),
                Vec::new(),
                vec![format!("{} · {error}", dir.display())],
            );
        }
    };
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (Vec::new(), Vec::new(), Vec::new());
        }
        Err(error) => {
            return (
                Vec::new(),
                Vec::new(),
                vec![format!("{} · {error}", dir.display())],
            );
        }
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name().is_some_and(|name| {
                let name = name.to_string_lossy();
                name.ends_with(".srfx.ron") || name.ends_with(".srnode.ron")
            })
        })
        .collect();
    paths.sort();
    let mut effects = Vec::new();
    let mut nodes = Vec::new();
    let mut errors = Vec::new();
    let mut ids = std::collections::HashSet::new();
    for path in paths {
        let is_node = path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().ends_with(".srnode.ron"));
        if is_node {
            match read_node(&path) {
                Ok(manifest) if ids.insert(manifest.id.clone()) => nodes.push(PluginDefinition {
                    id: manifest.id,
                    name: manifest.name,
                    library: path,
                    category: manifest.category,
                    input_channels: manifest.input_channels,
                    output_channels: manifest.output_channels,
                    runtime: manifest.runtime,
                    stages: manifest.stages,
                    parameters: manifest.parameters,
                }),
                Ok(manifest) => {
                    errors.push(format!("{} · 扩展 ID {} 重复", path.display(), manifest.id))
                }
                Err(error) => errors.push(format!("{} · {error}", path.display())),
            }
        } else {
            match read_effect(&path) {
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
    }
    (effects, nodes, errors)
}

fn text(path: &Path) -> Result<String, String> {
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
    Ok(text)
}

fn read_effect(path: &Path) -> Result<EffectManifest, String> {
    let manifest: EffectManifest = ron::from_str(&text(path)?).map_err(|e| e.to_string())?;
    if manifest.schema != 1
        || !profile::valid_extension(&manifest.id, &manifest.name, &manifest.stages)
    {
        return Err("扩展版本或参数超出支持范围".into());
    }
    Ok(manifest)
}

fn read_node(path: &Path) -> Result<NodeManifest, String> {
    let manifest: NodeManifest = ron::from_str(&text(path)?).map_err(|e| e.to_string())?;
    let definition = PluginDefinition {
        id: manifest.id.clone(),
        name: manifest.name.clone(),
        library: path.to_owned(),
        category: manifest.category,
        input_channels: manifest.input_channels,
        output_channels: manifest.output_channels,
        runtime: manifest.runtime,
        stages: manifest.stages.clone(),
        parameters: manifest.parameters.clone(),
    };
    if manifest.schema != 1 || !definition.valid() {
        return Err("节点扩展版本、端口、适配器或参数超出支持范围".into());
    }
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repository_examples_register_legacy_effect_and_five_node_categories() {
        let (effects, nodes, errors) =
            scan_all(&Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins/examples"));
        assert!(errors.is_empty(), "{errors:?}");
        assert!(
            matches!(effects.as_slice(), [EffectKind::Extension { stages, .. }] if stages.len() == 3)
        );
        let mut categories: Vec<_> = nodes.iter().map(|n| n.category).collect();
        categories.sort_by_key(|category| category.key());
        assert_eq!(
            categories,
            vec![
                PluginCategory::Effects,
                PluginCategory::Inputs,
                PluginCategory::Monitors,
                PluginCategory::Network,
                PluginCategory::Outputs
            ]
        );
    }

    #[test]
    fn invalid_manifests_duplicate_ids_and_unbound_parameters_are_reported() {
        let dir =
            std::env::temp_dir().join(format!("cuttlefish-node-manifests-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let example = include_str!("../../plugins/examples/voice-filter.srnode.ron");
        std::fs::write(dir.join("a.srnode.ron"), example).unwrap();
        std::fs::write(dir.join("b.srnode.ron"), example).unwrap();
        let (_, nodes, errors) = scan_all(&dir);
        assert_eq!(nodes.len(), 1);
        assert!(errors[0].contains("ID") && errors[0].contains("重复"));
        std::fs::remove_file(dir.join("b.srnode.ron")).unwrap();
        for invalid in [
            example.replace("schema: 1", "schema: 2"),
            example.replace("category: effects", "category: inputs"),
            example.replace("output_channels: 2", "output_channels: 33"),
            example.replace("field: \"hz\"", "field: \"missing\""),
            example.replace("value: 90.0", "value: 100.0"),
            example.replace("max: 2000.0", "max: 20000.0"),
            example.replace("runtime: stages", "runtime: unknown"),
            example.replace("schema: 1,", "schema: 1, unexpected: 3,"),
            "x".repeat(32_769),
        ] {
            std::fs::write(dir.join("a.srnode.ron"), invalid).unwrap();
            let (_, nodes, errors) = scan_all(&dir);
            assert!(nodes.is_empty() && errors.len() == 1, "{errors:?}");
        }
        let mut manifest: NodeManifest = ron::from_str(example).unwrap();
        while manifest.parameters.len() <= profile::MAX_PLUGIN_PARAMETERS {
            manifest.parameters.push(manifest.parameters[0].clone());
        }
        let definition = PluginDefinition {
            id: manifest.id,
            name: manifest.name,
            library: dir.join("a.srnode.ron"),
            category: manifest.category,
            input_channels: manifest.input_channels,
            output_channels: manifest.output_channels,
            runtime: manifest.runtime,
            stages: manifest.stages,
            parameters: manifest.parameters,
        };
        assert!(!definition.valid());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
