use std::collections::VecDeque;

use crate::curve::FanCurve;

/// The "MacBook feel":
///
/// 1. The curve is a STAIRCASE — wide temperature bands, each with a fixed level.
///    The target may jump several levels at once when the average lands in a
///    higher band.
/// 2. The temperature fed to the curve is the rolling AVERAGE over the last
///    `averaging_seconds` — short spikes barely move it.
/// 3. Step-down hysteresis: the hold timer starts as soon as the average itself
///    maps to a lower level, but the drop only fires once the time has been
///    served AND even (average + `hysteresis_c`) maps lower — no flapping at a
///    band edge.
/// 4. Step-down depth: with `step_down_steps` above 1 the fan stays at the
///    highest level it reached until the average maps that many distinct
///    levels lower, then drops straight to the level the curve asks. The
///    lowest level below the target always permits the drop, so a fan near
///    the bottom of its curve can still stop.
/// 5. Slew limit: the output glides toward the target level at a bounded %/s.
/// 6. Zero snap: target levels below `zero_snap_percent` collapse to 0 — the fan
///    either runs at a meaningful speed or stays fully stopped, never crawls.
#[derive(Debug, Clone)]
pub struct ResponseFilter {
    pub averaging_seconds: f64,
    pub hysteresis_c: f64,
    pub step_down_hold_seconds: f64,
    /// Distinct levels (after zero snap) the average must map below the target
    /// before a step down may start. 1 = the next lower level; 0 reads as 1.
    pub step_down_steps: u32,
    pub slew_up_percent_per_sec: f64,
    pub slew_down_percent_per_sec: f64,
    /// Levels above 0 but strictly below this snap to 0 (0 = disabled).
    pub zero_snap_percent: f64,

    window: Window,
    output: Option<f64>,
    target_level: Option<f64>,
    down_since: Option<f64>,
    apply_now: bool,

    /// Averaged temperature actually driving the curve (NaN before the first step).
    pub effective_temp: f64,

    // Diagnostics for the "why isn't the fan at the curve's %" readout —
    // refreshed on every step, valid until the next one.
    /// Unsnapped staircase level at the current average.
    pub curve_level: f64,
    /// The curve's level was above 0 but collapsed to 0 by the zero snap.
    pub snapped_to_zero: bool,
    /// Hold time served, but the average is not yet `hysteresis_c` clear of the band edge.
    pub hysteresis_holding: bool,
    /// Level a pending step-down will drop to (None when none is pending).
    pub pending_down_level: Option<f64>,
    /// Seconds of `step_down_hold_seconds` still to wait (None when none is pending).
    pub down_hold_remaining: Option<f64>,
    /// The average maps lower, but by fewer than `step_down_steps` levels: the
    /// highest level the curve must fall to before a step down may start
    /// (None otherwise). The hold timer does not run in this state.
    pub step_depth_wait_level: Option<f64>,
}

impl Default for ResponseFilter {
    fn default() -> Self {
        Self {
            averaging_seconds: 20.0,
            hysteresis_c: 3.0,
            step_down_hold_seconds: 10.0,
            step_down_steps: 1,
            slew_up_percent_per_sec: 8.0,
            slew_down_percent_per_sec: 8.0,
            zero_snap_percent: 0.0,
            window: Window::default(),
            output: None,
            target_level: None,
            down_since: None,
            apply_now: false,
            effective_temp: f64::NAN,
            curve_level: 0.0,
            snapped_to_zero: false,
            hysteresis_holding: false,
            pending_down_level: None,
            down_hold_remaining: None,
            step_depth_wait_level: None,
        }
    }
}

impl ResponseFilter {
    pub fn new() -> Self {
        Self::default()
    }

    /// One-shot: the next `step` re-evaluates the curve at the current average
    /// and jumps straight to that level — no step-down hold, no hysteresis, no
    /// slew glide. The engine calls this when a tuning setting or curve point
    /// changes, so an edit is FELT the tick it lands instead of tens of seconds
    /// later. The averaging window is untouched: it is measurement, not settings.
    pub fn apply_now(&mut self) {
        self.apply_now = true;
    }

    /// The level the slew is gliding toward.
    pub fn target_level(&self) -> f64 {
        self.target_level.unwrap_or(0.0)
    }

