use super::{Action, DriverInfo, Installation, Outcome};
use crate::{config, publishing};

pub(super) fn status() -> Result<DriverInfo, String> {
    let enabled = publishing::enabled(&config::directory()?).map_err(|error| error.to_string())?;
    Ok(DriverInfo {
        state: if enabled { Installation::Installed } else { Installation::Absent },
        can_install: !enabled,
        can_uninstall: enabled,
        reason: (!crate::virtual_audio::Publisher::tools_available()).then_some(
            "缺少 PipeWire 工具。请通过发行版安装 pw-dump、pw-loopback、pw-cat 和 pw-link。"),
    })
}

pub(super) fn manage(action: Action) -> Result<Outcome, String> {
    publishing::set_enabled(&config::directory()?, action == Action::Install)
        .map(|()| Outcome::Completed).map_err(|error| error.to_string())
}
