//! One channel's whole decision chain, from a temperature to a duty, with no
//! hardware and no clock of its own.
//!
//! The daemon's engine runs one of these per channel. The preview in the UI
//! runs the same code over recorded days (see `whatif`), so what it predicts
//! is what the daemon will do, not a second implementation of it.

use crate::calm::CalmStops;
use crate::curve::FanCurve;
use crate::engine::OutputReason;
use crate::filter::ResponseFilter;
use crate::kick::IdleKick;
use crate::probe::StopProbe;
use crate::profile::{ChannelConfig, Profile};
use crate::start::StartHelp;

/// What a channel wants this tick, and why.
#[derive(Debug, Clone, Copy)]
pub struct Decision {
    /// Duty to write now, in percent.
    pub output: f64,
    /// The level the output glides to.
    pub target: f64,
    /// Rolling average that drives the curve.
    pub average: f64,
    pub reason: OutputReason,
    /// The "other" % that the reason talks about.
    pub reason_level: f64,
    pub reason_seconds: f64,
}

#[derive(Debug, Clone, Default)]
pub struct ChannelController {
    filter: ResponseFilter,
    probe: Option<StopProbe>,
    calm: Option<CalmStops>,
    kick: Option<IdleKick>,
    start: Option<StartHelp>,
}

/// The safety floor degrades to "no floor" when the feature is off: a disabled
/// floor must not block a stop, gate the trial stops, or claim the MinFloor
/// why-chip.
pub fn safety_floor(ch: &ChannelConfig, app: &Profile) -> f64 {
    if app.safety_floor_enabled {
        ch.min_percent
    } else {
        0.0
    }
}

impl ChannelController {
    /// The user changed a setting: adopt it on the next step, with no hold and
    /// no glide.
    pub fn apply_now(&mut self) {
        self.filter.apply_now();
    }

    /// The channel does not drive its fans now, so the clocks that count
    /// "running" and "stopped" must not run.
    pub fn rest(&mut self) {
        self.probe = None;
        self.calm = None;
        self.kick = None;
        self.start = None;
    }

    /// What the curve asked for on the last step, with the safety floor;
    /// None before the first reading.
    pub fn demand(&self, ch: &ChannelConfig, app: &Profile) -> Option<f64> {
        (!self.filter.effective_temp.is_nan()).then(|| safety_floor(ch, app).max(self.filter.target_level()))
    }

    /// Give a fan that does not turn another push. True when start help is on
    /// and can give one.
    pub fn push_again(&mut self, now: f64) -> bool {
        let Some(start) = &mut self.start else { return false };
        start.step(now, 0.0);
        true
    }

