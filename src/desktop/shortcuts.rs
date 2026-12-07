use super::{Connection, Shell};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::{mpsc, Mutex},
};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_global_shortcut::{
    Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutEvent, ShortcutState,
};

const ERROR_EVENT: &str = "cuttlefish://recording-shortcut-error";

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Bindings {
    start: Option<String>,
    stop: Option<String>,
}

impl Bindings {
    fn normalize(self) -> Result<Self, String> {
        let normalize = |value: Option<String>| -> Result<Option<String>, String> {
            value
                .map(|value| {
                    let shortcut = parse(&value)?;
                    Ok(shortcut.into_string())
                })
                .transpose()
        };
        let result = Self {
            start: normalize(self.start)?,
            stop: normalize(self.stop)?,
        };
        if result.start.is_some() && result.start == result.stop {
            return Err("开始和停止录音需要使用不同的快捷键。".into());
        }
        Ok(result)
    }

    fn shortcuts(&self) -> Result<Vec<Shortcut>, String> {
        self.start
            .iter()
            .chain(&self.stop)
            .map(|s| parse(s))
            .collect()
    }
}

fn parse(value: &str) -> Result<Shortcut, String> {
    let shortcut: Shortcut = value
        .parse()
        .map_err(|e| format!("无法识别快捷键 {value}：{e}"))?;
    if !shortcut
        .mods
        .intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::SUPER)
        && !matches!(
            shortcut.key,
            Code::F1
                | Code::F2
                | Code::F3
                | Code::F4
                | Code::F5
                | Code::F6
                | Code::F7
                | Code::F8
                | Code::F9
                | Code::F10
                | Code::F11
                | Code::F12
                | Code::F13
                | Code::F14
                | Code::F15
                | Code::F16
                | Code::F17
                | Code::F18
                | Code::F19
                | Code::F20
                | Code::F21
                | Code::F22
                | Code::F23
                | Code::F24
        )
    {
        return Err("请搭配 Command、Ctrl 或 Alt，或使用 F1–F24 功能键。".into());
    }
    Ok(shortcut)
}

#[derive(Clone, Serialize)]
pub(super) struct Snapshot {
    bindings: Bindings,
    active: bool,
    error: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Action {
    Start,
    Stop,
}

impl Action {
    fn op(self) -> &'static str {
        match self {
            Self::Start => "recording.start",
            Self::Stop => "recording.stop",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Start => "开始",
            Self::Stop => "停止",
        }
    }
}

#[derive(Default)]
struct Inner {
    ready: bool,
    bindings: Bindings,
    registered: Vec<Shortcut>,
    pressed: HashSet<u32>,
    capturing: bool,
    updating: bool,
    error: Option<String>,
}

impl Inner {
    fn snapshot(&self) -> Snapshot {
        Snapshot {
            bindings: self.bindings.clone(),
            active: self.ready
                && !self.capturing
                && self.bindings.shortcuts().is_ok_and(|keys| {
                    keys.len() == self.registered.len()
                        && keys.iter().all(|key| self.registered.contains(key))
                }),
            error: self.error.clone(),
        }
    }

    fn action(&mut self, shortcut: &Shortcut, state: ShortcutState) -> Option<Action> {
        if state == ShortcutState::Released {
            self.pressed.remove(&shortcut.id());
            return None;
        }
        // A key remains latched until release, including while a request is in flight.
        if !self.pressed.insert(shortcut.id()) || self.capturing || self.updating {
            return None;
        }
        if self.bindings.start.as_deref() == Some(shortcut.into_string().as_str()) {
            Some(Action::Start)
        } else if self.bindings.stop.as_deref() == Some(shortcut.into_string().as_str()) {
            Some(Action::Stop)
        } else {
            None
        }
    }
}

pub(super) struct RecordingShortcuts {
    path: Option<PathBuf>,
    inner: Mutex<Inner>,
    update: Mutex<()>,
    actions: Mutex<Option<mpsc::Sender<Action>>>,
}

impl RecordingShortcuts {
    pub(super) fn new(store: Option<&Path>) -> Self {
        Self {
            path: store
                .and_then(Path::parent)
                .map(|p| p.join("recording-shortcuts.json")),
            inner: Mutex::new(Inner::default()),
            update: Mutex::new(()),
            actions: Mutex::new(None),
        }
    }
}

