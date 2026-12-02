fn main() {
    println!("cargo:rerun-if-changed=tauri.conf.json");
    println!("cargo:rerun-if-changed=capabilities");
    if std::env::var_os("CARGO_FEATURE_BUNDLED_UI").is_some() {
        println!("cargo:rerun-if-changed=web/dist");
    }
    #[cfg(feature = "desktop")]
    tauri_build::build();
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
