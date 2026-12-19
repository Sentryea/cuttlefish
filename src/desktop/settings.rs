//! Desktop-only file pickers and support information. Configuration restores
//! still go through the engine's revision-checked transaction.
use crate::control::settings::display_path;
use super::{language::{DesktopLanguage, Language}, Connection, Shell};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{fs, io::{Read, Write}, path::{Path, PathBuf}, process::Command,
    sync::atomic::{AtomicU64, Ordering}};
use tauri::State;

fn store(state: &Shell) -> Result<&Path, String> {
    match &*state.engine {
        Connection::Remote { client, .. } => Ok(&client.store),
        Connection::Preview(_) => Err("只读预览不能访问本机设置。".into()),
    }
}

fn recordings() -> Result<PathBuf, String> {
    crate::audio::media::recording_directory().ok_or_else(|| "找不到音乐目录。".into())
}

fn info(state: &Shell) -> Result<Value, String> {
    let store = store(state)?;
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    #[cfg(all(windows, feature = "windows-desktop"))]
    let cli = executable.with_file_name("cuttlefish-cli.exe");
    #[cfg(not(all(windows, feature = "windows-desktop")))]
    let cli = &executable;
    let engine_settings = state.engine.request(json!({"op":"settings.status"})).ok();
    let recordings_dir = engine_settings
        .as_ref()
        .and_then(|s| s["recordings_dir"].as_str())
        .map(str::to_owned)
        .or_else(|| recordings().ok().map(|p| display_path(&p)));
    let extensions_dir = engine_settings
        .as_ref()
        .and_then(|s| s["extensions_dir"].as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| display_path(&crate::control::settings::default_extensions_dir(store)));
    Ok(json!({
        "version": env!("CUTTLEFISH_PRODUCT_VERSION"),
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "executable": display_path(&executable),
        "cli_executable": display_path(&cli),
        "config_path": display_path(store),
        "config_dir": store.parent().map(display_path),
        "default_config_dir": display_path(&crate::config::directory()?),
        "extensions_dir": extensions_dir,
        "recordings_dir": recordings_dir.ok_or_else(|| "找不到音乐目录。".to_owned())?,
        "bundle_id": "io.soundrouter.app"
    }))
}

#[tauri::command]
pub(super) fn desktop_info(state: State<'_, Shell>) -> Result<Value, String> {
    info(&state)
}

const PREFERENCES_LIMIT: u64 = 64 * 1024;
static PREFERENCES_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Preferences {
    version: u32,
    appearance: Option<Value>,
    language: Option<String>,
}

impl Default for Preferences {
    fn default() -> Self { Self { version: 1, appearance: None, language: None } }
}

fn preferences_path(store: &Path) -> Result<PathBuf, String> {
    let store = crate::ipc::canonical_store(store).map_err(|e| e.to_string())?;
    Ok(store.parent().ok_or("存档路径缺少父目录。")?.join("ui-preferences.json"))
}

fn read_preferences(path: &Path) -> Result<Option<Preferences>, String> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("无法读取界面偏好 {}：{e}", path.display())),
    };
    let mut bytes = Vec::new();
    file.take(PREFERENCES_LIMIT + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > PREFERENCES_LIMIT { return Err("界面偏好文件超过 64 KiB。".into()); }
    let preferences: Preferences = serde_json::from_slice(&bytes)
        .map_err(|e| format!("界面偏好文件无效 {}：{e}", path.display()))?;
    if preferences.version != 1 { return Err("界面偏好版本不受支持。".into()); }
    validate_preference_fields(&serde_json::to_value(&preferences).map_err(|e| e.to_string())?, true)?;
    Ok(Some(preferences))
}

fn validate_preference_fields(value: &Value, allow_version: bool) -> Result<(), String> {
    let object = value.as_object().ok_or("界面偏好需要 JSON 对象。")?;
    for (key, value) in object {
        match key.as_str() {
            "version" if allow_version => {}
            "appearance" if value.is_object() || value.is_null() => {}
            "language" if value.is_null() || matches!(value.as_str(), Some("system" | "zh-CN" | "en")) => {}
            _ => return Err(format!("无效的界面偏好字段：{key}。")),
        }
    }
    Ok(())
}

/// Read before creating the WebView. The client imports its old localStorage
/// only when this is absent; the file is authoritative after the first import.
pub(super) fn load_preferences(store: &Path) -> Result<Option<Value>, String> {
    read_preferences(&preferences_path(store)?)?
        .map(serde_json::to_value).transpose().map_err(|e| e.to_string())
}

