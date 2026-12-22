use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};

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
        // The engine asks on every tick, so this makes no lowercase copy.
        let named = |part: &[u8; 3]| self.name.as_bytes().windows(3).any(|w| w.eq_ignore_ascii_case(part));
        let gpu_ids = !ids.is_empty() && ids.iter().all(|id| id.contains("/nvidiagpu/"));
        if gpu_ids || named(b"gpu") {
            HeatSources { cpu: false, gpu: true }
        } else if named(b"cpu") {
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
    /// When true, the fans of a part whose own die stays hot run at least at
    /// `heat_guard_percent`, whatever their curve and its sensors say.
    pub heat_guard_enabled: bool,
    pub heat_guard_temp_c: f64,
    pub heat_guard_seconds: f64,
    pub heat_guard_percent: f64,
    /// When true, a fan that starts from a stop first gets
    /// `start_help_percent` for `start_help_seconds`, so that it breaks away.
    pub start_help_enabled: bool,
    pub start_help_percent: f64,
    pub start_help_seconds: f64,
    /// When true, a fan that had to start again within `calm_stops_minutes` of
    /// a stop runs at least that long before the next one.
    pub calm_stops_enabled: bool,
    pub calm_stops_minutes: f64,
    /// Names the user gave to sensors and headers, by hardware id.
    pub names: BTreeMap<String, String>,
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
            // Off when the field is missing: a saved profile keeps behaving
            // as it did. A new profile gets the heat guard (see below).
            heat_guard_enabled: false,
            heat_guard_temp_c: 90.0,
            heat_guard_seconds: 15.0,
            heat_guard_percent: 60.0,
            start_help_enabled: false,
            start_help_percent: 40.0,
            start_help_seconds: 3.0,
            calm_stops_enabled: false,
            calm_stops_minutes: 10.0,
            names: BTreeMap::new(),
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
            heat_guard_enabled: true,
            calm_stops_enabled: true,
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
            heat_guard_enabled: true,
            calm_stops_enabled: true,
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

    /// Take every setting from `src` but keep the number of channels: the
    /// engine keys its per-channel state (averaging window, timers) by index,
    /// and that state is evidence, not a setting. Extra channels in `src` are
    /// ignored; missing ones are left alone.
    pub fn apply_settings(&mut self, src: &Profile) {
        let mut next = src.clone();
        next.channels.truncate(self.channels.len());
        next.channels.extend(self.channels.drain(..).skip(next.channels.len()));
        *self = next;
    }

    /// Whether the fans turn at a level of a curve: it is not 0, and the zero
    /// snap does not make a stop of it.
    pub fn turns(&self, percent: f64) -> bool {
        percent > 0.01 && !(self.zero_snap_enabled && percent < self.zero_snap_percent)
    }

    /// Pull every number back into the range that the rest of the program is
    /// built for. A hand-edited file or a faulty client must not be able to
    /// ask for a negative ramp or an endless window.
    pub fn sanitize(&mut self) {
        fn fit(v: &mut f64, lo: f64, hi: f64, fallback: f64) {
            *v = if v.is_finite() { v.clamp(lo, hi) } else { fallback };
        }
        let d = Profile::default();
        fit(&mut self.idle_kick_stopped_seconds, 1.0, 3600.0, d.idle_kick_stopped_seconds);
        fit(&mut self.idle_kick_percent, 0.0, 100.0, d.idle_kick_percent);
        fit(&mut self.idle_kick_seconds, 0.0, 600.0, d.idle_kick_seconds);
        fit(&mut self.stop_probe_run_seconds, 1.0, 3600.0, d.stop_probe_run_seconds);
        fit(&mut self.stop_probe_seconds, 1.0, 3600.0, d.stop_probe_seconds);
        fit(&mut self.stop_probe_stable_range_c, 0.1, 20.0, d.stop_probe_stable_range_c);
        fit(&mut self.stop_probe_retry_seconds, 0.0, 7200.0, d.stop_probe_retry_seconds);
        fit(&mut self.stop_probe_max_temp_c, 30.0, 95.0, d.stop_probe_max_temp_c);
        fit(&mut self.zero_snap_percent, 0.0, 100.0, d.zero_snap_percent);
        fit(&mut self.heat_guard_temp_c, 60.0, 100.0, d.heat_guard_temp_c);
        fit(&mut self.heat_guard_seconds, 1.0, 300.0, d.heat_guard_seconds);
        fit(&mut self.heat_guard_percent, 20.0, 100.0, d.heat_guard_percent);
        fit(&mut self.start_help_percent, 10.0, 100.0, d.start_help_percent);
        fit(&mut self.start_help_seconds, 1.0, 30.0, d.start_help_seconds);
        fit(&mut self.calm_stops_minutes, 1.0, 60.0, d.calm_stops_minutes);
        let d = ChannelConfig::default();
        for ch in &mut self.channels {
            fit(&mut ch.min_percent, 0.0, 100.0, d.min_percent);
            fit(&mut ch.averaging_seconds, 0.0, 600.0, d.averaging_seconds);
            fit(&mut ch.hysteresis_c, 0.0, 30.0, d.hysteresis_c);
            fit(&mut ch.step_down_hold_seconds, 0.0, 600.0, d.step_down_hold_seconds);
            ch.step_down_steps = ch.step_down_steps.clamp(1, 5);
            fit(&mut ch.slew_up_percent_per_sec, 0.1, 100.0, d.slew_up_percent_per_sec);
            fit(&mut ch.slew_down_percent_per_sec, 0.1, 100.0, d.slew_down_percent_per_sec);
            ch.points.retain(|p| p.temp_c.is_finite() && p.percent.is_finite());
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

    fn read(path: &Path) -> Result<Self, ReadError> {
        let text = std::fs::read_to_string(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => ReadError::Missing,
            std::io::ErrorKind::InvalidData => ReadError::Damaged(e.to_string()),
            _ => ReadError::Locked(e.to_string()),
        })?;
        let mut p: Profile =
            serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| ReadError::Damaged(e.to_string()))?;
        if p.channels.is_empty() {
            return Err(ReadError::Damaged("it has no channels".into()));
        }
        p.sanitize();
        Ok(p)
    }

    /// Load `profile.json`. A damaged file is moved aside, never written over,
    /// and the copy of the last good save takes its place; only without that
    /// copy does the default preset start. The curves and the manual header
    /// assignments of a user do not come back by themselves.
    ///
    /// A file that another program holds (a backup, a virus scanner) is not
    /// damaged. It gets a few seconds, and if that is not enough, a stand-in
    /// runs and is never saved over it.
    pub fn load(path: &Path) -> Loaded {
        Self::load_within(path, std::time::Duration::from_secs(5))
    }

    fn load_within(path: &Path, patience: std::time::Duration) -> Loaded {
        let start = std::time::Instant::now();
        let read = loop {
            match Self::read(path) {
                Err(ReadError::Locked(_)) if start.elapsed() < patience => {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                done => break done,
            }
        };
        let (mut note, locked) = match read {
            Ok(profile) => return Loaded { profile, note: None, locked: false },
            Err(ReadError::Missing) => (None, false),
            Err(ReadError::Locked(why)) => {
                let note = format!("the profile cannot be opened ({why}); changes are not saved until the next start");
                (Some(note), true)
            }
            Err(ReadError::Damaged(why)) => {
                let aside = path.with_extension("damaged.json");
                let kept = std::fs::rename(path, &aside).is_ok();
                let kept = if kept { format!("; it is kept as {}", aside.display()) } else { String::new() };
                (Some(format!("the profile could not be read ({why}){kept}")), false)
            }
        };
        let profile = Self::read(&backup_path(path)).ok();
        if profile.is_some() {
            let what = "the last good copy of the profile is in use";
            note = Some(note.map_or(what.to_string(), |n| format!("{n}; {what}")));
        }
        Loaded { profile: profile.unwrap_or_else(Self::mac_book_like), note, locked }
    }

    /// Write the profile as pretty JSON. The new text goes to a file of its
    /// own first and then takes the name in one step, so a power cut leaves
    /// the old profile or the new one, never half of one. The previous
    /// version stays as the backup copy. The caller owns read-only policy (a
    /// simulation run must never write the real config).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_string_pretty(self).expect("profile serializes");
        let tmp = path.with_extension("json.tmp");
        {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(json.as_bytes())?;
            f.sync_all()?;
        }
        // Only a file that still reads as a profile may become the backup.
        if Self::read(path).is_ok() {
            let _ = std::fs::copy(path, backup_path(path));
        }
        std::fs::rename(&tmp, path)
    }

    /// What changed between two versions of a profile, as short phrases for
    /// the journal ("CPU cooler: averaging 80 s → 70 s").
    pub fn changes_from(&self, old: &Profile) -> Vec<String> {
        self.changes_in_words(old, &|id| id.to_string())
    }

    /// The same, with the names that people know sensors and fans by.
    pub fn changes_in_words(&self, old: &Profile, name: &dyn Fn(&str) -> String) -> Vec<String> {
        let list = |ids: &[String]| {
            if ids.is_empty() {
                "none".into()
            } else {
                ids.iter().map(|i| name(i)).collect::<Vec<_>>().join(", ")
            }
        };
        fn n(v: f64) -> String {
            if (v - v.round()).abs() < 0.05 {
                format!("{v:.0}")
            } else {
                format!("{v:.1}")
            }
        }
        fn curve(points: &[CurvePoint]) -> String {
            points.iter().map(|p| format!("{}°:{}%", n(p.temp_c), n(p.percent))).collect::<Vec<_>>().join(" ")
        }
        let mut out = Vec::new();
        let mut num = |what: String, a: f64, b: f64, unit: &str| {
            if (a - b).abs() > 1e-9 {
                out.push(format!("{what} {}{unit} → {}{unit}", n(a), n(b)));
            }
        };
        num("stop below".into(), old.zero_snap_percent, self.zero_snap_percent, "%");
        num("heat guard from".into(), old.heat_guard_temp_c, self.heat_guard_temp_c, "°");
        num("heat guard after".into(), old.heat_guard_seconds, self.heat_guard_seconds, " s");
        num("heat guard speed".into(), old.heat_guard_percent, self.heat_guard_percent, "%");
        num("start help speed".into(), old.start_help_percent, self.start_help_percent, "%");
        num("start help time".into(), old.start_help_seconds, self.start_help_seconds, " s");
        num("calm stops".into(), old.calm_stops_minutes, self.calm_stops_minutes, " min");
        num("kick after".into(), old.idle_kick_stopped_seconds, self.idle_kick_stopped_seconds, " s");
        num("kick speed".into(), old.idle_kick_percent, self.idle_kick_percent, "%");
        num("kick time".into(), old.idle_kick_seconds, self.idle_kick_seconds, " s");
        num("steady before a trial stop".into(), old.stop_probe_run_seconds, self.stop_probe_run_seconds, " s");
        num("trial stop length".into(), old.stop_probe_seconds, self.stop_probe_seconds, " s");
        num("trial stop band".into(), old.stop_probe_stable_range_c, self.stop_probe_stable_range_c, "°");
        num("trial stop retry".into(), old.stop_probe_retry_seconds, self.stop_probe_retry_seconds, " s");
        num("no trial stops above".into(), old.stop_probe_max_temp_c, self.stop_probe_max_temp_c, "°");
        for (a, b) in old.channels.iter().zip(&self.channels) {
            let c = |what: &str| format!("{}: {what}", b.name);
            num(c("averaging"), a.averaging_seconds, b.averaging_seconds, " s");
            num(c("hysteresis"), a.hysteresis_c, b.hysteresis_c, "°");
            num(c("step-down hold"), a.step_down_hold_seconds, b.step_down_hold_seconds, " s");
            num(c("step down after"), a.step_down_steps.into(), b.step_down_steps.into(), " steps");
            num(c("ramp up"), a.slew_up_percent_per_sec, b.slew_up_percent_per_sec, " %/s");
            num(c("ramp down"), a.slew_down_percent_per_sec, b.slew_down_percent_per_sec, " %/s");
            num(c("never below"), a.min_percent, b.min_percent, "%");
        }
        for (what, a, b) in [
            ("instant apply", old.instant_apply_enabled, self.instant_apply_enabled),
            ("recording", old.telemetry_logging_enabled, self.telemetry_logging_enabled),
            ("stopped-fan kick", old.idle_kick_enabled, self.idle_kick_enabled),
            ("trial stops", old.stop_probe_enabled, self.stop_probe_enabled),
            ("safety floor", old.safety_floor_enabled, self.safety_floor_enabled),
            ("stop instead of slow", old.zero_snap_enabled, self.zero_snap_enabled),
            ("heat guard", old.heat_guard_enabled, self.heat_guard_enabled),
            ("start help", old.start_help_enabled, self.start_help_enabled),
            ("calm stops", old.calm_stops_enabled, self.calm_stops_enabled),
        ] {
            if a != b {
                out.push(format!("{what} {}", if b { "on" } else { "off" }));
            }
        }
        for (a, b) in old.channels.iter().zip(&self.channels) {
            if a.points != b.points {
                out.push(format!("{}: curve {}", b.name, curve(&b.points)));
            }
            if a.sensor_ids != b.sensor_ids {
                out.push(format!("{}: follows {}", b.name, list(&b.sensor_ids)));
            }
            if a.control_ids != b.control_ids {
                out.push(format!("{}: drives {}", b.name, list(&b.control_ids)));
            }
            if a.enabled != b.enabled {
                out.push(format!("{}: {}", b.name, if b.enabled { "enabled" } else { "disabled" }));
            }
        }
        if old.names != self.names {
            out.push("names of sensors and fans".into());
        }
        out
    }
}

