use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::backend::{HardwareBackend, SensorKind, SensorRole};
use crate::controller::{ChannelController, Decision};
use crate::curve::FanCurve;
use crate::gate::SpikeGate;
use crate::guard::HeatGuard;
use crate::health::FanHealth;
use crate::journal::Kind;
use crate::profile::Profile;

/// Why the commanded % differs from the curve's configured level right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OutputReason {
    None,          // output matches the curve — nothing to explain
    RampUp,        // slew limit still gliding up toward the target level
    RampDown,      // slew limit still gliding down toward the target level
    StepDownHold,  // lower band reached, waiting out step_down_hold_seconds
    Hysteresis,    // avg maps lower but is not yet hysteresis_c clear of the band edge
    StepDownDepth, // avg maps lower, but by fewer than step_down_steps steps
    ZeroSnap,      // curve level is under zero_snap_percent → running at 0 instead
    MinFloor,      // channel min_percent overrides a lower curve level
    IdleKick,      // stopped fan briefly spun up by the idle kick
    StopProbe,     // trial stop — fan held at 0 to see if it is needed at all
    FixedSpeed,    // temporary developer override: fans at one fixed %
    FansStopped,   // temporary developer override: every guarded fan at 0
    HeatGuard,     // the part this channel cools stays hot: a minimum speed holds
    StartHelp,     // a stopped fan gets a short push so that it breaks away
    CalmStop,      // the last rest was short, so this stop waits
}

impl OutputReason {
    /// Every reason, in the order of its stored code. Append only: recorded
    /// history refers to the position.
    pub const ALL: [OutputReason; 15] = [
        OutputReason::None,
        OutputReason::RampUp,
        OutputReason::RampDown,
        OutputReason::StepDownHold,
        OutputReason::Hysteresis,
        OutputReason::StepDownDepth,
        OutputReason::ZeroSnap,
        OutputReason::MinFloor,
        OutputReason::IdleKick,
        OutputReason::StopProbe,
        OutputReason::FixedSpeed,
        OutputReason::FansStopped,
        OutputReason::HeatGuard,
        OutputReason::StartHelp,
        OutputReason::CalmStop,
    ];

    pub fn code(self) -> u8 {
        self as u8
    }

    pub fn from_code(code: u8) -> OutputReason {
        Self::ALL.get(usize::from(code)).copied().unwrap_or(OutputReason::None)
    }
}

impl std::fmt::Display for OutputReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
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
    /// The device holds this output on every fan of the channel.
    pub applied: bool,
    /// This program decides over the fans now: `applied`, or a stop that the
    /// device carries out by itself (a GPU at 0 %). Without it the BIOS has
    /// them, and the numbers say what the curve would do.
    #[serde(default)]
    pub in_charge: bool,
    #[serde(deserialize_with = "nan_if_null")]
    pub target_percent: f64,
    pub reason: OutputReason,
    /// The "other" % involved (pending step / curve level).
    #[serde(deserialize_with = "nan_if_null")]
    pub reason_level: f64,
    /// StepDownHold: time to the step.
    #[serde(deserialize_with = "nan_if_null")]
    pub reason_seconds: f64,
    /// Every assigned header's rpm, in `control_ids` order. A channel driving
    /// several headers can have one fan stalled while the rest spin, and only
    /// a per-header reading makes that visible.
    pub rpms: Vec<Option<f64>>,
    /// Which of these fans are judged not to turn although they are driven
    /// (see [`FanHealth`]); same order as `rpms`.
    #[serde(default)]
    pub stuck: Vec<bool>,
}

/// JSON has no NaN: serde_json writes a NaN `f64` as `null`, and a plain
/// `f64` field refuses `null` when it is read back. A channel without a
/// temperature has a NaN average, so without this the UI could not parse the
/// `status` reply at all: its channel list went empty and the selection
/// fell back to the first channel.
fn nan_if_null<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    Ok(Option::<f64>::deserialize(d)?.unwrap_or(f64::NAN))
}

/// When a fixed speed ends by itself.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FixedUntil {
    /// Only when the user turns it off.
    #[default]
    Off,
    /// After this many seconds.
    Seconds(f64),
    /// Once everything has been cool for a while ([`COOL_C`]).
    Cool,
}

/// "Until cool" ends when no die and no channel is at or above this.
pub const COOL_C: f64 = 65.0;
/// ... and has not been for this long.
const COOL_SECONDS: f64 = 30.0;

/// A temporary developer override of the curves. Not stored in the profile.
#[derive(Debug, Clone, Copy, PartialEq)]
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

/// Why the stop guard ended an override (for the journal).
#[derive(Debug, Clone, PartialEq)]
pub struct GuardTrip {
    /// "fan stop" or "fixed speed".
    pub what: &'static str,
    /// The channel that got too hot, or "the CPU" itself.
    pub who: String,
    pub temp_c: f64,
}

/// A fan that does not take what it is told stays with the firmware for a
/// while before the next try, longer each time. Trying every tick would make it
/// flutter between two masters.
const FIRST_REST_SECONDS: f64 = 5.0;
const LONGEST_REST_SECONDS: f64 = 60.0;

/// The temperatures of the CPU and GPU themselves, whatever the channels
/// follow.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DieTemps {
    pub cpu: Option<f64>,
    pub gpu: Option<f64>,
}

/// Every setting that shapes the control path: zero snap, per-channel tuning,
/// the curve and the sensor assignments. Idle-kick/stop-probe params and
/// UI-only settings stay out: they need no snap, and a false positive here
/// jumps the fan for no reason.
#[derive(Debug, Default, PartialEq)]
struct Fingerprint {
    /// As bits, so that a NaN equals itself.
    numbers: Vec<u64>,
    sensors: String,
}

