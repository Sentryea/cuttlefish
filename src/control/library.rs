use crate::plugins::{extension, vst3};
use crate::profile::{EffectKind, Stage};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

fn builtins() -> impl Iterator<Item = EffectKind> {
    [
        Stage::HighPass { hz: 100.0 },
        Stage::PeakEq {
            hz: 1_000.0,
            db: 0.0,
            q: 1.0,
        },
        Stage::Gain { db: -3.0 },
    ]
    .into_iter()
    .map(EffectKind::Builtin)
}

fn cid(key: &vst3::PluginKey) -> Option<String> {
    key.class_id()
        .map(|bytes| bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn vst_id(key: &vst3::PluginKey) -> String {
    format!(
        "vst3:{}#{}",
        key.bundle().display(),
        cid(key).as_deref().unwrap_or("bundle")
    )
}

pub(super) fn describe(kind: &EffectKind) -> (&'static str, String, &[Stage]) {
    match kind {
        EffectKind::Builtin(stage) => (
            "builtin",
            match stage {
                Stage::HighPass { .. } => "builtin:high-pass",
                Stage::PeakEq { .. } => "builtin:peak-eq",
                Stage::Gain { .. } => "builtin:gain",
            }
            .into(),
            std::slice::from_ref(stage),
        ),
        EffectKind::Extension { id, stages, .. } => {
            ("extension", format!("extension:{id}"), stages)
        }
        EffectKind::Vst3 { key, .. } => ("vst3", vst_id(key), &[]),
    }
}

#[derive(Default)]
struct Catalog {
    vst: Vec<vst3::Entry>,
    extensions: Vec<EffectKind>,
    errors: Vec<String>,
}
enum Update {
    Scan(Catalog),
    Probe(PathBuf, Vec<vst3::Entry>),
}

pub(super) struct Library {
    catalog: Catalog,
    pub extensions_dir: PathBuf,
    defaults: Vec<PathBuf>,
    worker: Option<Receiver<Result<Update, String>>>,
    rescan: bool,
}

impl Library {
    pub fn new(dir: PathBuf, paths: &[PathBuf]) -> Self {
        let mut library = Self {
            catalog: Catalog::default(),
            extensions_dir: dir,
            defaults: vst3::default_paths(),
            worker: None,
            rescan: false,
        };
        library.scan(paths);
        library
    }

    fn start(&mut self, work: impl FnOnce() -> Result<Update, String> + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        match std::thread::Builder::new()
            .name("plugin-library".into())
            .spawn(move || {
                let _ = tx.send(work());
            }) {
            Ok(_) => self.worker = Some(rx),
            Err(error) => self
                .catalog
                .errors
                .push(format!("无法启动插件扫描：{error}")),
        }
    }

    pub fn scan(&mut self, paths: &[PathBuf]) {
        if self.worker.is_some() {
            self.rescan = true;
            return;
        }
        let roots: Vec<_> = self.defaults.iter().chain(paths).cloned().collect();
        let dir = self.extensions_dir.clone();
        self.start(move || {
            let vst = vst3::scan_paths(roots);
            let (extensions, errors) = extension::scan(&dir);
            Ok(Update::Scan(Catalog {
                vst,
                extensions,
                errors,
            }))
        });
    }

    pub fn poll(&mut self, paths: &[PathBuf]) {
        let Some(rx) = &self.worker else { return };
        let result = match rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("插件扫描已中断，请重试。".into()),
            Ok(update) => update,
        };
        self.worker = None;
        if std::mem::take(&mut self.rescan) {
            self.scan(paths);
            return;
        }
        match result {
            Ok(Update::Scan(catalog)) => self.catalog = catalog,
            Ok(Update::Probe(bundle, entries)) => {
                self.catalog.vst.retain(|e| e.key.bundle() != bundle);
                self.catalog.vst.extend(entries);
                self.catalog.vst.sort_by_key(|e| e.name.to_lowercase());
            }
            Err(error) => self.catalog.errors.push(error),
        }
    }

    pub fn probe(&mut self, id: &str) -> Result<(), String> {
        if !cfg!(target_os = "macos") {
            return Err("当前平台只支持读取 VST3 元数据。".into());
        }
        if self.worker.is_some() {
            return Err("请等待插件扫描完成。".into());
        }
        let entry = self
            .catalog
            .vst
            .iter()
            .find(|e| vst_id(&e.key) == id && e.discovery == vst3::Discovery::BundleOnly)
            .ok_or("请选择待探测的 VST3 文件。")?;
        let bundle = entry.key.bundle().to_owned();
        self.start(move || {
            let entries = probe_subprocess(&bundle)?;
            if entries.is_empty() {
                return Err(format!("{} 没有可用的音频效果类别。", bundle.display()));
            }
            Ok(Update::Probe(bundle, entries))
        });
        Ok(())
    }

    pub fn effect(&self, id: &str) -> Result<EffectKind, String> {
        if let Some(kind) = builtins().find(|k| describe(k).1 == id) {
            return Ok(kind);
        }
        if self.worker.is_some() {
            return Err("请等待插件扫描完成后再插入。".into());
        }
        if let Some(kind) = self.catalog.extensions.iter().find(|k| describe(k).1 == id) {
            return Ok(kind.clone());
        }
        let entry = self
            .catalog
            .vst
            .iter()
            .find(|e| vst_id(&e.key) == id)
            .ok_or("插件不在当前库中，请重新扫描。")?;
        if !cfg!(target_os = "macos") {
            return Err("当前平台只支持读取 VST3 元数据。".into());
        }
        if entry.key.class_id().is_none() {
            return Err("请先读取此 VST3 的效果类别。".into());
        }
        Ok(EffectKind::Vst3 {
            key: entry.key.clone(),
            name: entry.name.clone(),
        })
    }

    pub fn json(&self) -> Value {
        let mut entries: Vec<_> = builtins().chain(self.catalog.extensions.iter().cloned()).map(|effect| {
            let (kind, id, stages) = describe(&effect);
            json!({"id":id,"kind":kind,"name":effect.name(),"stages":stages,"vendor":null,"class_id":null,"bundle":null,
                "discovery": if kind == "builtin" { "builtin" } else { "manifest" }, "can_insert": kind == "builtin" || self.worker.is_none(),"can_probe":false})
        }).collect();
        entries.extend(self.catalog.vst.iter().map(|e| {
            let discovery = match e.discovery { vst3::Discovery::Metadata => "metadata", vst3::Discovery::Factory => "factory", vst3::Discovery::BundleOnly => "bundle" };
            let available = cfg!(target_os = "macos") && self.worker.is_none();
            json!({"id":vst_id(&e.key),"kind":"vst3","name":e.name,"stages":[],"vendor":e.vendor,"class_id":cid(&e.key),"bundle":e.key.bundle().to_string_lossy(),
                "discovery":discovery,"can_insert":available && e.key.class_id().is_some(),"can_probe":available && e.key.class_id().is_none()})
        }));
        json!({"busy":self.worker.is_some(),"entries":entries,"errors":self.catalog.errors,"default_paths":self.defaults.iter().map(|p|p.to_string_lossy()).collect::<Vec<_>>(),"extensions_dir":self.extensions_dir.to_string_lossy()})
    }
}

// Metadata scans never execute plugins. Explicit factory probes execute native code
// in the existing --probe-vst3 child, outside both the mixer and the request loop.
fn probe_subprocess(bundle: &Path) -> Result<Vec<vst3::Entry>, String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    let mut child = Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
        .arg("--probe-vst3")
        .arg(bundle)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("无法启动 VST3 类别读取进程：{e}"))?;
    let read = |stream: Box<dyn Read + Send>| {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stream.take(1024 * 1024).read_to_end(&mut bytes);
            let _ = tx.send(String::from_utf8_lossy(&bytes).into_owned());
        });
        rx
    };
    let out = read(Box::new(child.stdout.take().unwrap()));
    let err = read(Box::new(child.stderr.take().unwrap()));
    let deadline = Instant::now() + Duration::from_secs(6);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(40)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(result
                    .err()
                    .map_or_else(|| "VST3 类别读取超时。".into(), |error| error.to_string()));
            }
        }
    };
    if !status.success() {
        let details = err
            .recv_timeout(Duration::from_millis(200))
            .unwrap_or_default();
        return Err(format!(
            "读取 VST3 类别失败（{status}）：{}",
            details.lines().last().unwrap_or_default()
        ));
    }
    let text = out
        .recv_timeout(Duration::from_millis(200))
        .map_err(|e| e.to_string())?;
    let result = text
        .lines()
        .find_map(|line| line.strip_prefix("cuttlefish-vst3:"))
        .ok_or("VST3 没有返回类别。")?;
    serde_json::from_str(result).map_err(|e| e.to_string())
}