fn preferences_imported(path: &Path) -> Result<bool, String> {
    Ok(read_preferences(path)?.is_some_and(|p| p.appearance.is_some() && p.language.is_some()))
}

/// Keep the old WebView store for the first import. A later launch may move to
/// the configured directory once both appearance and language are in the file.
/// WKWebView does not implement an arbitrary data-directory path.
pub(super) fn webview_data_directory(store: &Path) -> Result<Option<PathBuf>, String> {
    let path = preferences_path(store)?;
    let imported = preferences_imported(&path)?;
    Ok((imported && !cfg!(target_os = "macos"))
        .then(|| path.parent().unwrap().join("WebView")))
}

/// WKWebView uses a nonpersistent data store after both preference sections
/// have been saved. The first launch must retain the old persistent store so
/// the frontend can import its localStorage before this changes on a later launch.
pub(super) fn webview_is_incognito(store: &Path) -> Result<bool, String> {
    let imported = preferences_imported(&preferences_path(store)?)?;
    Ok(imported && cfg!(target_os = "macos"))
}

#[tauri::command]
pub(super) fn load_desktop_preferences(state: State<'_, Shell>) -> Result<Option<Value>, String> {
    load_preferences(store(&state)?)
}

fn save_preferences(store: &Path, patch: Value) -> Result<Value, String> {
    validate_preference_fields(&patch, false)?;
    let path = preferences_path(store)?;
    let parent = path.parent().unwrap();
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let lock = fs::OpenOptions::new().create(true).truncate(false).read(true).write(true)
        .open(parent.join("ui-preferences.lock")).map_err(|e| e.to_string())?;
    lock.lock().map_err(|e| e.to_string())?;
    let mut current = read_preferences(&path)?.unwrap_or_default();
    if let Some(value) = patch.get("appearance") {
        current.appearance = (!value.is_null()).then(|| value.clone());
    }
    if let Some(value) = patch.get("language") {
        current.language = value.as_str().map(str::to_owned);
    }
    let data = serde_json::to_vec_pretty(&current).map_err(|e| e.to_string())?;
    if data.len() as u64 > PREFERENCES_LIMIT { return Err("界面偏好文件超过 64 KiB。".into()); }
    let temporary = parent.join(format!(".ui-preferences-{}-{}.tmp", std::process::id(),
        PREFERENCES_SEQUENCE.fetch_add(1, Ordering::Relaxed)));
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&temporary).map_err(|e| e.to_string())?;
    let result = (|| {
        file.write_all(&data)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, &path)
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&temporary);
        return Err(format!("无法保存界面偏好 {}：{error}", path.display()));
    }
    serde_json::to_value(current).map_err(|e| e.to_string())
}

#[tauri::command]
pub(super) fn save_desktop_preferences(state: State<'_, Shell>, patch: Value) -> Result<Value, String> {
    save_preferences(store(&state)?, patch)
}