/// A loaded profile, and what the journal should say when it is not simply
/// the file that was asked for.
#[derive(Debug, Clone)]
pub struct Loaded {
    pub profile: Profile,
    pub note: Option<String>,
    /// The real file is there and could not be opened: this profile stands in
    /// for it and must not be saved over it.
    pub locked: bool,
}

enum ReadError {
    Missing,
    /// It is there, and another program does not let go of it.
    Locked(String),
    Damaged(String),
}

fn backup_path(path: &Path) -> PathBuf {
    path.with_extension("backup.json")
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

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fan-curves-profile-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_damaged_profile_is_kept_and_the_last_good_one_is_used() {
        let dir = scratch("damaged");
        let path = dir.join("profile.json");
        let mut p = Profile::mac_book_like();
        p.name = "Custom".into();
        p.channels[0].control_ids = vec!["cpu".into(), "pump, by hand".into()];
        p.save(&path).unwrap();
        p.channels[0].averaging_seconds = 70.0;
        p.save(&path).unwrap(); // the first version becomes the backup
        assert!(Profile::load(&path).note.is_none());

        // Half a file, as after a power cut in an old version.
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, &text[..text.len() / 2]).unwrap();
        let loaded = Profile::load(&path);
        assert_eq!(loaded.profile.channels[0].control_ids.len(), 2, "the manual header survives");
        assert!(loaded.note.unwrap().contains("last good copy"));
        assert!(dir.join("profile.damaged.json").exists(), "nothing of the user's is thrown away");

        // The next save must not make a backup out of anything damaged.
        loaded.profile.save(&path).unwrap();
        assert!(Profile::load(&path).note.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(windows)]
    fn a_profile_that_is_in_use_is_waited_for_and_never_replaced() {
        use std::os::windows::fs::OpenOptionsExt;
        use std::time::Duration;
        let dir = scratch("locked");
        let path = dir.join("profile.json");
        let mut p = Profile::mac_book_like();
        p.channels[0].averaging_seconds = 70.0;
        p.save(&path).unwrap();
        // Another program has it open and shares it with nobody.
        let open = || std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        let held = open();
        std::thread::scope(|s| {
            s.spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                drop(held);
            });
            let loaded = Profile::load_within(&path, Duration::from_secs(20));
            assert_eq!(loaded.profile.channels[0].averaging_seconds, 70.0);
            assert!(!loaded.locked && loaded.note.is_none());
        });
        let held = open();
        let loaded = Profile::load_within(&path, Duration::from_millis(50));
        assert!(loaded.locked && loaded.note.unwrap().contains("not saved"));
        drop(held);
        assert_eq!(Profile::load(&path).profile.channels[0].averaging_seconds, 70.0, "nothing moved it away");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_first_start_has_no_file_and_no_complaint() {
        let dir = scratch("first");
        let loaded = Profile::load(&dir.join("profile.json"));
        assert!(loaded.note.is_none());
        assert_eq!(loaded.profile.name, "Quiet (MacBook-like)");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn absurd_numbers_are_pulled_back() {
        let mut p = Profile::mac_book_like();
        p.channels[0].slew_up_percent_per_sec = -5.0;
        p.channels[0].averaging_seconds = f64::INFINITY;
        p.channels[0].step_down_steps = 0;
        p.channels[1].points.push(CurvePoint::new(f64::NAN, 10.0));
        p.heat_guard_temp_c = 5.0;
        p.sanitize();
        assert_eq!(p.channels[0].slew_up_percent_per_sec, 0.1);
        assert_eq!(p.channels[0].averaging_seconds, 20.0);
        assert_eq!(p.channels[0].step_down_steps, 1);
        assert_eq!(p.channels[1].points.len(), 8);
        assert_eq!(p.heat_guard_temp_c, 60.0);
        // What the presets ship is untouched.
        let mut q = Profile::mac_book_like();
        q.sanitize();
        assert_eq!(q.capture_tuning(), Profile::mac_book_like().capture_tuning());
    }

    #[test]
    fn changes_are_told_in_plain_words() {
        let old = Profile::mac_book_like();
        let mut new = old.clone();
        assert!(new.changes_from(&old).is_empty());
        new.channels[0].averaging_seconds = 70.0;
        new.channels[1].step_down_steps = 2;
        new.channels[1].points[1].percent = 7.0;
        new.heat_guard_enabled = false;
        assert_eq!(
            new.changes_from(&old),
            [
                "CPU cooler: averaging 90 s → 70 s",
                "Case fans: step down after 1 steps → 2 steps",
                "heat guard off",
                "Case fans: curve 20°:0% 40°:7% 42°:10% 60°:20% 70°:40% 75°:60% 82°:82% 86°:100%",
            ]
        );
    }
}