    /// `now` is monotonic time in seconds (same clock every call).
    pub fn step(&mut self, now: f64, raw_temp: f64, curve: &FanCurve) -> f64 {
        let avg = self.window.push(now, raw_temp, now - self.averaging_seconds);
        self.effective_temp = avg;

        self.curve_level = curve.evaluate(avg);
        self.snapped_to_zero = self.curve_level > 0.0 && self.snap(self.curve_level) <= 0.0;
        self.hysteresis_holding = false;
        self.pending_down_level = None;
        self.down_hold_remaining = None;
        self.step_depth_wait_level = None;

        // Snap BOTH evaluations so the hysteresis/hold logic reasons about the level
        // the fan will actually run at; the slew still glides to/from real steps.
        let level_at_avg = self.snap(self.curve_level);
        if self.apply_now {
            // Settings just changed: adopt what the new curve/settings say at the
            // current average, immediately — target, holds and slew position alike.
            self.apply_now = false;
            self.target_level = Some(level_at_avg);
            self.down_since = None;
            self.output = Some(level_at_avg);
        } else {
            match self.target_level {
                None => self.target_level = Some(level_at_avg),
                Some(target) if level_at_avg > target => {
                    // Up (possibly several steps) as soon as the average says so.
                    self.target_level = Some(level_at_avg);
                    self.down_since = None;
                }
                Some(target) if level_at_avg < target => {
                    // Down: the hold timer runs from the moment the average itself maps
                    // lower; the drop additionally needs (average + hysteresis) to map
                    // lower at that moment — reaching the band starts the clock, clearing
                    // its edge by the margin permits the step.
                    //
                    // "Maps lower" means at least `step_down_steps` distinct levels
                    // lower. The levels are the ones the fan can run at (after zero
                    // snap), so bands that the snap merges into 0 count as one step.
                    let level_with_margin = self.snap(curve.evaluate(avg + self.hysteresis_c));
                    let deep_enough = self.level_that_permits_a_drop(curve, target);
                    let permits = |level: f64| level < target && deep_enough.is_none_or(|deep| level <= deep);
                    if !permits(level_at_avg) {
                        // Lower, but not deep enough: stay, and do not run the clock.
                        self.down_since = None;
                        self.step_depth_wait_level = deep_enough;
                    } else {
                        let margin_clear = permits(level_with_margin);
                        let down_since = *self.down_since.get_or_insert(now);
                        let held = now - down_since >= self.step_down_hold_seconds;
                        if held && margin_clear {
                            self.target_level = Some(level_with_margin);
                            self.down_since = None;
                        } else if !held {
                            self.pending_down_level = Some(if margin_clear { level_with_margin } else { level_at_avg });
                            self.down_hold_remaining = Some(self.step_down_hold_seconds - (now - down_since));
                        } else {
                            self.hysteresis_holding = true; // time served, offset not yet cleared
                        }
                    }
                }
                Some(_) => self.down_since = None,
            }
        }

        let target = self.target_level.unwrap_or(0.0);
        let mut output = self.output.unwrap_or(target);
        let dt = self.window.time_before().map_or(1.0, |before| (now - before).clamp(0.05, 10.0));
        if target > output {
            output = target.min(output + self.slew_up_percent_per_sec * dt);
        } else {
            output = target.max(output - self.slew_down_percent_per_sec * dt);
        }
        self.output = Some(output);

        output.clamp(0.0, 100.0)
    }

    /// The level `step_down_steps` distinct levels below `target`: the curve
    /// must fall to it, or lower, before a step down may start. Where fewer
    /// levels exist it is the lowest one, which must always permit the drop, or
    /// the fan could not stop from the low end of its curve. None when the curve
    /// has nothing below the target.
    fn level_that_permits_a_drop(&self, curve: &FanCurve, target: f64) -> Option<f64> {
        let next_below = |level: f64| {
            let levels = curve.points().iter().map(|p| self.snap(p.percent));
            let lower = levels.map(|l| if l < level { l } else { f64::NEG_INFINITY });
            let highest = lower.fold(f64::NEG_INFINITY, |high, l| if l > high { l } else { high });
            (highest > f64::NEG_INFINITY).then_some(highest)
        };
        let mut found = next_below(target)?;
        for _ in 1..self.step_down_steps {
            let Some(lower) = next_below(found) else { break };
            found = lower;
        }
        Some(found)
    }

