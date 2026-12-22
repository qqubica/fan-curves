//! A daemon with a simulated PC, for this window alone.

use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use fan_core::client::Client;

struct Daemon(Child);

impl Drop for Daemon {
    /// It leaves nothing behind when it ends by itself, so it is asked first.
    fn drop(&mut self) {
        let _ = Client::connect().and_then(|mut c| c.ask_line(r#"{"cmd":"shutdown"}"#));
        for _ in 0..40 {
            if !matches!(self.0.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.0.kill();
    }
}

/// The simulation has a socket of its own, so it never meets the real daemon.
pub fn with_simulation(run: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let program = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("fan-daemon.exe");
    let socket = format!("fan-curves-sim-{}.sock", std::process::id());
    std::env::set_var("FAN_CURVES_SOCKET", &socket);
    let daemon = Command::new(&program)
        .arg("--sim")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("{} does not start: {e}", program.display()))?;
    let _daemon = Daemon(daemon);
    run()
}