trait Registry {
    fn register(&self, shortcut: Shortcut) -> Result<(), String>;
    fn unregister(&self, shortcut: Shortcut) -> Result<(), String>;
}

impl Registry for AppHandle {
    fn register(&self, shortcut: Shortcut) -> Result<(), String> {
        self.global_shortcut()
            .register(shortcut)
            .map_err(|e| format!("无法注册 {}：{e}", shortcut.into_string()))
    }

    fn unregister(&self, shortcut: Shortcut) -> Result<(), String> {
        self.global_shortcut()
            .unregister(shortcut)
            .map_err(|e| format!("无法释放 {}：{e}", shortcut.into_string()))
    }
}

// Keep shared keys registered, so changing or swapping the two actions needs no gap.
fn reconcile(
    registry: &impl Registry,
    current: &mut Vec<Shortcut>,
    desired: &[Shortcut],
) -> Result<(), String> {
    for shortcut in desired {
        if !current.contains(shortcut) {
            registry.register(*shortcut)?;
            current.push(*shortcut);
        }
    }
    for shortcut in current.clone() {
        if !desired.contains(&shortcut) {
            registry.unregister(shortcut)?;
            current.retain(|key| *key != shortcut);
        }
    }
    Ok(())
}

fn transaction(
    registry: &impl Registry,
    current: &mut Vec<Shortcut>,
    desired: &[Shortcut],
    rollback: &[Shortcut],
    persist: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let result = reconcile(registry, current, desired).and_then(|()| persist());
    if let Err(error) = result {
        return match reconcile(registry, current, rollback) {
            Ok(()) => Err(error),
            Err(restore) => Err(format!(
                "{error}；恢复原快捷键失败：{restore}。请重新设置。"
            )),
        };
    }
    Ok(())
}

fn write_bindings(path: &Path, bindings: &Bindings) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(bindings).map_err(|e| e.to_string())?;
    let temporary = path.with_file_name(format!(".recording-shortcuts-{}.tmp", std::process::id()));
    fs::write(&temporary, bytes)
        .and_then(|()| fs::rename(&temporary, path))
        .map_err(|e| format!("保存录音快捷键失败（{}）：{e}", path.display()))
}

fn update(
    app: &AppHandle,
    bindings: Option<Bindings>,
    capturing: bool,
) -> Result<Snapshot, String> {
    let state = app.state::<RecordingShortcuts>();
    let path = state.path.as_ref().ok_or("只读预览不能设置系统快捷键。")?;
    let bindings = bindings.map(Bindings::normalize).transpose();
    let _update = state.update.lock().unwrap();
    let (before, mut registered, old_capturing) = {
        let mut inner = state.inner.lock().unwrap();
        if !inner.ready {
            return Err(inner
                .error
                .clone()
                .unwrap_or_else(|| "系统快捷键未初始化，请重启应用。".into()));
        }
        inner.updating = true;
        (
            inner.bindings.clone(),
            inner.registered.clone(),
            inner.capturing,
        )
    };
    let next = bindings
        .as_ref()
        .ok()
        .and_then(Option::as_ref)
        .unwrap_or(&before);
    let desired = if capturing { vec![] } else { next.shortcuts()? };
    // A rejected capture must restore the saved bindings, rather than leave them suspended.
    let rollback = before.shortcuts()?;
    let result = transaction(
        app,
        &mut registered,
        &desired,
        &rollback,
        || match &bindings {
            Ok(Some(_)) => write_bindings(path, next),
            Ok(None) => Ok(()),
            Err(error) => Err(error.clone()),
        },
    );
    let mut inner = state.inner.lock().unwrap();
    inner.updating = false;
    inner.registered = registered;
    let registered = inner
        .registered
        .iter()
        .map(Shortcut::id)
        .collect::<HashSet<_>>();
    inner.pressed.retain(|id| registered.contains(id));
    inner.capturing = if result.is_ok() {
        capturing
    } else {
        old_capturing && capturing
    };
    if result.is_ok() {
        inner.bindings = next.clone();
        inner.error = None;
    } else {
        inner.error = result.as_ref().err().cloned();
    }
    result.map(|()| inner.snapshot())
}

#[tauri::command]
pub(super) fn recording_shortcuts(app: AppHandle) -> Snapshot {
    app.state::<RecordingShortcuts>()
        .inner
        .lock()
        .unwrap()
        .snapshot()
}

