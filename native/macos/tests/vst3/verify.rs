use plugins::vst3::{probe_classes, scan_paths, Discovery, Entry, PluginKey, Processor};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

#[allow(dead_code)]
#[path = "../native/macos/paths.rs"]
mod platform;

pub mod plugins {
    pub mod vst3;
}

fn main() {
    let bundle = PathBuf::from(std::env::args_os().nth(1).expect("fixture bundle path"));
    let trace = PathBuf::from(std::env::var_os("CUTTLEFISH_VST3_FIXTURE_TRACE").unwrap());
    let root = bundle.parent().unwrap();
    symlink(root, root.join("cycle")).unwrap();
    symlink(&bundle, root.join("alias.vst3")).unwrap();

    let entries = scan_paths([root, bundle.as_path()]);
    assert!(!trace.exists(), "scan must not execute native plug-in code");
    assert_eq!(entries.len(), 2, "{entries:?}");
    let [double, half] = &entries[..] else {
        unreachable!()
    };
    assert_entry(
        double,
        "Fixture Gain Double",
        1,
        Discovery::Metadata,
        &bundle,
    );
    assert_entry(half, "Fixture Gain Half", 2, Discovery::Metadata, &bundle);
    let serialized = ron::to_string(&entries).unwrap();
    assert_eq!(ron::from_str::<Vec<Entry>>(&serialized).unwrap(), entries);
    let key = ron::to_string(&double.key).unwrap();
    let renamed: PluginKey =
        ron::from_str(&key.replace("Fixture Gain Double", "Old display name")).unwrap();
    assert_eq!(double.key, renamed);
    assert_eq!(renamed.name(), "Old display name");
    assert_ne!(double.key, half.key);
    let metadata = bundle.join("Contents/Resources/moduleinfo.json");
    let text = fs::read_to_string(&metadata).unwrap();
    let stale_text = text.replace(
        "F071CAFE17754033A2E797045B340001",
        "F071CAFE17754033A2E797045B34007F",
    );
    fs::write(&metadata, stale_text).unwrap();
    let stale = scan_paths([&bundle]).remove(0).key;
    assert_ne!(stale, double.key);

    fs::rename(&metadata, metadata.with_extension("backup")).unwrap();
    let entries = scan_paths([&bundle]);
    let [bundle_entry] = &entries[..] else {
        panic!("{entries:?}")
    };
    assert_eq!(bundle_entry.name, "cuttlefish Fixture Gain");
    assert_eq!(bundle_entry.discovery, Discovery::BundleOnly);
    assert_eq!(bundle_entry.key.class_id(), None);
    assert!(Processor::open(&bundle_entry.key, 2, 48_000, 8).is_err());
    assert!(
        !trace.exists(),
        "bundle-only open requires explicit class selection"
    );
    let probed = probe_classes(bundle_entry.key.bundle()).unwrap();
    let json = serde_json::to_string(&probed).unwrap();
    assert_eq!(serde_json::from_str::<Vec<Entry>>(&json).unwrap(), probed);
    let [factory_double, factory_half] = &probed[..] else {
        panic!("{probed:?}")
    };
    assert_entry(
        factory_double,
        "Fixture Gain Double",
        1,
        Discovery::Factory,
        &bundle,
    );
    assert_entry(
        factory_half,
        "Fixture Gain Half",
        2,
        Discovery::Factory,
        &bundle,
    );
    assert_eq!(factory_double.key, double.key);
    assert_eq!(factory_half.key, half.key);
    assert!(Processor::open(&stale, 2, 48_000, 8).is_err());
    assert!(Processor::open(&half.key, 1, 48_000, 8).is_err());
    assert!(Processor::open(&double.key, 3, 48_000, 8).is_err());
    assert!(Processor::open(&double.key, 2, 0, 8).is_err());
    assert!(Processor::open(&double.key, 2, 48_000, 0).is_err());

    // Run the native DSP on a worker thread and keep both classes live at once.
    let double = double.key.clone();
    let half = half.key.clone();
    std::thread::spawn(move || {
        let mut stereo = Processor::open(&half, 2, 48_000, 8).unwrap();
        let mut mono = Processor::open(&double, 1, 44_100, 8).unwrap();
        let mut block = [0.5, -0.25, 0.25, -0.75];
        stereo.process(&mut block).unwrap();
        assert_eq!(block, [0.25, -0.125, 0.125, -0.375]);
        let mut block = [0.5, 0.0];
        stereo.process(&mut block).unwrap();
        assert_eq!(block, [0.25, 0.0]);

        for mut block in [[0.25, -0.875], [0.25, 0.625]] {
            let dry = block;
            assert!(stereo.process(&mut block).is_err());
            assert_eq!(block, dry);
        }
        let mut partial = [0.25, -0.25, 0.5];
        assert!(stereo.process(&mut partial).is_err());
        assert_eq!(partial, [0.25, -0.25, 0.5]);
        let mut oversized = [0.125; 18];
        assert!(stereo.process(&mut oversized).is_err());
        assert_eq!(oversized, [0.125; 18]);
        let mut stereo_again = [-0.5, 0.125];
        stereo.process(&mut stereo_again).unwrap();
        assert_eq!(stereo_again, [-0.25, 0.0625]);

        drop(stereo);
        let mut mono_block = [0.125, -0.25, 0.0, 0.5];
        mono.process(&mut []).unwrap();
        mono.process(&mut mono_block).unwrap();
        assert_eq!(mono_block, [0.25, -0.5, 0.0, 1.0]);
        let mut full_block = [0.25; 8];
        mono.process(&mut full_block).unwrap();
        assert_eq!(full_block, [0.5; 8]);
    })
    .join()
    .unwrap();

    let log = fs::read_to_string(&trace).unwrap();
    assert_eq!(
        log.matches("entry\n").count(),
        log.matches("exit\n").count(),
        "{log}"
    );
    assert_eq!(
        log.matches("initialize\n").count(),
        log.matches("terminate\n").count(),
        "{log}"
    );
    let teardown = "stop\ndeactivate\nterminate\ncomponent released\nfactory released\nexit\n";
    assert_eq!(log.matches(teardown).count(), 2, "{log}");
    println!("VST3 fixture: metadata, exact classes, 0.5× stereo, 2× mono, dry audio on failure, lifecycle passed");
}

fn assert_entry(entry: &Entry, name: &str, last_byte: u8, discovery: Discovery, bundle: &Path) {
    assert_eq!(entry.name, name);
    assert_eq!(entry.key.name(), name);
    assert_eq!(entry.key.bundle(), bundle.canonicalize().unwrap());
    assert_eq!(entry.vendor.as_deref(), Some("cuttlefish Fixture"));
    assert_eq!(entry.discovery, discovery);
    assert_eq!(
        entry.key.class_id(),
        Some([
            0xf0, 0x71, 0xca, 0xfe, 0x17, 0x75, 0x40, 0x33, 0xa2, 0xe7, 0x97, 0x04, 0x5b, 0x34, 0,
            last_byte,
        ])
    );
}
