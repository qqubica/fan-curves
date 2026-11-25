//! Embeds the app mark (`fan_core::icon`) as the tray executable's icon, so
//! Explorer, the taskbar pin and the Start-menu shortcut show it. The icon
//! file is included by path rather than as a build dependency.
#[path = "../fan-core/src/icon.rs"]
#[allow(dead_code)]
mod icon;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../fan-core/src/icon.rs");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    if !(windows && msvc) {
        return; // only MSVC's linker takes a .res as input
    }
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("icon.res");
    std::fs::write(&out, icon::windows_res()).expect("write icon.res");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}
