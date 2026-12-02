use super::*;
use std::ffi::{c_char, c_void, CStr};
use tauri::menu::{MenuBuilder, MenuItem, SubmenuBuilder};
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
pub fn install(app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let quit_item = MenuItem::with_id(
        app,
        "stop-and-quit",
        "停止音频并退出 cuttlefish",
        true,
        Some("Cmd+Q"),
    )?;
    let application = SubmenuBuilder::new(app, "cuttlefish")
        .about(None)
        .separator()
        .hide()
        .hide_others()
        .show_all()
        .separator()
        .item(&quit_item)
        .build()?;
    let edit = SubmenuBuilder::new(app, "编辑")
        .undo()
        .redo()
        .separator()
        .cut()
        .copy()
        .paste()
        .select_all()
        .build()?;
    let window = SubmenuBuilder::new(app, "窗口")
        .minimize()
        .fullscreen()
        .separator()
        .close_window()
        .build()?;
    app.set_menu(
        MenuBuilder::new(app)
            .items(&[&application, &edit, &window])
            .build()?,
    )?;
    let _ = APP.set(app.handle().clone());
    if !unsafe { sr_desktop_install(quit) } {
        return Err("无法接管 macOS 的退出请求。".into());
    }
    Ok(())
}
