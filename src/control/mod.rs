//! One configuration owner for local clients. Mutations reach the mixer only after
//! their complete candidate configuration has been committed to Boards.ron.

mod edit;
mod library;
#[cfg(test)]
mod tests;
mod view;

use crate::config::{self, Boards};
use crate::model::{Model, START_MONITOR_VOLUME};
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
        let needs_save = if let Some(boards) = &original {
            boards.clone().apply(&mut model)
        } else {
            if let Some(input) = model.available_sources.first().cloned() {
                model.add_source(&input, false);
            }
            model.add_passthru();
            if let Some(output) = model.available_monitors.first().cloned() {
                model.add_monitor(&output, START_MONITOR_VOLUME, true);
            }
            true
        };
        if needs_save && !preview {
            revision = next_revision(revision)?;
        }
        let saved = Boards::from_model_with_revision(&model, revision);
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
        Ok(Self {
            path: path.into(),
            model,
            saved,
            publish,
            preview,
            runtime,
            library,
            apps: vec![],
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
                    json!({"inputs":self.model.available_sources,"outputs":self.model.available_monitors,
                    "applications":self.apps.iter().map(|a| json!({"id":a.id,"name":a.name})).collect::<Vec<_>>()}),
                );
            }
            "plugins.list" => {
                self.library.poll(&self.model.plugin_paths);
                return Ok(self.library.json());
            }
            _ if self.preview => return Err("截图预览为只读模式。".into()),
            _ if self.stopping() => return Err("引擎已停止。".into()),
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
        if quit {
            for p in &mut next.profiles {
                p.enabled = false;
            }
        } else {
            if op == "effect.add" {
                self.library.poll(&self.model.plugin_paths);
            }
            edit::apply(&mut next, op, &request, &self.library, &self.apps)?;
        }
        let mut boards = Boards::from_model_with_revision(&next, revision);
        if boards != self.saved || quit {
            let _guard = write_guard(&self.path, Some(&self.saved))?;
            boards.set_revision(next_revision(revision)?);
            save(&self.path, &boards)?;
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

    fn status(&self) -> Value {
        json!({"revision":self.saved.revision(),"pid":std::process::id(),"active_id":self.model.id,
            "profiles":self.model.profiles.iter().map(view::profile).collect::<Vec<_>>(),"devices":self.model.devices,
            "publish":self.publish,"config_path":self.path.to_string_lossy(),"plugin_paths":self.model.plugin_paths,"extensions_dir":self.library.extensions_dir.to_string_lossy()})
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
fn write_guard(path: &Path, expected: Option<&Boards>) -> Result<File, String> {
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
    if read(path)?.as_ref() != expected {
        return Err(format!(
            "存档 {} 已被其他写入者更改，请重新载入。",
            path.display()
        ));
    }
    Ok(lock)
}

fn field<'a, T: Deserialize<'a>>(obj: &'a Value, key: &str) -> Result<T, String> {
    optional(obj, key)?.ok_or_else(|| format!("请求缺少字段 {key}。"))
}

fn optional<'a, T: Deserialize<'a>>(obj: &'a Value, key: &str) -> Result<Option<T>, String> {
    obj.get(key)
        .map(|v| T::deserialize(v).map_err(|e| format!("字段 {key} 无效：{e}")))
        .transpose()
}
