//! One configuration owner for local clients. Mutations reach the mixer only after
//! their complete candidate configuration has been committed to Boards.ron.

mod asio_ports;
mod backup;
mod edit;
pub(crate) mod effect_presets;
mod history;
mod library;
mod presets;
pub(crate) mod settings;
#[cfg(test)]
mod tests;
mod view;

use crate::config::{self, Boards};
use crate::model::{virtual_io_id, DeviceSlot, Model};
use crate::{audio, runtime, virtual_audio};
use serde::Deserialize;
use serde_json::{json, Value};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

#[cfg(all(windows, feature = "windows-legacy-io"))]
type LegacyInventory = (Vec<audio::DeviceInfo>, Vec<audio::DeviceInfo>);

pub struct Controller {
    model: Model,
    saved: Boards,
    // V2 migration is in-memory until a real save. Keep the unmodified disk
    // value for optimistic concurrency and the byte-for-byte rollback copy.
    pending_v2: Option<Boards>,
    path: PathBuf,
    publish: bool,
    preview: bool,
    runtime: Option<runtime::Service>,
    library: library::Library,
    apps: Vec<virtual_audio::Application>,
    #[cfg(all(windows, feature = "windows-asio"))]
    asio_probe: audio::asio::Probe,
    #[cfg(all(windows, feature = "windows-legacy-io"))]
    legacy_probe: Option<std::sync::mpsc::Receiver<Result<LegacyInventory, String>>>,
    #[cfg(all(windows, feature = "windows-legacy-io"))]
    legacy_inventory: Option<LegacyInventory>,
    history: history::History,
    backups: backup::Backups,
    settings: settings::EngineSettings,
}

impl Controller {
    pub fn open(path: &Path, publish: bool) -> Result<Self, String> {
        Self::load(path, publish, false)
    }

    /// Render the same saved or first-launch model without writing files or starting I/O.
    pub fn preview(path: &Path) -> Result<Self, String> {
        Self::load(path, false, true)
    }

    fn load(path: &Path, publish: bool, preview: bool) -> Result<Self, String> {
        let original = read(path)?;
        let mut model = Model::new();
        Self::refresh_devices(&mut model.available_sources, true);
        Self::refresh_devices(&mut model.available_monitors, false);
        let mut revision = original.as_ref().map_or(0, Boards::revision);
        let mut needs_schema_save = original.as_ref().is_none_or(|boards| boards.clone().apply(&mut model));
        let mut presets = original.as_ref().map_or_else(Vec::new, |boards| boards.presets.clone());
        for preset in &mut presets { needs_schema_save |= preset.migrate_io(&model.devices); }
        let upgraded_apps = !preview && upgrade_applications(&mut model, &mut presets);
        let needs_save = !preview && (original.as_ref().is_none_or(Boards::is_v1) || upgraded_apps);
        let pending_v2 = (!preview && !needs_save && needs_schema_save).then(|| original.clone()).flatten();
        if needs_save {
            revision = next_revision(revision)?;
        }
        let mut saved = Boards::from_model_with_revision(&model, revision);
        saved.presets = presets;
        if let Some(existing) = &original {
            saved.effect_presets.clone_from(&existing.effect_presets);
        }
        if pending_v2.is_some() { saved.validate()?; }
        if needs_save {
            saved.validate()?;
            let _guard = write_guard(path, original.as_ref())?;
            if let Some(previous) = original.as_ref().filter(|_| needs_schema_save) {
                config::backup_legacy(path, previous)
                    .map_err(|e| format!("无法备份旧存档 {}：{e}", path.display()))?;
            }
            save(path, &saved)?;
        }
        let settings = settings::EngineSettings::open(path)?;
        let mut runtime = (!preview).then(|| runtime::Service::new(publish));
        if let Some(r) = &mut runtime {
            r.configure_with_modules(&model, settings.modules());
        }
        let library = library::Library::new(
            settings.extensions_dir(),
            &model.plugin_paths,
            settings.modules(),
        );
        let backups = backup::Backups::open(path)?;
        Ok(Self {
            path: path.into(),
            model,
            saved,
            pending_v2,
            publish,
            preview,
            runtime,
            library,
            apps: vec![],
            #[cfg(all(windows, feature = "windows-asio"))]
            asio_probe: audio::asio::Probe::default(),
            #[cfg(all(windows, feature = "windows-legacy-io"))]
            legacy_probe: None,
            #[cfg(all(windows, feature = "windows-legacy-io"))]
            legacy_inventory: None,
            history: history::History::default(),
            backups,
            settings,
        })
    }

