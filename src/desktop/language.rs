//! The web client owns language selection and persistence. Native UI only keeps
//! the resolved language for this desktop process.
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, State};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Language {
    Chinese,
    English,
}

impl Language {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "zh-CN" => Ok(Self::Chinese),
            "en" => Ok(Self::English),
            _ => Err("不支持的桌面语言，请使用 zh-CN 或 en。".into()),
        }
    }

    pub(super) fn text(self, chinese: &'static str, english: &'static str) -> &'static str {
        match self {
            Self::Chinese => chinese,
            Self::English => english,
        }
    }
}

#[derive(Default)]
pub(super) struct DesktopLanguage(AtomicBool);

impl DesktopLanguage {
    pub(super) fn get(&self) -> Language {
        if self.0.load(Ordering::Acquire) {
            Language::English
        } else {
            Language::Chinese
        }
    }

    fn set(&self, language: Language) {
        self.0.store(language == Language::English, Ordering::Release);
    }
}

#[tauri::command]
pub(super) fn set_desktop_language(
    app: AppHandle,
    state: State<'_, DesktopLanguage>,
    language: String,
) -> Result<(), String> {
    let language = Language::parse(&language)?;
    #[cfg(target_os = "macos")]
    super::mac::set_language(&app, language)?;
    #[cfg(not(target_os = "macos"))]
    let _ = app;
    state.set(language);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_resolved_supported_languages() {
        assert_eq!(Language::parse("zh-CN").unwrap(), Language::Chinese);
        assert_eq!(Language::parse("en").unwrap(), Language::English);
        for invalid in ["system", "zh", "en-US", "", "EN", "fr"] {
            assert!(Language::parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn language_changes_are_process_local_and_reversible() {
        let state = DesktopLanguage::default();
        assert_eq!(state.get(), Language::Chinese);
        state.set(Language::parse("en").unwrap());
        assert_eq!(state.get().text("选择目录", "Choose folder"), "Choose folder");
        assert!(Language::parse("system").is_err());
        assert_eq!(state.get(), Language::English);
        state.set(Language::parse("zh-CN").unwrap());
        assert_eq!(state.get().text("选择目录", "Choose folder"), "选择目录");
        assert_eq!(DesktopLanguage::default().get(), Language::Chinese);
    }
}
