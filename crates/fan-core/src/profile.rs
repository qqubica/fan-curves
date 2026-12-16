use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::curve::CurvePoint;

/// One fan channel: the headers it drives, the sensors it reads, its curve and
/// its response tuning. `profile.json` uses PascalCase field names; a missing
/// field takes the default below.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct ChannelConfig {
    pub name: String,
    /// Hardware control identifiers this channel drives (empty = unassigned).
    pub control_ids: Vec<String>,
    /// Temperature sensor identifiers; the MAX of them feeds the curve.
    pub sensor_ids: Vec<String>,
    pub enabled: bool,
    /// Safety floor in percent — the engine never writes below this.
    pub min_percent: f64,
    /// Step thresholds: at point N's temp and above, run at point N's percent (staircase).
    pub points: Vec<CurvePoint>,
    /// The curve is driven by the rolling average over this window, not the live temp.
    pub averaging_seconds: f64,
    /// A step is only left downward once (average + this) still maps to a lower step.
    pub hysteresis_c: f64,
    /// The hysteresis condition must hold continuously this long before the step-down fires.
    pub step_down_hold_seconds: f64,
    /// The fan stays at the highest level it reached until the average maps
    /// this many steps lower (1 to 5; 1 = it follows every step down).
    pub step_down_steps: u8,
    pub slew_up_percent_per_sec: f64,
    pub slew_down_percent_per_sec: f64,
}

impl Default for ChannelConfig {
    fn default() -> Self {
        Self {
            name: "Fan".into(),
            control_ids: Vec::new(),
            sensor_ids: Vec::new(),
            enabled: true,
            min_percent: 0.0,
            points: Vec::new(),
            averaging_seconds: 20.0,
            hysteresis_c: 3.0,
            step_down_hold_seconds: 10.0,
            step_down_steps: 1,
            slew_up_percent_per_sec: 8.0,
            slew_down_percent_per_sec: 8.0,
        }
    }
}

/// Which clock lines (CPU, GPU) the history strip draws for a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeatSources {
    pub cpu: bool,
    pub gpu: bool,
}

impl ChannelConfig {
    /// The parts that heat what this channel cools. Channels have no kind, so
    /// this reads the assignments and the name: a channel that drives only
    /// GPU fans (or, without fans, reads only GPU sensors) or has "GPU" in its
    /// name shows the GPU clock; one with "CPU" in its name shows the CPU
    /// clock; every other channel (the case fans) cools both and shows both.
    pub fn heat_sources(&self) -> HeatSources {
        let ids = if self.control_ids.is_empty() { &self.sensor_ids } else { &self.control_ids };
        let name = self.name.to_ascii_lowercase();
        let gpu_ids = !ids.is_empty() && ids.iter().all(|id| id.contains("/nvidiagpu/"));
        if gpu_ids || name.contains("gpu") {
            HeatSources { cpu: false, gpu: true }
        } else if name.contains("cpu") {
            HeatSources { cpu: true, gpu: false }
        } else {
            HeatSources { cpu: true, gpu: true }
        }
    }
}

/// One channel's share of a [`TuningSnapshot`].
#[derive(Debug, Clone, PartialEq)]
pub struct ChannelTuning {
    pub points: Vec<CurvePoint>,
    pub averaging_seconds: f64,
    pub hysteresis_c: f64,
    pub step_down_hold_seconds: f64,
    pub step_down_steps: u8,
    pub slew_up_percent_per_sec: f64,
    pub slew_down_percent_per_sec: f64,
    pub min_percent: f64,
}

