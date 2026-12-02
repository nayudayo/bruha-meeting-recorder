use std::path::Path;

fn main() {
    ensure_host_stand_in();
    tauri_build::build();
}

/// `tauri-build` stops with an error when a `bundle.externalBin` file is missing. `cargo test` and
/// `cargo check` never bundle, so in a debug build an empty stand-in keeps them working.
/// `scripts/build-host.mjs` (the before-build command of `tauri build`) replaces it with the real
/// host. A release build gets no stand-in: it fails loudly rather than ship an empty host.
fn ensure_host_stand_in() {
    println!("cargo:rerun-if-changed=binaries");
    if std::env::var("PROFILE").as_deref() != Ok("debug") {
        return;
    }
    let target = std::env::var("TARGET").expect("cargo sets TARGET for build scripts");
    let suffix = if target.contains("windows") { ".exe" } else { "" };
    let path = Path::new("binaries").join(format!("bruha-recorder-host-{target}{suffix}"));
    if path.exists() {
        return;
    }
    std::fs::create_dir_all("binaries").expect("create app/src-tauri/binaries");
    std::fs::write(&path, b"").expect("write the empty native host stand-in");
}