#[tauri::command]
pub(super) async fn save_recording_shortcuts(
    app: AppHandle,
    bindings: Bindings,
) -> Result<Snapshot, String> {
    tauri::async_runtime::spawn_blocking(move || update(&app, Some(bindings), false))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(super) async fn capture_recording_shortcuts(
    app: AppHandle,
    capturing: bool,
) -> Result<Snapshot, String> {
    tauri::async_runtime::spawn_blocking(move || update(&app, None, capturing))
        .await
        .map_err(|e| e.to_string())?
}

fn perform(
    action: Action,
    mut request: impl FnMut(Value) -> Result<Value, String>,
) -> Result<(), String> {
    let status = request(json!({"op":"status"}))?;
    let id = status["active_id"]
        .as_u64()
        .ok_or("引擎没有返回当前方案 ID。")?;
    let revision = status["revision"].as_u64().ok_or("引擎没有返回修订号。")?;
    request(json!({"op":action.op(),"id":id,"expected_revision":revision}))?;
    Ok(())
}

fn report(app: &AppHandle, error: String) {
    app.state::<RecordingShortcuts>()
        .inner
        .lock()
        .unwrap()
        .error = Some(error.clone());
    if let Err(emit) = app.emit(ERROR_EVENT, &error) {
        eprintln!("{error}；通知窗口失败：{emit}");
    }
}

pub(super) fn handle(app: &AppHandle, shortcut: &Shortcut, event: ShortcutEvent) {
    let state = app.state::<RecordingShortcuts>();
    let action = state.inner.lock().unwrap().action(shortcut, event.state);
    if let Some(action) = action {
        let sent = state
            .actions
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|tx| tx.send(action).is_ok());
        if !sent {
            report(app, "录音快捷键处理器已断开，请重启应用。".into());
        }
    }
}