    fn refresh_devices(available: &mut Vec<audio::DeviceInfo>, input: bool) {
        let mut devices = if input { audio::input_devices() } else { audio::output_devices() };
        #[cfg(windows)]
        devices.insert(0, audio::follow_default(&devices, input));
        #[cfg(windows)]
        devices.extend(available.iter().filter(|device| audio::advanced_windows_device(&device.id)).cloned());
        *available = devices;
    }

    /// A successful quit response means the runtime, mixers, streams and HAL worker have joined.
    pub fn stopping(&self) -> bool {
        !self.preview && self.runtime.is_none()
    }

    pub fn request(&mut self, request: Value) -> Result<Value, String> {
        let op: &str = field(&request, "op")?;
        let revision = self.saved.revision();
        match op {
            "status" => return Ok(self.status()),
            "settings.status" => return Ok(self.settings.json()),
            "backup.status" => return Ok(self.backups.status()),
            "backup.inspect" => return self.backups.inspect(field(&request, "path")?),
            "sync" => {
                let id = optional::<u64>(&request, "profile_id")?.unwrap_or(self.model.id);
                let profile = self
                    .model
                    .profiles
                    .iter()
                    .find(|p| p.id == id)
                    .ok_or("方案不存在。")?;
                let changed = optional::<u64>(&request, "revision")? != Some(revision);
                let snapshot = self
                    .runtime
                    .as_ref()
                    .map(runtime::Service::snapshot)
                    .unwrap_or_default();
                return Ok(
                    json!({"revision":revision,"state":changed.then(|| self.status()),
                    "telemetry":view::telemetry(profile,&self.model.devices,&snapshot,self.publish && self.settings.modules().virtual_devices,self.settings.modules())}),
                );
            }
            "io.list" => {
                Self::refresh_devices(&mut self.model.available_sources, true);
                Self::refresh_devices(&mut self.model.available_monitors, false);
                #[cfg(all(windows, feature = "windows-asio"))]
                let asio_drivers = Some(audio::asio::drivers());
                #[cfg(not(all(windows, feature = "windows-asio")))]
                let asio_drivers: Option<Vec<()>> = None;
                let modules = self.settings.modules().clone();
                let applications = if modules.capture {
                    self.refresh_applications()
                } else {
                    self.apps.clear();
                    Vec::new()
                };
                let media = if modules.media {
                    Some(audio::media::capabilities_with_dir(self.settings.recordings_dir()))
                } else {
                    None
                };
                return Ok(json!({
                    "inputs": self.model.available_sources.iter().filter(|device| !audio::advanced_windows_device(&device.id)).collect::<Vec<_>>(),
                    "outputs": self.model.available_monitors.iter().filter(|device| !audio::advanced_windows_device(&device.id)).collect::<Vec<_>>(),
                    "asio_drivers": asio_drivers,
                    "legacy_io": cfg!(all(windows, feature = "windows-legacy-io")),
                    "virtual_devices": self.devices(),
                    "system_capture": modules.capture && virtual_audio::system_capture_available(),
                    "media": media,
                    "applications": applications,
                    "application_capture_error": if modules.capture { virtual_audio::application_capture_error() } else { None },
                }));
            }
            "io.applications" => {
                if !self.settings.modules().capture {
                    self.apps.clear();
                    return Ok(json!({
                        "applications": [],
                        "application_capture_error": null,
                    }));
                }
                return Ok(json!({
                    "applications": self.refresh_applications(),
                    "application_capture_error": virtual_audio::application_capture_error(),
                }));
            }
            "application.resolve" => {
                let uid = virtual_audio::application_resolve(field(&request, "uid")?)?;
                return Ok(json!({"uid": uid}));
            }
            "plugins.list" => {
                self.library.poll(&self.model.plugin_paths);
                return Ok(self.library.json());
            }
            _ if self.preview => return Err("截图预览为只读模式。".into()),
            _ if self.stopping() => return Err("引擎已停止。".into()),
            #[cfg(all(windows, feature = "windows-legacy-io"))]
            "io.legacy" => return self.legacy_devices(optional(&request, "refresh")?.unwrap_or(false)),
            #[cfg(all(windows, feature = "windows-asio"))]
            "io.asio" => {
                let uid = field(&request, "uid")?;
                let Some(formats) = self.asio_probe.poll(uid)? else { return Ok(json!({"busy": true})); };
                for (available, format) in [(&mut self.model.available_sources, &formats.input), (&mut self.model.available_monitors, &formats.output)] {
                    available.retain(|device| device.id != uid);
                    available.extend(format.clone());
                }
                return Ok(json!({"busy": false, "input": formats.input, "output": formats.output, "channel_names": formats.channel_names}));
            }
            "settings.configure" => {
                let extensions_dir = request
                    .get("extensions_dir")
                    .map(|value| {
                        Option::<String>::deserialize(value)
                            .map_err(|e| format!("字段 extensions_dir 无效：{e}"))
                    })
                    .transpose()?;
                let recordings_dir = request
                    .get("recordings_dir")
                    .map(|value| {
                        Option::<String>::deserialize(value)
                            .map_err(|e| format!("字段 recordings_dir 无效：{e}"))
                    })
                    .transpose()?;
                let (extensions_changed, value) =
                    self.settings.configure_directories(extensions_dir, recordings_dir)?;
                if extensions_changed {
                    self.library.set_extensions_dir(self.settings.extensions_dir());
                    self.library.scan(&self.model.plugin_paths, self.settings.modules());
                }
                return Ok(value);
            }
            "modules.configure" => {
                let id: &str = field(&request, "module")?;
                let enabled: bool = field(&request, "enabled")?;
                let before = self.settings.modules().clone();
                let value = self.settings.configure_module(id, enabled)?;
                let after = self.settings.modules().clone();
                self.library.set_modules(&after);
                if before.vst3_host != after.vst3_host
                    || before.clap_host != after.clap_host
                    || before.au_host != after.au_host
                    || before.local_extensions != after.local_extensions
                {
                    self.library.scan(&self.model.plugin_paths, &after);
                }
                if let Some(runtime) = &mut self.runtime {
                    runtime.configure_with_modules(&self.model, &after);
                }
                return Ok(value);
            }
            "backup.configure" => {
                return self.backups.configure(
                    field(&request, "directory")?,
                    field(&request, "automatic")?,
                    field(&request, "keep")?,
                );
            }
            "backup.create" => {
                let path = self.backups.create(&self.saved, backup::Kind::Manual)?;
                return Ok(json!({"path":settings::display_path(&path),"status":self.backups.status()}));
            }
            "backup.restore" => return self.restore_backup(&request),
            "application.volume" => {
                let uid = field(&request, "uid")?;
                let volume = optional(&request, "volume")?;
                let muted = optional(&request, "muted")?;
                let state = virtual_audio::application_volume(uid, volume, muted)?;
                return Ok(json!(state));
            }
            "device.volume" => {
                let p=self.model.profiles.iter().find(|p|Some(p.id)==request["id"].as_u64()).ok_or("方案不存在。")?;
                let node = view::resolve_node(p,field(&request,"node")?)?;
                if p.pending.contains(&node) { return Err("请先选择实体设备。".into()); }
                let (uid,input) = match (node, p.device_slot(node)) {
                    (crate::profile::Node::Source(i), Some(DeviceSlot::Input)) => (&p.sources[i].id,true),
                    (crate::profile::Node::Monitor(i), Some(DeviceSlot::Output)) => (&p.monitors[i].id,false),
                    (crate::profile::Node::Plugin(id), Some(slot @ (DeviceSlot::Input | DeviceSlot::Output))) => {
                        let plugin = p.plugins.iter().find(|plugin| plugin.id == id).unwrap();
                        match &plugin.target {
                            Some(crate::profile::PluginTarget::Device { uid }) => (uid, matches!(slot, DeviceSlot::Input)),
                            Some(crate::profile::PluginTarget::Virtual { .. }) => return Err("虚拟设备请使用节点增益。".into()),
                            _ => return Err("请先选择实体设备。".into()),
                        }
                    }
                    _ => return Err("请选择实体设备。".into()),
                };
                if virtual_io_id(uid).is_some() { return Err("虚拟设备请使用节点增益。".into()); }
                let value = optional::<f32>(&request,"volume")?;
                if value.is_some_and(|v| !(0.0..=1.0).contains(&v)) { return Err("系统设备音量必须在 0–1 之间。".into()); }
                return Ok(match virtual_audio::device_volume(uid,input,value)? { Some((v,w))=>json!({"value":v,"writable":w}), None=>json!({"value":null,"writable":false}) });
            }
            "effect.parameters" => {
                let id: u64 = field(&request, "id")?;
                let p = self.model.profiles.iter().find(|p| p.id == id).ok_or("方案不存在。")?;
                let effect = presets::effect(p, &request)?;
                match &effect.kind {
                    crate::profile::EffectKind::Vst3 { .. } | crate::profile::EffectKind::Hosted {..} => return self.library.parameters(&effect.kind, effect.channels, p.sample_rate),
                    _ => return Err("请选择原生插件节点。".into()),
                }
            }
            "plugins.scan" | "plugins.probe" => {
                self.library.poll(&self.model.plugin_paths);
                if op == "plugins.scan" {
                    self.library.scan(&self.model.plugin_paths, self.settings.modules());
                } else {
                    self.library.probe(field(&request, "plugin_id")?)?;
                }
                return Ok(self.library.json());
            }
            _ => {}
        }

        let quit = op == "quit";
        let expected = if matches!(op, "quit" | "profile.start" | "profile.stop") {
            optional(&request, "expected_revision")?.unwrap_or(revision)
        } else {
            field(&request, "expected_revision")?
        };
        if expected != revision {
            return Err(format!(
                "修订号冲突：请求为 {expected}，引擎为 {revision}。请刷新后重试。"
            ));
        }
        let mut next = self.model.clone();
        let mut presets = self.saved.presets.clone();
        let mut effect_presets = self.saved.effect_presets.clone();
        if matches!(op, "history.undo" | "history.redo") {
            let id = optional(&request, "id")?.unwrap_or(self.model.id);
            self.history.restore(op, id, &mut next)?;
        } else if matches!(op, "preset.save" | "preset.delete" | "preset.create") {
            presets::edit(&mut presets, &mut next, op, &request, &self.apps)?;
        } else if op.starts_with("effect.preset.") {
            self.library.poll(&self.model.plugin_paths);
            effect_presets::edit(&mut effect_presets, &mut next, op, &request, &self.library)?;
        } else if quit {
            for p in &mut next.profiles {
                p.enabled = false;
            }
        } else {
            if matches!(op, "effect.add" | "plugin.add") {
                self.library.poll(&self.model.plugin_paths);
            }
            edit::apply(&mut next, op, &request, &self.library, &self.apps, self.runtime.as_ref(), &self.settings)?;
        }
        for profile in &next.profiles { profile.check_bus_io()?; }
        let mut boards = Boards::from_model_with_revision(&next, revision);
        boards.presets = presets;
        boards.effect_presets = effect_presets;
        boards.validate()?;
        let changed = boards != self.saved;
        if quit && !changed && self.pending_v2.is_some() {
            // A stopped, untouched legacy store can be closed without conversion.
            drop(self.runtime.take());
            return Ok(self.status());
        }
        if changed || quit {
            let _guard = self.guard_save()?;
            boards.set_revision(next_revision(revision)?);
            if changed {
                self.backups.automatic(&self.saved);
            }
            save(&self.path, &boards)?;
            self.pending_v2 = None;
            self.history.committed(op, &self.model, &next);
            let rescan = self.model.plugin_paths != next.plugin_paths;
            self.model = next;
            self.saved = boards;
            if quit {
                // Service::drop sends Stop and joins its owner before this call returns.
                drop(self.runtime.take());
            } else if let Some(r) = &mut self.runtime {
                r.configure_with_modules(&self.model, self.settings.modules());
            }
            if rescan {
                self.library.scan(&self.model.plugin_paths, self.settings.modules());
            }
        }
        Ok(self.status())
    }

