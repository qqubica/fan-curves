use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::backend::HardwareBackend;
use crate::curve::FanCurve;
use crate::filter::ResponseFilter;
use crate::kick::IdleKick;
use crate::probe::StopProbe;
use crate::profile::Profile;

/// Why the commanded % differs from the curve's configured level right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OutputReason {
    None,         // output matches the curve — nothing to explain
    RampUp,       // slew limit still gliding up toward the target level
    RampDown,     // slew limit still gliding down toward the target level
    StepDownHold, // lower band reached, waiting out step_down_hold_seconds
    Hysteresis,   // avg maps lower but is not yet hysteresis_c clear of the band edge
    StepDownDepth, // avg maps lower, but by fewer than step_down_steps steps
    ZeroSnap,     // curve level is under zero_snap_percent → running at 0 instead
    MinFloor,     // channel min_percent overrides a lower curve level
    IdleKick,     // stopped fan briefly spun up by the idle kick
    StopProbe,    // trial stop — fan held at 0 to see if it is needed at all
    FixedSpeed,   // temporary developer override: fans at one fixed %
    FansStopped,  // temporary developer override: every guarded fan at 0
}

impl std::fmt::Display for OutputReason {
    /// The telemetry CSV's `reason` column vocabulary.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            OutputReason::None => "None",
            OutputReason::RampUp => "RampUp",
            OutputReason::RampDown => "RampDown",
            OutputReason::StepDownHold => "StepDownHold",
            OutputReason::Hysteresis => "Hysteresis",
            OutputReason::StepDownDepth => "StepDownDepth",
            OutputReason::ZeroSnap => "ZeroSnap",
            OutputReason::MinFloor => "MinFloor",
            OutputReason::IdleKick => "IdleKick",
            OutputReason::StopProbe => "StopProbe",
            OutputReason::FixedSpeed => "FixedSpeed",
            OutputReason::FansStopped => "FansStopped",
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelStatus {
    pub name: String,
    pub raw_temp: Option<f64>,
    /// Rolling average driving the curve; NaN until the channel has a reading.
    #[serde(deserialize_with = "nan_if_null")]
    pub effective_temp: f64,
    #[serde(deserialize_with = "nan_if_null")]
    pub output_percent: f64,
    pub rpm: Option<f64>,
    pub applied: bool,
    #[serde(deserialize_with = "nan_if_null")]
    pub target_percent: f64,
    pub reason: OutputReason,
    /// The "other" % involved (pending step / curve level).
    #[serde(deserialize_with = "nan_if_null")]
    pub reason_level: f64,
    /// StepDownHold: time to the step.
    #[serde(deserialize_with = "nan_if_null")]
    pub reason_seconds: f64,
    /// Every assigned header's rpm, in `control_ids` order — `rpm` is just the
    /// first. A channel driving several headers can have one fan stalled while
    /// the rest spin, and only a per-header reading makes that visible.
    pub rpms: Vec<Option<f64>>,
}

/// JSON has no NaN: serde_json writes a NaN `f64` as `null`, and a plain
/// `f64` field refuses `null` when it is read back. A channel without a
/// temperature has a NaN average, so without this the UI could not parse the
/// `status` reply at all: its channel list went empty and the selection
/// fell back to the first channel.
fn nan_if_null<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    Ok(Option::<f64>::deserialize(d)?.unwrap_or(f64::NAN))
}

/// A temporary developer override of the curves. Not stored in the profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Override {
    None,
    /// Fans at one whole percent (1 to 100). At 100, every discovered
    /// control. Below 100, the same scope and guard as `Stop`: a slow fixed
    /// speed can starve a pump or hold a loaded CPU's fans low.
    Fixed(u8),
    /// Every control a channel owns at 0 %, while the channel has a
    /// temperature and every channel stays below the stop guard.
    Stop,
}

/// The stop override, and a fixed speed below 100 %, never hold fans down at
/// or above this temperature, even when `StopProbeMaxTempC` is set higher.
pub const STOP_ALL_MAX_TEMP_C: f64 = 80.0;

/// Why the stop guard ended an override: which override, the channel, and
/// its raw temperature (for the behavior log).
#[derive(Debug, Clone, PartialEq)]
pub struct GuardTrip {
    /// "fan stop" or "fixed speed".
    pub what: &'static str,
    pub channel: String,
    pub temp_c: f64,
}

/// The control loop, minus the timer: the daemon owns the clock and calls
/// `tick(now)` roughly once a second (jittered). All time-based logic downstream
/// uses the monotonic `now` parameter, so uneven spacing is harmless — and tests
/// can replay any timeline.
pub struct FanEngine<B: HardwareBackend> {
    hw: B,
    profile: Profile,
    applying: bool,
    over: Override,
    /// What last made the stop guard end an override.
    guard_trip: Option<GuardTrip>,
    filters: HashMap<usize, ResponseFilter>,
    kicks: HashMap<usize, IdleKick>,
    probes: HashMap<usize, StopProbe>,
    settings_sig: Option<String>,
}

impl<B: HardwareBackend> FanEngine<B> {
    pub fn new(hw: B, profile: Profile) -> Self {
        Self {
            hw,
            profile,
            applying: false,
            over: Override::None,
            guard_trip: None,
            filters: HashMap::new(),
            kicks: HashMap::new(),
            probes: HashMap::new(),
            settings_sig: None,
        }
    }

