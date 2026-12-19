//! Real processes with temporary home/XDG/AppData directories and no audio I/O.
use serde_json::Value;
use std::{fs, io::{BufRead, BufReader}, path::{Path, PathBuf}, process::{Child, Command, Output, Stdio},
    sync::atomic::{AtomicU64, Ordering}};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);
const EMPTY: &str = "(version:2,profiles:[(id:1,name:\"Studio\",enabled:false,volume:1.0,muted:false,sources:[],monitors:[],out_channels:2,out_names:[\"L\",\"R\"],wires:[])],virtual_devices:[],active_id:1,next_id:2)";

struct Session { root: PathBuf, children: Vec<Child> }
impl Session {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("cf-config-process-{}-{}", std::process::id(), SEQUENCE.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir(&root).unwrap();
        Self { root, children: Vec::new() }
    }
    fn target(&self) -> PathBuf { self.root.join(".config/cuttlefish") }
    fn source(&self) -> PathBuf {
        #[cfg(target_os = "macos")]
        let root = self.root.join("Library/Application Support");
        #[cfg(windows)]
        let root = self.root.join("AppData/Roaming");
        #[cfg(not(any(target_os = "macos", windows)))]
        let root = self.root.join(".config");
        root.join("SoundRouter")
    }
    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cuttlefish"));
        command.env("HOME", &self.root).env("USERPROFILE", &self.root)
            .env("XDG_CONFIG_HOME", self.root.join(".config"))
            .env("APPDATA", self.root.join("AppData/Roaming"))
            .env("LOCALAPPDATA", self.root.join("AppData/Local"))
            .arg("--no-virtual-devices");
        command
    }
    fn call(&self, args: &[&str], store: Option<&Path>) -> Output {
        let mut command = self.command();
        if let Some(store) = store { command.arg("--config").arg(store); }
        command.args(args).output().unwrap()
    }
    fn json(&self, args: &[&str], store: Option<&Path>) -> Value {
        let output = self.call(args, store);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        serde_json::from_slice(&output.stdout).unwrap()
    }
    fn start(&mut self, store: Option<&Path>) -> u32 {
        let mut command = self.command();
        if let Some(store) = store { command.arg("--config").arg(store); }
        let mut child = command.args(["engine", "serve", "--announce"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let mut ready = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut ready).unwrap();
        let pid = child.id();
        self.children.push(child);
        let result: Result<(), String> = serde_json::from_str(&ready).expect("missing startup result");
        result.unwrap();
        pid
    }
    fn stop(&mut self, store: &Path) {
        self.json(&["engine", "stop", "--json"], Some(store));
        assert!(self.children.last_mut().unwrap().wait().unwrap().success());
    }
    fn populate(&self, directory: &Path) {
        fs::create_dir_all(directory.join("Extensions")).unwrap();
        fs::create_dir(directory.join("Backups")).unwrap();
        for (name, contents) in [("Boards.ron", EMPTY), ("Extensions/voice.srfx.ron", "extension"),
            ("Backups/manual.json", "backup"), ("recording-shortcuts.json", "{\"start\":null,\"stop\":null}"),
            ("backup-settings.json", "{\"directory\":null,\"automatic\":true,\"keep\":20}"),
            ("ui-preferences.json", "{\"version\":1,\"appearance\":{\"theme\":\"dark\"},\"language\":\"en\"}")] {
            fs::write(directory.join(name), contents).unwrap();
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        for child in &mut self.children {
            if child.try_wait().ok().flatten().is_none() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
#[cfg(not(all(windows, feature = "windows-uac2-preview")))]
fn default_migrates_every_sibling_and_explicit_old_alias_connects_same_engine() {
    let mut session = Session::new();
    let source = session.source();
    let target = session.target();
    session.populate(&source);
    let extension_path = source.join("Extensions");
    fs::write(source.join("Boards.ron"), EMPTY.replace("virtual_devices:[]", &format!(
        "virtual_devices:[],plugin_paths:[{}]", serde_json::to_string(&extension_path).unwrap()))).unwrap();
    fs::write(source.join("backup-settings.json"), serde_json::to_vec(&serde_json::json!({
        "directory":source.join("Backups"), "automatic":true, "keep":20,
    })).unwrap()).unwrap();
    let pid = session.start(None);
    let status = session.json(&["status", "--json"], None);
    assert_eq!(status["pid"], pid);
    assert_eq!(
        PathBuf::from(status["config_path"].as_str().unwrap()).canonicalize().unwrap(),
        target.join("Boards.ron").canonicalize().unwrap()
    );
    assert_eq!(session.json(&["status", "--json"], Some(&source.join("Boards.ron")))["pid"], pid);
    assert_eq!(
        PathBuf::from(status["plugin_paths"][0].as_str().unwrap()),
        extension_path
    );
    let backup = session.json(&["request", "{\"op\":\"backup.status\"}"], None);
    assert_eq!(PathBuf::from(backup["directory"].as_str().unwrap()).canonicalize().unwrap(), target.join("Backups").canonicalize().unwrap());
    for path in ["Extensions/voice.srfx.ron", "Backups/manual.json", "backup-settings.json", "recording-shortcuts.json", "ui-preferences.json"] {
        assert_eq!(fs::read(target.join(path)).unwrap(), fs::read(source.join(path)).unwrap());
    }
    session.stop(&target.join("Boards.ron"));
}

#[test]
#[cfg(not(all(windows, feature = "windows-uac2-preview")))]
fn default_keeps_in_use_legacy_session_and_only_migrates_after_it_exits() {
    let mut session = Session::new();
    let source = session.source();
    let target = session.target();
    session.populate(&source);
    let original = fs::read(source.join("Boards.ron")).unwrap();
    let pid = session.start(Some(&source.join("Boards.ron")));
    let status = session.json(&["status", "--json"], None);
    assert_eq!(status["pid"], pid);
    assert_eq!(
        PathBuf::from(status["config_path"].as_str().unwrap()).canonicalize().unwrap(),
        source.join("Boards.ron").canonicalize().unwrap()
    );
    assert!(!target.exists());
    assert_eq!(fs::read(source.join("Boards.ron")).unwrap(), original);
    session.stop(&source.join("Boards.ron"));
    let next = session.start(None);
    assert_ne!(pid, next);
    assert_eq!(
        PathBuf::from(session.json(&["status", "--json"], None)["config_path"].as_str().unwrap()).canonicalize().unwrap(),
        target.join("Boards.ron").canonicalize().unwrap()
    );
    session.stop(&target.join("Boards.ron"));
}

#[test]
#[cfg(not(all(windows, feature = "windows-uac2-preview")))]
fn populated_target_is_preserved_and_running_legacy_still_wins_until_idle() {
    let mut session = Session::new();
    let source = session.source();
    let target = session.target();
    session.populate(&source);
    session.populate(&target);
    let target_data = EMPTY.replace("Studio", "Target");
    fs::write(target.join("Boards.ron"), &target_data).unwrap();
    let output = session.call(&["status", "--json"], None);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--config"));
    assert_eq!(fs::read_to_string(target.join("Boards.ron")).unwrap(), target_data);
    assert_eq!(fs::read_to_string(source.join("Boards.ron")).unwrap(), EMPTY);
    let pid = session.start(Some(&source.join("Boards.ron")));
    assert_eq!(session.json(&["status", "--json"], None)["pid"], pid);
    assert_eq!(fs::read_to_string(target.join("Boards.ron")).unwrap(), target_data);
    session.stop(&source.join("Boards.ron"));
}

#[test]
fn explicit_configuration_bypasses_legacy_scanning_and_default_conflicts() {
    let mut session = Session::new();
    let source = session.source();
    let target = session.target();
    session.populate(&source);
    session.populate(&target);
    fs::write(source.join("Boards.ron"), "invalid legacy data").unwrap();
    let explicit = session.root.join("custom/Other.ron");
    fs::create_dir(explicit.parent().unwrap()).unwrap();
    fs::write(&explicit, EMPTY).unwrap();
    let pid = session.start(Some(&explicit));
    let status = session.json(&["status", "--json"], Some(&explicit));
    assert_eq!(status["pid"], pid);
    assert_eq!(
        PathBuf::from(status["config_path"].as_str().unwrap()).canonicalize().unwrap(),
        explicit.canonicalize().unwrap()
    );
    assert_eq!(
        PathBuf::from(status["extensions_dir"].as_str().unwrap()).parent().unwrap().canonicalize().unwrap(),
        explicit.parent().unwrap().canonicalize().unwrap()
    );
    assert_eq!(
        PathBuf::from(status["extensions_dir"].as_str().unwrap()).file_name().unwrap(),
        "Extensions"
    );
    #[cfg(windows)]
    {
        assert!(!status["config_path"].as_str().unwrap().starts_with(r"\\?\"));
        assert!(!status["extensions_dir"].as_str().unwrap().starts_with(r"\\?\"));
    }
    assert_eq!(fs::read_to_string(source.join("Boards.ron")).unwrap(), "invalid legacy data");
    assert_eq!(fs::read_to_string(target.join("Boards.ron")).unwrap(), EMPTY);
    assert!(!source.join(".legacy-location.json").exists());
    session.stop(&explicit);
}
