//! Standalone harness so controller probes run on the process main thread.
use std::{
    env, fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[allow(dead_code)]
#[path = "../../../src/plugins/vst3.rs"]
mod vst3;
use vst3::{
    probe_classes, probe_parameters, scan_paths, Discovery, ParameterSnapshot, PluginKey, Processor,
};

mod platform {
    pub fn vst3_paths() -> Vec<std::path::PathBuf> {
        Vec::new()
    }
}

const GAIN_CID: &str = "1023456789ABCDEF81726354A1B2C3D4";
const FIXED_CID: &str = "1023456789ABCDEF81726354A1B2C3D5";
const DRY: [f32; 4] = [0.25, -0.5, 0.125, -0.25];
const WET: [f32; 4] = [0.125, -0.25, 0.0625, -0.125];

// Cargo may keep test executables in a separate build directory. Use the
// cdylib path Cargo actually emits for this package and selected feature set.
fn build_fixture() -> PathBuf {
    let mut build = std::process::Command::new(env!("CARGO"));
    build.current_dir(env!("CARGO_MANIFEST_DIR")).args([
        "build",
        "--locked",
        "--offline",
        "--lib",
        "--message-format=json-render-diagnostics",
    ]);
    if cfg!(feature = "windows-factory-only") {
        build.args(["--features", "windows-factory-only"]);
    }
    let output = build.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for line in std::str::from_utf8(&output.stdout).unwrap().lines() {
        let message: serde_json::Value = serde_json::from_str(line).unwrap();
        if message["reason"] == "compiler-artifact" && message["target"]["name"] == "platform_gain"
        {
            return message["filenames"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|value| value.as_str())
                .find(|name| name.ends_with(env::consts::DLL_SUFFIX))
                .map(PathBuf::from)
                .expect("native fixture library");
        }
    }
    panic!("Cargo did not emit the platform_gain fixture");
}

fn package(bundle: &Path, library: &Path) {
    #[cfg(target_os = "linux")]
    let binary = {
        let machine = std::process::Command::new("uname")
            .arg("-m")
            .output()
            .unwrap();
        assert!(machine.status.success());
        let arch = std::str::from_utf8(&machine.stdout).unwrap().trim();
        bundle.join(format!("Contents/{arch}-linux/Fixture Gain.2.so"))
    };
    #[cfg(windows)]
    let binary = {
        let arch = match env::consts::ARCH {
            "x86" => "x86",
            "x86_64" => "x86_64",
            "aarch64" => "arm64",
            "arm64ec" => "arm64ec",
            "arm" => "arm",
            other => panic!("{other}"),
        };
        bundle.join(format!("Contents/{arch}-win/Fixture Gain.2.vst3"))
    };
    #[cfg(target_os = "macos")]
    let binary = {
        fs::create_dir_all(bundle.join("Contents")).unwrap();
        fs::write(bundle.join("Contents/Info.plist"), r#"<?xml version="1.0"?><plist version="1.0"><dict><key>CFBundleExecutable</key><string>GainDSP</string><key>CFBundleIdentifier</key><string>org.cuttlefish.fixture.platform-gain</string><key>CFBundlePackageType</key><string>BNDL</string></dict></plist>"#).unwrap();
        bundle.join("Contents/MacOS/GainDSP")
    };
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    fs::copy(library, binary).unwrap();
    fs::create_dir_all(bundle.join("Contents/Resources")).unwrap();
    let metadata = format!(
        r#"{{"Classes":[{{"CID":"{GAIN_CID}","Name":"Adjustable","Category":"Audio Module Class"}},{{"CID":"{FIXED_CID}","Name":"Fixed","Category":"Audio Module Class"}}]}}"#
    );
    fs::write(bundle.join("Contents/Resources/moduleinfo.json"), metadata).unwrap();
}

fn render(processor: &mut Processor) -> [f32; 4] {
    let mut audio = DRY;
    processor.process(&mut audio).unwrap();
    audio
}

fn verify_dsp(bundle: &Path, profile: &Path) {
    let classes = probe_classes(bundle).unwrap();
    let [adjustable, fixed] = classes.as_slice() else {
        panic!("{classes:?}")
    };
    for (entry, cid) in [(adjustable, GAIN_CID), (fixed, FIXED_CID)] {
        let expected = PluginKey::from_cid(bundle.canonicalize().unwrap(), cid).unwrap();
        assert_eq!(entry.key, expected);
        assert_eq!(entry.discovery, Discovery::Factory);
    }
    let parameters = probe_parameters(&adjustable.key).unwrap();
    let [gain] = parameters.as_slice() else {
        panic!("{parameters:?}");
    };
    assert_eq!(
        (
            gain.id,
            gain.title.as_str(),
            gain.normalized_value,
            gain.plain_value
        ),
        (73, "Gain", 0.5, 2.0)
    );
    assert!(probe_parameters(&fixed.key).unwrap().is_empty());
    let mut snapshot = ParameterSnapshot::default();
    snapshot.set(gain, 0.125).unwrap();
    fs::write(
        profile,
        ron::to_string(&(&adjustable.key, &snapshot)).unwrap(),
    )
    .unwrap();

    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let mut dsp = Processor::open(&adjustable.key, 2, 48_000, 16).unwrap();
                let mut fixed = Processor::open(&fixed.key, 2, 48_000, 16).unwrap();
                assert_eq!(render(&mut fixed), WET);
                drop(fixed);
                assert_eq!(render(&mut dsp), [0.5, -1.0, 0.25, -0.5]);
                dsp.set_parameter(gain.id, snapshot.get(gain.id).unwrap())
                    .unwrap();
                dsp.process(&mut []).unwrap();
                assert_eq!(render(&mut dsp), WET);
                for mut audio in [[0.25, -0.875], [0.25, 0.625]] {
                    let dry = audio;
                    assert!(dsp.process(&mut audio).is_err());
                    assert_eq!(audio, dry);
                }
                drop(dsp);
                let (key, state): (PluginKey, ParameterSnapshot) =
                    ron::from_str(&fs::read_to_string(profile).unwrap()).unwrap();
                let mut restored =
                    Processor::open_with_state(&key, 2, 48_000, 16, Some(&state)).unwrap();
                assert_eq!(render(&mut restored), WET);
            })
            .join()
            .unwrap();
    });
}