    pub fn backend(&self) -> &B {
        &self.hw
    }

    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    /// Live edits go through here; the settings fingerprint picks them up on the
    /// next tick and instant-applies them.
    pub fn profile_mut(&mut self) -> &mut Profile {
        &mut self.profile
    }

    /// Apply an IPC/UI profile edit without resetting filters or stranding a
    /// control that was removed from every channel.
    pub fn apply_settings(&mut self, src: &Profile) {
        let keep: std::collections::HashSet<&str> = self.profile.channels.iter().enumerate()
            .flat_map(|(i, old)| src.channels.get(i).unwrap_or(old).control_ids.iter().map(String::as_str)).collect();
        for ch in &self.profile.channels {
            for id in &ch.control_ids {
                if !keep.contains(id.as_str()) { self.hw.release_control(id); }
            }
        }
        self.profile.apply_settings(src);
    }

    pub fn applying(&self) -> bool {
        self.applying
    }

    /// The fixed-speed override's percent, when it is on.
    pub fn fixed_speed(&self) -> Option<u8> {
        match self.over {
            Override::Fixed(p) => Some(p),
            _ => None,
        }
    }

    pub fn fans_stopped(&self) -> bool {
        self.over == Override::Stop
    }

    /// Temporary fixed speed, `Some(percent)` (clamped to 1–100) or `None`
    /// for off. It is not stored in the profile; turning it off returns to
    /// curves or firmware, according to the prior applying state. Turning it
    /// on ends a fan stop. A change of percent rewrites the controls with no
    /// release in between. Below 100 % the guard in `drive_guarded` can end
    /// it by itself on any later tick.
    pub fn set_fixed_speed(&mut self, percent: Option<u8>) {
        match (percent, self.over) {
            (Some(p), _) => self.set_override(Override::Fixed(p.clamp(1, 100))),
            (None, Override::Fixed(_)) => self.set_override(Override::None),
            (None, _) => {}
        }
    }

    /// Temporary stop of every fan a channel owns. Like the fixed speed it
    /// works while paused and is not stored; turning it on ends the fixed
    /// speed. The guard in `drive_guarded` can end it by itself on any later
    /// tick.
    pub fn set_fans_stopped(&mut self, enabled: bool) {
        match (enabled, self.over) {
            (true, _) => self.set_override(Override::Stop),
            (false, Override::Stop) => self.set_override(Override::None),
            (false, _) => {}
        }
    }

    /// What made the stop guard end an override, once per trip (for the
    /// behavior log).
    pub fn take_guard_trip(&mut self) -> Option<GuardTrip> {
        self.guard_trip.take()
    }

    fn set_override(&mut self, next: Override) {
        if self.over == next { return; }
        self.over = next;
        match next {
            Override::None => self.release_all_controls(),
            // drive_guarded also releases what 100 % held outside the channels.
            _ => { self.drive_override(); }
        }
    }

    /// One pass of the active override. Returns the controls whose write
    /// landed; may end the override (the stop guard).
    fn drive_override(&mut self) -> HashSet<String> {
        match self.over {
            Override::None => HashSet::new(),
            Override::Fixed(100) => self.drive_all_full(),
            Override::Fixed(p) => self.drive_guarded(f64::from(p), "fixed speed"),
            Override::Stop => self.drive_guarded(0.0, "fan stop"),
        }
    }

    /// The highest of a channel's assigned temperatures, from the backend's
    /// last update.
    fn channel_temp(&self, sensor_ids: &[String]) -> Option<f64> {
        sensor_ids
            .iter()
            .filter_map(|id| self.hw.read_value(id))
            .fold(None, |acc: Option<f64>, v| Some(acc.map_or(v, |a| a.max(v))))
    }

    /// What a channel's curve asked for on the last tick, with the safety
    /// floor; `None` before the channel's first reading.
    fn curve_demand(&self, i: usize) -> Option<f64> {
        let ch = self.profile.channels.get(i)?;
        let floor = if self.profile.safety_floor_enabled { ch.min_percent } else { 0.0 };
        self.filters.get(&i).map(|f| floor.max(f.target_level()))
    }

    /// Stop or slow fixed speed, one pass: `level` on every control of every
    /// channel that has a temperature; controls of a channel without one and
    /// controls that no channel owns (a pump can sit there) stay with the
    /// firmware. When a channel's raw temperature reaches the guard, the
    /// override ends and every control goes back. Returns the controls whose
    /// write landed.
    ///
    /// The end of a stop always adds cooling. The end of a fixed speed adds
    /// cooling only when the curve asks for more than `level`; otherwise the
    /// trip would slow the fans down, so a hot channel whose curve asks for
    /// `level` or less does not trip it.
    fn drive_guarded(&mut self, level: f64, what: &'static str) -> HashSet<String> {
        let limit = self.profile.stop_probe_max_temp_c.min(STOP_ALL_MAX_TEMP_C);
        let temps: Vec<Option<f64>> =
            self.profile.channels.iter().map(|ch| self.channel_temp(&ch.sensor_ids)).collect();
        let hot = self.profile.channels.iter().zip(&temps).enumerate().find_map(|(i, (ch, t))| {
            let t = t.filter(|t| *t >= limit)?;
            let enough = level > 0.0 && self.curve_demand(i).is_some_and(|d| d <= level);
            (!enough).then(|| (ch.name.clone(), t))
        });
        if let Some((channel, temp_c)) = hot {
            self.guard_trip = Some(GuardTrip { what, channel, temp_c });
            self.over = Override::None;
            self.release_all_controls();
            return HashSet::new();
        }
        let mut landed = HashSet::new();
        let owned: HashSet<String> =
            self.profile.channels.iter().flat_map(|ch| ch.control_ids.iter().cloned()).collect();
        for (i, temp) in temps.iter().enumerate() {
            let ids = self.profile.channels[i].control_ids.clone();
            for id in ids {
                if temp.is_none() {
                    self.hw.release_control(&id);
                    continue;
                }
                self.hw.set_control(&id, level);
                if self.hw.control_write_succeeded(&id) {
                    landed.insert(id);
                } else {
                    self.hw.release_control(&id);
                }
            }
        }
        let unowned: Vec<String> =
            self.hw.controls().iter().map(|c| c.id.clone()).filter(|id| !owned.contains(id)).collect();
        for id in unowned { self.hw.release_control(&id); }
        landed
    }