pub(super) fn install(app: &AppHandle) {
    let state = app.state::<RecordingShortcuts>();
    let Some(path) = state.path.as_ref() else {
        return;
    };
    let loaded = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<Bindings>(&bytes)
            .map_err(|e| format!("读取录音快捷键失败（{}）：{e}", path.display()))
            .and_then(Bindings::normalize),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Bindings::default()),
        Err(e) => Err(format!("读取录音快捷键失败（{}）：{e}", path.display())),
    };
    if let Ok(bindings) = &loaded {
        state.inner.lock().unwrap().bindings = bindings.clone();
    }
    if let Err(error) = app.plugin(
        tauri_plugin_global_shortcut::Builder::new()
            .with_handler(handle)
            .build(),
    ) {
        state.inner.lock().unwrap().error = Some(format!(
            "系统快捷键不可用：{error}。请检查桌面会话后重启应用。"
        ));
        return;
    }
    state.inner.lock().unwrap().ready = true;
    match loaded {
        Ok(bindings) => {
            let mut registered = vec![];
            let result = bindings
                .shortcuts()
                .and_then(|keys| transaction(app, &mut registered, &keys, &[], || Ok(())));
            let mut inner = state.inner.lock().unwrap();
            inner.bindings = bindings;
            inner.registered = registered;
            inner.error = result.err();
        }
        Err(error) => state.inner.lock().unwrap().error = Some(error),
    }
    let (tx, rx) = mpsc::channel();
    *state.actions.lock().unwrap() = Some(tx);
    let engine = app.state::<Shell>().engine.clone();
    let app = app.clone();
    std::thread::spawn(move || {
        if !matches!(&*engine, Connection::Remote { .. }) {
            return;
        }
        for action in rx {
            if let Err(error) = perform(action, |request| engine.request(request)) {
                report(&app, format!("{}录音快捷键失败：{error}", action.label()));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct FakeRegistry {
        registered: RefCell<Vec<Shortcut>>,
        unavailable: RefCell<Vec<Shortcut>>,
    }
    impl Registry for FakeRegistry {
        fn register(&self, key: Shortcut) -> Result<(), String> {
            if self.unavailable.borrow().contains(&key) {
                return Err("快捷键已占用".into());
            }
            self.registered.borrow_mut().push(key);
            Ok(())
        }
        fn unregister(&self, key: Shortcut) -> Result<(), String> {
            self.registered.borrow_mut().retain(|s| *s != key);
            Ok(())
        }
    }

    #[test]
    fn failed_registration_or_save_restores_original_bindings() {
        let a = parse("Control+KeyR").unwrap();
        let b = parse("Control+KeyS").unwrap();
        let c = parse("Control+KeyT").unwrap();
        let registry = FakeRegistry::default();
        registry.register(a).unwrap();
        registry.unavailable.borrow_mut().push(c);
        let mut current = vec![a];
        assert!(
            transaction(&registry, &mut current, &[b, c], &[a], || panic!(
                "must not save"
            ))
            .is_err()
        );
        assert_eq!(current, vec![a]);
        assert_eq!(*registry.registered.borrow(), vec![a]);
        assert!(transaction(&registry, &mut current, &[b], &[a], || Err(
            "磁盘不可写".into()
        ))
        .is_err());
        assert_eq!(current, vec![a]);
        assert_eq!(*registry.registered.borrow(), vec![a]);
    }

    #[test]
    fn defaults_validation_and_round_trip() {
        assert_eq!(Bindings::default().shortcuts().unwrap(), vec![]);
        let bindings = Bindings {
            start: Some("Ctrl+Shift+R".into()),
            stop: Some("Alt+F12".into()),
        }
        .normalize()
        .unwrap();
        assert_eq!(
            serde_json::from_slice::<Bindings>(&serde_json::to_vec(&bindings).unwrap())
                .unwrap()
                .normalize()
                .unwrap(),
            bindings
        );
        assert!(Bindings {
            start: Some("Ctrl+R".into()),
            stop: Some("Control+KeyR".into())
        }
        .normalize()
        .is_err());
        assert!(parse("KeyR").is_err());
        assert!(parse("Shift+KeyR").is_err());
        assert!(parse("F13").is_ok());
    }

    #[test]
    fn pressed_repeat_release_and_capture() {
        let key = parse("Control+KeyR").unwrap();
        let mut inner = Inner {
            bindings: Bindings {
                start: None,
                stop: Some(key.into_string()),
            },
            ..Inner::default()
        };
        assert_eq!(
            inner.action(&key, ShortcutState::Pressed),
            Some(Action::Stop)
        );
        assert_eq!(inner.action(&key, ShortcutState::Pressed), None);
        assert_eq!(inner.action(&key, ShortcutState::Released), None);
        assert_eq!(
            inner.action(&key, ShortcutState::Pressed),
            Some(Action::Stop)
        );
        inner.action(&key, ShortcutState::Released);
        inner.capturing = true;
        assert_eq!(inner.action(&key, ShortcutState::Pressed), None);
        inner.capturing = false;
        assert_eq!(inner.action(&key, ShortcutState::Pressed), None);
        inner.action(&key, ShortcutState::Released);
        assert_eq!(
            inner.action(&key, ShortcutState::Pressed),
            Some(Action::Stop)
        );
    }

    #[test]
    fn each_action_uses_current_selection_and_revision_once() {
        for action in [Action::Start, Action::Stop] {
            let mut requests = vec![];
            perform(action, |request| {
                requests.push(request);
                Ok(json!({"active_id":9,"revision":17}))
            })
            .unwrap();
            assert_eq!(
                requests,
                vec![
                    json!({"op":"status"}),
                    json!({"op":action.op(),"id":9,"expected_revision":17})
                ]
            );
            let mut count = 0;
            assert_eq!(
                perform(action, |_| {
                    count += 1;
                    if count == 1 {
                        Ok(json!({"active_id":9,"revision":17}))
                    } else {
                        Err("修订号已变化".into())
                    }
                }),
                Err("修订号已变化".into())
            );
            assert_eq!(count, 2);
        }
    }

    #[test]
    fn persistence_uses_only_the_supplied_configuration_directory() {
        let dir = std::env::temp_dir().join(format!(
            "cuttlefish-shortcuts-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let state = RecordingShortcuts::new(Some(&dir.join("backup.ron")));
        let path = state.path.unwrap();
        assert_eq!(path, dir.join("recording-shortcuts.json"));
        let bindings = Bindings {
            start: Some("Control+Shift+R".into()),
            stop: Some("Control+Shift+S".into()),
        }
        .normalize()
        .unwrap();
        write_bindings(&path, &bindings).unwrap();
        let restored: Bindings = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(restored.normalize().unwrap(), bindings);
        write_bindings(&path, &Bindings::default()).unwrap();
        assert_eq!(
            serde_json::from_slice::<Bindings>(&fs::read(&path).unwrap()).unwrap(),
            Bindings::default()
        );
        assert!(RecordingShortcuts::new(None).path.is_none());
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