fn main() {
    let library = build_fixture();
    let temp = env::temp_dir().join(format!(
        "cuttlefish-vst3-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&temp).unwrap();
    let bundle = temp.join("Fixture Gain.2.vst3");
    let trace = temp.join("events.log");
    env::set_var("CUTTLEFISH_VST3_PLATFORM_TRACE", &trace);
    package(&bundle, &library);
    let metadata = scan_paths([&temp]);
    assert_eq!(metadata.len(), 2);
    assert_eq!(metadata[0].discovery, Discovery::Metadata);
    assert_eq!(
        metadata[0].key,
        PluginKey::from_cid(bundle.canonicalize().unwrap(), GAIN_CID).unwrap()
    );
    assert!(!trace.exists());

    let hooks = !cfg!(all(windows, feature = "windows-factory-only"));
    if hooks {
        env::set_var("CUTTLEFISH_VST3_FAIL_ENTRY", "1");
        assert!(probe_classes(&bundle).is_err());
        env::remove_var("CUTTLEFISH_VST3_FAIL_ENTRY");
        assert_eq!(fs::read_to_string(&trace).unwrap(), "entry\nexit\n");
    }
    env::set_var("CUTTLEFISH_VST3_NULL_FACTORY", "1");
    assert!(probe_classes(&bundle)
        .unwrap_err()
        .contains("factory is missing"));
    env::remove_var("CUTTLEFISH_VST3_NULL_FACTORY");

    let profile = temp.join("effect.ron");
    verify_dsp(&bundle, &profile);
    #[cfg(any(target_os = "linux", windows))]
    {
        // Do not load an unrelated binary just because it is under Contents.
        let broken = temp.join("Broken.vst3");
        fs::create_dir_all(broken.join("Contents/Resources")).unwrap();
        fs::copy(&library, broken.join("Contents/Resources/unrelated.vst3")).unwrap();
        assert!(probe_classes(&broken).is_err());
        assert!(probe_classes(&library).is_err());
    }
    #[cfg(windows)]
    {
        let legacy = temp.join("Legacy Gain.vst3");
        fs::copy(&library, &legacy).unwrap();
        assert_eq!(scan_paths([&legacy])[0].discovery, Discovery::BundleOnly);
        verify_dsp(&legacy, &profile);
    }
    let log = fs::read_to_string(trace).unwrap();
    let count = |s: &str| log.lines().filter(|line| *line == s).count();
    let instances = if cfg!(windows) { 2 } else { 1 };
    assert_eq!(count("initialize"), 5 * instances, "{log}");
    assert_eq!(count("initialize"), count("terminate"), "{log}");
    assert_eq!(count("entry"), count("exit"), "{log}");
    let teardown = "stop\ndeactivate\nterminate\ncomponent released\nfactory released\n";
    assert_eq!(log.matches(teardown).count(), 3 * instances, "{log}");
    if hooks {
        assert_eq!(
            log.matches("factory released\nexit\n").count(),
            count("factory released"),
            "{log}"
        );
    }
    println!("{} VST3: {DRY:?} -> [0.5, -1.0, 0.25, -0.5] default -> {WET:?} edited and restored on the first block; controllerless DSP, dry failures and module teardown passed.", env::consts::OS);
    fs::remove_dir_all(temp).unwrap();
}