    /// Every discovered control at 100 %, owned or not, with or without a
    /// temperature: nothing cools more, so nothing needs a guard.
    fn drive_all_full(&mut self) -> HashSet<String> {
        let ids: Vec<String> = self.hw.controls().iter().map(|c| c.id.clone()).collect();
        let mut succeeded = HashSet::with_capacity(ids.len());
        for id in ids {
            self.hw.set_control(&id, 100.0);
            if self.hw.control_write_succeeded(&id) {
                succeeded.insert(id);
            } else {
                self.hw.release_control(&id);
            }
        }
        succeeded
    }

    fn release_all_controls(&mut self) {
        let mut ids: HashSet<String> = self.hw.controls().iter().map(|c| c.id.clone()).collect();
        ids.extend(self.profile.channels.iter().flat_map(|ch| ch.control_ids.iter().cloned()));
        for id in ids { self.hw.release_control(&id); }
    }

    /// Begin writing PWM (until then the engine only monitors/previews).
    pub fn apply(&mut self) {
        self.applying = true;
    }

    pub fn stop_applying(&mut self) {
        self.applying = false;
        self.over = Override::None;
        self.release_all_controls();
    }

    /// Fingerprint of every setting that shapes the control path: zero snap,
    /// per-channel tuning, the curve and the sensor assignments. When it changes
    /// between ticks the change came from a user edit — and every live filter is
    /// told to apply it INSTANTLY, skipping step-down holds, hysteresis and the
    /// slew glide. Idle-kick/stop-probe params and UI-only settings stay out:
    /// they need no snap, and a false positive here jumps the fan for no reason.
    fn settings_signature(&self) -> String {
        let p = &self.profile;
        let mut s = String::with_capacity(256);
        let n = |s: &mut String, v: f64| {
            let _ = write!(s, "{v} ");
        };
        n(&mut s, if p.zero_snap_enabled { p.zero_snap_percent } else { 0.0 });
        for ch in &p.channels {
            s.push('|');
            s.push(if ch.enabled { '+' } else { '-' });
            n(&mut s, if p.safety_floor_enabled { ch.min_percent } else { 0.0 });
            n(&mut s, ch.averaging_seconds);
            n(&mut s, ch.hysteresis_c);
            n(&mut s, ch.step_down_hold_seconds);
            n(&mut s, f64::from(ch.step_down_steps));
            n(&mut s, ch.slew_up_percent_per_sec);
            n(&mut s, ch.slew_down_percent_per_sec);
            for pt in &ch.points {
                n(&mut s, pt.temp_c);
                n(&mut s, pt.percent);
            }
            s.push('/');
            s.push_str(&ch.sensor_ids.join(","));
        }
        s
    }

