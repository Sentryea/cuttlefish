//! Real CLI/engine processes, with no audio streams or HAL publication.
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::mpsc,
    time::Duration,
};

const EMPTY: &str = "(version:2,profiles:[(id:1,name:\"Studio\",enabled:false,volume:1.0,muted:false,sources:[],monitors:[],out_channels:2,out_names:[\"L\",\"R\"],wires:[])],virtual_devices:[],active_id:1,next_id:2)";
struct Session(PathBuf);
impl Session {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("sr-ipc-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("Test.ron"), EMPTY).unwrap();
        Self(dir)
    }
    fn command(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_cuttlefish"));
        c.arg("--config")
            .arg(self.0.join("Test.ron"))
            .arg("--no-virtual-devices");
        c
    }
    fn call(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }
    fn json(&self, args: &[&str]) -> Value {
        state(self.call(args))
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.call(&["engine", "stop"]);
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn state(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn simultaneous_launchers_share_a_writer_and_subscribers_see_other_clients_edits() {
    let session = Session::new("share");
    assert!(
        !session.call(&["status", "--json"]).status.success(),
        "status must not launch audio"
    );
    let [a, b] = std::thread::scope(|s| {
        let a = s.spawn(|| session.json(&["engine", "start", "--json"]));
        let b = s.spawn(|| session.json(&["engine", "start", "--json"]));
        [a.join().unwrap(), b.join().unwrap()]
    });
    assert_eq!(a["pid"], b["pid"]);
    assert_eq!(a["pid"], session.json(&["status", "--json"])["pid"]);
    assert!(
        !session.call(&["engine", "serve"]).status.success(),
        "a second server must not displace a live owner"
    );
    let mut watch = session
        .command()
        .arg("watch")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let stdout = watch.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let listener = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx
                .send(serde_json::from_str::<Value>(&line).unwrap())
                .is_err()
            {
                break;
            }
        }
    });
    let initial = rx.recv_timeout(Duration::from_secs(8)).unwrap();
    assert_eq!(initial["state"]["profiles"][0]["enabled"], false);
    let running = session.json(&["profile", "start", "1", "--json"]);
    assert_eq!(running["profiles"][0]["enabled"], true);
    let update = rx
        .iter()
        .take(15)
        .find(|u| u["state"]["profiles"][0]["enabled"] == true)
        .expect("subscription missed CLI start");
    assert_eq!(update["revision"], running["revision"]);
    let stale = json!({"op":"quit","expected_revision":initial["revision"]});
    assert!(!session
        .call(&["request", &stale.to_string()])
        .status
        .success());
    assert_eq!(
        session.json(&["status", "--json"])["profiles"][0]["enabled"],
        true
    );
    let stopped = session.json(&["engine", "stop", "--json"]);
    assert_eq!(stopped["profiles"][0]["enabled"], false);
    watch.wait().unwrap();
    listener.join().unwrap();
    let reopened = session.json(&["engine", "start", "--json"]);
    assert_ne!(a["pid"], reopened["pid"]);
    assert_eq!(stopped["profiles"], reopened["profiles"]);
}

#[test]
fn failed_start_reports_the_store_error_and_releases_the_lock() {
    let session = Session::new("recovery");
    let file = session.0.join("Test.ron");
    fs::write(&file, "invalid").unwrap();
    let err = session.call(&["engine", "start"]);
    assert!(!err.status.success());
    assert!(String::from_utf8_lossy(&err.stderr).contains("Test.ron"));
    assert_eq!(fs::read_to_string(&file).unwrap(), "invalid");
    fs::write(file, EMPTY).unwrap();
    assert_eq!(
        session.json(&["engine", "start", "--json"])["profiles"][0]["name"],
        "Studio"
    );
}

#[cfg(windows)]
#[test]
fn background_engine_releases_redirected_cli_output_while_remaining_available() {
    let session = Session::new("redirected output 捕获");
    let mut command = session.command();
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(
            command
                .args(["engine", "start", "--json"])
                .output()
                .unwrap(),
        );
    });
    let output = receive
        .recv_timeout(Duration::from_secs(5))
        .expect("background engine kept the launcher's redirected stdout/stderr open");
    let started = state(output);
    assert_eq!(session.json(&["status", "--json"])["pid"], started["pid"]);
}

#[cfg(all(windows, feature = "windows-uac2-preview", not(feature = "windows-desktop")))]
#[test]
fn usb_preview_executable_uses_the_existing_preview_store_without_a_script() {
    let session = Session::new("usb-preview-default");
    let store = session.0.join("cuttlefish-uac2-preview").join("Boards.ron");
    let xdg = session.0.join("xdg");
    fs::create_dir(store.parent().unwrap()).unwrap();
    fs::write(&store, EMPTY).unwrap();
    let preview = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_cuttlefish"))
            .env("LOCALAPPDATA", &session.0)
            .env("XDG_CONFIG_HOME", &xdg)
            .env_remove("CUTTLEFISH_WINDOWS_BACKEND")
            .arg("--no-virtual-devices")
            .args(args)
            .output().unwrap()
    };
    let started = preview(&["engine", "start", "--json"]);
    let status = preview(&["status", "--json"]);
    let stopped = preview(&["engine", "stop", "--json"]);
    assert!(stopped.status.success());
    let started = state(started);
    assert_eq!(state(status)["pid"], started["pid"]);
    assert_eq!(started["windows_virtual_backend"], "uac2");
    assert_eq!(started["profiles"][0]["name"], "Studio");
    assert!(!started["config_path"].as_str().unwrap().starts_with(r"\\?\"));
    assert!(!started["extensions_dir"].as_str().unwrap().starts_with(r"\\?\"));
    assert_eq!(PathBuf::from(started["extensions_dir"].as_str().unwrap()), xdg.join("cuttlefish").join("Extensions"));
    assert_eq!(fs::canonicalize(started["config_path"].as_str().unwrap()).unwrap(), fs::canonicalize(store).unwrap());
}

#[test]
fn a_large_reply_stays_complete_while_another_client_is_subscribed() {
    let session = Session::new("large");
    let names =
        serde_json::to_string(&(1..=32).map(|i| format!("Channel {i}")).collect::<Vec<_>>())
            .unwrap();
    let profiles = (1..=48)
        .map(|id| format!("(id:{id},name:\"Studio {id}\",enabled:false,volume:1.0,muted:false,sources:[],monitors:[],out_channels:32,out_names:{names},wires:[])"))
        .collect::<Vec<_>>().join(",");
    fs::write(
        session.0.join("Test.ron"),
        format!("(version:2,profiles:[{profiles}],virtual_devices:[],active_id:1,next_id:49)"),
    )
    .unwrap();
    let initial = session.json(&["engine", "start", "--json"]);
    assert_eq!(initial["profiles"].as_array().unwrap().len(), 48);
    assert!(initial.to_string().len() > 16384);
    let mut watch = session
        .command()
        .arg("watch")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(watch.stdout.take().unwrap());
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&first).unwrap()["state"],
        initial
    );
    // macOS accepts sockets with the listening socket's nonblocking flag.
    // Exercise a new connection after subscribe has enabled nonblocking accept.
    assert_eq!(session.json(&["status", "--json"]), initial);
    session.json(&["engine", "stop", "--json"]);
    watch.wait().unwrap();
}