    fn guard_save(&self) -> Result<WriteGuard, String> {
        let guard = write_guard(&self.path, Some(self.pending_v2.as_ref().unwrap_or(&self.saved)))?;
        if let Some(previous) = &self.pending_v2 {
            config::backup_legacy(&self.path, previous)
                .map_err(|e| format!("无法备份旧存档 {}：{e}", self.path.display()))?;
        }
        Ok(guard)
    }

    fn restore_backup(&mut self, request: &Value) -> Result<Value, String> {
        let expected: u64 = field(request, "expected_revision")?;
        let revision = self.saved.revision();
        if expected != revision {
            return Err(format!(
                "修订号冲突：请求为 {expected}，引擎为 {revision}。请刷新后重试。"
            ));
        }
        let mut boards = self.backups.candidate(field(request, "token")?)?;
        boards.stop_for_restore();
        boards.set_revision(next_revision(revision)?);
        boards.validate()?;
        let mut next = self.model.clone();
        boards.clone().apply(&mut next);
        next.selection = None;
        let _guard = self.guard_save()?;
        let safety = self.backups.create(&self.saved, backup::Kind::Safety)?;
        self.backups.automatic(&self.saved);
        save(&self.path, &boards)?;
        self.pending_v2 = None;
        self.model = next;
        self.saved = boards;
        self.history = history::History::default();
        if let Some(runtime) = &mut self.runtime {
            runtime.configure_with_modules(&self.model, self.settings.modules());
        }
        self.library = library::Library::new(
            self.settings.extensions_dir(),
            &self.model.plugin_paths,
            self.settings.modules(),
        );
        self.backups.clear_candidate();
        let mut status = self.status();
        status["safety_backup"] = json!(safety);
        Ok(status)
    }