    /// One engine tick at monotonic time `now` (seconds). Reads temperatures,
    /// runs each channel's curve through its filter chain, writes PWM when
    /// applying, and returns the per-channel status for UI/telemetry.
    pub fn tick(&mut self, now: f64) -> Vec<ChannelStatus> {
        self.hw.update();
        let override_writes = self.drive_override(); // may end the override

        // A changed fingerprint = a user edit landed since the last tick →
        // apply it on THIS tick, skipping holds and the slew glide.
        let sig = self.settings_signature();
        if let Some(prev) = &self.settings_sig {
            if *prev != sig && self.profile.instant_apply_enabled {
                for f in self.filters.values_mut() {
                    f.apply_now();
                }
            }
        }
        self.settings_sig = Some(sig);

        let mut statuses = Vec::with_capacity(self.profile.channels.len());
        for i in 0..self.profile.channels.len() {
            let ch = self.profile.channels[i].clone(); // snapshot: the loop body also borrows self mutably

            let temp = self.channel_temp(&ch.sensor_ids);

            // The safety floor degrades to "no floor" when the feature is off — a
            // disabled floor must not block a stop, gate the trial stops, or claim
            // the MinFloor why-chip.
            let min_pct = if self.profile.safety_floor_enabled { ch.min_percent } else { 0.0 };

            let mut output = 0.0;
            let mut applied = false;
            let mut reason = OutputReason::None;
            let mut target_pct = 0.0;
            let mut reason_level = 0.0;
            let mut reason_seconds = 0.0;
            let mut effective_temp = f64::NAN;

            if let Some(temp) = temp {
                let curve = FanCurve::new(&ch.points);
                let filter = self.filters.entry(i).or_default();
                filter.averaging_seconds = ch.averaging_seconds;
                filter.hysteresis_c = ch.hysteresis_c;
                filter.step_down_hold_seconds = ch.step_down_hold_seconds;
                filter.step_down_steps = u32::from(ch.step_down_steps);
                filter.slew_up_percent_per_sec = ch.slew_up_percent_per_sec;
                filter.slew_down_percent_per_sec = ch.slew_down_percent_per_sec;
                filter.zero_snap_percent =
                    if self.profile.zero_snap_enabled { self.profile.zero_snap_percent } else { 0.0 };

                let filtered = filter.step(now, temp, &curve);
                effective_temp = filter.effective_temp;
                output = min_pct.max(filtered);
                target_pct = min_pct.max(filter.target_level());

                // Most specific explanation wins; later checks override earlier ones.
                if let Some(remaining) = filter.down_hold_remaining {
                    reason = OutputReason::StepDownHold;
                    reason_level = min_pct.max(filter.pending_down_level.unwrap_or(f64::NAN));
                    reason_seconds = remaining;
                } else if filter.hysteresis_holding {
                    reason = OutputReason::Hysteresis;
                } else if let Some(level) = filter.step_depth_wait_level {
                    reason = OutputReason::StepDownDepth;
                    // The level the CURVE must ask, so no floor here: a floor
                    // above it would name a level the curve need not reach.
                    reason_level = level;
                } else if filter.snapped_to_zero && output <= 0.01 {
                    reason = OutputReason::ZeroSnap;
                    reason_level = filter.curve_level;
                }
                if (output - target_pct).abs() > 0.5 {
                    reason = if output < target_pct { OutputReason::RampUp } else { OutputReason::RampDown };
                }
                if min_pct > 0.0 && filtered < min_pct - 0.01 {
                    reason = OutputReason::MinFloor;
                    reason_level = filter.curve_level;
                }

                if self.applying && self.over == Override::None && ch.enabled && !ch.control_ids.is_empty() {
                    // Trial stop runs BEFORE the kick, so a probe-stopped channel counts
                    // as stopped for the idle kick (same choice as zero snap). Channels
                    // with a safety floor are never trial-stopped — the floor wins.
                    if self.profile.stop_probe_enabled && min_pct <= 0.0 {
                        let probe = self.probes.entry(i).or_default();
                        probe.run_seconds = self.profile.stop_probe_run_seconds;
                        probe.probe_seconds = self.profile.stop_probe_seconds;
                        probe.stable_range_c = self.profile.stop_probe_stable_range_c;
                        probe.fail_retry_seconds = self.profile.stop_probe_retry_seconds;
                        probe.max_temp_c = self.profile.stop_probe_max_temp_c;
                        output = probe.step(now, temp, output);
                        if probe.holding() {
                            reason = OutputReason::StopProbe;
                        }
                    } else {
                        self.probes.remove(&i); // re-enabling starts with a fresh window
                    }
                    if self.profile.idle_kick_enabled {
                        let kick = self.kicks.entry(i).or_default();
                        kick.stopped_seconds = self.profile.idle_kick_stopped_seconds;
                        kick.kick_percent = self.profile.idle_kick_percent;
                        kick.kick_seconds = self.profile.idle_kick_seconds;
                        output = kick.step(now, output);
                        if kick.kicking() {
                            reason = OutputReason::IdleKick;
                        }
                    } else {
                        self.kicks.remove(&i); // re-enabling starts the stopped clock fresh
                    }
                    for id in &ch.control_ids {
                        self.hw.set_control(id, output);
                    }
                    applied = ch.control_ids.iter().all(|id| self.hw.control_write_succeeded(id));
                }
            }
            // While the BIOS (or nothing) drives the fan, the stopped/running clocks must not run.
            if !applied && self.over == Override::None {
                // This also covers a disabled channel, a lost temperature, or
                // a failed write. Never strand a previously manual fan there.
                for id in &ch.control_ids { self.hw.release_control(id); }
                self.kicks.remove(&i);
                self.probes.remove(&i);
            }

            // The averaging window above keeps running under an override,
            // so the curves resume on valid evidence when it ends.
            // Only where every write landed: a GPU fan at 0 % is driver
            // automatic, and a failed write is back with the firmware.
            let landed = !ch.control_ids.is_empty()
                && ch.control_ids.iter().all(|id| override_writes.contains(id));
            let forced = match self.over {
                Override::Fixed(p) if landed => Some((f64::from(p), OutputReason::FixedSpeed)),
                Override::Stop if landed => Some((0.0, OutputReason::FansStopped)),
                _ => None,
            };
            if let Some((level, why)) = forced {
                output = level;
                target_pct = level;
                reason = why;
                reason_level = 0.0;
                reason_seconds = 0.0;
                applied = true;
            }
            if self.over != Override::None {
                self.kicks.remove(&i);
                self.probes.remove(&i);
            }

            let rpms: Vec<Option<f64>> =
                ch.control_ids.iter().map(|id| self.hw.read_control_rpm(id)).collect();
            statuses.push(ChannelStatus {
                name: ch.name.clone(),
                raw_temp: temp,
                effective_temp,
                output_percent: output,
                rpm: rpms.first().copied().flatten(),
                applied,
                target_percent: target_pct,
                reason,
                reason_level,
                reason_seconds,
                rpms,
            });
        }
        statuses
    }
}