#[tauri::command]
pub(super) async fn open_location(state: State<'_, Shell>, location: String) -> Result<(), String> {
    let store = store(&state)?.to_owned();
    let engine = state.engine.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let parent = store.parent().ok_or("没有配置目录。")?;
        let path = match location.as_str() {
            "config" => crate::control::settings::clean_path(parent),
            "extensions" => {
                let status = engine.request(json!({"op":"settings.status"}))?;
                PathBuf::from(status["extensions_dir"].as_str().ok_or("没有扩展目录。")?)
            }
            "recordings" => {
                let status = engine.request(json!({"op":"settings.status"}))?;
                match status["recordings_dir"].as_str() {
                    Some(dir) => PathBuf::from(dir),
                    None => recordings()?,
                }
            }
            "backups" => {
                let status = engine.request(json!({"op":"backup.status"}))?;
                PathBuf::from(status["directory"].as_str().ok_or("没有备份目录。")?)
            }
            "application" => crate::control::settings::clean_path(
                std::env::current_exe()
                    .map_err(|e| e.to_string())?
                    .parent()
                    .ok_or("找不到程序目录。")?,
            ),
            _ => return Err("未知的位置。".into()),
        };
        let path = crate::control::settings::clean_path(&path);
        fs::create_dir_all(&path).map_err(|e| format!("无法打开 {}：{e}", path.display()))?;
        Command::new(crate::platform::OPEN_DIRECTORY).arg(&path).spawn()
            .map(|_| ()).map_err(|e| format!("无法打开 {}：{e}", path.display()))
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub(super) async fn choose_directory(
    window: tauri::WebviewWindow,
    state: State<'_, Shell>,
    language: State<'_, DesktopLanguage>,
    kind: String,
    directory: Option<String>,
) -> Result<Option<String>, String> {
    store(&state)?;
    let language = language.get();
    let title = match kind.as_str() {
        "extensions" => language.text("选择扩展目录", "Choose extensions folder"),
        "recordings" => language.text("选择录音目录", "Choose recordings folder"),
        "plugins" => language.text("选择插件扫描目录", "Choose plugin search folder"),
        _ => return Err("未知的目录类型。".into()),
    };
    let mut dialog = rfd::AsyncFileDialog::new()
        .set_parent(&window)
        .set_can_create_directories(true)
        .set_title(title);
    if let Some(directory) = directory.filter(|d| Path::new(d).is_dir()) {
        dialog = dialog.set_directory(directory);
    }
    Ok(dialog.pick_folder().await.map(|folder| display_path(folder.path())))
}

#[tauri::command]
pub(super) async fn choose_file(
    window: tauri::WebviewWindow,
    state: State<'_, Shell>,
    language: State<'_, DesktopLanguage>,
    kind: String,
    directory: Option<String>,
) -> Result<Option<String>, String> {
    store(&state)?;
    let language = language.get();
    let mut dialog = rfd::AsyncFileDialog::new().set_parent(&window);
    if let Some(directory) = directory.as_deref() {
        let candidate = Path::new(directory);
        let dir = if candidate.is_dir() {
            Some(candidate)
        } else {
            candidate.parent().filter(|p| p.is_dir())
        };
        if let Some(dir) = dir {
            dialog = dialog.set_directory(dir);
        }
    }
    dialog = match kind.as_str() {
        "rvc-model" => dialog
            .set_title(language.text("选择 RVC 模型文件", "Choose RVC model file"))
            .add_filter(language.text("RVC 模型", "RVC model"), &["pth", "pt", "onnx"]),
        "rvc-index" => dialog
            .set_title(language.text("选择 RVC 索引文件", "Choose RVC feature index"))
            .add_filter(language.text("Faiss 索引", "Faiss index"), &["index"]),
        "rvc-script" => dialog
            .set_title(language.text("选择 RVC Sidecar 脚本", "Choose RVC sidecar script"))
            .add_filter(language.text("Python 脚本", "Python script"), &["py"]),
        "rvc-python" => {
            let dialog = dialog.set_title(language.text("选择 Python 可执行文件", "Choose Python executable"));
            #[cfg(windows)]
            let dialog = dialog.add_filter(language.text("可执行文件", "Executable"), &["exe", "bat", "cmd"]);
            dialog
        }
        _ => return Err("未知的文件类型。".into()),
    };
    Ok(dialog.pick_file().await.map(|file| display_path(file.path())))
}

#[tauri::command]
pub(super) async fn choose_backup_path(
    window: tauri::WebviewWindow, state: State<'_, Shell>, language: State<'_, DesktopLanguage>,
    kind: String, directory: Option<String>,
) -> Result<Option<PathBuf>, String> {
    store(&state)?;
    let language = language.get();
    let mut dialog = rfd::AsyncFileDialog::new().set_parent(&window).set_can_create_directories(true);
    if let Some(directory) = directory { dialog = dialog.set_directory(directory); }
    let selected = match kind.as_str() {
        "folder" => dialog.set_title(language.text("选择备份与同步目录", "Choose backup and sync folder"))
            .pick_folder().await,
        "file" => dialog.set_title(language.text("选择要恢复的接线配置", "Choose a routing configuration to restore"))
            .add_filter(language.text("cuttlefish 配置", "cuttlefish configuration"), &["json", "ron"])
            .pick_file().await,
        _ => return Err("未知的文件选择类型。".into()),
    };
    Ok(selected.map(|file| file.path().to_owned()))
}

// Keep the diagnostic readable and omit the full graph, paths to media files,
// plugin state and system shortcut bindings.
fn diagnostic(info: Value, mut request: impl FnMut(Value) -> Result<Value, String>) -> Value {
    let result = |result: Result<Value, String>| match result {
        Ok(data) => data,
        Err(error) => json!({"error":error}),
    };
    let status = match request(json!({"op":"status"})) {
        Ok(s) => json!({
            "pid":s["pid"], "revision":s["revision"], "publish":s["publish"],
            "active_id":s["active_id"], "config_path":s["config_path"], "devices":s["devices"],
            "profiles":s["profiles"].as_array().map(|profiles| profiles.iter().map(|p| json!({
                "id":p["id"], "name":p["name"], "enabled":p["enabled"], "sample_rate":p["sample_rate"],
                "nodes":p["nodes"].as_array().map(Vec::len), "wires":p["wires"].as_array().map(Vec::len)
            })).collect::<Vec<_>>())
        }),
        Err(error) => json!({"error":error}),
    };
    let telemetry = result(request(json!({"op":"sync"})).map(|data| data["telemetry"].clone()));
    let plugins = result(request(json!({"op":"plugins.list"})).map(|data| json!({"busy":data["busy"],"errors":data["errors"]})));
    let media = result(request(json!({"op":"io.list"})).map(|data| data["media"].clone()));
    json!({"format":"cuttlefish-diagnostics", "created_at":chrono::Utc::now().to_rfc3339(),
        "application":info,"engine":status,"telemetry":telemetry,"plugins":plugins,"media":media})
}

fn write_report(path: &Path, data: &Value) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(data).map_err(|e| e.to_string())?;
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&temporary)
        .map_err(|e| format!("无法保存诊断报告 {}：{e}", path.display()))?;
    let result = (|| -> std::io::Result<()> {
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)
    })();
    if result.is_err() { let _ = fs::remove_file(&temporary); }
    result.map_err(|e| format!("无法保存诊断报告 {}：{e}", path.display()))
}

