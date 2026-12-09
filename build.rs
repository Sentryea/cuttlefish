fn set_product_version() {
    println!("cargo:rerun-if-changed=Cargo.toml");
    let manifest: toml::Table = toml::from_str(include_str!("Cargo.toml")).unwrap();
    let product = manifest["package"]["metadata"]["tauri-winres"]["ProductVersion"]
        .as_str()
        .expect("ProductVersion must be a string");
    let (series, patch) = product.rsplit_once('.').expect("expected major.minor.pppp");
    assert!(
        patch.len() == 4 && patch.bytes().all(|b| b.is_ascii_digit()),
        "expected a four-digit product patch"
    );
    assert_eq!(
        format!("{series}.{}", patch.parse::<u16>().unwrap()),
        env!("CARGO_PKG_VERSION"),
        "ProductVersion and package.version must match"
    );
    println!("cargo:rustc-env=CUTTLEFISH_PRODUCT_VERSION={product}");
}

fn main() {
    set_product_version();
    if std::env::var_os("CARGO_FEATURE_DESKTOP").is_some()
        && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
    {
        println!("cargo:rerun-if-env-changed=CUTTLEFISH_WINDOWS_SETUP");
        let expected = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("driver-setup.bin");
        let bytes = std::env::var_os("CUTTLEFISH_WINDOWS_SETUP").map(|source| {
            let source = std::path::PathBuf::from(source);
            println!("cargo:rerun-if-changed={}", source.display());
            std::fs::read(source).expect("could not read the packaged Windows driver installer")
        }).unwrap_or_default();
        std::fs::write(expected, bytes).expect("could not pin the packaged Windows driver installer");
    }
    println!("cargo:rerun-if-changed=tauri.conf.json");
    println!("cargo:rerun-if-changed=capabilities");
    if std::env::var_os("CARGO_FEATURE_BUNDLED_UI").is_some() {
        println!("cargo:rerun-if-changed=web/dist");
    }
    #[cfg(feature = "desktop")]
    tauri_build::build();
    #[cfg(all(windows, feature = "windows-cli", not(feature = "desktop")))]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        tauri_winres::WindowsResource::new()
            .set("FileDescription", "cuttlefish CLI")
            .set("OriginalFilename", "cuttlefish-cli.exe")
            .compile()
            .expect("could not compile the Windows CLI version resource");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=native/macos/core_audio.m");
        println!("cargo:rerun-if-changed=native/macos/core_audio.h");
        println!("cargo:rerun-if-changed=native/macos/desktop.m");
        println!("cargo:rerun-if-changed=native/macos/desktop.h");
        cc::Build::new()
            .file("native/macos/core_audio.m")
            .file("native/macos/desktop.m")
            .flag("-fobjc-arc")
            .compile("cuttlefish_native");
        #[cfg(feature = "desktop")]
        {
            println!("cargo:rerun-if-changed=native/macos/snapshot.m");
            cc::Build::new()
                .file("native/macos/snapshot.m")
                .flag("-fobjc-arc")
                .compile("cuttlefish_snapshot");
            println!("cargo:rustc-link-lib=framework=WebKit");
        }
        for framework in ["CoreAudio", "CoreFoundation", "Foundation", "AppKit", "AVFoundation"] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
}
