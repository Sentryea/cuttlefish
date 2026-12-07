use super::*;
use super::language::{DesktopLanguage, Language};
use std::ffi::{c_char, c_void, CStr};
use tauri::menu::{MenuBuilder, MenuItem, PredefinedMenuItem, Submenu, SubmenuBuilder};
static APP: std::sync::OnceLock<AppHandle> = std::sync::OnceLock::new();
extern "C" {
    fn sr_desktop_install(callback: extern "C" fn()) -> bool;
    pub(super) fn sr_desktop_uninstall();
    fn sr_snapshot_png(
        view: *mut c_void,
        reply: extern "C" fn(*mut c_void, *const u8, usize, *const c_char),
        context: *mut c_void,
    );
}
pub fn snapshot(window: tauri::WebviewWindow, path: PathBuf) -> Result<(), String> {
    let app = window.app_handle().clone();
    extern "C" fn finished(ctx: *mut c_void, data: *const u8, len: usize, err: *const c_char) {
        // WebKit calls its completion exactly once, with data valid until it returns.
        let (app, path) = *unsafe { Box::from_raw(ctx.cast::<(AppHandle, PathBuf)>()) };
        let result = if !err.is_null() {
            Err(unsafe { CStr::from_ptr(err) }
                .to_string_lossy()
                .into_owned())
        } else if data.is_null() || len == 0 {
            Err("WebKit 没有返回图像。".into())
        } else {
            write_screenshot(&path, unsafe { std::slice::from_raw_parts(data, len) })
                .map_err(|e| e.to_string())
        };
        match result {
            Ok(()) => {
                println!("wrote {}", path.display());
                app.exit(0)
            }
            Err(e) => {
                eprintln!("截图失败（{}）：{e}", path.display());
                app.exit(1)
            }
        }
    }
    window
        .with_webview(move |webview| unsafe {
            sr_snapshot_png(
                webview.inner(),
                finished,
                Box::into_raw(Box::new((app, path))).cast(),
            );
        })
        .map_err(|e| e.to_string())
}
extern "C" fn quit() {
    if let Some(app) = APP.get() {
        request_quit(app);
    }
}

struct NativeMenu {
    edit: Submenu<tauri::Wry>,
    window: Submenu<tauri::Wry>,
    about: MenuItem<tauri::Wry>,
    settings: MenuItem<tauri::Wry>,
    quit: MenuItem<tauri::Wry>,
    actions: Vec<(PredefinedMenuItem<tauri::Wry>, &'static str, &'static str)>,
}

impl NativeMenu {
    fn set_language(&self, language: Language) -> tauri::Result<()> {
        self.edit.set_text(language.text("编辑", "Edit"))?;
        self.window.set_text(language.text("窗口", "Window"))?;
        self.about.set_text(language.text("关于 cuttlefish", "About cuttlefish"))?;
        self.settings.set_text(language.text("设置…", "Settings…"))?;
        self.quit.set_text(language.text("停止音频并退出 cuttlefish", "Stop Audio and Quit cuttlefish"))?;
        for (item, chinese, english) in &self.actions {
            item.set_text(language.text(chinese, english))?;
        }
        Ok(())
    }
}

pub(super) fn set_language(app: &AppHandle, language: Language) -> Result<(), String> {
    app.state::<NativeMenu>().set_language(language).map_err(|e| e.to_string())
}

pub fn install(app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let quit_item = MenuItem::with_id(
        app,
        "stop-and-quit",
        "停止音频并退出 cuttlefish",
        true,
        Some("Cmd+Q"),
    )?;
    let about_item = MenuItem::with_id(app, "settings-about", "关于 cuttlefish", true, None::<&str>)?;
    let settings_item = MenuItem::with_id(app, "settings-general", "设置…", true, Some("Cmd+,"))?;
    // Keep the native items and their selectors/accelerators alive when changing
    // labels. In particular, changing language must never reinstall the quit hook.
    let hide = PredefinedMenuItem::hide(app, None)?;
    let hide_others = PredefinedMenuItem::hide_others(app, None)?;
    let show_all = PredefinedMenuItem::show_all(app, None)?;
    let undo = PredefinedMenuItem::undo(app, None)?;
    let redo = PredefinedMenuItem::redo(app, None)?;
    let cut = PredefinedMenuItem::cut(app, None)?;
    let copy = PredefinedMenuItem::copy(app, None)?;
    let paste = PredefinedMenuItem::paste(app, None)?;
    let select_all = PredefinedMenuItem::select_all(app, None)?;
    let minimize = PredefinedMenuItem::minimize(app, None)?;
    let fullscreen = PredefinedMenuItem::fullscreen(app, None)?;
    let close = PredefinedMenuItem::close_window(app, None)?;
    let application = SubmenuBuilder::new(app, "cuttlefish")
        .item(&about_item)
        .separator()
        .item(&settings_item)
        .separator()
        .item(&hide)
        .item(&hide_others)
        .item(&show_all)
        .separator()
        .item(&quit_item)
        .build()?;
    let edit = SubmenuBuilder::new(app, "编辑")
        .item(&undo)
        .item(&redo)
        .separator()
        .item(&cut)
        .item(&copy)
        .item(&paste)
        .item(&select_all)
        .build()?;
    let window = SubmenuBuilder::new(app, "窗口")
        .item(&minimize)
        .item(&fullscreen)
        .separator()
        .item(&close)
        .build()?;
    let menu = MenuBuilder::new(app).items(&[&application, &edit, &window]).build()?;
    let labels = NativeMenu {
        edit, window, about: about_item, settings: settings_item, quit: quit_item,
        actions: vec![
            (hide, "隐藏 cuttlefish", "Hide cuttlefish"),
            (hide_others, "隐藏其他", "Hide Others"),
            (show_all, "显示全部", "Show All"),
            (undo, "撤销", "Undo"),
            (redo, "重做", "Redo"),
            (cut, "剪切", "Cut"),
            (copy, "拷贝", "Copy"),
            (paste, "粘贴", "Paste"),
            (select_all, "全选", "Select All"),
            (minimize, "最小化", "Minimize"),
            (fullscreen, "进入全屏幕", "Enter Full Screen"),
            (close, "关闭窗口", "Close Window"),
        ],
    };
    labels.set_language(app.state::<DesktopLanguage>().get())?;
    app.set_menu(menu)?;
    app.manage(labels);
    let _ = APP.set(app.handle().clone());
    if !unsafe { sr_desktop_install(quit) } {
        return Err("无法接管 macOS 的退出请求。".into());
    }
    Ok(())
}
