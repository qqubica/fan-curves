//! fan-tray: the icon in the notification area. It opens the window, shows how
//! the fans are doing, and is the one to say so when a fan stands still while
//! no window is open.
//!
//! The daemon is resident and the window disposable, so there is nothing to
//! "minimise" into the tray, and closing the icon stops nothing.
//!
//! It runs **without administrator rights on purpose**: the daemon has them,
//! and a window started by the daemon would have them too.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]

mod state;
#[cfg(windows)]
mod tray;

fn main() {
    #[cfg(windows)]
    tray::run();
    #[cfg(not(windows))]
    eprintln!("The tray icon exists on Windows only.");
}