/// A profile's curve + behaviour tuning, detached from the live objects. What
/// a preset overwrites and what an undo restores are this ONE list, so the two
/// cannot drift apart.
#[derive(Debug, Clone, PartialEq)]
pub struct TuningSnapshot {
    pub name: String,
    pub channels: Vec<ChannelTuning>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Profile {
    pub name: String,
    /// When false a settings edit is only felt after the normal holds/slew
    /// instead of being adopted on the tick it lands.
    pub instant_apply_enabled: bool,
    /// When false nothing is written to the logs (per-tick CSV + behavior.txt).
    pub telemetry_logging_enabled: bool,
    /// When false, fans sitting at 0% are never periodically spun up.
    pub idle_kick_enabled: bool,
    /// Seconds a driven fan must sit at 0% before a kick fires.
    pub idle_kick_stopped_seconds: f64,
    /// PWM percent written while a kick runs.
    pub idle_kick_percent: f64,
    /// How long each kick lasts, in seconds.
    pub idle_kick_seconds: f64,
    /// When true, steadily running fans with stable temps are trial-stopped.
    pub stop_probe_enabled: bool,
    pub stop_probe_run_seconds: f64,
    pub stop_probe_seconds: f64,
    pub stop_probe_stable_range_c: f64,
    pub stop_probe_retry_seconds: f64,
    pub stop_probe_max_temp_c: f64,
    /// When false every channel's MinPercent is ignored — the fans are allowed
    /// all the way to a stop wherever the curve asks for less than the floor.
    pub safety_floor_enabled: bool,
    /// When true, curve targets below ZeroSnapPercent run the fan at 0% instead.
    pub zero_snap_enabled: bool,
    /// Targets above 0% but below this stop the fan — meaningful speed or nothing.
    pub zero_snap_percent: f64,
    pub channels: Vec<ChannelConfig>,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            name: "Profile".into(),
            instant_apply_enabled: true,
            telemetry_logging_enabled: true,
            idle_kick_enabled: false,
            idle_kick_stopped_seconds: 10.0,
            idle_kick_percent: 5.0,
            idle_kick_seconds: 5.0,
            stop_probe_enabled: true,
            stop_probe_run_seconds: 30.0,
            stop_probe_seconds: 30.0,
            stop_probe_stable_range_c: 3.5,
            stop_probe_retry_seconds: 60.0,
            stop_probe_max_temp_c: 78.0,
            safety_floor_enabled: true,
            zero_snap_enabled: true,
            zero_snap_percent: 20.0,
            channels: Vec::new(),
        }
    }
}