impl<B: HardwareBackend> Drop for FanEngine<B> {
    /// Hand every header back to the BIOS on every exit path, panics included.
    fn drop(&mut self) {
        self.stop_applying();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{HwControl, HwSensor, SensorKind};
    use crate::curve::CurvePoint;
    use crate::profile::ChannelConfig;
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    type PwmLog = Rc<RefCell<HashMap<String, Option<f64>>>>; // None = released

    /// Scriptable fake: the test sets the temperature; writes are recorded in a
    /// shared log the test can keep after the engine consumes the backend.
    struct FakeHw {
        temp: f64,
        fail: bool,
        pwm: PwmLog,
        sensors: Vec<HwSensor>,
        controls: Vec<HwControl>,
    }

    impl FakeHw {
        fn new() -> Self {
            Self {
                temp: 40.0,
                fail: false,
                pwm: Rc::new(RefCell::new(HashMap::new())),
                sensors: vec![HwSensor { id: "t0".into(), name: "CPU".into(), kind: SensorKind::Temp }],
                controls: vec![HwControl { id: "c0".into(), name: "CPU_FAN".into() }],
            }
        }

        fn written(&self) -> Option<f64> {
            self.pwm.borrow().get("c0").copied().flatten()
        }
    }

    impl HardwareBackend for FakeHw {
        fn description(&self) -> &str {
            "fake"
        }
        fn is_simulated(&self) -> bool {
            true
        }
        fn sensors(&self) -> &[HwSensor] {
            &self.sensors
        }
        fn controls(&self) -> &[HwControl] {
            &self.controls
        }
        fn update(&mut self) {}
        fn read_value(&self, id: &str) -> Option<f64> {
            (id == "t0").then_some(self.temp)
        }
        fn set_control(&mut self, id: &str, percent: f64) {
            self.pwm.borrow_mut().insert(id.into(), Some(percent));
        }
        fn control_write_succeeded(&self, _id: &str) -> bool { !self.fail }
        fn release_control(&mut self, id: &str) {
            self.pwm.borrow_mut().insert(id.into(), None);
        }
        fn read_control_rpm(&self, _id: &str) -> Option<f64> {
            Some(1000.0)
        }
    }

    fn profile() -> Profile {
        Profile {
            stop_probe_enabled: false, // exercised separately
            channels: vec![ChannelConfig {
                name: "CPU cooler".into(),
                control_ids: vec!["c0".into()],
                sensor_ids: vec!["t0".into()],
                points: vec![CurvePoint::new(20.0, 0.0), CurvePoint::new(50.0, 40.0)],
                averaging_seconds: 5.0,
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    /// A channel without a temperature reports a NaN average, which JSON
    /// carries as null. The status must still parse, or the UI loses every
    /// channel at once.
    #[test]
    fn status_without_temperature_survives_json() {
        let mut p = profile();
        p.channels[0].sensor_ids.clear();
        let mut e = FanEngine::new(FakeHw::new(), p);
        e.apply();
        let statuses = e.tick(1.0);
        assert!(statuses[0].effective_temp.is_nan());
        let json = serde_json::to_string(&statuses).unwrap();
        assert!(json.contains("\"effective_temp\":null"));
        let back: Vec<ChannelStatus> = serde_json::from_str(&json).unwrap();
        assert_eq!(back.len(), 1);
        assert!(back[0].effective_temp.is_nan());
        assert_eq!(back[0].raw_temp, None);
    }

    #[test]
    fn only_writes_pwm_while_applying() {
        let mut e = FanEngine::new(FakeHw::new(), profile());
        e.tick(0.0);
        assert_eq!(e.backend().written(), None);
        e.apply();
        e.tick(1.0);
        assert!(e.backend().written().is_some());
    }

    #[test]
    fn full_fixed_speed_drives_all_discovered_controls_and_restores_paused_state() {
        let mut hw = FakeHw::new();
        hw.controls.push(HwControl { id: "c1".into(), name: "Unassigned fan".into() });
        let log = Rc::clone(&hw.pwm);
        let mut p = profile();
        p.channels[0].enabled = false;
        p.channels[0].sensor_ids.clear();
        let mut engine = FanEngine::new(hw, p);
        assert!(!engine.applying());
        engine.set_fixed_speed(Some(100));
        let status = engine.tick(0.0);
        assert_eq!(log.borrow().get("c0"), Some(&Some(100.0)));
        assert_eq!(log.borrow().get("c1"), Some(&Some(100.0)));
        assert_eq!(status[0].reason, OutputReason::FixedSpeed);
        assert_eq!(status[0].output_percent, 100.0);
        assert!(status[0].applied);
        engine.set_fixed_speed(None);
        assert!(!engine.applying());
        assert_eq!(log.borrow().get("c0"), Some(&None));
        assert_eq!(log.borrow().get("c1"), Some(&None));
    }

    #[test]
    fn pause_cancels_fixed_speed_and_restores_firmware_control() {
        let mut engine = FanEngine::new(FakeHw::new(), profile());
        engine.apply();
        engine.set_fixed_speed(Some(60));
        assert_eq!(engine.backend().written(), Some(60.0));
        engine.stop_applying();
        assert_eq!(engine.fixed_speed(), None);
        assert_eq!(engine.backend().written(), None);
        let status = engine.tick(0.0);
        assert!(!status[0].applied);
        assert_ne!(status[0].reason, OutputReason::FixedSpeed);
    }

    #[test]
    fn slow_fixed_speed_drives_only_owned_fans_with_a_temperature() {
        let mut hw = FakeHw::new();
        hw.controls.push(HwControl { id: "c1".into(), name: "Unassigned pump".into() });
        let log = Rc::clone(&hw.pwm);
        let mut engine = FanEngine::new(hw, profile());
        engine.set_fixed_speed(Some(100));
        assert_eq!(log.borrow().get("c1"), Some(&Some(100.0)));
        // A lower percent rewrites the owned fan at once and hands the
        // unowned header back to the firmware.
        engine.set_fixed_speed(Some(40));
        assert_eq!(engine.fixed_speed(), Some(40));
        assert_eq!(log.borrow().get("c0"), Some(&Some(40.0)));
        assert_eq!(log.borrow().get("c1"), Some(&None));
        let status = engine.tick(0.0);
        assert_eq!(status[0].reason, OutputReason::FixedSpeed);
        assert_eq!(status[0].output_percent, 40.0);
        assert!(status[0].applied);
    }

    #[test]
    fn slow_fixed_speed_leaves_a_channel_without_temperature_to_firmware() {
        let mut p = profile();
        p.channels[0].sensor_ids.clear();
        let mut engine = FanEngine::new(FakeHw::new(), p);
        engine.set_fixed_speed(Some(30));
        let status = engine.tick(0.0);
        assert_eq!(engine.backend().written(), None);
        assert!(!status[0].applied);
        assert_ne!(status[0].reason, OutputReason::FixedSpeed);
        engine.set_fixed_speed(Some(100)); // full speed needs no temperature
        assert_eq!(engine.backend().written(), Some(100.0));
    }

    #[test]
    fn guard_ends_a_fixed_speed_below_what_the_curve_asks() {
        let mut p = profile();
        p.channels[0].points = vec![CurvePoint::new(20.0, 60.0)];
        let mut engine = FanEngine::new(FakeHw::new(), p);
        engine.apply();
        engine.set_fixed_speed(Some(100));
        engine.hw.temp = STOP_ALL_MAX_TEMP_C;
        assert_eq!(engine.tick(0.0)[0].output_percent, 100.0);
        assert_eq!(engine.fixed_speed(), Some(100), "100 % cools most: no guard");
        assert_eq!(engine.take_guard_trip(), None);
        engine.set_fixed_speed(Some(40));
        assert_eq!(engine.fixed_speed(), None, "the curve asks 60 %: the guard refuses 40 %");
        let trip = engine.take_guard_trip().expect("trip recorded");
        assert_eq!(trip.what, "fixed speed");
        let status = engine.tick(1.0);
        assert!(status[0].applied && status[0].reason != OutputReason::FixedSpeed, "curves take over");
    }

    #[test]
    fn guard_keeps_a_fixed_speed_above_what_the_curve_asks() {
        let mut p = profile();
        p.channels[0].points = vec![CurvePoint::new(20.0, 30.0)];
        let mut engine = FanEngine::new(FakeHw::new(), p);
        engine.apply();
        engine.tick(0.0); // the filter learns the curve's demand
        engine.set_fixed_speed(Some(90));
        engine.hw.temp = STOP_ALL_MAX_TEMP_C;
        for t in 1..4 {
            let status = engine.tick(f64::from(t));
            assert_eq!(status[0].output_percent, 90.0, "a trip would drop the fans to 30 %");
        }
        assert_eq!(engine.fixed_speed(), Some(90));
        assert_eq!(engine.take_guard_trip(), None);
        // The curve now asks for more than the fixed speed gives: it ends.
        engine.profile_mut().channels[0].points = vec![CurvePoint::new(20.0, 95.0)];
        engine.tick(4.0); // the filter learns the new demand
        engine.tick(5.0);
        assert_eq!(engine.fixed_speed(), None);
        assert!(engine.take_guard_trip().is_some());
    }

    #[test]
    fn guard_refuses_a_fixed_speed_before_the_first_reading() {
        let mut hw = FakeHw::new();
        hw.temp = STOP_ALL_MAX_TEMP_C;
        let mut engine = FanEngine::new(hw, profile());
        engine.set_fixed_speed(Some(90)); // no curve demand known yet
        assert_eq!(engine.fixed_speed(), None);
        assert!(engine.take_guard_trip().is_some());
    }

    #[test]
    fn stop_holds_owned_fans_at_zero_and_leaves_the_rest_to_firmware() {
        let mut hw = FakeHw::new();
        hw.controls.push(HwControl { id: "c1".into(), name: "Unassigned pump".into() });
        let log = Rc::clone(&hw.pwm);
        let mut p = profile();
        p.channels[0].points = vec![CurvePoint::new(20.0, 60.0)]; // the curve wants 60 %
        let mut engine = FanEngine::new(hw, p);
        assert!(!engine.applying()); // works while paused, like the fixed speed
        engine.set_fans_stopped(true);
        let status = engine.tick(0.0);
        assert_eq!(log.borrow().get("c0"), Some(&Some(0.0)));
        assert_eq!(log.borrow().get("c1").copied().flatten(), None);
        assert_eq!(status[0].reason, OutputReason::FansStopped);
        assert_eq!(status[0].output_percent, 0.0);
        assert!(status[0].applied);
        assert!(!status[0].effective_temp.is_nan(), "the averaging window keeps running");
        engine.set_fans_stopped(false);
        assert_eq!(log.borrow().get("c0"), Some(&None));
    }

    #[test]
    fn stop_that_did_not_land_is_not_reported_as_stopped() {
        let mut hw = FakeHw::new();
        hw.fail = true;
        let mut engine = FanEngine::new(hw, profile());
        engine.set_fans_stopped(true);
        let status = engine.tick(0.0);
        assert!(engine.fans_stopped());
        assert!(!status[0].applied);
        assert_ne!(status[0].reason, OutputReason::FansStopped);
        assert_eq!(engine.backend().written(), None, "a failed write goes back to firmware");
    }

    #[test]
    fn full_speed_to_stop_releases_unowned_controls() {
        let mut hw = FakeHw::new();
        hw.controls.push(HwControl { id: "c1".into(), name: "Unassigned pump".into() });
        let log = Rc::clone(&hw.pwm);
        let mut engine = FanEngine::new(hw, profile());
        engine.set_fixed_speed(Some(100));
        assert_eq!(log.borrow().get("c1"), Some(&Some(100.0)));
        engine.set_fans_stopped(true);
        assert_eq!(log.borrow().get("c1"), Some(&None));
        assert_eq!(log.borrow().get("c0"), Some(&Some(0.0)));
    }

    #[test]
    fn stop_and_fixed_speed_replace_each_other() {
        let mut engine = FanEngine::new(FakeHw::new(), profile());
        engine.set_fixed_speed(Some(100));
        engine.set_fans_stopped(true);
        assert!(engine.fans_stopped() && engine.fixed_speed().is_none());
        assert_eq!(engine.backend().written(), Some(0.0));
        engine.set_fixed_speed(None); // not the active override: no change
        assert!(engine.fans_stopped());
        engine.set_fixed_speed(Some(70));
        assert!(engine.fixed_speed() == Some(70) && !engine.fans_stopped());
        assert_eq!(engine.backend().written(), Some(70.0));
    }

    #[test]
    fn pause_cancels_fan_stop() {
        let mut engine = FanEngine::new(FakeHw::new(), profile());
        engine.apply();
        engine.set_fans_stopped(true);
        engine.stop_applying();
        assert!(!engine.fans_stopped());
        assert_eq!(engine.backend().written(), None);
    }

    #[test]
    fn channel_without_temperature_is_not_stopped() {
        let mut p = profile();
        p.channels[0].sensor_ids.clear();
        let mut engine = FanEngine::new(FakeHw::new(), p);
        engine.set_fans_stopped(true);
        let status = engine.tick(0.0);
        assert_eq!(engine.backend().written(), None);
        assert!(!status[0].applied);
        assert_ne!(status[0].reason, OutputReason::FansStopped);
    }

    #[test]
    fn stop_guard_ends_the_stop_and_curves_resume() {
        let mut p = profile();
        p.channels[0].points = vec![CurvePoint::new(20.0, 30.0)];
        let mut engine = FanEngine::new(FakeHw::new(), p);
        engine.apply();
        engine.set_fans_stopped(true);
        assert_eq!(engine.tick(0.0)[0].output_percent, 0.0);
        assert_eq!(engine.take_guard_trip(), None);
        engine.hw.temp = STOP_ALL_MAX_TEMP_C; // the profile limit (78) is lower still
        let status = engine.tick(1.0);
        assert!(!engine.fans_stopped());
        assert_ne!(status[0].reason, OutputReason::FansStopped);
        assert!(status[0].applied && status[0].output_percent > 0.0, "curves take over at once");
        let trip = engine.take_guard_trip().expect("trip recorded");
        assert_eq!(trip, GuardTrip { what: "fan stop", channel: "CPU cooler".into(), temp_c: STOP_ALL_MAX_TEMP_C });
        assert_eq!(engine.take_guard_trip(), None, "reported once");
    }

    #[test]
    fn stop_guard_refuses_to_start_when_already_hot() {
        let mut hw = FakeHw::new();
        hw.temp = 79.0; // above the profile's 78 °C limit
        let mut engine = FanEngine::new(hw, profile());
        engine.hw.update();
        engine.set_fans_stopped(true);
        assert!(!engine.fans_stopped());
        assert!(engine.take_guard_trip().is_some());
    }

    #[test]
    fn rejected_write_is_not_reported_as_applied() {
        let mut hw = FakeHw::new();
        hw.fail = true;
        let mut engine = FanEngine::new(hw, profile());
        engine.apply();
        assert!(!engine.tick(0.0)[0].applied);
        assert_eq!(engine.backend().written(), None);
    }

    #[test]
    fn disabling_channel_releases_previous_manual_control() {
        let mut engine = FanEngine::new(FakeHw::new(), profile());
        engine.apply();
        engine.tick(0.0);
        assert!(engine.backend().written().is_some());
        engine.profile_mut().channels[0].enabled = false;
        assert!(!engine.tick(1.0)[0].applied);
        assert_eq!(engine.backend().written(), None);
    }

    #[test]
    fn profile_edit_removing_control_releases_it_immediately() {
        let mut engine = FanEngine::new(FakeHw::new(), profile());
        engine.apply();
        engine.tick(0.0);
        assert!(engine.backend().written().is_some());
        let mut edited = engine.profile().clone();
        edited.channels[0].control_ids.clear();
        engine.apply_settings(&edited); // IPC update_profile path; no next tick yet
        assert_eq!(engine.backend().written(), None);
        assert!(engine.profile().channels[0].control_ids.is_empty());
    }

    #[test]
    fn drop_releases_controls_to_bios() {
        let hw = FakeHw::new();
        let log = Rc::clone(&hw.pwm);
        let mut e = FanEngine::new(hw, profile());
        e.apply();
        e.tick(0.0);
        assert!(log.borrow().get("c0").copied().flatten().is_some());
        drop(e); // the Drop impl must hand the header back (None = released)
        assert_eq!(log.borrow().get("c0").copied().flatten(), None);
    }

    #[test]
    fn min_floor_reason_and_output() {
        let mut p = profile();
        p.channels[0].min_percent = 30.0;
        let mut e = FanEngine::new(FakeHw::new(), p);
        e.apply();
        let st = e.tick(0.0); // 40° avg → curve says 0%, floor lifts to 30
        assert_eq!(st[0].output_percent, 30.0);
        assert_eq!(st[0].reason, OutputReason::MinFloor);
        // Switching the safety floor off drops the floor (and the reason).
        e.profile_mut().safety_floor_enabled = false;
        let st = e.tick(1.0);
        assert_eq!(st[0].output_percent, 0.0);
        assert_ne!(st[0].reason, OutputReason::MinFloor);
    }

    #[test]
    fn step_down_depth_reason_names_the_level_it_waits_for() {
        let mut p = profile();
        p.channels[0].points =
            vec![CurvePoint::new(20.0, 0.0), CurvePoint::new(50.0, 30.0), CurvePoint::new(60.0, 60.0)];
        p.channels[0].averaging_seconds = 2.0;
        p.channels[0].slew_up_percent_per_sec = 100.0;
        p.channels[0].step_down_steps = 2;
        let mut hw = FakeHw::new();
        hw.temp = 65.0;
        let mut e = FanEngine::new(hw, p);
        e.apply();
        for t in 0..5 {
            e.tick(t as f64);
        }
        // One step lower (30%): the fan stays at 60% and says what it waits for.
        e.hw.temp = 55.0;
        let mut st = Vec::new();
        for t in 5..40 {
            st = e.tick(t as f64);
        }
        assert_eq!(st[0].output_percent, 60.0);
        assert_eq!(st[0].reason, OutputReason::StepDownDepth);
        assert_eq!(st[0].reason_level, 0.0);
        // Two steps lower: the hold runs, then the fan target is the bottom.
        e.hw.temp = 40.0;
        for t in 40..60 {
            st = e.tick(t as f64);
        }
        assert_eq!(st[0].target_percent, 0.0);
    }

    /// A speed held by the step-down depth is still a steadily running fan
    /// with a stable temperature, so the trial stop applies to it as to any
    /// other level. The filter keeps its target; the fan resumes there.
    #[test]
    fn trial_stop_still_applies_to_a_speed_held_by_the_depth() {
        let mut p = profile();
        p.stop_probe_enabled = true;
        p.stop_probe_run_seconds = 10.0;
        p.channels[0].points =
            vec![CurvePoint::new(20.0, 0.0), CurvePoint::new(50.0, 30.0), CurvePoint::new(60.0, 60.0)];
        p.channels[0].averaging_seconds = 2.0;
        p.channels[0].slew_up_percent_per_sec = 100.0;
        p.channels[0].step_down_steps = 2;
        let mut hw = FakeHw::new();
        hw.temp = 65.0;
        let mut e = FanEngine::new(hw, p);
        e.apply();
        e.tick(0.0);
        e.hw.temp = 55.0; // one step lower: the depth holds 60%
        let mut trial = None;
        for t in 1..40 {
            let st = e.tick(t as f64);
            assert_eq!(st[0].target_percent, 60.0, "the depth keeps the target at t={t}");
            if st[0].reason == OutputReason::StopProbe && trial.is_none() {
                assert_eq!(st[0].output_percent, 0.0);
                trial = Some(t);
            }
        }
        assert!(trial.is_some(), "a stable held speed earns a trial stop");
    }

    #[test]
    fn settings_edit_applies_instantly() {
        let mut e = FanEngine::new(FakeHw::new(), profile());
        e.apply();
        for t in 0..5 {
            e.tick(t as f64);
        }
        // Curve says 0 at 40°; now edit the curve so 40° maps to 80% — with
        // instant apply the very next tick jumps, no 8 %/s glide from 0.
        e.profile_mut().channels[0].points = vec![CurvePoint::new(20.0, 80.0)];
        let st = e.tick(5.0);
        assert_eq!(st[0].output_percent, 80.0);
    }

    #[test]
    fn instant_apply_off_keeps_the_glide() {
        let mut e = FanEngine::new(FakeHw::new(), profile());
        e.profile_mut().instant_apply_enabled = false;
        e.apply();
        for t in 0..5 {
            e.tick(t as f64);
        }
        e.profile_mut().channels[0].points = vec![CurvePoint::new(20.0, 80.0)];
        let st = e.tick(5.0);
        // Read within the tick, but felt through the slew: one 8 %/s step.
        assert!(st[0].output_percent <= 8.0 + 1e-9);
        assert_eq!(st[0].reason, OutputReason::RampUp);
    }

    #[test]
    fn stop_probe_holds_and_reports() {
        let mut p = profile();
        p.stop_probe_enabled = true;
        p.stop_probe_run_seconds = 10.0;
        p.channels[0].points = vec![CurvePoint::new(20.0, 30.0)]; // always wants 30%
        let mut e = FanEngine::new(FakeHw::new(), p);
        e.apply();
        let mut held = false;
        for t in 0..=12 {
            let st = e.tick(t as f64);
            if st[0].reason == OutputReason::StopProbe {
                assert_eq!(st[0].output_percent, 0.0);
                held = true;
            }
        }
        assert!(held, "a stable 10 s run should have earned a trial stop");
    }
}
