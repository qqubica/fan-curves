//! fan-ui: the window of Fan Curves. It shows what the daemon does and changes
//! its settings, and it is gone when it is closed.
//!
//! ```text
//! link  ──news──►  app  ──►  view  ──►  ui  ──►  paint (trait)  ◄── win::canvas
//! work  ──news──►   │ state   what it    widgets                     Direct2D
//!       ◄──jobs───  ┘         looks like
//! ```
//!
//! `app`, `view`, `ui` and `paint` know nothing about Windows and are tested
//! without a window. `win` has the rest.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]

mod app;
mod history;
mod link;
mod paint;
mod theme;
mod ui;
mod view;
#[cfg(windows)]
mod win;
mod work;

#[cfg(windows)]
fn main() {
    win::start(std::env::args().skip(1).collect());
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The window exists on Windows only. `fan-daemon --send`, `--journal` and `--export` work here.");
    std::process::exit(1);
}
