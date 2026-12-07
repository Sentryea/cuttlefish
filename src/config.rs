use crate::model::{self, Model, Profile, VirtualDevice, MAX_CHANNELS, MAX_DEVICES, MAX_PROFILES};
use crate::profile::{self, MAX_EFFECTS};
use crate::virtual_audio::Format;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Boards {
    version: u32,
    #[serde(default)]
    revision: u64,
    #[serde(alias = "devices")]
    profiles: Vec<Profile>,
    #[serde(default)]
    virtual_devices: Vec<VirtualDevice>,
    #[serde(default)]
    plugin_paths: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) presets: Vec<Profile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) effect_presets: Vec<crate::control::effect_presets::EffectPreset>,
    active_id: u64,
    next_id: u64,
}

pub fn path() -> Result<PathBuf, String> {
    let base = crate::platform::config_root().ok_or("找不到用户配置目录，请指定 --config。")?;
    default_store(&base).map_err(|e| format!("{}：{e}", base.display()))
}

fn default_store(base: &Path) -> io::Result<PathBuf> {
    let current = base.join("cuttlefish/Boards.ron");
    let legacy = base.join("SoundRouter");
    if !current.try_exists()? && (legacy.join("Boards.ron").try_exists()? || legacy.join("Extensions").try_exists()?) {
        // Keep a single writer, the existing backups and the adjacent extension library.
        return Ok(legacy.join("Boards.ron"));
    }
    Ok(current)
}

impl Boards {
    pub fn from_model(model: &Model) -> Self {
        Self::from_model_with_revision(model, 0)
    }