    fn snap(&self, level: f64) -> f64 {
        if level > 0.0 && level < self.zero_snap_percent {
            0.0
        } else {
            level
        }
    }

    pub fn reset(&mut self) {
        self.window = Window::default();
        self.output = None;
        self.target_level = None;
        self.down_since = None;
        self.apply_now = false;
        self.effective_temp = f64::NAN;
        self.curve_level = 0.0;
        self.snapped_to_zero = false;
        self.hysteresis_holding = false;
        self.pending_down_level = None;
        self.down_hold_remaining = None;
        self.step_depth_wait_level = None;
    }
}

/// The samples of the averaging window and their sum, so that the mean costs
/// the same for every length of the window. (Adding them all up on every step
/// was most of the time of a preview.)
///
/// The mean has the very bits that adding them up gives, always. So the sum is
/// used only while it cannot be anything else: while every sample is a whole
/// number of steps of 2^-30 of a degree. A float adds and takes away such
/// numbers without rounding. Sensors count in halves or eighths of a degree, so
/// theirs are. With any other sample in the window everything is added up on
/// every step, as before.
#[derive(Debug, Clone, Default)]
struct Window {
    samples: VecDeque<(f64, f64)>, // (time, temp)
    sum: f64,
    /// Something is in the window that the sum cannot follow: a temperature
    /// between two steps, a time that went back.
    odd: bool,
}

const STEPS_PER_DEGREE: f64 = (1u64 << 30) as f64;

/// The next lower temperature that is a whole number of steps, for one that no
/// sensor has measured. It is less than a billionth of a degree off.
pub fn countable(temp: f64) -> f64 {
    (temp * STEPS_PER_DEGREE) as i64 as f64 / STEPS_PER_DEGREE
}

impl Window {
    /// So many samples of less than `HOTTEST` need no more than the 53 bits
    /// that a float has.
    const MOST: usize = 1 << 13;
    const HOTTEST: f64 = (1 << 10) as f64;

    fn fits(temp: f64) -> bool {
        temp.abs() < Self::HOTTEST && countable(temp) == temp
    }

    /// Add a sample, drop those from before `cutoff`, and return the mean.
    fn push(&mut self, now: f64, temp: f64, cutoff: f64) -> f64 {
        let goes_back = self.samples.back().is_some_and(|last| last.0 > now);
        self.odd |= goes_back || !Self::fits(temp) || self.samples.len() >= Self::MOST;
        self.samples.push_back((now, temp));
        if self.odd {
            return self.add_up(cutoff);
        }
        self.sum += temp;
        while let Some((_, old)) = self.samples.pop_front_if(|s| s.0 < cutoff) {
            self.sum -= old;
        }
        self.sum / self.samples.len() as f64
    }

    fn add_up(&mut self, cutoff: f64) -> f64 {
        self.samples.retain(|s| s.0 >= cutoff);
        self.sum = self.samples.iter().map(|s| s.1).sum();
        let fit = self.samples.len() <= Self::MOST && self.samples.iter().all(|s| Self::fits(s.1));
        self.odd = !(fit && self.samples.iter().is_sorted_by(|a, b| a.0 <= b.0));
        self.sum / self.samples.len() as f64
    }

