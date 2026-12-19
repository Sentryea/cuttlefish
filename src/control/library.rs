use super::settings::{display_path, BuiltinModules};
use crate::plugins::{extension, vst3};
use crate::profile::{EffectKind, PluginDefinition, PluginNode, Stage, VoiceChangerConfig};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::collections::HashMap;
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
        Stage::Mute { muted: false },
        Stage::ChannelBalance { left_gain_db: 0.0, right_gain_db: 0.0 },
        Stage::GraphicEq { gains_db: [0.0; 10] },
        Stage::NoiseSuppressor { attenuation_limit_db: 100.0 },
        Stage::Compressor {
            threshold_db: -18.0,
            ratio: 3.0,
            attack_ms: 10.0,
            release_ms: 100.0,
            knee_db: 6.0,
            makeup_db: 0.0,
        },
        Stage::Limiter {
            ceiling_db: -0.3,
            lookahead_ms: 5.0,
            release_ms: 50.0,
        },
        Stage::NoiseGate {
            threshold_db: -40.0,
            range_db: -40.0,
            attack_ms: 1.0,
            hold_ms: 50.0,
            release_ms: 200.0,
        },
        Stage::Delay {
            time_ms: 250.0,
            feedback: 0.4,
            mix: 0.35,
        },
        Stage::Reverb {
            room_size: 0.5,
            damping: 0.5,
            width: 1.0,
            mix: 0.33,
        },
        Stage::Saturator {
            threshold_db: -0.3,
            drive_db: 0.0,
        },
        Stage::DeEsser {
            frequency: 6_500.0,
            threshold_db: -30.0,
            ratio: 4.0,
        },
        Stage::Declick {
            sensitivity: 0.5,
            max_width_ms: 2.0,
        },
    ]
    .into_iter()
    .map(EffectKind::Builtin)
    .chain(std::iter::once(EffectKind::VoiceChanger(VoiceChangerConfig::default())))
    .chain(crate::analysis::Kind::ALL.into_iter().map(EffectKind::Analyzer))
}

fn cid(key: &vst3::PluginKey) -> Option<String> {
    key.class_id()
        .map(|bytes| bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn hosted_id(key: &soundrouter_hosted::PluginKey) -> String {
    use soundrouter_hosted::PluginKey::*;
    match key {
        Clap { path, plugin_id } => format!("clap:{}#{plugin_id}",path.display()),
        AudioUnit { component_type, subtype, manufacturer } => format!("au:{component_type:08x}-{subtype:08x}-{manufacturer:08x}"),
    }
}
fn hosted_kind(key: &soundrouter_hosted::PluginKey) -> &'static str {
    if matches!(key,soundrouter_hosted::PluginKey::Clap {..}) {"clap"} else {"au"}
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
        EffectKind::Analyzer(k) => ("analyzer", k.id().into(), &[]),
        EffectKind::VoiceChanger(_) => ("voice_changer", "builtin:rvc-voice-changer".into(), &[]),
        EffectKind::Builtin(stage) => (
            "builtin",
            match stage {
                Stage::HighPass { .. } => "builtin:high-pass",
                Stage::PeakEq { .. } => "builtin:peak-eq",
                Stage::Gain { .. } => "builtin:gain",
                Stage::Mute { .. } => "builtin:mute",
                Stage::ChannelBalance { .. } => "builtin:channel-balance",
                Stage::GraphicEq { .. } => "builtin:graphic-eq",
                Stage::NoiseSuppressor { .. } => "builtin:noise-suppressor",
                Stage::Compressor { .. } => "builtin:compressor",
                Stage::Limiter { .. } => "builtin:limiter",
                Stage::NoiseGate { .. } => "builtin:noise-gate",
                Stage::Delay { .. } => "builtin:delay",
                Stage::Reverb { .. } => "builtin:reverb",
                Stage::Saturator { .. } => "builtin:saturator",
                Stage::DeEsser { .. } => "builtin:de-esser",
                Stage::Declick { .. } => "builtin:declick",
            }
            .into(),
            std::slice::from_ref(stage),
        ),
        EffectKind::Mix { .. } => ("bus", "bus".into(), &[]),
        EffectKind::Extension { id, stages, .. } => {
            ("extension", format!("extension:{id}"), stages)
        }
        EffectKind::Hosted { key, .. } => (hosted_kind(key), hosted_id(key), &[]),
        EffectKind::Vst3 { key, .. } => ("vst3", vst_id(key), &[]),
    }
}

