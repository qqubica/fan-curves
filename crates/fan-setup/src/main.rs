//! fan-setup: the installer as one file, FanCurves-Setup.exe on GitHub.
//!
//! It is a shell around windows/install.ps1 and decides nothing about an
//! installation itself: it unpacks the programs and that script into a
//! temporary folder, runs the script, and says in a dialog what came out.
#![windows_subsystem = "windows"]
#![cfg_attr(not(windows), allow(dead_code))]

#[cfg(windows)]
mod dialog;
#[cfg(windows)]
mod install;

/// What windows/package.ps1 packed: name and content.
mod payload {
    include!(concat!(env!("OUT_DIR"), "/payload.rs"));
}

fn main() {
    #[cfg(windows)]
    dialog::run();
    #[cfg(not(windows))]
    eprintln!("The installer exists for Windows only.");
}
