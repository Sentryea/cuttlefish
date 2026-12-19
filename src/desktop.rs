use crate::{control::Controller, ipc::Client};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc, Mutex,
    },
};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindowBuilder};
use tauri_plugin_clipboard_manager::ClipboardExt;

mod shortcuts;
mod settings;
mod language;
mod driver_setup;

enum Connection {
    Remote {
        client: Client,
        publish: bool,
        start_error: Mutex<Option<String>>,
    },
    Preview(Mutex<Controller>),
}
impl Connection {
    fn request(&self, request: Value) -> Result<Value, String> {
        match self {
            Self::Remote {
                client,
                start_error,
                ..
            } => match client.stream() {
                Ok(stream) => client.send(stream, request),
                Err(e) => Err(start_error
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(|| e.to_string())),
            },
            Self::Preview(control) => control.lock().map_err(|e| e.to_string())?.request(request),
        }
    }
}
struct Shell {
    engine: Arc<Connection>,
    shot: Option<PathBuf>,
    ready: AtomicBool,
    pending_quit: AtomicBool,
    subscription: Arc<AtomicU32>,
}

#[tauri::command]
async fn read_clipboard_text(app: AppHandle, state: State<'_, Shell>) -> Result<String, String> {
    if state.shot.is_some() { return Err("只读预览不能访问剪贴板。".into()); }
    tauri::async_runtime::spawn_blocking(move || app.clipboard().read_text().map_err(|e| e.to_string()))
        .await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn write_clipboard_text(app: AppHandle, state: State<'_, Shell>, text: String) -> Result<(), String> {
    if state.shot.is_some() { return Err("只读预览不能访问剪贴板。".into()); }
    tauri::async_runtime::spawn_blocking(move || app.clipboard().write_text(text).map_err(|e| e.to_string()))
        .await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn engine_request(state: State<'_, Shell>, request: Value) -> Result<Value, String> {
    if request["op"] == "quit" {
        return Err("请使用桌面退出命令。".into());
    }
    let engine = state.engine.clone();
    tauri::async_runtime::spawn_blocking(move || engine.request(request))
        .await
        .map_err(|e| e.to_string())?
}

fn show(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn request_quit(app: &AppHandle) {
    let shell = app.state::<Shell>();
    if shell.shot.is_some() {
        app.exit(1);
        return;
    }
    show(app);
    if shell.ready.load(Ordering::Acquire) {
        let _ = app.emit("cuttlefish://quit-requested", ());
    } else {
        shell.pending_quit.store(true, Ordering::Release);
        if let Connection::Remote { start_error, .. } = &*shell.engine {
            if start_error.lock().unwrap().is_some() {
                app.exit(0);
            }
        }
    }
}

#[tauri::command]
fn frontend_ready(app: AppHandle, state: State<'_, Shell>) -> bool {
    state.ready.store(true, Ordering::Release);
    if state.pending_quit.swap(false, Ordering::AcqRel) {
        request_quit(&app);
    }
    state.shot.is_some()
}

#[tauri::command]
fn subscribe_engine(
    state: State<'_, Shell>,
    on_event: tauri::ipc::Channel<Value>,
) -> Result<u32, String> {
    let Connection::Remote {
        client,
        start_error,
        ..
    } = &*state.engine
    else {
        return Err("截图使用只读快照。".into());
    };
    if let Some(error) = start_error.lock().unwrap().as_ref() {
        return Err(error.clone());
    }
    let client = client.clone();
    let generation = state.subscription.clone();
    let id = generation.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    std::thread::spawn(move || {
        let current = || generation.load(Ordering::Acquire) == id;
        let result =
            client.subscribe(|data| current() && on_event.send(json!({"data":data})).is_ok());
        if current() {
            if let Err(error) = result {
                let _ = on_event.send(json!({"error":error}));
            }
        }
    });
    Ok(id)
}
#[tauri::command]
fn unsubscribe_engine(state: State<'_, Shell>, id: u32) {
    let _ = state.subscription.compare_exchange(
        id,
        id.wrapping_add(1),
        Ordering::AcqRel,
        Ordering::Relaxed,
    );
}

#[tauri::command]
async fn reconnect_engine(state: State<'_, Shell>) -> Result<(), String> {
    let engine = state.engine.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let Connection::Remote {
            client,
            publish,
            start_error,
        } = &*engine
        else {
            return Err("只读取景无须连接引擎。".into());
        };
        let result = client.ensure_running(*publish);
        *start_error.lock().unwrap() = result.as_ref().err().cloned();
        result.map(|_| ())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn quit_app(app: AppHandle, state: State<'_, Shell>, revision: u64) -> Result<(), String> {
    let engine = state.engine.clone();
    tauri::async_runtime::spawn_blocking(move || {
        engine.request(json!({"op":"quit","expected_revision":revision}))
    })
    .await
    .map_err(|e| e.to_string())??;
    app.exit(0);
    Ok(())
}

#[tauri::command]
fn quit_disconnected(app: AppHandle, state: State<'_, Shell>) -> Result<(), String> {
    if let Connection::Remote { client, .. } = &*state.engine {
        match client.stream() {
            Ok(_) => return Err("引擎仍在运行，请重新读取状态。".into()),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                ) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    app.exit(0);
    Ok(())
}

#[tauri::command]
async fn open_extensions(state: State<'_, Shell>) -> Result<(), String> {
    if !matches!(&*state.engine, Connection::Remote { .. }) {
        return Err("只读模式不能打开扩展目录。".into());
    }
    let engine = state.engine.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let status = engine.request(json!({"op":"settings.status"}))?;
        let dir = crate::control::settings::clean_path(Path::new(
            status["extensions_dir"].as_str().ok_or("没有扩展目录。")?,
        ));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        Command::new(crate::platform::OPEN_DIRECTORY)
            .arg(dir)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn save_screenshot(app: AppHandle, state: State<'_, Shell>, data: String) -> Result<(), String> {
    use base64::Engine;
    let path = state.shot.as_ref().ok_or("当前不是截图模式。")?;
    let data = data
        .strip_prefix("data:image/png;base64,")
        .ok_or("需要 PNG 格式。")?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|e| e.to_string())?;
    write_screenshot(path, &bytes).map_err(|e| format!("{}：{e}", path.display()))?;
    println!("wrote {}", path.display());
    app.exit(0);
    Ok(())
}

fn write_screenshot(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, bytes)
}

#[tauri::command]
fn capture_screenshot(window: tauri::WebviewWindow, state: State<'_, Shell>) -> Result<(), String> {
    let path = state.shot.clone().ok_or("当前不是截图模式。")?;
    #[cfg(target_os = "macos")]
    return mac::snapshot(window, path);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (path, window);
        Err("当前平台使用页面 PNG 导出。".into())
    }
}

#[tauri::command]
fn screenshot_failed(
    app: AppHandle,
    state: State<'_, Shell>,
    message: String,
) -> Result<(), String> {
    if state.shot.is_none() {
        return Err(message);
    }
    eprintln!("截图失败：{message}");
    app.exit(1);
    Ok(())
}

#[cfg(target_os = "macos")]
#[path = "../native/macos/window.rs"]
mod mac;

pub fn run(store: &Path, publish: bool, shot: Option<PathBuf>) -> Result<(), String> {
    let preview = shot.is_some();
    let engine = if preview {
        Connection::Preview(Mutex::new(Controller::preview(store)?))
    } else {
        let client = Client::new(store, publish).map_err(|e| e.to_string())?;
        let start_error = Mutex::new(client.ensure_running(publish).err());
        Connection::Remote {
            client,
            publish,
            start_error,
        }
    };
    let shortcuts = shortcuts::RecordingShortcuts::new(match &engine {
        Connection::Remote { client, .. } => Some(&client.store),
        Connection::Preview(_) => None,
    });
    let preferences_store = match &engine {
        Connection::Remote { client, .. } => client.store.clone(),
        Connection::Preview(_) => store.to_owned(),
    };
    let shell = Shell {
        engine: Arc::new(engine),
        shot,
        ready: AtomicBool::new(false),
        pending_quit: AtomicBool::new(false),
        subscription: Arc::new(AtomicU32::new(0)),
    };
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_clipboard_manager::init())
        .manage(shell)
        .manage(shortcuts)
        .manage(language::DesktopLanguage::default())
        .invoke_handler(tauri::generate_handler![
            engine_request,
            read_clipboard_text,
            write_clipboard_text,
            subscribe_engine,
            unsubscribe_engine,
            reconnect_engine,
            frontend_ready,
            driver_setup::driver_setup_status,
            driver_setup::manage_driver,
            open_extensions,
            save_screenshot,
            capture_screenshot,
            screenshot_failed,
            quit_app,
            quit_disconnected,
            language::set_desktop_language,
            shortcuts::recording_shortcuts,
            shortcuts::save_recording_shortcuts,
            shortcuts::capture_recording_shortcuts,
            settings::desktop_info,
            settings::open_location,
            settings::choose_directory,
            settings::choose_file,
            settings::choose_backup_path,
            settings::export_diagnostics,
            settings::component_notices,
            settings::load_desktop_preferences,
            settings::save_desktop_preferences
        ])
        .setup(move |app| {
            let config = app.config().app.windows.first().ok_or("缺少桌面窗口配置")?;
            let preferences = if preview { Ok(None) } else { settings::load_preferences(&preferences_store) };
            let (preferences, error) = match preferences {
                Ok(value) => (value, None),
                Err(error) => (None, Some(error)),
            };
            let mut builder = WebviewWindowBuilder::from_config(app, config)?;
            #[cfg(windows)]
            if !preview {
                builder = builder.decorations(false);
            }
            if !preview && error.is_none() {
                builder = builder.incognito(settings::webview_is_incognito(&preferences_store)?);
                if let Some(path) = settings::webview_data_directory(&preferences_store)? {
                    builder = builder.data_directory(path);
                }
            }
            let init = format!(
                "window.__CUTTLEFISH_PLATFORM__={:?};window.__CUTTLEFISH_SCREENSHOT__={};window.__CUTTLEFISH_PREFERENCES__={};",
                std::env::consts::OS,
                preview,
                json!({"value":preferences,"error":error})
            );
            builder
                .focused(!preview)
                .initialization_script(init)
                .build()?;
            #[cfg(target_os = "macos")]
            mac::install(app)?;
            if !preview { shortcuts::install(app.handle()); }
            Ok(())
        })
        .build(tauri::generate_context!())
        .map_err(|e| e.to_string())?;
    let code = app.run_return(|app, event| match event {
        #[cfg(target_os = "macos")]
        tauri::RunEvent::Reopen { .. } => show(app),
        tauri::RunEvent::WindowEvent {
            event: tauri::WindowEvent::CloseRequested { api, .. },
            label,
            ..
        } if label == "main" => {
            api.prevent_close();
            if cfg!(target_os = "macos") {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.hide();
                }
            } else {
                request_quit(app);
            }
        }
        tauri::RunEvent::MenuEvent(event) if event.id().as_ref() == "stop-and-quit" => {
            request_quit(app)
        }
        tauri::RunEvent::MenuEvent(event) if matches!(event.id().as_ref(), "settings-general" | "settings-about") => {
            show(app);
            let kind = if event.id().as_ref() == "settings-about" { "about" } else { "general" };
            let _ = app.emit("cuttlefish://settings-requested", kind);
        }
        tauri::RunEvent::ExitRequested {
            api, code: None, ..
        } => {
            api.prevent_exit();
            request_quit(app);
        }
        #[cfg(target_os = "macos")]
        tauri::RunEvent::Exit => unsafe { mac::sr_desktop_uninstall() },
        _ => {}
    });
    if code == 0 {
        Ok(())
    } else {
        Err(format!("窗口已退出（{code}）。"))
    }
}