    fn status(&self) -> Value {
        #[cfg(windows)]
        let windows_backend = Some(virtual_audio::Publisher::configured_backend());
        #[cfg(not(windows))]
        let windows_backend = None::<&str>;
        let plugin_paths: Vec<String> = self
            .model
            .plugin_paths
            .iter()
            .map(|p| settings::display_path(p))
            .collect();
        json!({"revision":self.saved.revision(),"pid":std::process::id(),"active_id":self.model.id,
            "profiles":self.model.profiles.iter().map(view::profile).collect::<Vec<_>>(),"devices":self.devices(),
            "publish":self.publish && self.settings.modules().virtual_devices,"windows_virtual_backend":windows_backend,"config_path":settings::display_path(&self.path),"plugin_paths":plugin_paths,"extensions_dir":settings::display_path(&self.library.extensions_dir),
            "recordings_dir":self.settings.recordings_dir().as_deref().map(settings::display_path),
            "modules":self.settings.modules(),
            "history":self.history.status(self.model.id), "presets":self.saved.presets.iter().map(|p| &p.name).collect::<Vec<_>>(),
            "effect_presets":effect_presets::list(&self.saved.effect_presets)})
    }

    fn refresh_applications(&mut self) -> Vec<Value> {
        self.apps = virtual_audio::applications();
        self.apps.iter().map(|app| json!({"id": app.id, "name": app.name, "icon": app.icon})).collect()
    }