impl Profile {
    /// The default: silent flat floor at idle, dead zone against spikes,
    /// smooth ramp only under sustained load. Case fans fully stop at idle.
    pub fn mac_book_like() -> Self {
        let pt = CurvePoint::new;
        Self {
            name: "Quiet (MacBook-like)".into(),
            channels: vec![
                ChannelConfig {
                    name: "CPU cooler".into(),
                    min_percent: 0.0, // true MacBook behaviour: fans fully stop at idle
                    points: vec![
                        // Silent (stopped) through everything up to 50°C avg, then a
                        // barely-audible 10% start; the top steps carry sustained load.
                        pt(20.0, 0.0),
                        pt(50.0, 10.0),
                        pt(55.0, 20.0),
                        pt(62.0, 40.0),
                        pt(70.0, 50.0),
                        pt(76.0, 65.0),
                        pt(84.0, 81.0),
                        pt(88.0, 90.0),
                        pt(92.0, 100.0),
                    ],
                    // 90 s averaging window: only genuinely sustained load moves the fans.
                    averaging_seconds: 90.0,
                    hysteresis_c: 1.5,
                    step_down_hold_seconds: 25.0,
                    slew_up_percent_per_sec: 9.0,
                    slew_down_percent_per_sec: 8.0,
                    ..Default::default()
                },
                ChannelConfig {
                    name: "Case fans".into(),
                    min_percent: 0.0, // 0% = fans stopped
                    points: vec![
                        pt(20.0, 0.0), // fully stopped through idle
                        pt(40.0, 5.0), // whisper bands (NF-A14s run at any duty >0%)
                        pt(42.0, 10.0),
                        pt(60.0, 20.0),
                        pt(70.0, 40.0),
                        pt(75.0, 60.0),
                        pt(82.0, 82.0),
                        pt(86.0, 100.0),
                    ],
                    averaging_seconds: 25.0,
                    hysteresis_c: 4.0,
                    step_down_hold_seconds: 10.0,
                    slew_up_percent_per_sec: 7.0,
                    slew_down_percent_per_sec: 7.0,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    /// Louder alternative: earlier, faster ramps that keep components cooler.
    pub fn performance() -> Self {
        let pt = CurvePoint::new;
        Self {
            name: "Performance".into(),
            channels: vec![
                ChannelConfig {
                    name: "CPU cooler".into(),
                    min_percent: 30.0,
                    points: vec![pt(20.0, 45.0), pt(50.0, 60.0), pt(65.0, 75.0), pt(80.0, 90.0), pt(90.0, 100.0)],
                    averaging_seconds: 8.0,
                    hysteresis_c: 2.0,
                    step_down_hold_seconds: 5.0,
                    slew_up_percent_per_sec: 6.0,
                    slew_down_percent_per_sec: 2.0,
                    ..Default::default()
                },
                ChannelConfig {
                    name: "Case fans".into(),
                    min_percent: 0.0,
                    points: vec![pt(20.0, 25.0), pt(45.0, 40.0), pt(60.0, 55.0), pt(75.0, 75.0), pt(85.0, 95.0)],
                    averaging_seconds: 10.0,
                    hysteresis_c: 2.0,
                    step_down_hold_seconds: 5.0,
                    slew_up_percent_per_sec: 4.0,
                    slew_down_percent_per_sec: 2.0,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    /// Everything a preset switch overwrites, detached from the live objects —
    /// so an undo can hand the pre-switch state straight back. Sensor/header
    /// assignments and every app-level switch are deliberately OUTSIDE this:
    /// they describe the machine, not the tuning.
    pub fn capture_tuning(&self) -> TuningSnapshot {
        TuningSnapshot {
            name: self.name.clone(),
            channels: self
                .channels
                .iter()
                .map(|c| ChannelTuning {
                    points: c.points.clone(),
                    averaging_seconds: c.averaging_seconds,
                    hysteresis_c: c.hysteresis_c,
                    step_down_hold_seconds: c.step_down_hold_seconds,
                    step_down_steps: c.step_down_steps,
                    slew_up_percent_per_sec: c.slew_up_percent_per_sec,
                    slew_down_percent_per_sec: c.slew_down_percent_per_sec,
                    min_percent: c.min_percent,
                })
                .collect(),
        }
    }

    /// Restore a [`capture_tuning`] snapshot. Channels are matched by index,
    /// up to the shorter of the two lists.
    pub fn apply_tuning(&mut self, snapshot: &TuningSnapshot) {
        self.name = snapshot.name.clone();
        for (dst, src) in self.channels.iter_mut().zip(snapshot.channels.iter()) {
            dst.points = src.points.clone();
            dst.averaging_seconds = src.averaging_seconds;
            dst.hysteresis_c = src.hysteresis_c;
            dst.step_down_hold_seconds = src.step_down_hold_seconds;
            dst.step_down_steps = src.step_down_steps;
            dst.slew_up_percent_per_sec = src.slew_up_percent_per_sec;
            dst.slew_down_percent_per_sec = src.slew_down_percent_per_sec;
            dst.min_percent = src.min_percent;
        }
    }

    /// Copy curve + behaviour tuning from a preset while keeping this profile's
    /// sensor/header assignments and app-level settings (those describe the
    /// machine, not the preset). Built on [`capture_tuning`] so there is one
    /// definition of "what a preset overwrites", shared with undo.
    pub fn adopt_tuning(&mut self, preset: &Profile) {
        self.apply_tuning(&preset.capture_tuning());
    }

    /// Copy every setting from `src` onto this profile IN PLACE, keeping the
    /// channel objects themselves. The engine keys its per-channel state
    /// (filters, kick, probe) off channel indices, so an edit must never swap
    /// the profile out from under it: that would drop the averaging window and
    /// restart every timer, turning a slider nudge into a measurement reset.
    /// Extra channels in `src` are ignored; missing ones are left alone.
    pub fn apply_settings(&mut self, src: &Profile) {
        self.name = src.name.clone();
        self.instant_apply_enabled = src.instant_apply_enabled;
        self.telemetry_logging_enabled = src.telemetry_logging_enabled;
        self.idle_kick_enabled = src.idle_kick_enabled;
        self.idle_kick_stopped_seconds = src.idle_kick_stopped_seconds;
        self.idle_kick_percent = src.idle_kick_percent;
        self.idle_kick_seconds = src.idle_kick_seconds;
        self.stop_probe_enabled = src.stop_probe_enabled;
        self.stop_probe_run_seconds = src.stop_probe_run_seconds;
        self.stop_probe_seconds = src.stop_probe_seconds;
        self.stop_probe_stable_range_c = src.stop_probe_stable_range_c;
        self.stop_probe_retry_seconds = src.stop_probe_retry_seconds;
        self.stop_probe_max_temp_c = src.stop_probe_max_temp_c;
        self.safety_floor_enabled = src.safety_floor_enabled;
        self.zero_snap_enabled = src.zero_snap_enabled;
        self.zero_snap_percent = src.zero_snap_percent;
        for (dst, s) in self.channels.iter_mut().zip(src.channels.iter()) {
            dst.name = s.name.clone();
            dst.control_ids = s.control_ids.clone();
            dst.sensor_ids = s.sensor_ids.clone();
            dst.enabled = s.enabled;
            dst.min_percent = s.min_percent;
            dst.points = s.points.clone();
            dst.averaging_seconds = s.averaging_seconds;
            dst.hysteresis_c = s.hysteresis_c;
            dst.step_down_hold_seconds = s.step_down_hold_seconds;
            dst.step_down_steps = s.step_down_steps;
            dst.slew_up_percent_per_sec = s.slew_up_percent_per_sec;
            dst.slew_down_percent_per_sec = s.slew_down_percent_per_sec;
        }
    }

    /// A header obeys exactly ONE PWM value, so if two channels claim the same
    /// id the engine writes both in order and the last silently wins — a fan
    /// that "won't turn on" with nothing in the UI to explain it. Assigning a
    /// header to a channel therefore takes it away from every other one.
    /// Sensors are deliberately NOT exclusive: two channels may read one temp.
    pub fn assign_control(&mut self, channel: usize, id: &str, assign: bool) {
        // Drop it everywhere first — that covers unassigning, and makes
        // assigning a move rather than a duplicate.
        for ch in &mut self.channels {
            ch.control_ids.retain(|c| c != id);
        }
        if assign {
            if let Some(ch) = self.channels.get_mut(channel) {
                ch.control_ids.push(id.to_string());
            }
        }
    }

    /// Load `profile.json`, falling back to the default preset on a missing,
    /// corrupted, or channel-less file.
    pub fn load_or_default(path: &Path) -> Self {
        if let Ok(text) = std::fs::read_to_string(path) {
            if let Ok(p) = serde_json::from_str::<Profile>(&text) {
                if !p.channels.is_empty() {
                    return p;
                }
            }
        }
        Self::mac_book_like()
    }

    /// Write the profile as pretty JSON. The caller owns read-only policy
    /// (a simulation run must never write the real config).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_string_pretty(self).expect("profile serializes");
        std::fs::write(path, json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heat_sources_follow_what_the_channel_cools() {
        let ch = |name: &str, controls: &[&str], sensors: &[&str]| ChannelConfig {
            name: name.into(),
            control_ids: controls.iter().map(|s| s.to_string()).collect(),
            sensor_ids: sensors.iter().map(|s| s.to_string()).collect(),
            ..ChannelConfig::default()
        };
        let (cpu, gpu, both) = (
            HeatSources { cpu: true, gpu: false },
            HeatSources { cpu: false, gpu: true },
            HeatSources { cpu: true, gpu: true },
        );
        // Kuba's profile: the CPU cooler and the case fans read the same
        // motherboard sensor, so only the name tells them apart.
        let board = "/lpc/nct6686d/0/temperature/0";
        let cooler = ch("CPU cooler", &["/lpc/nct6686d/0/control/0", "/lpc/nct6686d/0/control/1"], &[board]);
        assert_eq!(cooler.heat_sources(), cpu);
        assert_eq!(ch("Case fans", &["/lpc/nct6686d/0/control/2"], &[board]).heat_sources(), both);
        let gpu_fans = ch("GPU fans", &["/nvidiagpu/0/control/0"], &["/nvidiagpu/0/temperature/0"]);
        assert_eq!(gpu_fans.heat_sources(), gpu);
        // A renamed GPU channel is still known by its fans, or by its sensors
        // while it has no fans.
        assert_eq!(ch("Card", &["/nvidiagpu/0/control/0"], &[]).heat_sources(), gpu);
        assert_eq!(ch("Card", &[], &["/nvidiagpu/0/temperature/0"]).heat_sources(), gpu);
        assert_eq!(ch("Fan", &[], &[]).heat_sources(), both);
    }

    #[test]
    fn roundtrip_preserves_everything() {
        let p = Profile::mac_book_like();
        let json = serde_json::to_string_pretty(&p).unwrap();
        let back: Profile = serde_json::from_str(&json).unwrap();
        assert_eq!(back.name, p.name);
        assert_eq!(back.channels.len(), 2);
        assert_eq!(back.channels[0].points, p.channels[0].points);
        assert_eq!(back.channels[0].averaging_seconds, 90.0);
        assert_eq!(back.channels[1].hysteresis_c, 4.0);
    }

    #[test]
    fn unknown_fields_are_ignored_and_missing_ones_take_defaults() {
        // A hand-edited or stale file: fields this schema does not know must be
        // silently ignored, and missing fields must take the defaults.
        let json = r#"{
            "Name": "Custom",
            "ZeroSnapPercent": 28,
            "PowerControlEnabled": true,
            "Channels": [
                {
                    "Name": "CPU cooler",
                    "ControlIds": ["/lpc/nct6686d/0/control/0"],
                    "SensorIds": ["/amdcpu/0/temperature/2"],
                    "MinPercent": 0,
                    "Points": [
                        { "TempC": 20, "Percent": 0 },
                        { "TempC": 50, "Percent": 10 }
                    ],
                    "AveragingSeconds": 90,
                    "HysteresisC": 1.5,
                    "PowerSensorIds": ["/amdcpu/0/power/0"]
                }
            ]
        }"#;
        let p: Profile = serde_json::from_str(json).unwrap();
        assert_eq!(p.name, "Custom");
        assert_eq!(p.zero_snap_percent, 28.0);
        assert!(p.zero_snap_enabled); // missing → default true
        assert!(!p.idle_kick_enabled); // missing → default false
        assert_eq!(p.stop_probe_max_temp_c, 78.0);
        let ch = &p.channels[0];
        assert_eq!(ch.sensor_ids, vec!["/amdcpu/0/temperature/2"]);
        assert_eq!(ch.points[1], CurvePoint::new(50.0, 10.0));
        assert_eq!(ch.hysteresis_c, 1.5);
        assert_eq!(ch.step_down_hold_seconds, 10.0); // missing → default
        assert_eq!(ch.step_down_steps, 1); // missing → every step down, as before
        assert!(ch.enabled);
    }

    #[test]
    fn adopt_tuning_keeps_the_machine_and_app_settings() {
        let mut p = Profile::mac_book_like();
        p.channels[0].sensor_ids = vec!["/amdcpu/0/temperature/2".into()];
        p.channels[0].control_ids = vec!["/lpc/nct6686d/0/control/0".into(), "/lpc/nct6686d/0/control/1".into()];
        p.zero_snap_percent = 28.0;
        p.idle_kick_enabled = true;
        p.channels[0].step_down_steps = 3;

        p.adopt_tuning(&Profile::performance());

        assert_eq!(p.name, "Performance");
        assert_eq!(p.channels[0].step_down_steps, 1); // tuning: the preset's value
        assert_eq!(p.channels[0].min_percent, 30.0); // preset tuning adopted
        assert_eq!(p.channels[0].averaging_seconds, 8.0);
        assert_eq!(p.channels[0].points, Profile::performance().channels[0].points);
        // The machine (assignments) and app-level switches survive.
        assert_eq!(p.channels[0].control_ids.len(), 2);
        assert_eq!(p.channels[0].sensor_ids[0], "/amdcpu/0/temperature/2");
        assert_eq!(p.zero_snap_percent, 28.0);
        assert!(p.idle_kick_enabled);
    }

    #[test]
    fn tuning_snapshot_round_trips_and_compares_by_value() {
        let quiet = Profile::mac_book_like();
        let before = quiet.capture_tuning();

        let mut p = quiet.clone();
        p.channels[0].sensor_ids = vec!["keep-me".into()];
        p.adopt_tuning(&Profile::performance());
        assert_eq!(p.name, "Performance");
        assert_eq!(p.channels[0].min_percent, 30.0);
        assert_eq!(p.channels[0].sensor_ids, vec!["keep-me"]); // machine survives

        // Undo: the snapshot restores tuning without touching assignments.
        p.apply_tuning(&before);
        assert_eq!(p.name, "Quiet (MacBook-like)");
        assert_eq!(p.channels[0].averaging_seconds, 90.0);
        assert_eq!(p.channels[0].points, quiet.channels[0].points);
        assert_eq!(p.channels[0].sensor_ids, vec!["keep-me"]);

        // Value equality, not reference: a re-captured copy must match, so
        // re-clicking the preset you are already on pushes no undo entry.
        assert_eq!(p.capture_tuning(), before);
    }

    #[test]
    fn assign_control_is_exclusive_across_channels() {
        let mut p = Profile::mac_book_like();
        p.channels[0].control_ids = vec!["c0".into(), "c1".into()];
        p.channels[1].control_ids = vec!["c2".into()];
        // Giving the case channel a header the CPU channel holds must TAKE it.
        p.assign_control(1, "c1", true);
        assert_eq!(p.channels[0].control_ids, vec!["c0"]);
        assert_eq!(p.channels[1].control_ids, vec!["c2", "c1"]);
        // Re-assigning the same one is idempotent.
        p.assign_control(1, "c1", true);
        assert_eq!(p.channels[1].control_ids, vec!["c2", "c1"]);
        // Unassigning drops it everywhere.
        p.assign_control(1, "c1", false);
        assert!(!p.channels.iter().any(|c| c.control_ids.iter().any(|i| i == "c1")));
    }

    #[test]
    fn apply_settings_copies_everything_without_replacing_channels() {
        let mut live = Profile::mac_book_like();
        let mut edit = live.clone();
        edit.zero_snap_percent = 28.0;
        edit.idle_kick_enabled = true;
        edit.channels[0].averaging_seconds = 45.0;
        edit.channels[0].step_down_steps = 3;
        edit.channels[0].points = vec![CurvePoint::new(30.0, 15.0)];
        edit.channels[1].sensor_ids = vec!["t9".into()];

        live.apply_settings(&edit);

        assert_eq!(live.zero_snap_percent, 28.0);
        assert!(live.idle_kick_enabled);
        assert_eq!(live.channels[0].averaging_seconds, 45.0);
        assert_eq!(live.channels[0].step_down_steps, 3);
        assert_eq!(live.channels[0].points, vec![CurvePoint::new(30.0, 15.0)]);
        assert_eq!(live.channels[1].sensor_ids, vec!["t9"]);
        assert_eq!(live.channels.len(), 2);
    }

    #[test]
    fn serialized_field_names_are_pascal_case() {
        let json = serde_json::to_string(&Profile::mac_book_like()).unwrap();
        for key in [
            "\"Name\"",
            "\"Channels\"",
            "\"SensorIds\"",
            "\"ControlIds\"",
            "\"MinPercent\"",
            "\"TempC\"",
            "\"Percent\"",
            "\"AveragingSeconds\"",
            "\"HysteresisC\"",
            "\"StepDownHoldSeconds\"",
            "\"StepDownSteps\"",
            "\"SlewUpPercentPerSec\"",
            "\"ZeroSnapPercent\"",
            "\"StopProbeMaxTempC\"",
            "\"TelemetryLoggingEnabled\"",
        ] {
            assert!(json.contains(key), "missing {key} in {json}");
        }
    }
}
