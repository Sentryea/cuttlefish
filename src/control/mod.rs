//! One configuration owner for local clients. Mutations reach the mixer only after
//! their complete candidate configuration has been committed to Boards.ron.

mod backup;
mod edit;
pub(crate) mod effect_presets;
mod history;
mod library;
mod presets;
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

pub struct Controller {
    model: Model,
    saved: Boards,
    path: PathBuf,
    publish: bool,
    preview: bool,
    runtime: Option<runtime::Service>,
    library: library::Library,
    apps: Vec<virtual_audio::Application>,
    history: history::History,
    backups: backup::Backups,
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
        model.available_sources = audio::input_devices();
        model.available_monitors = audio::output_devices();
        let mut revision = original.as_ref().map_or(0, Boards::revision);
        let needs_save = original.as_ref().is_none_or(|boards| boards.clone().apply(&mut model));
        if needs_save && !preview {
            revision = next_revision(revision)?;
        }
        let mut saved = Boards::from_model_with_revision(&model, revision);
        if let Some(existing) = &original {
            saved.presets.clone_from(&existing.presets);
            saved.effect_presets.clone_from(&existing.effect_presets);
        }
        if needs_save && !preview {
            let _guard = write_guard(path, original.as_ref())?;
            if original.is_some() {
                config::backup_legacy(path)
                    .map_err(|e| format!("无法备份旧存档 {}：{e}", path.display()))?;
            }
            save(path, &saved)?;
        }
        let mut runtime = (!preview).then(|| runtime::Service::new(publish));
        if let Some(r) = &mut runtime {
            r.configure(&model);
        }
        let library = library::Library::new(
            path.parent().unwrap_or(Path::new(".")).join("Extensions"),
            &model.plugin_paths,
        );
        let backups = backup::Backups::open(path)?;
        Ok(Self {
            path: path.into(),
            model,
            saved,
            publish,
            preview,
            runtime,
            library,
            apps: vec![],
            history: history::History::default(),
            backups,
        })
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
                    "telemetry":view::telemetry(profile,&self.model.devices,&snapshot,self.publish)}),
                );
            }
            "io.list" => {
                self.model.available_sources = audio::input_devices();
                self.model.available_monitors = audio::output_devices();
                self.apps = virtual_audio::applications();
                return Ok(
                    json!({"inputs":self.model.available_sources,"outputs":self.model.available_monitors,"virtual_devices":self.devices(),
                    "system_capture":virtual_audio::system_capture_available(),"media":audio::media::capabilities(),"applications":self.apps.iter().map(|a| json!({"id":a.id,"name":a.name,"icon":a.icon})).collect::<Vec<_>>()}),
                );
            }
            "plugins.list" => {
                self.library.poll(&self.model.plugin_paths);
                return Ok(self.library.json());
            }
            _ if self.preview => return Err("截图预览为只读模式。".into()),
            _ if self.stopping() => return Err("引擎已停止。".into()),
            "backup.configure" => {
                return self.backups.configure(
                    field(&request, "directory")?,
                    field(&request, "automatic")?,
                    field(&request, "keep")?,
                );
            }
            "backup.create" => {
                let path = self.backups.create(&self.saved, backup::Kind::Manual)?;
                return Ok(json!({"path":path,"status":self.backups.status()}));
            }
            "backup.restore" => return self.restore_backup(&request),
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
                    self.library.scan(&self.model.plugin_paths);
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
            edit::apply(&mut next, op, &request, &self.library, &self.apps)?;
        }
        for profile in &next.profiles { profile.check_bus_io()?; }
        let mut boards = Boards::from_model_with_revision(&next, revision);
        boards.presets = presets;
        boards.effect_presets = effect_presets;
        boards.validate()?;
        let changed = boards != self.saved;
        if changed || quit {
            let _guard = write_guard(&self.path, Some(&self.saved))?;
            boards.set_revision(next_revision(revision)?);
            if changed {
                self.backups.automatic(&self.saved);
            }
            save(&self.path, &boards)?;
            self.history.committed(op, &self.model, &next);
            let rescan = self.model.plugin_paths != next.plugin_paths;
            self.model = next;
            self.saved = boards;
            if quit {
                // Service::drop sends Stop and joins its owner before this call returns.
                drop(self.runtime.take());
            } else if let Some(r) = &mut self.runtime {
                r.configure(&self.model);
            }
            if rescan {
                self.library.scan(&self.model.plugin_paths);
            }
        }
        Ok(self.status())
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
        let _guard = write_guard(&self.path, Some(&self.saved))?;
        let safety = self.backups.create(&self.saved, backup::Kind::Safety)?;
        self.backups.automatic(&self.saved);
        save(&self.path, &boards)?;
        self.model = next;
        self.saved = boards;
        self.history = history::History::default();
        if let Some(runtime) = &mut self.runtime {
            runtime.configure(&self.model);
        }
        self.library = library::Library::new(
            self.path.parent().unwrap_or(Path::new(".")).join("Extensions"),
            &self.model.plugin_paths,
        );
        self.backups.clear_candidate();
        let mut status = self.status();
        status["safety_backup"] = json!(safety);
        Ok(status)
    }

    fn status(&self) -> Value {
        #[cfg(windows)]
        let windows_backend = self.publish.then(virtual_audio::Publisher::configured_backend);
        #[cfg(not(windows))]
        let windows_backend = None::<&str>;
        json!({"revision":self.saved.revision(),"pid":std::process::id(),"active_id":self.model.id,
            "profiles":self.model.profiles.iter().map(view::profile).collect::<Vec<_>>(),"devices":self.devices(),
            "publish":self.publish,"windows_virtual_backend":windows_backend,"config_path":self.path.to_string_lossy(),"plugin_paths":self.model.plugin_paths,"extensions_dir":self.library.extensions_dir.to_string_lossy(),
            "history":self.history.status(self.model.id), "presets":self.saved.presets.iter().map(|p| &p.name).collect::<Vec<_>>(),
            "effect_presets":effect_presets::list(&self.saved.effect_presets)})
    }

    fn devices(&self) -> Vec<Value> {
        self.model.devices.iter().map(|device| {
            let mut item = json!(device);
            if cfg!(any(target_os = "macos", target_os = "linux", windows)) { item["io_uid"] = device.io_uid().into(); }
            item
        }).collect()
    }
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