    /// One step at monotonic time `now` (seconds). `part` is the own
    /// temperature of what the channel cools, when it is known: the curve never
    /// sees it, the trial stops do. `driving` says whether the output will be
    /// written; without it only the averaging and the curve logic run.
    #[allow(clippy::too_many_arguments)] // all of it changes from tick to tick
    pub fn step(
        &mut self,
        now: f64,
        temp: f64,
        part: Option<f64>,
        curve: &FanCurve,
        ch: &ChannelConfig,
        app: &Profile,
        driving: bool,
    ) -> Decision {
        let floor = safety_floor(ch, app);
        let filter = &mut self.filter;
        filter.averaging_seconds = ch.averaging_seconds;
        filter.hysteresis_c = ch.hysteresis_c;
        filter.step_down_hold_seconds = ch.step_down_hold_seconds;
        filter.step_down_steps = u32::from(ch.step_down_steps);
        filter.slew_up_percent_per_sec = ch.slew_up_percent_per_sec;
        filter.slew_down_percent_per_sec = ch.slew_down_percent_per_sec;
        filter.zero_snap_percent = if app.zero_snap_enabled { app.zero_snap_percent } else { 0.0 };

        let filtered = filter.step(now, temp, curve);
        let mut d = Decision {
            output: floor.max(filtered),
            target: floor.max(filter.target_level()),
            average: filter.effective_temp,
            reason: OutputReason::None,
            reason_level: 0.0,
            reason_seconds: 0.0,
        };

        // Most specific explanation wins; later checks override earlier ones.
        if let Some(remaining) = filter.down_hold_remaining {
            d.reason = OutputReason::StepDownHold;
            d.reason_level = floor.max(filter.pending_down_level.unwrap_or(f64::NAN));
            d.reason_seconds = remaining;
        } else if filter.hysteresis_holding {
            d.reason = OutputReason::Hysteresis;
        } else if let Some(level) = filter.step_depth_wait_level {
            d.reason = OutputReason::StepDownDepth;
            // The level the CURVE must ask, so no floor here: a floor above
            // it would name a level the curve need not reach.
            d.reason_level = level;
        } else if filter.snapped_to_zero && d.output <= 0.01 {
            d.reason = OutputReason::ZeroSnap;
            d.reason_level = filter.curve_level;
        }
        if (d.output - d.target).abs() > 0.5 {
            d.reason = if d.output < d.target { OutputReason::RampUp } else { OutputReason::RampDown };
        }
        if floor > 0.0 && filtered < floor - 0.01 {
            d.reason = OutputReason::MinFloor;
            d.reason_level = filter.curve_level;
        }

        if !driving {
            return d;
        }
        // The trial stop runs BEFORE the kick, so a probe-stopped channel
        // counts as stopped for the idle kick (same choice as zero snap).
        // Channels with a safety floor are never trial-stopped: the floor wins.
        if app.stop_probe_enabled && floor <= 0.0 {
            let probe = self.probe.get_or_insert_with(StopProbe::new);
            probe.run_seconds = app.stop_probe_run_seconds;
            probe.probe_seconds = app.stop_probe_seconds;
            probe.stable_range_c = app.stop_probe_stable_range_c;
            probe.fail_retry_seconds = app.stop_probe_retry_seconds;
            probe.max_temp_c = app.stop_probe_max_temp_c;
            probe.part_temp_c = part;
            d.output = probe.step(now, temp, d.output);
            if probe.holding() {
                d.reason = OutputReason::StopProbe;
            }
        } else {
            self.probe = None; // re-enabling starts with a fresh window
        }
        // Judges the stops of the curve and of the trial stops alike.
        if app.calm_stops_enabled {
            let calm = self.calm.get_or_insert_with(CalmStops::default);
            calm.seconds = app.calm_stops_minutes * 60.0;
            let target = if d.reason == OutputReason::StopProbe { 0.0 } else { d.target };
            let lowest = curve.lowest_running(if app.zero_snap_enabled { app.zero_snap_percent } else { 0.0 });
            let (output, waiting) = calm.step(now, d.output, target, lowest);
            if let Some(left) = waiting {
                d.output = output;
                d.reason = OutputReason::CalmStop;
                d.reason_level = 0.0;
                d.reason_seconds = left;
            }
        } else {
            self.calm = None;
        }
        if app.idle_kick_enabled {
            let kick = self.kick.get_or_insert_with(IdleKick::new);
            kick.stopped_seconds = app.idle_kick_stopped_seconds;
            kick.kick_percent = app.idle_kick_percent;
            kick.kick_seconds = app.idle_kick_seconds;
            d.output = kick.step(now, d.output);
            if kick.kicking() {
                d.reason = OutputReason::IdleKick;
            }
        } else {
            self.kick = None; // re-enabling starts the stopped clock fresh
        }
        // Last, so that every start gets it, whatever asked for the start.
        if app.start_help_enabled {
            let start = self.start.get_or_insert_with(StartHelp::default);
            start.percent = app.start_help_percent;
            start.seconds = app.start_help_seconds;
            let wanted = d.output;
            d.output = start.step(now, wanted);
            if start.helping() {
                d.reason = OutputReason::StartHelp;
                d.reason_level = wanted;
            }
        } else {
            self.start = None;
        }
        d
    }
}