#[derive(Default)]
struct Catalog {
    vst: Vec<vst3::Entry>,
    clap: Vec<PathBuf>,
    hosted: Vec<soundrouter_hosted::Entry>,
    extensions: Vec<EffectKind>,
    nodes: Vec<PluginDefinition>,
    errors: Vec<String>,
}
enum Update {
    Scan(Catalog),
    Probe(PathBuf, Vec<vst3::Entry>),
    Clap(PathBuf, Vec<soundrouter_hosted::Entry>),
}

pub(super) struct Library {
    catalog: Catalog,
    pub extensions_dir: PathBuf,
    defaults: Vec<PathBuf>,
    worker: Option<Receiver<Result<Update, String>>>,
    rescan: bool,
    modules: BuiltinModules,
    parameters: HashMap<(String,usize,u32), ParamProbe>,
}

enum Descriptors { Vst3(Vec<vst3::Parameter>), Hosted(Vec<soundrouter_hosted::Parameter>) }
enum ParamProbe {
    Loading(Receiver<Result<Descriptors, String>>),
    Ready(Result<Descriptors, String>),
}

impl Library {
    pub fn new(dir: PathBuf, paths: &[PathBuf], modules: &BuiltinModules) -> Self {
        let mut library = Self {
            catalog: Catalog::default(),
            extensions_dir: dir,
            defaults: vst3::default_paths().into_iter().chain(soundrouter_hosted::default_clap_paths()).collect(),
            worker: None,
            rescan: false,
            modules: modules.clone(),
            parameters: HashMap::new(),
        };
        library.scan(paths, modules);
        library
    }

    pub fn set_extensions_dir(&mut self, dir: PathBuf) {
        self.extensions_dir = dir;
    }