#[tauri::command]
pub(super) async fn export_diagnostics(
    window: tauri::WebviewWindow, state: State<'_, Shell>, language: State<'_, DesktopLanguage>,
) -> Result<Option<PathBuf>, String> {
    let info = info(&state)?;
    let language = language.get();
    let engine = state.engine.clone();
    let filename = format!("cuttlefish-diagnostics-{}.json", chrono::Local::now().format("%Y%m%d-%H%M%S"));
    let selected = rfd::AsyncFileDialog::new().set_parent(&window)
        .set_title(language.text("导出诊断报告", "Export diagnostics"))
        .set_file_name(filename).add_filter(language.text("JSON 诊断报告", "JSON diagnostic report"), &["json"])
        .save_file().await;
    let Some(file) = selected else { return Ok(None); };
    let path = file.path().to_owned();
    tauri::async_runtime::spawn_blocking(move || {
        let report = diagnostic(info, |request| engine.request(request));
        write_report(&path, &report)?;
        Ok(Some(path))
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub(super) fn component_notices(language: State<'_, DesktopLanguage>) -> Value {
    notices(language.get())
}

fn notices(language: Language) -> Value {
    json!([
        {"name":language.text("Splitwave · UDP 音频协议参考", "Splitwave · UDP audio protocol reference"), "text":include_str!("../audio/network/LICENSE.splitwave")},
        {"name":language.text("opus1 · Opus 编解码绑定", "opus1 · Opus codec bindings"), "text":include_str!("../audio/network/LICENSE.opus1")},
        {"name":language.text("Clack · CLAP 宿主", "Clack · CLAP host"), "text":include_str!("../plugins/hosted/licenses/Clack-MIT.txt")},
        {"name":"clap-sys · CLAP ABI", "text":include_str!("../plugins/hosted/licenses/clap-sys-MIT.txt")},
        {"name":language.text("libloading · 动态插件加载", "libloading · Dynamic plugin loading"), "text":include_str!("../plugins/hosted/licenses/libloading-ISC.txt")}
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferences_import_and_partial_updates_survive_restart_without_resetting_other_fields() {
        let directory = std::env::temp_dir().join(format!("cuttlefish-ui-preferences-{}-{}", std::process::id(),
            PREFERENCES_SEQUENCE.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir(&directory).unwrap();
        let store = directory.join("Boards.ron");
        assert_eq!(load_preferences(&store).unwrap(), None);
        assert_eq!(webview_data_directory(&store).unwrap(), None);
        let appearance = json!({"theme":"dark", "sideWidth":180, "catalogCollapsed":true});
        let imported = save_preferences(&store, json!({"appearance":appearance,"language":"en"})).unwrap();
        assert_eq!(imported, json!({"version":1,"appearance":appearance,"language":"en"}));
        assert_eq!(load_preferences(&store).unwrap(), Some(imported));
        let expected_webview = (!cfg!(target_os = "macos")).then(|| directory.canonicalize().unwrap().join("WebView"));
        assert_eq!(webview_data_directory(&store).unwrap(), expected_webview);
        save_preferences(&store, json!({"language":"zh-CN"})).unwrap();
        let reloaded = load_preferences(&store).unwrap().unwrap();
        assert_eq!(reloaded["appearance"], appearance);
        assert_eq!(reloaded["language"], "zh-CN");
        let original = fs::read(directory.join("ui-preferences.json")).unwrap();
        for patch in [json!({"language":"fr"}), json!({"appearance":"dark"}), json!({"config_path":"other"}), json!(null)] {
            assert!(save_preferences(&store, patch).is_err());
            assert_eq!(fs::read(directory.join("ui-preferences.json")).unwrap(), original);
        }
        fs::write(directory.join("ui-preferences.json"), "corrupt").unwrap();
        assert!(save_preferences(&store, json!({"language":"en"})).is_err());
        assert_eq!(fs::read_to_string(directory.join("ui-preferences.json")).unwrap(), "corrupt");
        assert!(!store.exists(), "UI preferences must never create an engine configuration");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn webview_waits_for_both_preferences_before_replacing_legacy_storage() {
        let directory = std::env::temp_dir().join(format!("cuttlefish-webview-preferences-{}-{}", std::process::id(),
            PREFERENCES_SEQUENCE.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir(&directory).unwrap();
        let store = directory.join("Boards.ron");
        let assert_legacy = || {
            assert_eq!(webview_data_directory(&store).unwrap(), None);
            assert!(!webview_is_incognito(&store).unwrap());
        };
        assert_legacy();
        save_preferences(&store, json!({"appearance":{"theme":"dark"}})).unwrap();
        assert_legacy();
        save_preferences(&store, json!({"language":"system"})).unwrap();
        assert_eq!(webview_is_incognito(&store).unwrap(), cfg!(target_os = "macos"));
        let expected_directory = (!cfg!(target_os = "macos")).then(|| directory.canonicalize().unwrap().join("WebView"));
        assert_eq!(webview_data_directory(&store).unwrap(), expected_directory);
        save_preferences(&store, json!({"appearance":null})).unwrap();
        assert_legacy();
        fs::write(directory.join("ui-preferences.json"), "corrupt").unwrap();
        assert!(webview_is_incognito(&store).is_err());
        assert!(webview_data_directory(&store).is_err());
        assert!(!store.exists());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn component_notices_translate_names_and_preserve_license_sources() {
        let chinese = notices(Language::Chinese);
        let english = notices(Language::English);
        let chinese = chinese.as_array().unwrap();
        let english = english.as_array().unwrap();
        assert_eq!(chinese.len(), english.len());
        assert_eq!(chinese[0]["name"], "Splitwave · UDP 音频协议参考");
        assert_eq!(english[0]["name"], "Splitwave · UDP audio protocol reference");
        for (chinese, english) in chinese.iter().zip(english) {
            assert_eq!(chinese["text"], english["text"]);
            assert!(!english["text"].as_str().unwrap().is_empty());
            assert!(english["name"].as_str().unwrap().chars().all(|c| !('\u{4e00}'..='\u{9fff}').contains(&c)));
        }
    }

    #[test]
    fn support_report_excludes_graph_and_survives_disconnection() {
        let report = diagnostic(json!({"version":"0.1.0000"}), |q| match q["op"].as_str().unwrap() {
            "status" => Ok(json!({"pid":5,"revision":9,"profiles":[{"name":"Voice","enabled":true,
                "nodes":[{"file":{"path":"/private/media.wav"}}],"wires":[]}]})),
            "sync" => Ok(json!({"state":{"secret":"omit"},"telemetry":{"frames":123}})),
            _ => Err("引擎未连接".into()),
        });
        assert_eq!(report["engine"]["profiles"][0]["nodes"], 1);
        assert_eq!(report["telemetry"]["frames"], 123);
        assert_eq!(report["plugins"]["error"], "引擎未连接");
        assert!(!report.to_string().contains("/private/media.wav"));
        assert!(!report.to_string().contains("secret"));
        let offline = diagnostic(json!({"version":"0.1.0000"}), |_| Err("offline".into()));
        assert_eq!(offline["engine"]["error"], "offline");
        assert_eq!(offline["application"]["version"], "0.1.0000");
    }
}
