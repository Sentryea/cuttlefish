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

fn build_windows_legacy_io() {
    use std::{env, path::PathBuf, process::Command};

    assert_eq!(
        env::var("CARGO_CFG_TARGET_ENV").as_deref(),
        Ok("msvc"),
        "windows-legacy-io requires a Windows MSVC Rust target and the Windows SDK"
    );
    let script = "build/windows/build-legacy-io.ps1";
    println!("cargo:rerun-if-changed={script}");
    println!("cargo:rerun-if-env-changed=CUTTLEFISH_PORTAUDIO_ARCHIVE");
    if let Some(archive) = env::var_os("CUTTLEFISH_PORTAUDIO_ARCHIVE") {
        println!("cargo:rerun-if-changed={}", PathBuf::from(archive).display());
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let prepared = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-File", script, "-OutputDirectory"])
        .arg(&out)
        .status()
        .expect("could not launch PowerShell to prepare PortAudio for windows-legacy-io");
    assert!(prepared.success(), "PortAudio preparation failed. To build offline, set CUTTLEFISH_PORTAUDIO_ARCHIVE to the pinned v19.7.0 source archive");

    let source = out.join("portaudio-19.7.0");
    let common = source.join("src/common");
    let windows = source.join("src/os/win");
    let mut build = cc::Build::new();
    build
        .include(source.join("include"))
        .include(&common)
        .include(&windows)
        .define("WIN32", None)
        .define("UNICODE", None)
        .define("_UNICODE", None)
        .define("NDEBUG", None)
        .define("PA_USE_WMME", "1")
        .define("PA_USE_WDMKS", "1")
        .define("PA_GIT_REVISION", "147dd722548358763a8b649b3e4b41dfffbcfbb6")
        .warnings(false)
        .file(source.join("src/hostapi/wdmks/pa_win_wdmks.c"))
        .file(source.join("src/hostapi/wmme/pa_win_wmme.c"));
    for unit in ["allocation", "converters", "cpuload", "debugprint", "dither", "front", "process", "ringbuffer", "stream", "trace"] {
        build.file(common.join(format!("pa_{unit}.c")));
    }
    for unit in ["pa_win_hostapis", "pa_win_util", "pa_win_waveformat", "pa_x86_plain_converters"] {
        build.file(windows.join(format!("{unit}.c")));
    }
    build.compile("cuttlefish_portaudio");
    for library in ["winmm", "setupapi", "ole32", "uuid", "bcrypt"] {
        println!("cargo:rustc-link-lib={library}");
    }
}

fn build_windows_asio() {
    use std::{env, path::PathBuf};

    println!("cargo:rerun-if-env-changed=CPAL_ASIO_DIR");
    println!("cargo:rerun-if-changed=native/windows/asio_channels.cpp");
    let sdk = env::var_os("CPAL_ASIO_DIR").map(PathBuf::from)
        .unwrap_or_else(|| env::temp_dir().join("asio_sdk"));
    for header in ["common/asio.h", "common/asiosys.h", "host/asiodrivers.h", "host/pc/asiolist.h"] {
        let header = sdk.join(header);
        assert!(header.is_file(), "Set CPAL_ASIO_DIR to the extracted ASIOSDK directory; missing {}", header.display());
        println!("cargo:rerun-if-changed={}", header.display());
    }
    cc::Build::new().cpp(true).std("c++17")
        .include(sdk.join("common"))
        .include(sdk.join("host"))
        .include(sdk.join("host/pc"))
        .file("native/windows/asio_channels.cpp")
        .compile("cuttlefish_asio_channels");
}

fn main() {
    set_product_version();
    if std::env::var_os("CARGO_FEATURE_WINDOWS_ASIO").is_some()
        && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
    {
        build_windows_asio();
    }
    if std::env::var_os("CARGO_FEATURE_WINDOWS_LEGACY_IO").is_some()
        && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
    {
        build_windows_legacy_io();
    }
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
