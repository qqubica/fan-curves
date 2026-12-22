//! The fan-curves engine: staircase curves, the response filter that gives the
//! MacBook feel, the idle kick, the stop probe, the profile and the tick that
//! ties them to a hardware backend.
//!
//! All control logic is deterministic: every `step` takes monotonic `now`
//! seconds as a parameter, so the engine can be driven by a real clock, a test
//! script, or a replay identically. `tests/golden.rs` pins the behaviour with
//! committed reference traces.

pub mod backend;
pub mod calm;
pub mod client;
pub mod clock;
pub mod controller;
pub mod cooling;
pub mod curve;
pub mod engine;
pub mod filter;
pub mod firmware;
pub mod gate;
pub mod guard;
pub mod health;
pub mod hwmon;
pub mod icon;
pub mod insight;
pub mod journal;
pub mod kick;
pub mod probe;
pub mod profile;
pub mod proto;
pub mod rng;
pub mod sim;
pub mod start;
pub mod store;
pub mod threads;
pub mod whatif;

pub use backend::{ControlTruth, HardwareBackend, HwControl, HwSensor, SensorKind, SensorRole};
pub use controller::{ChannelController, Decision};

/// Name of the daemon's local IPC socket (named pipe on Windows). One place,
/// shared by the daemon, the UI and the tray, so the three cannot drift apart.
/// `FAN_CURVES_SOCKET` overrides it — that is what lets a development
/// daemon+UI pair run beside the live stack without the two cross-talking
/// (the bind doubles as the single-instance lock, so a second daemon on the
/// DEFAULT name refuses to start at all).
pub fn ipc_socket_name() -> String {
    std::env::var("FAN_CURVES_SOCKET").unwrap_or_else(|_| "fan-curves-daemon.sock".into())
}

/// Where the profile, the history and everything else on disk is:
/// `%AppData%\FanCurves` on Windows, `$XDG_CONFIG_HOME/FanCurves` (or
/// `~/.config/FanCurves`) elsewhere.
pub fn config_dir() -> std::path::PathBuf {
    let var = |name: &str| std::env::var_os(name).map(std::path::PathBuf::from);
    #[cfg(windows)]
    let base = var("APPDATA");
    #[cfg(not(windows))]
    let base = var("XDG_CONFIG_HOME").or_else(|| Some(var("HOME")?.join(".config")));
    base.unwrap_or_else(|| ".".into()).join("FanCurves")
}

pub use curve::{CurvePoint, FanCurve};
pub use engine::{ChannelStatus, DieTemps, FanEngine, FixedUntil, GuardTrip, OutputReason, STOP_ALL_MAX_TEMP_C};
pub use filter::ResponseFilter;
pub use kick::IdleKick;
pub use probe::StopProbe;
pub use profile::{ChannelConfig, ChannelTuning, HeatSources, Profile, TuningSnapshot};
pub use proto::{ControlInfo, SensorInfo};
pub use sim::SimulatedBackend;