impl Fingerprint {
    /// Runs on every tick, so it makes no text of the numbers.
    fn take(&mut self, p: &Profile) {
        self.numbers.clear();
        self.sensors.clear();
        let numbers = &mut self.numbers;
        let mut n = |v: f64| numbers.push(if v.is_nan() { f64::NAN } else { v }.to_bits());
        n(if p.zero_snap_enabled { p.zero_snap_percent } else { 0.0 });
        for ch in &p.channels {
            n(f64::from(u8::from(ch.enabled)));
            n(if p.safety_floor_enabled { ch.min_percent } else { 0.0 });
            n(ch.averaging_seconds);
            n(ch.hysteresis_c);
            n(ch.step_down_hold_seconds);
            n(f64::from(ch.step_down_steps));
            n(ch.slew_up_percent_per_sec);
            n(ch.slew_down_percent_per_sec);
            n(ch.points.len() as f64);
            for pt in &ch.points {
                n(pt.temp_c);
                n(pt.percent);
            }
            self.sensors.push('|');
            for id in &ch.sensor_ids {
                self.sensors.push_str(id);
                self.sensors.push(',');
            }
        }
    }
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
    fixed_until: FixedUntil,
    fixed_since: f64,
    cool_since: Option<f64>,
    /// What last made the stop guard end an override.
    guard_trip: Option<GuardTrip>,
    /// One per channel, by index.
    controllers: Vec<ChannelController>,
    /// The same, made anew when a setting has changed.
    curves: Vec<FanCurve>,
    /// Last tick's readings, without impossible spikes.
    gates: HashMap<String, SpikeGate>,
    readings: HashMap<String, f64>,
    dies: DieTemps,
    /// Whether the CPU and the GPU themselves stay hot. This is watched all
    /// the time: the overrides need it too, and those have no switch.
    cpu_guard: HeatGuard,
    gpu_guard: HeatGuard,
    /// Whether the heat guard holds the fans of the CPU, of the GPU, up now.
    guarding: (bool, bool),
    /// The heat guard's floor per channel, on its way up or down.
    guard_floor: Vec<f64>,
    health: HashMap<String, FanHealth>,
    /// Fans that did not take their speed: when to try again, and how long
    /// they rested this time. Gone once they take one.
    refused: HashMap<String, (f64, f64)>,
    /// Spin one fan up so that the user can find it: id and end time.
    identify: Option<(String, f64)>,
    /// The settings that shaped the last tick; None before the first one. The
    /// other one only keeps its memory, for the next tick.
    settings: Option<Fingerprint>,
    old_settings: Fingerprint,
    last_now: Option<f64>,
    notes: Vec<(Kind, String)>,
}

impl<B: HardwareBackend> FanEngine<B> {
    pub fn new(hw: B, profile: Profile) -> Self {
        Self {
            hw,
            profile,
            applying: false,
            over: Override::None,
            fixed_until: FixedUntil::Off,
            fixed_since: 0.0,
            cool_since: None,
            guard_trip: None,
            controllers: Vec::new(),
            curves: Vec::new(),
            gates: HashMap::new(),
            readings: HashMap::new(),
            dies: DieTemps::default(),
            cpu_guard: HeatGuard::default(),
            gpu_guard: HeatGuard::default(),
            guarding: (false, false),
            guard_floor: Vec::new(),
            health: HashMap::new(),
            refused: HashMap::new(),
            identify: None,
            settings: None,
            old_settings: Fingerprint::default(),
            last_now: None,
            notes: Vec::new(),
        }
    }

    pub fn backend(&self) -> &B {
        &self.hw
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.hw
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
        let before: HashSet<String> = self.owned_controls();
        self.profile.apply_settings(src);
        let after = self.owned_controls();
        for id in before.difference(&after) {
            self.hw.release_control(id);
        }
        self.hw.commit();
    }

    fn owned_controls(&self) -> HashSet<String> {
        self.profile.channels.iter().flat_map(|ch| ch.control_ids.iter().cloned()).collect()
    }

    pub fn applying(&self) -> bool {
        self.applying
    }

    /// The CPU's and GPU's own temperatures at the last tick.
    pub fn dies(&self) -> DieTemps {
        self.dies
    }

    /// Whether the heat guard holds the CPU's or the GPU's fans up now.
    pub fn heat_guard(&self) -> (bool, bool) {
        self.guarding
    }

    /// The reading that the curves believe (see [`SpikeGate`]).
    pub fn reading(&self, sensor_id: &str) -> Option<f64> {
        self.readings.get(sensor_id).copied()
    }

    /// Things that happened since the last call and belong in the journal.
    pub fn take_notes(&mut self) -> Vec<(Kind, String)> {
        self.notes.extend(self.hw.take_notes());
        std::mem::take(&mut self.notes)
    }

    /// The fixed-speed override's percent, when it is on.
    pub fn fixed_speed(&self) -> Option<u8> {
        match self.over {
            Override::Fixed(p) => Some(p),
            _ => None,
        }
    }