    /// When the sample before the newest one came.
    fn time_before(&self) -> Option<f64> {
        self.samples.len().checked_sub(2).map(|i| self.samples[i].0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::curve::CurvePoint;
    use crate::rng::Rng;

    /// The mean as it was before there was a sum: everything added up.
    fn added_up(samples: &mut Vec<(f64, f64)>, now: f64, temp: f64, cutoff: f64) -> f64 {
        samples.push((now, temp));
        samples.retain(|s| s.0 >= cutoff);
        samples.iter().map(|s| s.1).sum::<f64>() / samples.len() as f64
    }

    #[test]
    fn the_running_sum_is_the_sum() {
        let mut rng = Rng::new(5);
        // What a sensor counts in; the last one has any value.
        for step in [0.125, 0.5, 1.0, 0.1, 0.0] {
            let (mut window, mut all, mut now, mut running) = (Window::default(), Vec::new(), 0.0, 0);
            for i in 0..60_000 {
                now += 0.15 + rng.next_f64() * 1.5;
                let mut temp = 20.0 + rng.next_f64() * 80.0;
                if step > 0.0 {
                    temp = (temp / step).round() * step;
                }
                // The setting can change at any moment.
                let seconds = [90.0, 25.0, 300.0, 0.0][i / 5000 % 4];
                // A clock that goes back, and values that are no temperature.
                match i % 7000 {
                    3000 => now -= 40.0,
                    5000 => temp = f64::NAN,
                    6000 => temp = 1e12,
                    _ => {}
                }
                let mean = window.push(now, temp, now - seconds);
                let truth = added_up(&mut all, now, temp, now - seconds);
                assert!(
                    mean.to_bits() == truth.to_bits() || (mean.is_nan() && truth.is_nan()),
                    "{step}, {i}: {mean}, {truth}"
                );
                assert_eq!(window.samples.len(), all.len());
                running += u32::from(!window.odd);
            }
            // Real sensors must have the fast way nearly all the time.
            assert_eq!(running > 55_000, [0.125, 0.5, 1.0].contains(&step), "{step}: {running}");
        }
        assert!((countable(43.21) - 43.21).abs() < 1e-9 && countable(43.125) == 43.125);
    }

    fn curve() -> FanCurve {
        FanCurve::new(&[
            CurvePoint::new(20.0, 0.0),
            CurvePoint::new(50.0, 10.0),
            CurvePoint::new(55.0, 20.0),
            CurvePoint::new(62.0, 40.0),
        ])
    }

    /// Drive with 1 Hz samples of a constant temp for `secs`, return last output.
    fn run_flat(f: &mut ResponseFilter, c: &FanCurve, from: f64, secs: u32, temp: f64) -> f64 {
        let mut out = 0.0;
        for i in 0..secs {
            out = f.step(from + i as f64, temp, c);
        }
        out
    }

    #[test]
    fn short_spike_barely_moves_the_average() {
        let mut f = ResponseFilter { averaging_seconds: 90.0, ..Default::default() };
        let c = curve();
        run_flat(&mut f, &c, 0.0, 90, 45.0);
        assert_eq!(f.target_level(), 0.0);
        // A 5 s / 90 °C spike on a 90 s window moves the average ~2.5° — no step.
        for i in 0..5 {
            f.step(90.0 + i as f64, 90.0, &c);
        }
        assert!(f.effective_temp < 48.0, "avg jumped: {}", f.effective_temp);
        assert_eq!(f.target_level(), 0.0);
    }

    #[test]
    fn sustained_load_steps_up_and_slews_at_rate() {
        let mut f = ResponseFilter { averaging_seconds: 20.0, slew_up_percent_per_sec: 8.0, ..Default::default() };
        let c = curve();
        run_flat(&mut f, &c, 0.0, 20, 45.0); // settle at 0%
                                             // Hold 63° until the 20 s average itself crosses band edges.
        let mut out_prev = 0.0;
        let mut stepped = false;
        for i in 0..40 {
            let out = f.step(20.0 + i as f64, 63.0, &c);
            assert!(out - out_prev <= 8.0 + 1e-9, "slew exceeded: {} -> {}", out_prev, out);
            out_prev = out;
            stepped = stepped || f.target_level() > 0.0;
        }
        assert_eq!(f.target_level(), 40.0); // avg fully inside the top band
        assert!(stepped);
        assert!((out_prev - 40.0).abs() < 1e-9, "output should have reached the target");
    }

    #[test]
    fn step_down_waits_hold_and_hysteresis() {
        let mut f = ResponseFilter {
            averaging_seconds: 10.0,
            hysteresis_c: 3.0,
            step_down_hold_seconds: 10.0,
            slew_down_percent_per_sec: 100.0, // isolate the hold logic from the glide
            ..Default::default()
        };
        let c = curve();
        run_flat(&mut f, &c, 0.0, 30, 57.0); // settled in the 20% band
        assert_eq!(f.target_level(), 20.0);

        // Drop to 53°: the 10 s average maps to the 10% band quickly, starting the
        // hold clock — but 53 + 3 hysteresis still maps to 20%, so after the hold
        // is served the filter sits in hysteresis_holding, target unchanged.
        let mut t = 30.0;
        for _ in 0..25 {
            f.step(t, 53.0, &c);
            t += 1.0;
        }
        assert_eq!(f.target_level(), 20.0);
        assert!(f.hysteresis_holding);

        // Now 45°: (avg + 3) maps below 20% too; the hold was already served, so
        // once the average itself catches up the step fires.
        for _ in 0..15 {
            f.step(t, 45.0, &c);
            t += 1.0;
        }
        assert_eq!(f.target_level(), 0.0);
    }

    #[test]
    fn pending_down_diagnostics_run_during_hold() {
        let mut f =
            ResponseFilter { averaging_seconds: 5.0, hysteresis_c: 1.0, step_down_hold_seconds: 10.0, ..Default::default() };
        let c = curve();
        run_flat(&mut f, &c, 0.0, 10, 57.0);
        assert_eq!(f.target_level(), 20.0);
        // 40°: maps to 0 even with margin — a pending drop with a countdown.
        f.step(10.0, 40.0, &c);
        let mut remaining_seen = f64::NAN;
        for i in 0..9 {
            f.step(11.0 + i as f64, 40.0, &c);
            if let Some(r) = f.down_hold_remaining {
                remaining_seen = r;
            }
        }
        assert!(remaining_seen > 0.0 && remaining_seen < 10.0);
        f.step(21.0, 40.0, &c); // hold served (started at t=10)
        assert_eq!(f.target_level(), 0.0);
    }

    #[test]
    fn returning_into_the_band_resets_the_hold() {
        let mut f =
            ResponseFilter { averaging_seconds: 2.0, hysteresis_c: 1.0, step_down_hold_seconds: 10.0, ..Default::default() };
        let c = curve();
        run_flat(&mut f, &c, 0.0, 5, 57.0);
        assert_eq!(f.target_level(), 20.0);
        // Dip below for 6 s (short averaging → the avg follows fast)…
        let mut t = 5.0;
        for _ in 0..6 {
            f.step(t, 45.0, &c);
            t += 1.0;
        }
        assert!(f.down_hold_remaining.is_some());
        // …pop back into the band (down_since resets)…
        for _ in 0..5 {
            f.step(t, 57.0, &c);
            t += 1.0;
        }
        assert!(f.down_hold_remaining.is_none());
        // …then below again: the full hold must be served afresh.
        for _ in 0..6 {
            f.step(t, 45.0, &c);
            t += 1.0;
        }
        assert_eq!(f.target_level(), 20.0);
        assert!(f.down_hold_remaining.expect("hold restarted") > 3.0);
    }

    /// Short averaging and a fast glide, so the tests see the step logic alone.
    fn deep(steps: u32) -> ResponseFilter {
        ResponseFilter {
            averaging_seconds: 2.0,
            hysteresis_c: 1.0,
            step_down_hold_seconds: 10.0,
            step_down_steps: steps,
            slew_down_percent_per_sec: 100.0,
            ..Default::default()
        }
    }

    #[test]
    fn two_steps_stay_through_one_step_down_then_drop_straight() {
        let mut f = deep(2);
        let c = curve();
        run_flat(&mut f, &c, 0.0, 10, 63.0);
        assert_eq!(f.target_level(), 40.0);

        // One step lower (the 20% band): no drop, however long it lasts, and
        // the hold clock does not run.
        run_flat(&mut f, &c, 10.0, 120, 57.0);
        assert_eq!(f.target_level(), 40.0);
        assert_eq!(f.step_depth_wait_level, Some(10.0));
        assert!(f.down_hold_remaining.is_none());
        assert!(!f.hysteresis_holding);

        // Two steps lower (the 10% band): now the hold starts...
        run_flat(&mut f, &c, 130.0, 6, 52.0);
        assert_eq!(f.target_level(), 40.0);
        assert!(f.step_depth_wait_level.is_none());
        assert_eq!(f.pending_down_level, Some(10.0));
        assert!(f.down_hold_remaining.is_some());
        // ...and the drop goes straight to 10%, not through 20%.
        let out = run_flat(&mut f, &c, 136.0, 10, 52.0);
        assert_eq!(f.target_level(), 10.0);
        assert_eq!(out, 10.0);
    }

    #[test]
    fn coming_back_within_the_depth_resets_the_hold() {
        let mut f = deep(2);
        let c = curve();
        run_flat(&mut f, &c, 0.0, 10, 63.0);
        run_flat(&mut f, &c, 10.0, 8, 52.0); // two steps down: the clock runs
        assert!(f.down_hold_remaining.is_some());
        run_flat(&mut f, &c, 18.0, 5, 57.0); // back to one step down
        assert!(f.down_hold_remaining.is_none());
        assert_eq!(f.step_depth_wait_level, Some(10.0));
        run_flat(&mut f, &c, 23.0, 8, 52.0); // down again: the full hold, afresh
        assert_eq!(f.target_level(), 40.0);
        assert!(f.down_hold_remaining.expect("hold restarted") > 3.0);
    }

    #[test]
    fn the_margin_must_clear_the_same_depth() {
        let mut f = deep(2);
        f.hysteresis_c = 3.0;
        let c = curve();
        run_flat(&mut f, &c, 0.0, 10, 63.0);
        // 54°: the average is two steps down (10%), but 54 + 3 is only one
        // step down (20%). The time is served and the margin holds the fan.
        run_flat(&mut f, &c, 10.0, 30, 54.0);
        assert_eq!(f.target_level(), 40.0);
        assert!(f.hysteresis_holding);
        run_flat(&mut f, &c, 40.0, 5, 51.0); // 51 + 3 is two steps down
        assert_eq!(f.target_level(), 10.0);
    }

    #[test]
    fn the_lowest_level_always_permits_the_drop() {
        let c = curve();
        // From every level, with more steps asked than the curve has below it.
        for start in [52.0, 57.0, 63.0] {
            let mut f = deep(5);
            run_flat(&mut f, &c, 0.0, 10, start);
            assert!(f.target_level() > 0.0);
            run_flat(&mut f, &c, 10.0, 12, 57.0f64.min(start)); // not the lowest: stays
            assert!(f.target_level() > 0.0);
            run_flat(&mut f, &c, 22.0, 20, 30.0);
            assert_eq!(f.target_level(), 0.0, "stuck above 0 from {start}");
        }
    }

    #[test]
    fn levels_merged_by_zero_snap_count_as_one_step() {
        let mut f = deep(2);
        f.zero_snap_percent = 20.0; // the 10% band runs at 0
        let c = curve();
        run_flat(&mut f, &c, 0.0, 10, 63.0);
        run_flat(&mut f, &c, 10.0, 30, 57.0); // 20%: one step
        assert_eq!(f.target_level(), 40.0);
        assert_eq!(f.step_depth_wait_level, Some(0.0));
        run_flat(&mut f, &c, 40.0, 15, 52.0); // 10% snapped to 0: the second step
        assert_eq!(f.target_level(), 0.0);
    }

    #[test]
    fn zero_steps_reads_as_one() {
        let c = curve();
        for steps in [0, 1] {
            let mut f = deep(steps);
            run_flat(&mut f, &c, 0.0, 10, 63.0);
            run_flat(&mut f, &c, 10.0, 15, 57.0);
            assert_eq!(f.target_level(), 20.0);
            assert!(f.step_depth_wait_level.is_none());
        }
    }

    #[test]
    fn zero_snap_collapses_low_bands() {
        let mut f = ResponseFilter { averaging_seconds: 5.0, zero_snap_percent: 20.0, ..Default::default() };
        let c = curve();
        run_flat(&mut f, &c, 0.0, 10, 52.0); // curve says 10%, snap says 0
        assert_eq!(f.curve_level, 10.0);
        assert!(f.snapped_to_zero);
        assert_eq!(f.target_level(), 0.0);
        // The 20% band is NOT snapped (strictly-below rule).
        run_flat(&mut f, &c, 10.0, 20, 58.0);
        assert_eq!(f.target_level(), 20.0);
        assert!(!f.snapped_to_zero);
    }

    #[test]
    fn apply_now_jumps_without_glide_or_hold() {
        let mut f = ResponseFilter { averaging_seconds: 5.0, ..Default::default() };
        let c = curve();
        run_flat(&mut f, &c, 0.0, 10, 63.0);
        assert_eq!(f.target_level(), 40.0);
        // Pretend the user just edited the curve: with apply_now armed the filter
        // re-adopts the (new) verdict at the current average instantly.
        let flat = FanCurve::new(&[CurvePoint::new(20.0, 5.0)]);
        f.apply_now();
        let out = f.step(10.0, 63.0, &flat);
        assert_eq!(out, 5.0); // no 8 %/s glide down from 40 — a jump
        assert_eq!(f.target_level(), 5.0);
    }
}