    pub fn set_modules(&mut self, modules: &BuiltinModules) {
        self.modules = modules.clone();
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

    pub fn scan(&mut self, paths: &[PathBuf], modules: &BuiltinModules) {
        self.modules = modules.clone();
        self.parameters.clear();
        if self.worker.is_some() {
            self.rescan = true;
            return;
        }
        let scan_vst3 = modules.vst3_host;
        let scan_clap = modules.clap_host;
        let scan_au = cfg!(target_os = "macos") && modules.au_host;
        let scan_extensions = modules.local_extensions;
        if !scan_vst3 && !scan_clap && !scan_au && !scan_extensions {
            self.catalog = Catalog::default();
            return;
        }
        let roots: Vec<_> = self.defaults.iter().chain(paths).cloned().collect();
        let dir = self.extensions_dir.clone();
        self.start(move || {
            let clap = if scan_clap {
                soundrouter_hosted::clap_candidates(&roots)
            } else {
                Vec::new()
            };
            let vst = if scan_vst3 {
                vst3::scan_paths(roots)
            } else {
                Vec::new()
            };
            let (extensions, nodes, mut errors) = if scan_extensions {
                extension::scan_all(&dir)
            } else {
                (Vec::new(), Vec::new(), Vec::new())
            };
            let hosted = if scan_au {
                probe_child([std::ffi::OsString::from("--list-au")]).unwrap_or_else(|e| {
                    errors.push(e);
                    Vec::new()
                })
            } else {
                Vec::new()
            };
            Ok(Update::Scan(Catalog {
                vst, clap, hosted,
                extensions,
                nodes,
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
            let modules = self.modules.clone();
            self.scan(paths, &modules);
            return;
        }
        match result {
            Ok(Update::Scan(catalog)) => self.catalog = catalog,
            Ok(Update::Clap(bundle, entries)) => {
                self.catalog.clap.retain(|p| p != &bundle);
                self.catalog.hosted.extend(entries);
            }
            Ok(Update::Probe(bundle, entries)) => {
                self.catalog.vst.retain(|e| e.key.bundle() != bundle);
                self.catalog.vst.extend(entries);
                self.catalog.vst.sort_by_key(|e| e.name.to_lowercase());
            }
            Err(error) => self.catalog.errors.push(error),
        }
    }

    pub fn probe(&mut self, id: &str) -> Result<(), String> {
        if self.worker.is_some() {
            return Err("请等待插件扫描完成。".into());
        }
        if let Some(path) = self.catalog.clap.iter().find(|p| format!("clap-file:{}",p.display()) == id).cloned() {
            if !self.modules.clap_host {
                return Err("CLAP 插件宿主模块已关闭，请在插件页启用后再试。".into());
            }
            self.start(move || {
                let entries:Vec<soundrouter_hosted::Entry> = probe_child(["--probe-clap".into(), path.clone().into_os_string()])?;
                if entries.is_empty() { return Err("此 CLAP 没有支持的音频效果。".into()); }
                Ok(Update::Clap(path, entries))
            }); return Ok(());
        }
        if !self.modules.vst3_host {
            return Err("VST3 插件宿主模块已关闭，请在插件页启用后再试。".into());
        }
        if !vst3::HOST_AVAILABLE { return Err("当前平台不支持原生 VST3。".into()); }
        let entry = self
            .catalog
            .vst
            .iter()
            .find(|e| vst_id(&e.key) == id && e.discovery == vst3::Discovery::BundleOnly)
            .ok_or("请选择待探测的 VST3 文件。")?;
        let bundle = entry.key.bundle().to_owned();
        self.start(move || {
            let entries: Vec<vst3::Entry> = probe_subprocess(&bundle, None)?;
            if entries.is_empty() {
                return Err(format!("{} 没有可用的音频效果类别。", bundle.display()));
            }
            Ok(Update::Probe(bundle, entries))
        });
        Ok(())
    }

    /// Controller discovery executes third-party code in a child. Polling one class must
    /// never hold up audio control, telemetry or a scan of an unrelated class.
    pub fn parameters(&mut self, kind: &EffectKind, width: usize, rate: u32) -> Result<Value, String> {
        let id = describe(kind).1;
        let entry = self.parameters.entry((id,width,rate)).or_insert_with(|| {
            let (tx, rx) = mpsc::channel(); let kind = kind.clone();
            match std::thread::Builder::new().name("plugin-parameters".into()).spawn(move || {
                let result = match kind {
                    EffectKind::Vst3 {key,..} => cid(&key).ok_or_else(||"缺少 VST3 类别。".to_string()).and_then(|cid| probe_subprocess(key.bundle(),Some(&cid))).map(Descriptors::Vst3),
                    EffectKind::Hosted {key,..} => probe_child(["--probe-hosted".into(), serde_json::to_string(&key).unwrap().into(),width.to_string().into(),rate.to_string().into()]).map(Descriptors::Hosted),
                    _ => Err("请选择原生插件。".into()),
                };
                let _ = tx.send(result);
            }) {
                Ok(_) => ParamProbe::Loading(rx), Err(e) => ParamProbe::Ready(Err(e.to_string())),
            }
        });
        if let ParamProbe::Loading(rx) = entry {
            match rx.try_recv() {
                Ok(result) => *entry = ParamProbe::Ready(result),
                Err(TryRecvError::Empty) => return Ok(json!({"busy":true,"parameters":[]})),
                Err(TryRecvError::Disconnected) => *entry = ParamProbe::Ready(Err("参数读取中断，请重新扫描插件。".into())),
            }
        }
        match entry {
            ParamProbe::Ready(Ok(Descriptors::Vst3(list))) => Ok(json!({"busy":false,"parameters":list})),
            ParamProbe::Ready(Ok(Descriptors::Hosted(list))) => Ok(json!({"busy":false,"parameters":list.iter().map(|p| json!({"id":p.id,"title":p.name,"units":"","step_count":if p.stepped {(p.max-p.min).round() as i64} else {0},"flags":if p.writable {0} else {2},"normalized_value":p.normalized(),"plain_value":p.value,"min":p.min,"max":p.max})).collect::<Vec<_>>()})),
            ParamProbe::Ready(Err(e)) => Err(e.clone()),
            _ => unreachable!(),
        }
    }

    pub fn set_parameter(&self, kind: &mut EffectKind, width:usize, rate:u32, id: u32, normalized: f64) -> Result<(), String> {
        match (self.parameters.get(&(describe(kind).1,width,rate)), kind) {
            (Some(ParamProbe::Ready(Ok(Descriptors::Vst3(list)))), EffectKind::Vst3 {state,..}) => state.set(list.iter().find(|p|p.id==id).ok_or("找不到参数。")?,normalized),
            (Some(ParamProbe::Ready(Ok(Descriptors::Hosted(list)))), EffectKind::Hosted {state,..}) => state.set(list.iter().find(|p|p.id==id).ok_or("找不到参数。")?,normalized),
            (Some(ParamProbe::Ready(Err(e))),_) => Err(e.clone()),
            _ => Err("请先用 effect.parameters 读取此节点的参数。".into()),
        }
    }

    pub fn effect(&self, id: &str) -> Result<EffectKind, String> {
        if let Some(kind) = builtins().find(|k| describe(k).1 == id) {
            match kind {
                EffectKind::Builtin(_) if !self.modules.builtin_effects => {
                    return Err("内建效果模块已关闭，请在插件页启用后再添加。".into());
                }
                EffectKind::Analyzer(_) if !self.modules.analyzers => {
                    return Err("信号分析模块已关闭，请在插件页启用后再添加。".into());
                }
                EffectKind::VoiceChanger(_) if !self.modules.voice_changer => {
                    return Err("RVC 实时变声模块已关闭，请在插件页启用后再添加。".into());
                }
                _ => return Ok(kind),
            }
        }
        if self.worker.is_some() {
            return Err("请等待插件扫描完成后再插入。".into());
        }
        if let Some(kind) = self.catalog.extensions.iter().find(|k| describe(k).1 == id) {
            if !self.modules.local_extensions || !self.modules.builtin_effects {
                return Err("本地扩展或内建效果模块已关闭，请在插件页启用后再添加。".into());
            }
            return Ok(kind.clone());
        }
        if let Some(e) = self.catalog.hosted.iter().find(|e| hosted_id(&e.key)==id) {
            match &e.key {
                soundrouter_hosted::PluginKey::Clap { .. } if !self.modules.clap_host => {
                    return Err("CLAP 插件宿主模块已关闭，请在插件页启用后再试。".into());
                }
                soundrouter_hosted::PluginKey::AudioUnit { .. } if !self.modules.au_host => {
                    return Err("Audio Unit 插件宿主模块已关闭，请在插件页启用后再试。".into());
                }
                _ => {}
            }
            return Ok(EffectKind::Hosted { name:e.name.clone(), key:e.key.clone(), state:Default::default() });
        }
        let entry = self
            .catalog
            .vst
            .iter()
            .find(|e| vst_id(&e.key) == id)
            .ok_or("插件不在当前库中，请重新扫描。")?;
        if !self.modules.vst3_host {
            return Err("VST3 插件宿主模块已关闭，请在插件页启用后再试。".into());
        }
        if !vst3::HOST_AVAILABLE {
            return Err("当前平台不支持原生 VST3。".into());
        }
        if entry.key.class_id().is_none() {
            return Err("请先读取此 VST3 的效果类别。".into());
        }
        Ok(EffectKind::Vst3 {
            key: entry.key.clone(),
            name: entry.name.clone(),
            state: vst3::ParameterSnapshot::default(),
        })
    }

    pub fn node(&self, id: &str) -> Result<PluginNode, String> {
        if !self.modules.local_extensions {
            return Err("本地扩展模块已关闭，请在插件页启用后再添加。".into());
        }
        if self.worker.is_some() { return Err("请等待插件扫描完成后再添加。".into()); }
        let id = id.strip_prefix("node:").ok_or("请选择节点扩展。")?;
        let def = self.catalog.nodes.iter().find(|node| node.id == id)
            .ok_or_else(|| "节点扩展不在当前库中，请重新扫描。".to_string())?;
        match def.runtime {
            crate::profile::PluginRuntime::ApplicationInput | crate::profile::PluginRuntime::SystemInput if !self.modules.capture => {
                return Err("系统与应用音频捕获模块已关闭，请在插件页启用后再添加。".into());
            }
            crate::profile::PluginRuntime::NetworkReceive | crate::profile::PluginRuntime::NetworkSend if !self.modules.network => {
                return Err("网络音频模块已关闭，请在插件页启用后再添加。".into());
            }
            crate::profile::PluginRuntime::Stages if !self.modules.builtin_effects => {
                return Err("内建效果模块已关闭，请在插件页启用后再添加。".into());
            }
            crate::profile::PluginRuntime::Analyzer(_) if !self.modules.analyzers => {
                return Err("信号分析模块已关闭，请在插件页启用后再添加。".into());
            }
            _ => {}
        }
        Ok(def.instantiate())
    }

    pub fn json(&self) -> Value {
        let mut entries: Vec<_> = builtins()
            .filter(|effect| match effect {
                EffectKind::Builtin(_) => self.modules.builtin_effects,
                EffectKind::Analyzer(_) => self.modules.analyzers,
                EffectKind::VoiceChanger(_) => self.modules.voice_changer,
                _ => true,
            })
            .chain(
                self.catalog
                    .extensions
                    .iter()
                    .filter(|_| self.modules.local_extensions && self.modules.builtin_effects)
                    .cloned(),
            )
            .map(|effect| {
                let (kind, id, stages) = describe(&effect);
                json!({"id":id,"kind":kind,"name":effect.name(),"stages":stages,"vendor":null,"class_id":null,"bundle":null,
                    "discovery": if matches!(kind, "builtin" | "analyzer" | "voice_changer") { "builtin" } else { "manifest" }, "can_insert": matches!(kind, "builtin" | "analyzer" | "voice_changer") || self.worker.is_none(),"can_probe":false})
            })
            .collect();
        if self.modules.local_extensions {
            entries.extend(self.catalog.nodes.iter().filter(|node| match node.runtime {
                crate::profile::PluginRuntime::ApplicationInput | crate::profile::PluginRuntime::SystemInput => self.modules.capture,
                crate::profile::PluginRuntime::NetworkReceive | crate::profile::PluginRuntime::NetworkSend => self.modules.network,
                crate::profile::PluginRuntime::Stages => self.modules.builtin_effects,
                crate::profile::PluginRuntime::Analyzer(_) => self.modules.analyzers,
                _ => true,
            }).map(|node| json!({
                "id":format!("node:{}",node.id),"kind":"node","name":node.name,"category":node.category.key(),
                "runtime":node.runtime.key(),"input_channels":node.input_channels,"output_channels":node.output_channels,
                "stages":node.stages,"parameters":node.parameters,"vendor":null,"class_id":null,"bundle":display_path(&node.library),
                "discovery":"manifest","can_insert":self.worker.is_none(),"can_probe":false,
            })));
        }
        if self.modules.vst3_host {
            entries.extend(self.catalog.vst.iter().map(|e| {
                let discovery = match e.discovery { vst3::Discovery::Metadata => "metadata", vst3::Discovery::Factory => "factory", vst3::Discovery::BundleOnly => "bundle" };
                let available = vst3::HOST_AVAILABLE && self.worker.is_none();
                json!({"id":vst_id(&e.key),"kind":"vst3","name":e.name,"stages":[],"vendor":e.vendor,"class_id":cid(&e.key),"bundle":display_path(e.key.bundle()),
                    "discovery":discovery,"can_insert":available && e.key.class_id().is_some(),"can_probe":available && e.key.class_id().is_none()})
            }));
        }
        if self.modules.clap_host {
            entries.extend(self.catalog.clap.iter().map(|p| json!({"id":format!("clap-file:{}",p.display()),"kind":"clap","name":p.file_stem().unwrap_or_default().to_string_lossy(),"vendor":null,"stages":[],"bundle":display_path(p),"class_id":null,"discovery":"bundle","can_probe":self.worker.is_none(),"can_insert":false})));
        }
        entries.extend(self.catalog.hosted.iter().filter(|e| match &e.key {
            soundrouter_hosted::PluginKey::Clap { .. } => self.modules.clap_host,
            soundrouter_hosted::PluginKey::AudioUnit { .. } => self.modules.au_host,
        }).map(|e| json!({"id":hosted_id(&e.key),"kind":hosted_kind(&e.key),"name":e.name,"vendor":e.vendor,"stages":[],"bundle":match &e.key {soundrouter_hosted::PluginKey::Clap{path,..}=>Some(display_path(path)),_=>None},"class_id":match &e.key {soundrouter_hosted::PluginKey::Clap{plugin_id,..}=>Some(plugin_id),_=>None},"discovery":"factory","can_probe":false,"can_insert":self.worker.is_none()})));
        json!({"busy":self.worker.is_some(),"entries":entries,"errors":self.catalog.errors,"default_paths":self.defaults.iter().map(|p| display_path(p)).collect::<Vec<_>>(),"extensions_dir":display_path(&self.extensions_dir)})
    }
}

// Metadata scans never execute plugins. Explicit factory probes execute native code
// in the existing --probe-vst3 child, outside both the mixer and the request loop.
fn probe_subprocess<T: serde::de::DeserializeOwned>(bundle: &Path, class: Option<&str>) -> Result<T, String> {
    let mut args = vec!["--probe-vst3".into(),bundle.as_os_str().to_owned()];
    args.extend(class.map(std::ffi::OsString::from)); probe_child(args)
}
fn probe_child<T: serde::de::DeserializeOwned>(args: impl IntoIterator<Item=std::ffi::OsString>) -> Result<T,String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    let mut command = Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows::Win32::System::Threading::CREATE_NO_WINDOW;
        command.creation_flags(CREATE_NO_WINDOW.0);
    }
    let mut child = command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("无法启动 插件读取进程：{e}"))?;
    let read = |stream: Box<dyn Read + Send>| {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stream.take(16 * 1024 * 1024).read_to_end(&mut bytes);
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
                    .map_or_else(|| "插件读取超时。".into(), |error| error.to_string()));
            }
        }
    };
    if !status.success() {
        let details = err
            .recv_timeout(Duration::from_millis(200))
            .unwrap_or_default();
        return Err(format!(
            "读取插件失败（{status}）：{}",
            details.lines().last().unwrap_or_default()
        ));
    }
    let text = out
        .recv_timeout(Duration::from_millis(200))
        .map_err(|e| e.to_string())?;
    let result = text
        .lines()
        .find_map(|line| line.strip_prefix("cuttlefish-probe:"))
        .ok_or("插件探测没有返回结果。")?;
    serde_json::from_str(result).map_err(|e| e.to_string())
}