    #[cfg(all(windows, feature = "windows-legacy-io"))]
    fn legacy_devices(&mut self, refresh: bool) -> Result<Value, String> {
        use std::sync::mpsc::{self, TryRecvError};
        if let Some(probe) = &self.legacy_probe {
            let result = match probe.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return Ok(json!({"busy": true})),
                Err(TryRecvError::Disconnected) => Err("KS 和 MME 设备探测已退出。".to_owned()),
            };
            self.legacy_probe = None;
            let devices = result?;
            for (available, devices) in [
                (&mut self.model.available_sources, &devices.0),
                (&mut self.model.available_monitors, &devices.1),
            ] {
                available.retain(|device| !audio::legacy_windows_device(&device.id));
                available.extend(devices.iter().cloned());
            }
            self.legacy_inventory = Some(devices);
        } else if refresh || self.legacy_inventory.is_none() {
            let (send, receive) = mpsc::channel();
            std::thread::Builder::new().name("legacy-io-probe".into()).spawn(move || {
                let _ = send.send(audio::legacy_io::devices());
            }).map_err(|error| error.to_string())?;
            self.legacy_probe = Some(receive);
            return Ok(json!({"busy": true}));
        }
        let (inputs, outputs) = self.legacy_inventory.as_ref().unwrap();
        Ok(json!({"busy": false, "inputs": inputs, "outputs": outputs}))
    }

    fn devices(&self) -> Vec<Value> {
        self.model.devices.iter().map(|device| {
            let mut item = json!(device);
            if cfg!(any(target_os = "macos", target_os = "linux", windows)) { item["io_uid"] = device.io_uid().into(); }
            item
        }).collect()
    }
}