    pub fn from_model_with_revision(model: &Model, revision: u64) -> Self {
        Self {
            version: 2,
            revision,
            profiles: model.profiles.clone(),
            virtual_devices: model.devices.clone(),
            plugin_paths: model.plugin_paths.clone(),
            presets: Vec::new(),
            effect_presets: Vec::new(),
            active_id: model.id,
            next_id: model.next_id,
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn set_revision(&mut self, revision: u64) {
        self.revision = revision;
    }

    pub fn apply(mut self, model: &mut Model) -> bool {
        let legacy = self.version == 1;
        if legacy {
            self.virtual_devices = self
                .profiles
                .iter_mut()
                .map(|profile| {
                    profile.device_id = Some(profile.id);
                    profile.bus_present = true;
                    VirtualDevice {
                        id: profile.id,
                        name: profile.name.clone(),
                        enabled: profile.enabled,
                        channels: profile.out_channels,
                        format: Format::default(),
                    }
                })
                .collect();
        }
        model.active = self
            .profiles
            .iter()
            .position(|profile| profile.id == self.active_id)
            .unwrap_or(0);
        model.profiles = self.profiles;
        model.devices = self.virtual_devices;
        model.plugin_paths = self.plugin_paths;
        model.next_id = self.next_id;
        legacy
    }

    pub fn load(path: &Path) -> Result<Option<Self>, String> {
        let data = match std::fs::read_to_string(path) {
            Ok(data) => data,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        Self::parse(&data).map(Some)
    }

    pub(crate) fn parse(data: &str) -> Result<Self, String> {
        let boards: Self = ron::from_str(data).map_err(|error| error.to_string())?;
        boards.validate()?;
        Ok(boards)
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        if !self.valid() {
            return Err("存档版本不受支持，或接线与设备配置无效。".to_owned());
        }
        Ok(())
    }

    pub(crate) fn to_ron(&self) -> Result<String, String> {
        ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default())
            .map_err(|error| error.to_string())
    }

    /// Restoring a patch must never arm a recorder, including recorders in presets.
    pub(crate) fn stop_for_restore(&mut self) {
        for profile in self.profiles.iter_mut().chain(&mut self.presets) {
            profile.enabled = false;
            for monitor in &mut profile.monitors {
                if profile.recorders.contains_key(&monitor.id) {
                    monitor.enabled = false;
                }
            }
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let text = self.to_ron()?;
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
        let result = (|| -> io::Result<()> {
            let mut file = std::fs::File::create(&temporary)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            std::fs::rename(&temporary, path)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        result.map_err(|error| error.to_string())
    }

    fn valid(&self) -> bool {
        if !matches!(self.version, 1 | 2)
            || self.profiles.is_empty()
            || self.profiles.len()
                > if self.version == 1 {
                    MAX_DEVICES
                } else {
                    MAX_PROFILES
                }
            || self.virtual_devices.len() > MAX_DEVICES
        {
            return false;
        }
        let id_valid = |id| id > 0 && id < self.next_id;
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        if !self.virtual_devices.iter().all(|device| {
            id_valid(device.id)
                && ids.insert(device.id)
                && model::checked_name(&device.name).is_ok()
                && names.insert(&device.name)
                && (1..=MAX_CHANNELS).contains(&device.channels)
                && device.format.valid()
        }) {
            return false;
        }
        ids.clear();
        names.clear();
        let mut running_devices = HashSet::new();
        let mut preset_names = HashSet::new();
        self.presets.len() <= MAX_PROFILES
            && crate::control::effect_presets::valid(&self.effect_presets)
            && self.presets.iter().all(|p| {
                !p.enabled
                    && p.device_id.is_none()
                    && model::checked_name(&p.name).is_ok()
                    && preset_names.insert(&p.name)
                    && p.plugins.iter().all(|plugin| id_valid(plugin.id))
                    && valid_graph(p)
            })
            && self.profiles.iter().any(|p| p.id == self.active_id)
            && self.profiles.iter().all(|profile| {
                id_valid(profile.id)
                    && ids.insert(profile.id)
                    && model::checked_name(&profile.name).is_ok()
                    && names.insert(&profile.name)
                    && profile.plugins.iter().all(|plugin| id_valid(plugin.id))
                    && valid_graph(profile)
                    && profile.device_id.is_none_or(|id| {
                        self.virtual_devices
                            .iter()
                            .any(|d| d.id == id && d.channels == profile.out_channels)
                            && (!profile.enabled || running_devices.insert(id))
                    })
            })
    }
}

fn valid_graph(profile: &Profile) -> bool {
    let mut effects = HashSet::new();
    let mut plugins = HashSet::new();
    let mut placements = HashSet::new();
    let mut pending = HashSet::new();
    let gain = model::valid_gain;
    model::valid_rate(profile.sample_rate) && profile.valid_media() && profile.check_bus_io().is_ok()
        && (profile.bus_present || profile.device_id.is_none())
        && profile.pending.iter().all(|&node| profile.device_slot(node).is_some() && pending.insert(node))
        && gain(profile.volume)
        && (1..=MAX_CHANNELS).contains(&profile.out_channels)
        && profile.out_names.len() == profile.out_channels
        && profile.sources.iter().all(|source| {
            source.channels > 0
                && gain(source.volume)
                && (source.kind != model::SourceKind::PassThru
                    || source.channels == profile.out_channels)
        })
        && profile
            .monitors
            .iter()
            .all(|monitor| monitor.channels > 0 && gain(monitor.volume))
        && profile.effects.len() <= MAX_EFFECTS
        && profile.effects.iter().all(|effect| {
            effect.id != 0 && effects.insert(effect.id) && effect.kind.valid_width(effect.channels)
        })
        && profile.plugins.len() <= profile::MAX_NODE_PLUGINS
        && profile.plugins.iter().all(|plugin| plugin.valid() && plugins.insert(plugin.id))
        && profile.placements.iter().all(|p| {
            profile.contains_node(p.node)
                && placements.insert(p.node)
                && p.x.is_finite()
                && p.y.is_finite()
        })
        && profile.wires.iter().enumerate().all(|(i, wire)| {
            wire.from.sends()
                && !wire.to.sends()
                && wire.from.node() != wire.to.node()
                && profile.valid_endpoint(wire.from)
                && profile.valid_endpoint(wire.to)
                && !profile.wires[..i].contains(wire)
        })
        && profile::execution_order_with_plugins(&profile.effects, &profile.plugins, &profile.wires).is_some()
}

pub fn backup_legacy(path: &Path) -> io::Result<PathBuf> {
    let bytes = std::fs::read(path)?;
    for index in 0.. {
        let suffix = if index == 0 {
            "v1.ron".to_owned()
        } else {
            format!("v1.{index}.ron")
        };
        let backup = path.with_extension(suffix);
        let mut file = match std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&backup)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        if let Err(error) = file.write_all(&bytes).and_then(|_| file.sync_all()) {
            drop(file);
            let _ = std::fs::remove_file(&backup);
            return Err(error);
        }
        return Ok(backup);
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{EffectKind, Node, Stage};

    #[test]
    fn new_installs_use_cuttlefish_and_old_libraries_stay_in_place() {
        let root = std::env::temp_dir().join(format!("cuttlefish-config-root-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let current = root.join("cuttlefish/Boards.ron");
        let legacy = root.join("SoundRouter/Boards.ron");
        assert_eq!(default_store(&root).unwrap(), current);
        std::fs::create_dir_all(root.join("SoundRouter/Extensions")).unwrap();
        assert_eq!(default_store(&root).unwrap(), legacy);
        std::fs::write(&legacy, "existing store").unwrap();
        assert_eq!(default_store(&root).unwrap(), legacy);
        std::fs::create_dir(root.join("cuttlefish")).unwrap();
        std::fs::write(&current, "selected store").unwrap();
        assert_eq!(default_store(&root).unwrap(), current);
        assert_eq!(std::fs::read_to_string(&legacy).unwrap(), "existing store");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_board_keeps_endpoint_identity_and_can_switch_saved_profiles() {
        let legacy = r#"(
            version: 1,
            devices: [(
                id: 7, name: "Conference", enabled: true, volume: 0.75, muted: false,
                sources: [(name: "Pass-Thru", id: "", kind: PassThru, enabled: true,
                    channels: 1, volume: 1.0, muted: false, options_open: false, format: "Virtual")],
                monitors: [], out_channels: 1, out_names: ["Voice"],
                wires: [(from: Source(device: 0, channel: 0), to: OutputIn(channel: 0))],
            )],
            active_id: 7, next_id: 12, show_monitors: true,
        )"#;
        let mut model = Model::new();
        assert!(Boards::parse(legacy).unwrap().apply(&mut model));
        assert_eq!(model.devices[0].id, 7);
        assert_eq!(model.devices[0].format, Format::default());
        assert_eq!(model.device_id, Some(7));
        assert_eq!(model.out_names, ["Voice"]);
        assert!(model.add_profile(true));
        model.rename_profile("清理人声").unwrap();
        let effect = model
            .add_effect(EffectKind::Builtin(Stage::HighPass { hz: 85.0 }), 1, true)
            .unwrap();
        model.set_position(Node::Effect(effect), 235.0, 46.0);
        model.set_running(true);
        assert!(!model.profiles[0].enabled);
        assert_eq!(model.wires.len(), 2);
        let path =
            std::env::temp_dir().join(format!("soundrouter-profiles-{}.ron", std::process::id()));
        Boards::from_model(&model).save(&path).unwrap();
        let mut reopened = Model::new();
        assert!(!Boards::load(&path).unwrap().unwrap().apply(&mut reopened));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(reopened.profiles, model.profiles);
        assert_eq!(reopened.name, "清理人声");
        assert_eq!(reopened.devices, model.devices);
        reopened.select_profile(0);
        assert_eq!((reopened.id, reopened.wires.len()), (7, 1));
    }
}