#[cfg(test)]
mod builtin_tests {
    use super::*;
    use crate::{model::Model, profile::Effect};

    #[test]
    fn catalog_defaults_can_be_inserted_and_roundtrip_during_a_plugin_scan() {
        let (_tx, worker) = mpsc::channel();
        let library = Library {
            catalog: Catalog::default(), extensions_dir: PathBuf::new(), defaults: vec![],
            worker: Some(worker), rescan: false, modules: BuiltinModules::default(), parameters: HashMap::new(),
        };
        let catalog = library.json();
        let entries = catalog["entries"].as_array().unwrap();
        for slug in ["high-pass", "peak-eq", "gain", "mute", "channel-balance", "graphic-eq", "compressor",
            "limiter", "noise-gate", "delay", "reverb", "saturator", "de-esser", "declick", "noise-suppressor"] {
            let id = format!("builtin:{slug}");
            let entry = entries.iter().find(|v| v["id"] == id).unwrap();
            assert_eq!(entry["can_insert"], true);
            let kind = library.effect(&id).unwrap();
            let stage: Vec<Stage> = serde_json::from_value(entry["stages"].clone()).unwrap();
            assert_eq!(stage.as_slice(), describe(&kind).2);
            assert!(stage.len() == 1 && stage[0].valid());
            assert_eq!(stage[0].accepts_sidechain(), matches!(slug, "compressor" | "noise-gate"));
            let mut model = Model::new();
            model.add_passthru();
            let node = model.add_effect(kind, 2, true).unwrap();
            let effect = model.effects.iter().find(|e| e.id == node).unwrap();
            assert!(!effect.bypass);
            let restored: Effect = ron::from_str(&ron::to_string(effect).unwrap()).unwrap();
            assert_eq!(&restored, effect);
        }
    }

