use super::*;
use crate::control::Controller;
use cpal::traits::{DeviceTrait, HostTrait};
use serde_json::{json, Value};
use std::{collections::BTreeSet, fs, path::PathBuf, process::Command, thread, time::{Duration, Instant}};

fn endpoints() -> BTreeSet<String> {
    cpal::default_host().devices().unwrap()
        .filter_map(|device| device.id().ok().map(|id| id.to_string())).collect()
}

fn until(label: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(40);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out: {label}");
        thread::sleep(Duration::from_millis(150));
    }
}

fn page(expected: Installation) {
    let info = status().unwrap();
    assert!(info.state == expected, "page: {}", serde_json::to_string(&info).unwrap());
    assert_eq!(info.can_install, expected == Installation::UsbPaused);
    assert_eq!(info.can_uninstall, expected == Installation::UsbEnabled);
}

#[test]
#[ignore = "exercise the desktop backend in the dedicated Secure Boot guest after Phase Before"]
fn windows_uac2_shared_bus_page_lifecycle() {
    assert_eq!(std::env::var("COMPUTERNAME").as_deref(), Ok("CF-UAC2-QA"));
    assert_eq!(std::env::var("CUTTLEFISH_WINDOWS_BACKEND").as_deref(), Ok("uac2"));
    let dir = PathBuf::from(std::env::var_os("CUTTLEFISH_UAC2_QA_DIR").unwrap());
    assert_eq!(config::directory().unwrap(), dir.join("prefs").join("cuttlefish"));
    let binding: Value = serde_json::from_slice(&fs::read(dir.join("bindings.json")).unwrap()).unwrap();
    let saved: BTreeSet<_> = binding["pairs"].as_array().unwrap().iter()
        .flat_map(|pair| pair.as_array().unwrap()).map(|id| id.as_str().unwrap().to_owned()).collect();
    assert_eq!(saved.len(), 4);
    page(Installation::UsbEnabled);
    let Transport::Installed(client) = usbip::installed().unwrap() else { panic!("shared transport missing"); };

    let original = endpoints();
    assert!(original.is_disjoint(&saved));
    let mut other = cuttlefish_uac2::Host::start().unwrap();
    let device = other.publish(0xCF0A_0010, "Separate QA USB host").unwrap();
    let result = Command::new(&client).args(["--tcp-port", &other.port().to_string(), "attach", "-r",
        "127.0.0.1", "-b", device.bus_id(), "--once", "--receive-mode", "low-latency"]).output().unwrap();
    assert!(result.status.success(), "independent import: {result:?}");
    until("independent render and capture", || device.is_attached() && endpoints().difference(&original).count() == 2);
    let unaffected = endpoints();
    assert!(unaffected.is_disjoint(&saved));

    let working = dir.join(format!("publishing-{}.ron", std::process::id()));
    fs::copy(dir.join("Boards.ron"), &working).unwrap();
    let mut engine = Controller::open(&working, true).unwrap();
    let state = engine.request(json!({"op":"status"})).unwrap();
    for device in state["devices"].as_array().unwrap().iter().filter(|device| device["enabled"] != true) {
        let current = engine.request(json!({"op":"status"})).unwrap();
        engine.request(json!({"op":"device.update","id":device["id"],"patch":{"enabled":true},
            "expected_revision":current["revision"]})).unwrap();
    }
    let store = fs::read(&working).unwrap();
    let mut observed = |enabled| {
        let sync = engine.request(json!({"op":"sync"})).unwrap();
        let telemetry = &sync["telemetry"];
        let label = if enabled { "ready" } else { "disabled" };
        let rows = telemetry["device_statuses"].as_array().unwrap();
        let active = endpoints();
        telemetry["driver_status"]["status"] == label && rows.len() == 2
            && rows.iter().all(|row| row["status"] == label) && unaffected.is_subset(&active)
            && if enabled { saved.is_subset(&active) } else { saved.is_disjoint(&active) }
    };
    until("two original WASAPI pairs ready", || observed(true));
    assert!(matches!(manage(Installation::UsbEnabled, Action::Uninstall).unwrap().unwrap(), Outcome::Completed));
    page(Installation::UsbPaused);
    until("only our four endpoints withdrawn", || observed(false));
    assert!(device.is_attached());
    assert!(matches!(usbip::installed().unwrap(), Transport::Installed(path) if path == client));
    assert_eq!(fs::read(&working).unwrap(), store);
    println!("Paused: four saved endpoints withdrawn; the independent host and its two endpoints stayed attached.");
    assert!(matches!(manage(Installation::UsbPaused, Action::Install).unwrap().unwrap(), Outcome::Completed));
    page(Installation::UsbEnabled);
    until("original IDs restored and independent host still active", || observed(true));
    assert!(device.is_attached());
    assert_eq!(fs::read(&working).unwrap(), store);
    drop(engine);
    assert!(device.is_attached());
    drop(other);
    fs::remove_file(working).unwrap();
    println!("Resumed: both original render/capture pairs restored; saved configuration unchanged.");
}
