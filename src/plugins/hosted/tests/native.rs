use soundrouter_hosted::{clap_candidates, Entry, Host, ParameterSnapshot, PluginKey, Processor};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
    time::{SystemTime, UNIX_EPOCH},
};

fn build_fixture(dir: &Path) -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let target = PathBuf::from(
        std::env::var_os("CARGO_TARGET_DIR")
            .unwrap_or_else(|| manifest.parent().unwrap().join("target").into()),
    );
    let build = Command::new(env!("CARGO"))
        .args([
            "build",
            "--locked",
            "--offline",
            "-p",
            "hosted-clap-fixture",
            "--manifest-path",
        ])
        .arg(manifest)
        .arg("--target-dir")
        .arg(&target)
        .status()
        .unwrap();
    assert!(build.success(), "building native CLAP fixture");
    let lib = target.join("debug").join(format!(
        "{}hosted_clap_fixture{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    ));
    let bundle = dir.join("Fixture Gain.clap");
    #[cfg(target_os = "macos")]
    {
        fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
        fs::write(bundle.join("Contents/Info.plist"),r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>CFBundleIdentifier</key><string>org.cuttlefish.fixture.clap</string><key>CFBundleExecutable</key><string>GainDSP</string><key>CFBundlePackageType</key><string>BNDL</string></dict></plist>"#).unwrap();
        fs::copy(lib, bundle.join("Contents/MacOS/GainDSP")).unwrap();
    }
    #[cfg(not(target_os = "macos"))]
    fs::copy(lib, &bundle).unwrap();
    bundle
}
fn main() {
    fn must_send<T: Send>() {}
    must_send::<Processor>();
    let temp = std::env::temp_dir().join(format!(
        "soundrouter-hosted-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&temp).unwrap();
    let bundle = build_fixture(&temp);
    let trace = temp.join("native.log");
    std::env::set_var("CUTTLEFISH_CLAP_FIXTURE_TRACE", &trace);
    assert_eq!(
        clap_candidates([&temp, &bundle]),
        [bundle.canonicalize().unwrap()]
    );
    assert!(
        !trace.exists(),
        "passive directory scan executed the plugin"
    );
    let mut host = Host::new().unwrap();
    let entries = host.probe_clap(&bundle).unwrap();
    let [Entry { key, name, vendor }] = entries.as_slice() else {
        panic!("{entries:?}")
    };
    assert_eq!(
        (name.as_str(), vendor.as_str()),
        ("Fixture Gain", "cuttlefish")
    );
    let PluginKey::Clap { path, plugin_id } = key else {
        panic!()
    };
    assert_eq!(path, &bundle.canonicalize().unwrap());
    assert_eq!(plugin_id, "org.cuttlefish.fixture.gain");
    let missing = PluginKey::Clap {
        path: path.clone(),
        plugin_id: "stale-class".into(),
    };
    assert!(host.probe_parameters(&missing).is_err());
    let params = host.probe_parameters(key).unwrap();
    let gain = params.iter().find(|p| p.id == 71).unwrap();
    let meter = params.iter().find(|p| p.id == 9).unwrap();
    assert_eq!(
        (
            gain.name.as_str(),
            gain.min,
            gain.max,
            gain.value,
            gain.normalized()
        ),
        ("Gain", 0.0, 4.0, 1.0, 0.25)
    );
    let mut saved = ParameterSnapshot::default();
    assert!(saved.set(meter, 0.5).is_err());
    assert!(saved.set(gain, f64::NAN).is_err());
    saved.set(gain, 0.125).unwrap();
    let ron = temp.join("clap.ron");
    fs::write(&ron, ron::to_string(&(key, &saved)).unwrap()).unwrap();
    let empty = ParameterSnapshot::default();
    assert!(host.open(key, 1, 48000, 8, &empty).is_err());
    let mut dsp = host.open(key, 2, 48000, 8, &empty).unwrap();
    assert_eq!(dsp.latency_frames(),None,"missing CLAP latency extension must stay unknown");
    let src = [0.25, -0.5, 0.75, -1.0];
    let wet = [0.125, -0.25, 0.375, -0.5];
    let (ready, rx) = mpsc::channel();
    let (served, go) = mpsc::channel();
    let mixer = std::thread::spawn(move || {
        let mut b = src;
        dsp.process(&mut b).unwrap();
        assert_eq!(b, src);
        ready.send(()).unwrap();
        go.recv().unwrap();
        dsp.set_parameter(71, 0.75).unwrap();
        dsp.set_parameter(71, 0.125).unwrap();
        assert!(dsp.set_parameter(71, 1.25).is_err());
        assert!(dsp.set_parameter(400, 1.0).is_err());
        dsp.process(&mut []).unwrap();
        let mut b = src;
        dsp.process(&mut b).unwrap();
        assert_eq!(b, wet);
        let mut failed = [-0.875, 0.25];
        assert!(dsp.process(&mut failed).is_err());
        assert_eq!(failed, [-0.875, 0.25]);
        let mut partial = [0.25];
        assert!(dsp.process(&mut partial).is_err());
        assert_eq!(partial, [0.25]);
    });
    rx.recv().unwrap();
    assert_eq!(host.service(), 1);
    served.send(()).unwrap();
    mixer.join().unwrap();
    assert_eq!(host.service(), 0);
    let (key, saved): (PluginKey, ParameterSnapshot) =
        ron::from_str(&fs::read_to_string(ron).unwrap()).unwrap();
    let mut restored = host.open(&key, 2, 48000, 8, &saved).unwrap();
    let b = std::thread::spawn(move || {
        let mut b = src;
        restored.process(&mut b).unwrap();
        b
    })
    .join()
    .unwrap();
    assert_eq!(b, wet);
    assert_eq!(host.service(), 0);
    let log = fs::read_to_string(trace).unwrap();
    assert!(!log.contains("BAD"), "{log}");
    assert!(
        log.contains("activate\nstart\ncallback\nstop\ndeactivate\ndestroy\nexit"),
        "{log}"
    );
    for (a, b) in [
        ("entry", "exit"),
        ("init", "destroy"),
        ("activate", "deactivate"),
        ("start", "stop"),
    ] {
        assert_eq!(
            log.lines().filter(|s| *s == a).count(),
            log.lines().filter(|s| *s == b).count(),
            "{log}"
        );
    }
    println!("CLAP native {}: default {src:?}; edited {wet:?}; reopened {b:?}; mixer Send, main callbacks, lifecycle and dry failure passed.",std::env::consts::OS);
    #[cfg(target_os = "macos")]
    test_au(&mut host, &temp);
    // Remove just the dedicated test sandbox, never any installed plugin or device.
    fs::remove_dir_all(&temp).unwrap();
}
#[cfg(target_os = "macos")]
fn test_au(host: &mut Host, temp: &Path) {
    let key = PluginKey::AudioUnit {
        component_type: u32::from_be_bytes(*b"aufx"),
        subtype: u32::from_be_bytes(*b"sdly"),
        manufacturer: u32::from_be_bytes(*b"appl"),
    };
    assert!(
        host.audio_units()
            .unwrap()
            .iter()
            .any(|e| e.key == key && e.name.contains("SampleDelay")),
        "Apple AUSampleDelay not registered"
    );
    let p = host
        .probe_parameters_at(&key, 2, 48000, 128)
        .unwrap()
        .into_iter()
        .find(|p| p.id == 0)
        .unwrap();
    assert!(
        p.max >= 2. && p.value == 0. && p.min == 0. && p.writable,
        "{p:?}"
    );
    let mut saved = ParameterSnapshot::default();
    saved.set(&p, 2.0 / p.max).unwrap();
    let file = temp.join("au.ron");
    fs::write(&file, ron::to_string(&saved).unwrap()).unwrap();
    let mut dsp = host
        .open(&key, 2, 48000, 128, &ParameterSnapshot::default())
        .unwrap();
    // Probe a short impulse on both channels. A real two-frame delay shifts both peaks equally.
    let impulse = [
        1.0, -0.5, 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., 0.,
    ];
    let mut want = [0.; 16];
    want[4] = 1.;
    want[5] = -0.5;
    let normalized = saved.get(p.id).unwrap();
    std::thread::spawn(move || {
        let mut dry = impulse;
        dsp.process(&mut dry).unwrap();
        assert_eq!(dry, impulse);
        assert_eq!(dsp.latency_frames(),Some(0),"AU latency property should report the undelayed instance");
        dsp.set_parameter(p.id, normalized).unwrap();
        let mut wet = impulse;
        dsp.process(&mut wet).unwrap();
        assert_eq!(wet, want);
    })
    .join()
    .unwrap();
    let saved = ron::from_str(&fs::read_to_string(file).unwrap()).unwrap();
    let mut restored = host.open(&key, 2, 48000, 128, &saved).unwrap();
    std::thread::spawn(move || {
        let mut b = impulse;
        restored.process(&mut b).unwrap();
        assert_eq!(b, want);
    })
    .join()
    .unwrap();
    println!("Apple AU SampleDelay: stereo impulse [1.0, -0.5] at frame 0 by default, frame 2 after edit and in the first block after RON restore.");
}