    #[test]
    fn stage_ranges_accept_both_endpoints_and_reject_outliers() {
        for (id, key, min, max) in [
            ("compressor", "threshold_db", -60.0, 0.0), ("compressor", "ratio", 1.0, 20.0),
            ("compressor", "attack_ms", 0.1, 100.0), ("compressor", "release_ms", 10.0, 1000.0),
            ("compressor", "knee_db", 0.0, 24.0), ("compressor", "makeup_db", 0.0, 24.0),
            ("limiter", "ceiling_db", -12.0, 0.0), ("limiter", "lookahead_ms", 1.0, 20.0),
            ("limiter", "release_ms", 10.0, 500.0), ("noise-gate", "threshold_db", -80.0, 0.0),
            ("noise-gate", "range_db", -80.0, 0.0), ("noise-gate", "attack_ms", 0.1, 50.0),
            ("noise-gate", "hold_ms", 0.0, 500.0), ("noise-gate", "release_ms", 10.0, 1000.0),
            ("delay", "time_ms", 1.0, 2000.0), ("delay", "feedback", 0.0, 0.95), ("delay", "mix", 0.0, 1.0),
            ("reverb", "room_size", 0.0, 1.0), ("reverb", "damping", 0.0, 1.0), ("reverb", "width", 0.0, 1.0), ("reverb", "mix", 0.0, 1.0),
            ("saturator", "threshold_db", -24.0, 0.0), ("saturator", "drive_db", 0.0, 24.0),
            ("de-esser", "frequency", 2000.0, 16000.0), ("de-esser", "threshold_db", -80.0, 0.0), ("de-esser", "ratio", 1.0, 12.0),
            ("declick", "sensitivity", 0.0, 1.0), ("declick", "max_width_ms", 0.3, 5.0),
            ("channel-balance", "left_gain_db", -24.0, 24.0), ("channel-balance", "right_gain_db", -24.0, 24.0),
            ("noise-suppressor", "attenuation_limit_db", 0.0, 100.0),
        ] {
            let kind = builtins().find(|k| describe(k).1 == format!("builtin:{id}")).unwrap();
            for (value, valid) in [(min-0.01,false), (min,true), (max,true), (max+0.01,false)] {
                let mut data = json!(&describe(&kind).2[0]);
                data.as_object_mut().unwrap().values_mut().next().unwrap()[key] = json!(value);
                let stage: Stage = serde_json::from_value(data).unwrap();
                assert_eq!(stage.valid(), valid, "{id}.{key} = {value}");
            }
        }
        assert!(Stage::GraphicEq { gains_db: [-18.0; 10] }.valid());
        assert!(Stage::GraphicEq { gains_db: [18.0; 10] }.valid());
        assert!(!Stage::GraphicEq { gains_db: [18.1; 10] }.valid());
        assert!(serde_json::from_value::<Stage>(json!({"GraphicEq":{"gains_db":[0,0]}})).is_err());
        assert!(!Stage::NoiseSuppressor { attenuation_limit_db: f32::NAN }.valid());
    }
}
