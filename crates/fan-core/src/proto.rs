//! What the daemon and its clients say to each other. One JSON object per
//! line in each direction, over a local socket (a named pipe on Windows).
//!
//! The types live here, once, for the daemon, the window and the tray, so
//! that a field cannot be spelled in two ways.

use serde::{Deserialize, Serialize};

use crate::backend::{ControlTruth, SensorKind, SensorRole};
use crate::engine::{ChannelStatus, DieTemps, FixedUntil};
use crate::journal::Event;
use crate::profile::Profile;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Ping,
    /// The state after the last tick. With `after`, the answer waits until a
    /// newer tick than that one is done (a few seconds at most), so a window
    /// shows each tick the moment it exists and asks for each one only once.
    Status {
        #[serde(default)]
        after: Option<u64>,
    },
    Profile,
    /// Every sensor and control with its live reading.
    Inventory,
    /// The ticks that are recorded but not on disk yet, from this moment on.
    Recent {
        #[serde(default)]
        from: f64,
    },
    /// Journal entries with a number above `after`.
    Journal {
        #[serde(default)]
        after: u64,
    },
    /// Forget the recorded history.
    ClearHistory,
    /// Apply edited settings in place and save them.
    UpdateProfile {
        profile: Box<Profile>,
    },
    /// Adopt a preset's tuning ("quiet" or "performance"); the assignments
    /// stay.
    Preset {
        name: String,
    },
    Apply,
    Pause,
    /// Hold the fans at one speed (1 to 100); null turns it off.
    SetFixedSpeed {
        #[serde(default)]
        percent: Option<f64>,
        #[serde(default)]
        until: FixedUntil,
    },
    SetFansStopped {
        enabled: bool,
    },
    /// Decided under the engine lock, so two quick clicks are two changes.
    ToggleFansStopped,
    /// Run one fan at full speed for a few seconds.
    Identify {
        control: String,
    },
    SetAutostart {
        enabled: bool,
    },
    Shutdown,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    pub ok: bool,
    /// Number of this state: grows with every tick and every change by a
    /// client.
    pub tick: u64,
    /// Unix time of that tick.
    pub time: f64,
    pub applying: bool,
    /// The fixed speed in percent; null = off.
    pub fixed_speed: Option<u8>,
    /// When it ends; for a time limit, the seconds that are left.
    pub fixed_until: FixedUntil,
    pub fans_stopped: bool,
    pub heat_guard: HeatGuardState,
    pub profile_name: String,
    /// Changes whenever somebody else changed the profile.
    pub profile_revision: u64,
    pub dies: DieTemps,
    /// Effective clocks in GHz.
    pub cpu_ghz: Option<f64>,
    pub gpu_ghz: Option<f64>,
    pub channels: Vec<ChannelStatus>,
    /// Number of the newest journal entry.
    pub journal: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HeatGuardState {
    pub cpu: bool,
    pub gpu: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SensorInfo {
    pub id: String,
    pub name: String,
    pub kind: SensorKind,
    #[serde(default)]
    pub role: SensorRole,
    pub value: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControlInfo {
    pub id: String,
    pub name: String,
    pub rpm: Option<f64>,
    #[serde(default)]
    pub min_percent: Option<f64>,
    #[serde(default)]
    pub tach_floor_rpm: Option<f64>,
    #[serde(default)]
    pub zero_is_automatic: bool,
    #[serde(default)]
    pub truth: Option<ControlTruth>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Inventory {
    pub ok: bool,
    pub version: String,
    pub backend: String,
    pub simulated: bool,
    pub config_path: String,
    /// Where the history and the journal are.
    pub history_dir: String,
    pub read_only: bool,
    pub autostart: bool,
    pub sensors: Vec<SensorInfo>,
    pub controls: Vec<ControlInfo>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfileReply {
    pub ok: bool,
    pub read_only: bool,
    pub revision: u64,
    pub profile: Profile,
}

/// Rows of [unix time, value or null, …]; the first list names the columns.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Recent {
    pub ok: bool,
    pub columns: Vec<String>,
    pub times: Vec<f64>,
    /// One list per column.
    pub values: Vec<Vec<Option<f32>>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct JournalReply {
    pub ok: bool,
    pub events: Vec<(u64, Event)>,
}

/// The answer to a command that only succeeds or fails, and to the overrides,
/// which always carry the state that resulted: one override replaces the
/// other, and the stop guard can refuse a stop or a slow fixed speed.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Ack {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub autostart: Option<bool>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub overrides: Option<Overrides>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Overrides {
    pub fixed_speed: Option<u8>,
    pub fixed_until: FixedUntil,
    pub fans_stopped: bool,
}

impl Ack {
    pub fn done() -> Self {
        Self { ok: true, ..Default::default() }
    }

    pub fn failed(why: impl Into<String>) -> Self {
        Self { error: Some(why.into()), ..Default::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_plain_words() {
        let parse = |s: &str| serde_json::from_str::<Request>(s);
        assert!(matches!(parse(r#"{"cmd":"ping"}"#), Ok(Request::Ping)));
        assert!(matches!(parse(r#"{"cmd":"status"}"#), Ok(Request::Status { after: None })));
        assert!(matches!(parse(r#"{"cmd":"status","after":7}"#), Ok(Request::Status { after: Some(7) })));
        assert!(matches!(
            parse(r#"{"cmd":"set_fixed_speed","percent":60}"#),
            Ok(Request::SetFixedSpeed { percent: Some(p), until: FixedUntil::Off }) if p == 60.0
        ));
        assert!(matches!(
            parse(r#"{"cmd":"set_fixed_speed","percent":100,"until":"cool"}"#),
            Ok(Request::SetFixedSpeed { until: FixedUntil::Cool, .. })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"set_fixed_speed","percent":100,"until":{"seconds":900}}"#),
            Ok(Request::SetFixedSpeed { until: FixedUntil::Seconds(s), .. }) if s == 900.0
        ));
        assert!(matches!(parse(r#"{"cmd":"set_fixed_speed"}"#), Ok(Request::SetFixedSpeed { percent: None, .. })));
        assert!(parse(r#"{"cmd":"explode"}"#).is_err());
    }

    #[test]
    fn an_override_answer_carries_the_state_that_resulted() {
        let state = Overrides { fixed_speed: Some(60), fixed_until: FixedUntil::Cool, fans_stopped: false };
        let text = serde_json::to_string(&Ack { overrides: Some(state), ..Ack::done() }).unwrap();
        assert_eq!(text, r#"{"ok":true,"fixed_speed":60,"fixed_until":"cool","fans_stopped":false}"#);
        assert_eq!(serde_json::from_str::<Ack>(&text).unwrap().overrides, Some(state));
        assert_eq!(serde_json::to_string(&Ack::done()).unwrap(), r#"{"ok":true}"#);
    }
}