fn upgrade_applications(model: &mut Model, presets: &mut [crate::model::Profile]) -> bool {
    if !cfg!(windows) {
        return false;
    }
    use crate::model::SourceKind;
    use crate::profile::{Node, PluginTarget};
    use std::collections::HashMap;

    let mut verified = HashMap::new();
    let mut changed = false;
    for profile in model.profiles.iter_mut().chain(presets) {
        let pending = &profile.pending;
        let sources = profile.sources.iter_mut().enumerate().filter_map(|(index, source)| {
            (source.kind == SourceKind::Application && !pending.contains(&Node::Source(index)))
                .then_some(&mut source.id)
        });
        let plugins = profile.plugins.iter_mut().filter_map(|plugin| match &mut plugin.target {
            Some(PluginTarget::Application { id }) => Some(id),
            _ => None,
        });
        let candidates: Vec<_> = sources.chain(plugins).map(|uid| {
            let upgrade = if uid.starts_with("wasapi-process:") {
                verified.entry(uid.clone()).or_insert_with(|| virtual_audio::application_resolve(uid).ok()).clone()
            } else {
                None
            };
            (uid, upgrade)
        }).collect();
        let mut counts = HashMap::new();
        for (uid, upgrade) in &candidates {
            *counts.entry(upgrade.as_ref().unwrap_or(uid).clone()).or_insert(0) += 1;
        }
        for (uid, upgrade) in candidates {
            if let Some(stable) = upgrade.filter(|id| counts[id] == 1) {
                *uid = stable;
                changed = true;
            }
        }
    }
    changed
}

fn next_revision(current: u64) -> Result<u64, String> {
    current
        .checked_add(1)
        .filter(|r| *r <= (1 << 53) - 1)
        .ok_or_else(|| "修订号已达到 JSON 安全整数上限。".into())
}

fn read(path: &Path) -> Result<Option<Boards>, String> {
    Boards::load(path).map_err(|e| format!("无法读取存档 {}：{e}", path.display()))
}

fn save(path: &Path, boards: &Boards) -> Result<(), String> {
    boards
        .save(path)
        .map_err(|e| format!("无法保存存档 {}：{e}", path.display()))
}

// Lock a stable sibling, not the file replaced by atomic rename. The OS releases
// this lock on process death; an old empty lock file never blocks recovery.
struct WriteGuard(File);

impl Drop for WriteGuard {
    fn drop(&mut self) {
        // A codec subprocess can briefly inherit the descriptor between fork and exec.
        // Release the transaction's lock even if another reference is still open.
        let _ = self.0.unlock();
    }
}

fn write_guard(path: &Path, expected: Option<&Boards>) -> Result<WriteGuard, String> {
    if let Some(dir) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("无法创建存档目录 {}：{e}", dir.display()))?;
    }
    let mut name = path.as_os_str().to_owned();
    name.push(".write-lock");
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(name)
        .map_err(|e| format!("无法锁定存档 {}：{e}", path.display()))?;
    lock.try_lock()
        .map_err(|e| format!("无法取得存档写入锁 {}：{e}", path.display()))?;
    let guard = WriteGuard(lock);
    if read(path)?.as_ref() != expected {
        return Err(format!(
            "存档 {} 已被其他写入者更改，请重新载入。",
            path.display()
        ));
    }
    Ok(guard)
}

fn field<'a, T: Deserialize<'a>>(obj: &'a Value, key: &str) -> Result<T, String> {
    optional(obj, key)?.ok_or_else(|| format!("请求缺少字段 {key}。"))
}

fn optional<'a, T: Deserialize<'a>>(obj: &'a Value, key: &str) -> Result<Option<T>, String> {
    obj.get(key)
        .map(|v| T::deserialize(v).map_err(|e| format!("字段 {key} 无效：{e}")))
        .transpose()
}
