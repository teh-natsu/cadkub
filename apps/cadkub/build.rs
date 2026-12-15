//! Windows only: embed the app icon and version info into `cadkub.exe`. Elsewhere a no-op.
//!
//! The build channel comes from `CADKUB_BUILD_CHANNEL`: `nightly-v1` compiles a Nightly build
//! with its own icon and version, `stable`/unset is the stable build, and anything else is refused
//! rather than silently producing a stable binary with a nightly name.

#[path = "src/build_channel.rs"]
mod build_channel;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/build_channel.rs");
    println!("cargo:rerun-if-changed=../../assets/app-icon/cadkub.ico");
    println!("cargo:rerun-if-changed=../../assets/app-icon/cadkub-nightly.ico");
    println!("cargo:rerun-if-env-changed=CADKUB_REQUIRE_WINRES");
    println!("cargo:rerun-if-env-changed=CADKUB_BUILD_SHA");
    println!("cargo:rerun-if-env-changed=CADKUB_BUILD_CHANNEL");
    println!("cargo:rerun-if-env-changed=CADKUB_VERSION");
    println!("cargo:rerun-if-env-changed=CADKUB_BUILD_LABEL");
    println!("cargo:rustc-check-cfg=cfg(cadkub_nightly_v1)");
    let nightly = match std::env::var("CADKUB_BUILD_CHANNEL").as_deref() {
        Ok("nightly-v1") => {
            println!("cargo:rustc-cfg=cadkub_nightly_v1");
            true
        }
        // An empty value (an unset CI input) means the default stable build.
        Ok("stable" | "") | Err(std::env::VarError::NotPresent) => false,
        _ => {
            eprintln!("unsupported CADKUB_BUILD_CHANNEL (expected stable or nightly-v1)");
            std::process::exit(1);
        }
    };
    // The version the build reports: the prepared feed identity for a nightly (refused when it is
    // missing or is not a nightly identity), the crate version otherwise, followed by
    // `+<label>` when a downstream build sets CADKUB_BUILD_LABEL.
    let crate_version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let feed_identity = std::env::var("CADKUB_VERSION").ok();
    let label = std::env::var("CADKUB_BUILD_LABEL").ok();
    let built_version = match build_channel::built_version(nightly, &crate_version, feed_identity.as_deref(), label.as_deref()) {
        Ok(version) => version,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(1);
        }
    };
    println!("cargo:rustc-env=CADKUB_BUILT_VERSION={built_version}");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon(build_channel::windows_icon_path(nightly))
        .set("ProductName", if nightly { "CadKub Nightly" } else { "CadKub" })
        .set("FileDescription", if nightly { "CadKub Nightly computer-aided design" } else { "CadKub computer-aided design" })
        .set("CompanyName", "Nattapol Chaisri")
        .set("LegalCopyright", "Copyright (c) the CadKub authors. MIT OR Apache-2.0.")
        .set("OriginalFilename", "cadkub.exe")
        .set("InternalName", "cadkub");
    if nightly {
        // The Launcher verifies the PE ProductVersion against the exact feed identity, not FileVersion.
        res.set("ProductVersion", &built_version);
    }
    if let Err(e) = res.compile() {
        if std::env::var_os("CADKUB_REQUIRE_WINRES").is_some() {
            eprintln!("embedding Windows resources failed: {e}");
            std::process::exit(1);
        }
        println!("cargo:warning=cadkub.exe built without icon/version resources: {e}");
    }
}