    /// When the fixed speed ends; for a time limit, what is left of it.
    pub fn fixed_until(&self) -> FixedUntil {
        match (self.over, self.fixed_until) {
            (Override::Fixed(_), FixedUntil::Seconds(s)) => {
                FixedUntil::Seconds((self.fixed_since + s - self.last_now.unwrap_or(0.0)).max(0.0))
            }
            (Override::Fixed(_), until) => until,
            _ => FixedUntil::Off,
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
        self.set_fixed_speed_until(percent, FixedUntil::Off);
    }

    /// The same, with a condition that ends it by itself.
    pub fn set_fixed_speed_until(&mut self, percent: Option<u8>, until: FixedUntil) {
        match (percent, self.over) {
            (Some(p), _) => {
                self.fixed_until = until;
                self.fixed_since = self.last_now.unwrap_or(0.0);
                self.cool_since = None;
                self.set_override(Override::Fixed(p.clamp(1, 100)));
            }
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

    /// Run one fan at full speed for a few seconds, so that the user can see
    /// or hear which one it is. More air than asked is always safe.
    pub fn identify(&mut self, control_id: &str, seconds: f64) -> bool {
        if !self.hw.controls().iter().any(|c| c.id == control_id) {
            return false;
        }
        let until = self.last_now.unwrap_or(0.0) + seconds.clamp(1.0, 15.0);
        if let Some((old, _)) = self.identify.replace((control_id.to_string(), until)) {
            if old != control_id {
                self.hw.release_control(&old);
            }
        }
        self.hw.set_control(control_id, 100.0);
        self.hw.commit();
        true
    }

    /// What made the stop guard end an override, once per trip (for the
    /// journal).
    pub fn take_guard_trip(&mut self) -> Option<GuardTrip> {
        self.guard_trip.take()
    }

    fn set_override(&mut self, next: Override) {
        if self.over == next {
            return;
        }
        self.over = next;
        match next {
            Override::None => self.release_all_controls(),
            // drive_guarded also releases what 100 % held outside the channels.
            _ => {
                self.drive_override();
            }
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

    /// End a fixed speed whose own condition is met.
    fn end_fixed_when_due(&mut self, now: f64) {
        if !matches!(self.over, Override::Fixed(_)) {
            return;
        }
        let why = match self.fixed_until {
            FixedUntil::Off => None,
            FixedUntil::Seconds(s) => (now - self.fixed_since >= s).then_some("its time is over"),
            FixedUntil::Cool => {
                let hottest = self
                    .profile
                    .channels
                    .iter()
                    .filter_map(|ch| self.channel_temp(&ch.sensor_ids))
                    .chain(self.dies.cpu)
                    .chain(self.dies.gpu)
                    .fold(f64::NEG_INFINITY, f64::max);
                if hottest < COOL_C && hottest.is_finite() {
                    let since = *self.cool_since.get_or_insert(now);
                    (now - since >= COOL_SECONDS).then_some("everything is cool")
                } else {
                    self.cool_since = None;
                    None
                }
            }
        };
        if let Some(why) = why {
            self.set_override(Override::None);
            self.notes.push((Kind::User, format!("fixed speed ended: {why}")));
        }
    }

    /// The highest of a channel's assigned temperatures, from the last
    /// update, as the curves see it.
    fn channel_temp(&self, sensor_ids: &[String]) -> Option<f64> {
        highest(sensor_ids.iter().filter_map(|id| self.reading(id)))
    }

    /// The same straight from the hardware. The stop guard uses it: there an
    /// impossible spike costs a moment of extra cooling, and a real jump must
    /// not wait for a second reading.
    fn channel_temp_unfiltered(&self, sensor_ids: &[String]) -> Option<f64> {
        highest(sensor_ids.iter().filter_map(|id| self.hw.read_value(id)))
    }

    /// Whether a control can be driven now: the hardware has it, and it did
    /// not just refuse a speed.
    fn usable(&self, id: &str) -> bool {
        self.hw.controls().iter().any(|c| c.id == id)
            && self.refused.get(id).is_none_or(|(until, _)| self.last_now.unwrap_or(0.0) >= *until)
    }

    /// The CPU or GPU that stays hot although an override holds its fans at
    /// `level`. The sensors of the channels need not see it: on the PC that
    /// this was written on, the CPU's cooler follows a sensor that read 49°
    /// while the CPU stood at 96°.
    fn hot_part(&self, level: f64) -> Option<(String, f64)> {
        let p = &self.profile;
        // Only when its fans would run faster without the override.
        let helps = |cools: fn(&crate::profile::HeatSources) -> bool| {
            level <= 0.0
                || p.channels.iter().zip(&self.controllers).any(|(ch, c)| {
                    let guard = if p.heat_guard_enabled { p.heat_guard_percent } else { 0.0 };
                    cools(&ch.heat_sources()) && c.demand(ch, p).unwrap_or(0.0).max(guard) > level
                })
        };
        if self.cpu_guard.active() && helps(|c| c.cpu) {
            return Some(("the CPU".into(), self.dies.cpu?));
        }
        if self.gpu_guard.active() && helps(|c| c.gpu) {
            return Some(("the GPU".into(), self.dies.gpu?));
        }
        None
    }

    /// Stop or slow fixed speed, one pass: `level` on every control of every
    /// channel that has a temperature; controls of a channel without one and
    /// controls that no channel owns (a pump can sit there) stay with the
    /// firmware. When a channel's raw temperature reaches the guard, or the
    /// CPU or GPU itself stays hot, the override ends and every control goes
    /// back. Returns the controls whose write landed.
    ///
    /// The end of a stop always adds cooling. The end of a fixed speed adds
    /// cooling only when the curve asks for more than `level`; otherwise the
    /// trip would slow the fans down, so a hot channel whose curve asks for
    /// `level` or less does not trip it.
    fn drive_guarded(&mut self, level: f64, what: &'static str) -> HashSet<String> {
        let limit = self.profile.stop_probe_max_temp_c.min(STOP_ALL_MAX_TEMP_C);
        let temps: Vec<Option<f64>> =
            self.profile.channels.iter().map(|ch| self.channel_temp_unfiltered(&ch.sensor_ids)).collect();
        let hot = self.profile.channels.iter().zip(&temps).enumerate().find_map(|(i, (ch, t))| {
            let t = t.filter(|t| *t >= limit)?;
            let demand = self.controllers.get(i).and_then(|c| c.demand(ch, &self.profile));
            let enough = level > 0.0 && demand.is_some_and(|d| d <= level);
            (!enough).then(|| (ch.name.clone(), t))
        });
        if let Some((who, temp_c)) = hot.or_else(|| self.hot_part(level)) {
            self.guard_trip = Some(GuardTrip { what, who, temp_c });
            self.over = Override::None;
            self.release_all_controls();
            return HashSet::new();
        }
        let owned = self.owned_controls();
        let mut driven = Vec::new();
        for (i, temp) in temps.iter().enumerate() {
            for id in &self.profile.channels[i].control_ids {
                if temp.is_some() && self.usable(id) {
                    let level = if self.identifying(id) { 100.0 } else { level };
                    self.hw.set_control(id, level);
                    driven.push(id.clone());
                } else if !self.identifying(id) {
                    self.hw.release_control(id);
                }
            }
        }
        let unowned: Vec<String> = self
            .hw
            .controls()
            .iter()
            .map(|c| c.id.clone())
            .filter(|id| !owned.contains(id) && !self.identifying(id))
            .collect();
        for id in unowned {
            self.hw.release_control(&id);
        }
        self.hw.commit();
        self.landed(driven, level)
    }

    /// Every discovered control at 100 %, owned or not, with or without a
    /// temperature: nothing cools more, so nothing needs a guard.
    fn drive_all_full(&mut self) -> HashSet<String> {
        let ids: Vec<String> = self.hw.controls().iter().map(|c| c.id.clone()).filter(|id| self.usable(id)).collect();
        for id in &ids {
            self.hw.set_control(id, 100.0);
        }
        self.hw.commit();
        self.landed(ids, 100.0)
    }

    /// The controls that took `level`; the others go back to the firmware.
    fn landed(&mut self, ids: Vec<String>, level: f64) -> HashSet<String> {
        let (ok, failed): (Vec<_>, Vec<_>) = ids.into_iter().partition(|id| self.hw.control_write_succeeded(id));
        // At 0 % a GPU's fans belong to its driver: that is no refusal.
        let failed: Vec<String> = failed.into_iter().filter(|id| !self.with_its_driver(id, level)).collect();
        for id in &ok {
            self.refused.remove(id);
        }
        self.refuse(&failed);
        ok.into_iter().collect()
    }

    /// Whether this is a device that takes its fan back at 0 %.
    fn with_its_driver(&self, id: &str, output: f64) -> bool {
        output <= 0.01 && self.hw.controls().iter().any(|c| c.id == id && c.zero_is_automatic)
    }

    /// These did not take their speed: the firmware has them for a while.
    fn refuse(&mut self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        for id in ids {
            self.hw.release_control(id);
            let before = self.refused.get(id).map(|(_, rest)| *rest);
            let rest = before.map_or(FIRST_REST_SECONDS, |r| (r * 2.0).min(LONGEST_REST_SECONDS));
            self.refused.insert(id.clone(), (self.last_now.unwrap_or(0.0) + rest, rest));
            if before.is_none() {
                let text = format!("{} does not take its speed; the BIOS has it", name_of(&self.hw, &self.profile, id));
                self.notes.push((Kind::Fault, text));
            }
        }
        self.hw.commit();
    }

    fn release_all_controls(&mut self) {
        let mut ids: HashSet<String> = self.hw.controls().iter().map(|c| c.id.clone()).collect();
        ids.extend(self.owned_controls());
        for id in ids {
            self.hw.release_control(&id);
        }
        self.hw.commit();
    }

    /// The program ends: every control goes back, and this waits until the
    /// device has them. Returns the names of those that it does not have then.
    pub fn end(&mut self, patience: Duration) -> Vec<String> {
        self.stop_applying();
        self.hw.end(patience)
    }

    /// Begin writing PWM (until then the engine only monitors/previews).
    pub fn apply(&mut self) {
        self.applying = true;
    }

    pub fn stop_applying(&mut self) {
        self.applying = false;
        self.over = Override::None;
        self.identify = None;
        for c in &mut self.controllers {
            c.rest();
        }
        self.release_all_controls();
    }

    /// The machine woke from sleep: old samples and timers mean nothing now.
    pub fn after_resume(&mut self) {
        self.hw.after_resume();
        self.controllers.clear();
        self.gates.clear();
        self.health.clear();
        self.refused.clear();
        self.cpu_guard.reset();
        self.gpu_guard.reset();
    }

    /// Whether a setting that shapes the control path has changed since the
    /// last call. A change between two ticks came from a user edit — and every
    /// live filter is told to apply it INSTANTLY, skipping step-down holds,
    /// hysteresis and the slew glide.
    fn settings_changed(&mut self) -> bool {
        let mut now = std::mem::take(&mut self.old_settings);
        now.take(&self.profile);
        let changed = self.settings.as_ref().is_some_and(|before| *before != now);
        self.old_settings = self.settings.replace(now).unwrap_or_default();
        changed
    }

    /// Take the backend's fresh readings, without impossible spikes.
    fn read_sensors(&mut self) {
        self.readings.clear();
        let mut dies = DieTemps::default();
        for s in self.hw.sensors() {
            let value = self.hw.read_value(&s.id);
            let value = match s.kind {
                SensorKind::Temp => {
                    // `entry` alone would copy every id on every tick.
                    let gate = match self.gates.get_mut(&s.id) {
                        Some(gate) => gate,
                        None => self.gates.entry(s.id.clone()).or_default(),
                    };
                    gate.accept(value)
                }
                SensorKind::Rpm => value,
            };
            let Some(v) = value else { continue };
            self.readings.insert(s.id.clone(), v);
            match s.role {
                SensorRole::CpuDie => dies.cpu = Some(dies.cpu.map_or(v, |d| d.max(v))),
                SensorRole::GpuDie => dies.gpu = Some(dies.gpu.map_or(v, |d| d.max(v))),
                SensorRole::Other => {}
            }
        }
        self.dies = dies;
    }

    /// Watch the parts themselves, whoever drives the fans now.
    fn watch_the_dies(&mut self, now: f64) {
        let p = &self.profile;
        self.cpu_guard.step(now, self.dies.cpu, p.heat_guard_temp_c, p.heat_guard_seconds);
        self.gpu_guard.step(now, self.dies.gpu, p.heat_guard_temp_c, p.heat_guard_seconds);
    }

    /// The heat guard's minimum for every channel, one tick further on its
    /// glide. A guard trip must not make the fans jump either.
    fn step_heat_guard(&mut self, dt: f64) {
        let p = &self.profile;
        self.guard_floor.resize(p.channels.len(), 0.0);
        let works = p.heat_guard_enabled && self.applying && self.over == Override::None;
        let (cpu, gpu) = (works && self.cpu_guard.active(), works && self.gpu_guard.active());
        let was = std::mem::replace(&mut self.guarding, (cpu, gpu));
        for (part, was, is, die) in [("CPU", was.0, cpu, self.dies.cpu), ("GPU", was.1, gpu, self.dies.gpu)] {
            let temp = || die.map_or(String::new(), |t| format!(" at {t:.0}°"));
            if is && !was {
                let text = format!(
                    "heat guard on: the {part} stays hot{}; its fans run at {:.0}% or more",
                    temp(),
                    p.heat_guard_percent
                );
                self.notes.push((Kind::Guard, text));
            } else if was && works && !is {
                // A pause or an override ends it too, and has its own entry.
                self.notes.push((Kind::System, format!("heat guard off: the {part} has cooled{}", temp())));
            }
        }
        if !p.heat_guard_enabled {
            self.guard_floor.fill(0.0);
            return;
        }
        for (ch, floor) in p.channels.iter().zip(&mut self.guard_floor) {
            let cools = ch.heat_sources();
            let goal = if (cools.cpu && cpu) || (cools.gpu && gpu) { p.heat_guard_percent } else { 0.0 };
            *floor = if goal > *floor {
                goal.min(*floor + ch.slew_up_percent_per_sec * dt)
            } else {
                goal.max(*floor - ch.slew_down_percent_per_sec * dt)
            };
        }
    }

    /// One engine tick at monotonic time `now` (seconds). Reads temperatures,
    /// runs each channel's curve through its filter chain, writes PWM when
    /// applying, and returns the per-channel status for UI/telemetry.
    pub fn tick(&mut self, now: f64) -> Vec<ChannelStatus> {
        let dt = self.last_now.map_or(1.0, |t| (now - t).clamp(0.05, 10.0));
        self.last_now = Some(now);
        self.hw.update();
        self.read_sensors();
        self.watch_the_dies(now);
        self.end_identify_when_due(now);
        self.end_fixed_when_due(now);
        let override_writes = self.drive_override(); // may end the override

        let n = self.profile.channels.len();
        self.controllers.resize_with(n, ChannelController::default);

        // A changed fingerprint = a user edit landed since the last tick →
        // apply it on THIS tick, skipping holds and the slew glide.
        let changed = self.settings_changed();
        if changed && self.profile.instant_apply_enabled {
            for c in &mut self.controllers {
                c.apply_now();
            }
        }
        if changed || self.curves.len() != n {
            self.curves = self.profile.channels.iter().map(|ch| FanCurve::new(&ch.points)).collect();
        }
        self.step_heat_guard(dt);

        // Decide every channel first, then write all of them in one device
        // transaction.
        struct Plan {
            temp: Option<f64>,
            decision: Option<Decision>,
            drives: bool,
            /// The fans that take part. One that the hardware does not have
            /// (its driver is late) must not take the others down with it.
            fans: Vec<String>,
        }
        let curves_drive = self.applying && self.over == Override::None;
        let mut plans = Vec::with_capacity(n);
        for i in 0..n {
            let ch = &self.profile.channels[i];
            let temp = self.channel_temp(&ch.sensor_ids);
            let fans: Vec<String> = ch.control_ids.iter().filter(|id| self.usable(id)).cloned().collect();
            let drives = curves_drive && temp.is_some() && ch.enabled && !fans.is_empty();
            let cools = ch.heat_sources();
            let part =
                highest([self.dies.cpu.filter(|_| cools.cpu), self.dies.gpu.filter(|_| cools.gpu)].into_iter().flatten());
            let decision = temp.map(|temp| {
                let curve = &self.curves[i];
                let mut d = self.controllers[i].step(now, temp, part, curve, ch, &self.profile, drives);
                let guard = self.guard_floor[i];
                if drives && guard > d.output {
                    d.reason = OutputReason::HeatGuard;
                    d.reason_level = d.output;
                    d.output = guard;
                }
                d
            });
            if drives {
                let output = decision.as_ref().map_or(0.0, |d| d.output);
                for id in &fans {
                    let output = if self.identifying(id) { 100.0 } else { output };
                    self.hw.set_control(id, output);
                }
            } else if self.over == Override::None {
                // A disabled channel, a lost temperature or a pause: never
                // strand a previously manual fan there.
                for id in &ch.control_ids {
                    if !self.identifying(id) {
                        self.hw.release_control(id);
                    }
                }
            }
            plans.push(Plan { temp, decision, drives, fans });
        }
        self.hw.commit();

        let mut statuses = Vec::with_capacity(n);
        let mut failed: Vec<String> = Vec::new();
        for (i, plan) in plans.iter().enumerate() {
            let ch = &self.profile.channels[i];
            let mut applied = plan.drives && plan.fans.iter().all(|id| self.hw.control_write_succeeded(id));
            let output = plan.decision.as_ref().map_or(f64::NAN, |d| d.output);
            let took = |id: &String| self.hw.control_write_succeeded(id) || self.with_its_driver(id, output);
            // A GPU fan at 0 % is with its driver, as intended: not ours, but
            // the stop is a stop, and the clocks of the stops count it.
            let stopped_by_design = plan.drives && output <= 0.01 && plan.fans.iter().all(took);
            if plan.drives && !applied && !stopped_by_design {
                // Only those: the others go on cooling.
                failed.extend(plan.fans.iter().filter(|id| !took(id)).cloned());
            } else if plan.drives && !self.refused.is_empty() {
                self.refused.retain(|id, _| !plan.fans.contains(id));
            }
            // While the BIOS (or nothing) drives the fan, the stopped/running
            // clocks must not run.
            if !applied && !stopped_by_design {
                self.controllers[i].rest();
            }

            let mut d = plan.decision.unwrap_or(Decision {
                output: 0.0,
                target: 0.0,
                average: f64::NAN,
                reason: OutputReason::None,
                reason_level: 0.0,
                reason_seconds: 0.0,
            });
            // The averaging window keeps running under an override, so the
            // curves resume on valid evidence when it ends. Report the
            // override only where every write landed: a GPU fan at 0 % is
            // driver automatic, and a failed write is back with the firmware.
            let landed = !plan.fans.is_empty() && plan.fans.iter().all(|id| override_writes.contains(id));
            let forced = match self.over {
                Override::Fixed(p) if landed => Some((f64::from(p), OutputReason::FixedSpeed)),
                Override::Stop if landed => Some((0.0, OutputReason::FansStopped)),
                _ => None,
            };
            if let Some((level, why)) = forced {
                d.output = level;
                d.target = level;
                d.reason = why;
                d.reason_level = 0.0;
                d.reason_seconds = 0.0;
                applied = true;
            }

            let rpms: Vec<Option<f64>> = ch.control_ids.iter().map(|id| self.hw.read_control_rpm(id)).collect();
            let mut push = false;
            let stuck: Vec<bool> = ch
                .control_ids
                .iter()
                .zip(&rpms)
                .map(|(id, rpm)| {
                    let countable = self.hw.controls().iter().find(|c| c.id == *id).and_then(|c| c.tach_floor_rpm);
                    // The one that somebody looks for runs at another speed.
                    let sought = self.identify.as_ref().is_some_and(|(i, _)| i == id);
                    let duty = (applied && plan.fans.contains(id) && !sought).then_some(d.output);
                    let h = match self.health.get_mut(id) {
                        Some(h) => h,
                        None => self.health.entry(id.clone()).or_default(),
                    };
                    let is = h.step(now, duty, *rpm, countable);
                    push |= h.wants_push(now);
                    if h.is_news() {
                        self.notes.push((
                            Kind::Fault,
                            format!(
                                "{}: a fan does not turn at {:.0}% ({})",
                                ch.name,
                                d.output,
                                name_of(&self.hw, &self.profile, id)
                            ),
                        ));
                    }
                    is
                })
                .collect();
            // With start help on, a fan that failed to start gets the push
            // again, once a minute, until it turns.
            if push && self.controllers[i].push_again(now) {
                for id in &ch.control_ids {
                    if let Some(h) = self.health.get_mut(id) {
                        h.pushed();
                    }
                }
            }
            statuses.push(ChannelStatus {
                name: ch.name.clone(),
                raw_temp: plan.temp,
                effective_temp: d.average,
                output_percent: d.output,
                applied,
                in_charge: applied || stopped_by_design,
                target_percent: d.target,
                reason: d.reason,
                reason_level: d.reason_level,
                reason_seconds: d.reason_seconds,
                rpms,
                stuck,
            });
        }
        self.refuse(&failed);
        statuses
    }

    /// This is the fan that the user looks for: it runs at full speed.
    fn identifying(&self, id: &str) -> bool {
        self.identify.as_ref().is_some_and(|(i, _)| i == id)
    }

    /// Let that fan go again. When a channel or an override drives it, this
    /// tick's write brings its own speed back; the release then changes
    /// nothing.
    fn end_identify_when_due(&mut self, now: f64) {
        if self.identify.as_ref().is_some_and(|(_, until)| now >= *until) {
            if let Some((id, _)) = self.identify.take() {
                self.hw.release_control(&id);
            }
        }
    }
}

/// What the user calls a header, or else what the hardware calls it.
fn name_of<'a, B: HardwareBackend>(hw: &'a B, profile: &'a Profile, id: &'a str) -> &'a str {
    let given = profile.names.get(id).map(String::as_str);
    given.or_else(|| hw.controls().iter().find(|c| c.id == id).map(|c| c.name.as_str())).unwrap_or(id)
}

fn highest(values: impl Iterator<Item = f64>) -> Option<f64> {
    values.fold(None, |acc: Option<f64>, v| Some(acc.map_or(v, |a| a.max(v))))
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
    use crate::backend::{HwControl, HwSensor, SensorKind, SensorRole};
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
        die: Option<f64>,
        rpm: f64,
        fail: bool,
        /// One control that takes nothing.
        broken: Option<&'static str>,
        releases: u32,
        pwm: PwmLog,
        sensors: Vec<HwSensor>,
        controls: Vec<HwControl>,
    }

    impl FakeHw {
        fn new() -> Self {
            Self {
                temp: 40.0,
                die: None,
                rpm: 1000.0,
                fail: false,
                broken: None,
                releases: 0,
                pwm: Rc::new(RefCell::new(HashMap::new())),
                sensors: vec![
                    HwSensor::new("t0", "CPU", SensorKind::Temp),
                    HwSensor::new("die", "CPU die", SensorKind::Temp).with_role(SensorRole::CpuDie),
                ],
                controls: vec![HwControl::new("c0", "CPU_FAN")],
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
            match id {
                "t0" => Some(self.temp),
                "die" => self.die,
                _ => None,
            }
        }
        fn set_control(&mut self, id: &str, percent: f64) {
            self.pwm.borrow_mut().insert(id.into(), Some(percent));
        }
        fn control_write_succeeded(&self, id: &str) -> bool {
            let with_the_driver = self.controls[0].zero_is_automatic && self.written() == Some(0.0);
            !self.fail && self.broken != Some(id) && !with_the_driver
        }
        fn release_control(&mut self, id: &str) {
            self.releases += 1;
            self.pwm.borrow_mut().insert(id.into(), None);
        }
        fn read_control_rpm(&self, _id: &str) -> Option<f64> {
            Some(self.rpm)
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
        hw.controls.push(HwControl::new("c1", "Unassigned fan"));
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
        hw.controls.push(HwControl::new("c1", "Unassigned pump"));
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
        hw.controls.push(HwControl::new("c1", "Unassigned pump"));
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
        hw.controls.push(HwControl::new("c1", "Unassigned pump"));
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
        assert_eq!(trip, GuardTrip { what: "fan stop", who: "CPU cooler".into(), temp_c: STOP_ALL_MAX_TEMP_C });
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
        p.channels[0].points = vec![CurvePoint::new(20.0, 0.0), CurvePoint::new(50.0, 30.0), CurvePoint::new(60.0, 60.0)];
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
        p.channels[0].points = vec![CurvePoint::new(20.0, 0.0), CurvePoint::new(50.0, 30.0), CurvePoint::new(60.0, 60.0)];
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

    #[test]
    fn a_lone_impossible_reading_does_not_move_the_average() {
        let mut p = profile();
        p.channels[0].averaging_seconds = 30.0;
        let mut e = FanEngine::new(FakeHw::new(), p);
        e.hw.temp = 36.0;
        for t in 0..40 {
            e.tick(t.into());
        }
        e.hw.temp = 95.0; // one bad sample, as the GPU sent on 2026-12-15
        e.tick(40.0);
        e.hw.temp = 37.0;
        let st = e.tick(41.0);
        assert!(st[0].effective_temp < 36.2, "average {}", st[0].effective_temp);
    }

    #[test]
    fn heat_guard_lifts_the_fans_of_the_hot_part_whatever_the_curve_reads() {
        let mut p = profile();
        p.heat_guard_enabled = true;
        let mut hw = FakeHw::new(); // the channel's own sensor stays at 40°
        hw.die = Some(60.0);
        let mut e = FanEngine::new(hw, p);
        e.apply();
        for t in 0..20 {
            assert_eq!(e.tick(t.into())[0].output_percent, 0.0);
        }
        e.hw.die = Some(96.0);
        let mut st = Vec::new();
        let mut highest_step: f64 = 0.0;
        let mut last = 0.0;
        for t in 20..60 {
            st = e.tick(t.into());
            highest_step = highest_step.max(st[0].output_percent - last);
            last = st[0].output_percent;
        }
        assert_eq!(st[0].output_percent, 60.0);
        assert_eq!(st[0].reason, OutputReason::HeatGuard);
        assert_eq!(st[0].reason_level, 0.0, "names what the curve asks");
        assert!(highest_step <= 8.0 + 1e-9, "it glides like every other change");
        assert!(e.take_notes().iter().any(|n| n.1.starts_with("heat guard on")));
        // Cool again: it lets go and the curve is back alone.
        e.hw.die = Some(60.0);
        for t in 60..150 {
            st = e.tick(t.into());
        }
        assert_eq!(st[0].output_percent, 0.0);
        assert_ne!(st[0].reason, OutputReason::HeatGuard);
    }

    /// The channel follows a cool sensor on the board, as on the PC that this
    /// was written on. An override must end all the same when the CPU cooks.
    #[test]
    fn an_override_ends_for_a_hot_cpu_that_no_channel_sees() {
        let ended = |guard: bool, start: fn(&mut FanEngine<FakeHw>)| {
            let mut p = profile();
            p.heat_guard_enabled = guard;
            let mut hw = FakeHw::new();
            hw.die = Some(60.0);
            let mut e = FanEngine::new(hw, p);
            e.apply();
            for t in 0..10 {
                e.tick(t.into());
            }
            start(&mut e);
            e.hw.die = Some(96.0);
            for t in 10..60 {
                e.tick(t.into());
            }
            let trip = e.take_guard_trip();
            assert_eq!(trip.is_some(), !e.fans_stopped() && e.fixed_speed().is_none());
            (trip.map(|t| (t.who, t.temp_c)), e.take_notes(), e.backend().written())
        };
        let the_cpu = Some(("the CPU".to_string(), 96.0));
        assert_eq!(ended(false, |e| e.set_fans_stopped(true)).0, the_cpu);
        // With the heat guard on, the fans then run at its speed, and the
        // journal says so only now that it is true.
        let (trip, notes, speed) = ended(true, |e| e.set_fans_stopped(true));
        assert_eq!((trip, speed), (the_cpu.clone(), Some(60.0)));
        assert_eq!(notes.iter().filter(|n| n.1.starts_with("heat guard on")).count(), 1);
        // 30 % is less than the guard would give, but more than the curve
        // does: without the guard its end would only slow the fans.
        assert_eq!(ended(true, |e| e.set_fixed_speed(Some(30))).0, the_cpu);
        assert_eq!(ended(false, |e| e.set_fixed_speed(Some(30))).0, None);
        assert_eq!(ended(true, |e| e.set_fixed_speed(Some(100))).0, None);
    }

    #[test]
    fn a_paused_heat_guard_claims_nothing() {
        let mut p = profile();
        p.heat_guard_enabled = true;
        let mut hw = FakeHw::new();
        hw.die = Some(96.0);
        let mut e = FanEngine::new(hw, p);
        for t in 0..60 {
            e.tick(t.into());
        }
        assert!(e.take_notes().is_empty() && e.heat_guard() == (false, false), "the BIOS has the fans");
        e.apply();
        e.tick(60.0);
        assert!(e.heat_guard().0 && e.take_notes()[0].1.starts_with("heat guard on"));
        e.stop_applying();
        e.tick(61.0);
        assert!(!e.heat_guard().0 && e.take_notes().is_empty(), "a pause is not a cool CPU");
    }

    #[test]
    fn one_fan_that_is_missing_or_broken_leaves_the_others_alone() {
        let mut p = profile();
        p.channels[0].control_ids = vec!["c0".into(), "c1".into(), "gone".into()];
        let mut hw = FakeHw::new();
        hw.temp = 60.0;
        hw.controls.push(HwControl::new("c1", "SYS_FAN"));
        let mut e = FanEngine::new(hw, p);
        e.apply();
        for t in 0..60 {
            let st = e.tick(t.into());
            assert!(st[0].applied && st[0].in_charge, "{t}");
        }
        assert_eq!((e.hw.releases, e.hw.written()), (0, Some(40.0)));
        assert!(e.take_notes().is_empty());
        // One header stops taking orders.
        e.hw.broken = Some("c1");
        for t in 60..660 {
            e.tick(t.into());
        }
        assert_eq!(e.hw.written(), Some(40.0));
        assert!((10..20).contains(&e.hw.releases), "it is tried again now and then: {}", e.hw.releases);
        let notes = e.take_notes();
        assert!(notes.len() == 1 && notes[0].1.starts_with("SYS_FAN does not take its speed"), "{notes:?}");
        e.hw.broken = None;
        for t in 660..740 {
            e.tick(t.into());
        }
        assert_eq!(e.hw.pwm.borrow()["c1"], Some(40.0));
    }

    #[test]
    fn heat_guard_is_off_for_a_profile_that_never_heard_of_it() {
        let p: Profile = serde_json::from_str(r#"{"Name":"old","Channels":[{"Name":"CPU cooler"}]}"#).unwrap();
        assert!(!p.heat_guard_enabled && !p.start_help_enabled);
        assert!(Profile::mac_book_like().heat_guard_enabled);
    }

    #[test]
    fn a_fixed_speed_ends_after_its_time() {
        let mut e = FanEngine::new(FakeHw::new(), profile());
        e.tick(100.0);
        e.set_fixed_speed_until(Some(80), FixedUntil::Seconds(60.0));
        e.tick(130.0);
        assert_eq!(e.fixed_speed(), Some(80));
        assert_eq!(e.fixed_until(), FixedUntil::Seconds(30.0));
        e.tick(160.0);
        assert_eq!(e.fixed_speed(), None);
        assert_eq!(e.backend().written(), None, "paused before, so back to the firmware");
        assert!(e.take_notes().iter().any(|n| n.1.contains("its time is over")));
    }

    #[test]
    fn a_fixed_speed_until_cool_waits_for_every_part() {
        let mut hw = FakeHw::new();
        hw.die = Some(80.0); // the channel reads 40°, the die is hot
        let mut e = FanEngine::new(hw, profile());
        e.tick(0.0);
        e.set_fixed_speed_until(Some(100), FixedUntil::Cool);
        for t in 1..100 {
            e.tick(t.into());
        }
        assert_eq!(e.fixed_speed(), Some(100));
        e.hw.die = Some(55.0);
        for t in 100..125 {
            e.tick(t.into());
        }
        assert_eq!(e.fixed_speed(), Some(100), "it must stay cool for a while first");
        for t in 125..140 {
            e.tick(t.into());
        }
        assert_eq!(e.fixed_speed(), None);
    }

    #[test]
    fn a_fan_that_fails_to_start_is_reported_and_pushed_again() {
        let mut p = profile();
        p.start_help_enabled = true;
        p.channels[0].points = vec![CurvePoint::new(20.0, 0.0), CurvePoint::new(50.0, 20.0)];
        p.channels[0].averaging_seconds = 2.0;
        p.channels[0].step_down_hold_seconds = 1.0;
        p.channels[0].slew_up_percent_per_sec = 100.0;
        p.channels[0].slew_down_percent_per_sec = 100.0;
        let mut hw = FakeHw::new();
        hw.temp = 55.0;
        hw.rpm = 310.0;
        let mut e = FanEngine::new(hw, p);
        e.apply();
        let mut t = 0.0;
        let mut run = |e: &mut FanEngine<FakeHw>, secs: u32| {
            let mut seen = Vec::new();
            for _ in 0..secs {
                seen.push(e.tick(t).remove(0));
                t += 1.0;
            }
            seen
        };
        run(&mut e, 40); // it turns at 20 %
        e.hw.temp = 40.0;
        e.hw.rpm = 0.0;
        run(&mut e, 20); // stopped by the curve
        e.hw.temp = 55.0; // asked to start again, but it stands still
        let seen = run(&mut e, 90);
        assert_eq!(seen[2].reason, OutputReason::StartHelp);
        assert!(seen.iter().any(|s| s.stuck == [true]), "the fault is visible");
        let pushes = |seen: &[ChannelStatus]| {
            seen.windows(2).filter(|w| w[0].output_percent < 40.0 && w[1].output_percent == 40.0).count()
        };
        assert_eq!(pushes(&seen), 2, "one push at the start, one when it was found stuck");
        // It is dead for good: it shows all the time, and is said once.
        let seen = run(&mut e, 1200);
        assert!(seen.iter().all(|s| s.stuck == [true]));
        assert!((15..=20).contains(&pushes(&seen)), "{}", pushes(&seen));
        assert_eq!(e.take_notes().iter().filter(|n| n.1.contains("does not turn")).count(), 1);
    }

    /// At full speed any fan turns. That says nothing about 20 %.
    #[test]
    fn identify_teaches_nothing_about_the_speed_of_the_curve() {
        let mut p = profile();
        p.channels[0].points = vec![CurvePoint::new(20.0, 20.0)];
        let mut hw = FakeHw::new();
        hw.rpm = 0.0; // 285 rpm, which the board cannot count
        hw.controls[0].tach_floor_rpm = Some(293.0);
        let mut e = FanEngine::new(hw, p);
        e.apply();
        for t in 0..60 {
            e.tick(t.into());
        }
        e.identify("c0", 5.0);
        e.hw.rpm = 1500.0;
        for t in 60..66 {
            e.tick(t.into());
        }
        e.hw.rpm = 0.0;
        for t in 66..300 {
            assert_eq!(e.tick(t.into())[0].stuck, [false], "{t}");
        }
    }

    /// A GPU fan at 0 % is with its driver. The calm stops and the trial
    /// stops must still see a stop there, or they forget everything each time.
    #[test]
    fn a_stop_that_hands_the_fan_to_its_driver_is_still_a_stop() {
        let mut hw = FakeHw::new();
        hw.controls[0].zero_is_automatic = true;
        let mut p = profile();
        p.calm_stops_enabled = true;
        let mut e = FanEngine::new(hw, p);
        e.apply();
        let mut now = 0.0;
        let mut run = |e: &mut FanEngine<FakeHw>, temp: f64, seconds: u32| {
            e.hw.temp = temp;
            let mut last = None;
            for _ in 0..seconds {
                now += 1.0;
                last = Some(e.tick(now).remove(0));
            }
            last.unwrap()
        };
        assert!(run(&mut e, 55.0, 60).applied);
        let stopped = run(&mut e, 40.0, 60);
        assert_eq!((stopped.output_percent, stopped.applied), (0.0, false), "the first stop is free");
        assert_eq!(run(&mut e, 55.0, 60).output_percent, 40.0);
        let held = run(&mut e, 40.0, 60);
        assert_eq!((held.output_percent, held.reason), (40.0, OutputReason::CalmStop), "it rested for a minute only");
    }

    #[test]
    fn identify_spins_one_fan_and_gives_it_back() {
        let mut hw = FakeHw::new();
        hw.controls.push(HwControl::new("c1", "Unassigned"));
        let log = Rc::clone(&hw.pwm);
        let mut e = FanEngine::new(hw, profile());
        e.apply();
        e.tick(0.0);
        assert!(e.identify("c1", 3.0));
        assert!(!e.identify("nothing", 3.0));
        assert_eq!(log.borrow().get("c1"), Some(&Some(100.0)));
        e.tick(1.0);
        assert_eq!(log.borrow().get("c1"), Some(&Some(100.0)));
        assert_eq!(log.borrow().get("c0"), Some(&Some(0.0)), "the others keep their speed");
        e.tick(3.0);
        assert_eq!(log.borrow().get("c1"), Some(&None));
        // A fan that a channel drives goes straight back to its own duty.
        e.identify("c0", 3.0);
        assert_eq!(e.tick(4.0)[0].output_percent, 0.0);
        assert_eq!(log.borrow().get("c0"), Some(&Some(100.0)));
        e.tick(7.0);
        assert_eq!(log.borrow().get("c0"), Some(&Some(0.0)));
    }

    #[test]
    fn reason_codes_are_stable() {
        for (i, r) in OutputReason::ALL.into_iter().enumerate() {
            assert_eq!(usize::from(r.code()), i);
            assert_eq!(OutputReason::from_code(r.code()), r);
        }
        assert_eq!(OutputReason::StopProbe.code(), 9, "recorded history depends on it");
        assert_eq!(OutputReason::from_code(200), OutputReason::None);
    }
}
