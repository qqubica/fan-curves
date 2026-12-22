//! "What if this curve had run last week?" The channel's real controller over
//! the recorded days, with the temperature corrected for the fans that would
//! have run differently.
//!
//! A plain replay of recorded temperatures lies: they already contain the
//! cooling of the fans as they ran. So the replay carries a deviation D, the
//! difference between the temperature that would have been and the recorded
//! one. With first-order cooling at a rate g that depends on the fan speed,
//!
//! ```text
//! dD/dt = (g_recorded - g_new) * (T_recorded - T_ambient) - g_new * D
//! ```
//!
//! The unknown heat of the machine cancels out, so it needs no guess about
//! the load. What it needs is g, and that is measured from the record itself:
//! when a fan starts or stops, the slope of the temperature changes at once
//! while the load stays the same.

use crate::controller::ChannelController;
use crate::curve::FanCurve;
use crate::profile::{ChannelConfig, Profile};

/// Temperature and fans of one channel over time, as recorded.
#[derive(Debug, Clone, Default)]
pub struct Recorded {
    /// Seconds, growing.
    pub t: Vec<f64>,
    /// The channel's temperature; NaN = no reading.
    pub temp: Vec<f32>,
    /// Speed that the fans really had, as a share of full speed, 0 to 1.
    pub share: Vec<f32>,
    /// The same while the channel asked for 0 %: a GPU driver that has the
    /// fans back can keep them on. 0 where the channel drove them itself.
    pub hands_off: Vec<f32>,
    pub fans: FanMap,
}

impl Recorded {
    /// From the recorded columns: duty in percent, and the speed of the
    /// fastest fan (NaN = unknown). `min_percent` is the slowest speed that
    /// the fans can hold.
    pub fn new(t: Vec<f64>, temp: Vec<f32>, out: &[f32], rpm: &[f32], min_percent: f64) -> Self {
        let fans = FanMap::measure(&t, out, rpm, min_percent);
        let mut share = Vec::with_capacity(t.len());
        let mut hands_off = Vec::with_capacity(t.len());
        for (out, rpm) in out.iter().zip(rpm) {
            let s = match fans.full_rpm {
                Some(full) if *rpm > 0.0 => (f64::from(*rpm) / full).min(1.2),
                // A slow fan that the tachometer cannot see still turns.
                _ if *out > 0.01 => fans.share(f64::from(*out)),
                _ => 0.0,
            };
            share.push(s as f32);
            hands_off.push(if *out > 0.01 { 0.0 } else { s as f32 });
        }
        Self { t, temp, share, hands_off, fans }
    }
}

/// How fast a channel's fans turn at each duty, as a share of full speed.
#[derive(Debug, Clone, Default)]
pub struct FanMap {
    min_percent: f64,
    /// (duty, share), by duty; empty when the record says nothing.
    points: Vec<(f64, f64)>,
    pub full_rpm: Option<f64>,
}

impl FanMap {
    fn measure(t: &[f64], out: &[f32], rpm: &[f32], min_percent: f64) -> Self {
        // Speeds seen at duties that had been steady for a while.
        let mut seen: Vec<Vec<f32>> = vec![Vec::new(); 101];
        let mut since = 0;
        for i in 0..t.len() {
            if (out[i] - out[since]).abs() > 0.4 {
                since = i;
            }
            // A request below the minimum is a request for the minimum.
            let duty = out[i].max(if out[i] > 0.01 { min_percent as f32 } else { 0.0 });
            let duty = duty.round().clamp(0.0, 100.0) as usize;
            if duty > 0 && rpm[i] > 0.0 && t[i] - t[since] > 20.0 && seen[duty].len() < 5000 {
                seen[duty].push(rpm[i]);
            }
        }
        let speeds: Vec<(f64, f64)> = seen
            .into_iter()
            .enumerate()
            .filter(|(_, v)| v.len() >= 15)
            .map(|(duty, mut v)| {
                v.sort_by(f32::total_cmp);
                (duty as f64, f64::from(v[v.len() / 2]))
            })
            .collect();
        let Some((top, fastest)) = speeds.last().copied() else {
            return Self { min_percent, points: Vec::new(), full_rpm: None };
        };
        // Full speed was not always recorded: carry the line on to 100 %.
        let full = if top >= 95.0 {
            fastest
        } else {
            let (low, slow) = speeds[0];
            let slope = if top - low >= 10.0 { (fastest - slow) / (top - low) } else { fastest / top };
            fastest + slope * (100.0 - top)
        };
        let points = speeds.iter().map(|(d, rpm)| (*d, rpm / full)).collect();
        Self { min_percent, points, full_rpm: Some(full) }
    }

    pub fn share(&self, percent: f64) -> f64 {
        if percent <= 0.01 {
            return 0.0;
        }
        let d = percent.max(self.min_percent).min(100.0);
        let (Some(first), Some(last)) = (self.points.first(), self.points.last()) else {
            // Typical PWM fan: a little more than proportional (measured on
            // Noctua NF-A14 and NF-A15).
            let d = d / 100.0;
            return 1.17 * d - 0.17 * d * d;
        };
        if d <= first.0 {
            // Below the slowest speed that was seen: a device with a minimum
            // holds it, any other fan slows down in proportion.
            return if self.min_percent > 0.0 { first.1 } else { first.1 * d / first.0 };
        }
        if d >= last.0 {
            return if last.0 >= 99.5 { last.1 } else { last.1 + (1.0 - last.1) * (d - last.0) / (100.0 - last.0) };
        }
        let i = self.points.partition_point(|p| p.0 < d);
        let (a, b) = (self.points[i - 1], self.points[i]);
        a.1 + (b.1 - a.1) * (d - a.0) / (b.0 - a.0)
    }
}

/// How fast a channel's temperature falls towards the air around it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cooling {
    /// Rate with the fans off, per second.
    pub passive: f64,
    /// Additional rate at full speed, per second.
    pub full: f64,
    /// Whether the record had enough fan changes to measure this, or these
    /// are typical values.
    pub measured: bool,
}

/// Air inside a PC case. Its exact value hardly matters: it scales the
/// measured rates and the prediction in the same way.
const AMBIENT_C: f64 = 26.0;
/// Moving air cools with a little less than its speed.
const AIR_EXPONENT: f64 = 0.8;

impl Default for Cooling {
    fn default() -> Self {
        Self { passive: 2.2e-3, full: 1.3e-2, measured: false }
    }
}

impl Cooling {
    pub fn rate(&self, share: f64) -> f64 {
        self.passive + self.full * share.max(0.0).powf(AIR_EXPONENT)
    }

    /// Measure from the record. Falls back to typical values.
    pub fn fit(rec: &Recorded) -> Self {
        const AROUND: f64 = 40.0;
        let n = rec.t.len();
        let mut up = Vec::new();
        let mut down = Vec::new();
        let mut i = 1;
        while i < n {
            let (a, b) = (rec.share[i - 1], rec.share[i]);
            if (b - a).abs() < 0.05 {
                i += 1;
                continue;
            }
            // The glide to the new speed belongs to neither side.
            let mut j = i;
            while j + 1 < n && rec.t[j + 1] - rec.t[i] < 25.0 && (rec.share[j + 1] - rec.share[j]).abs() > 0.02 {
                j += 1;
            }
            let before = window(&rec.t, rec.t[i] - AROUND, rec.t[i] - 2.0);
            let after = window(&rec.t, rec.t[j] + 4.0, rec.t[j] + 4.0 + AROUND);
            let level = |r: &std::ops::Range<usize>| steady(&rec.share[r.clone()]);
            if let (Some(a), Some(b)) = (level(&before), level(&after)) {
                let step = b.powf(AIR_EXPONENT) - a.powf(AIR_EXPONENT);
                if step.abs() > 0.06 {
                    if let (Some((s0, m0)), Some((s1, m1))) =
                        (slope(rec, before), slope(rec, after))
                    {
                        let above = (m0 + m1) / 2.0 - AMBIENT_C;
                        if above > 4.0 && (m1 - m0).abs() < 8.0 {
                            let full = (s0 - s1) / above / step;
                            if step > 0.0 { up.push(full) } else { down.push(full) };
                        }
                    }
                }
            }
            i = j + 1;
        }
        // A fan starts while the part warms and stops while it cools, so each
        // direction alone is biased by the load; their middle is not.
        let full = match (median(&mut up), median(&mut down)) {
            (Some(u), Some(d)) if up.len() >= 5 && down.len() >= 5 => (u + d) / 2.0,
            _ => return Self::default(),
        };
        if !(1e-3..=0.15).contains(&full) {
            return Self::default();
        }
        // With the fans off the temperature creeps to its own balance; the
        // speed of that creep is the passive rate.
        let passive = fit_passive(rec).unwrap_or(full * 0.17);
        Self { passive: passive.clamp(full * 0.05, full * 0.6), full, measured: true }
    }
}

fn window(t: &[f64], from: f64, to: f64) -> std::ops::Range<usize> {
    t.partition_point(|x| *x < from)..t.partition_point(|x| *x <= to)
}

/// The level of a stretch whose fans hold one speed; None when they do not.
fn steady(share: &[f32]) -> Option<f64> {
    if share.len() < 10 {
        return None;
    }
    let (lo, hi) = share.iter().fold((f32::MAX, f32::MIN), |(lo, hi), s| (lo.min(*s), hi.max(*s)));
    (hi - lo < 0.06).then(|| share.iter().map(|s| f64::from(*s)).sum::<f64>() / share.len() as f64)
}

/// Slope (°/s) and mean of the temperature over a stretch, least squares.
fn slope(rec: &Recorded, r: std::ops::Range<usize>) -> Option<(f64, f64)> {
    let (t, y) = (&rec.t[r.clone()], &rec.temp[r]);
    if t.len() < 10 || t.last()? - t.first()? < 20.0 || y.iter().any(|v| v.is_nan()) {
        return None;
    }
    let n = t.len() as f64;
    let mt = t.iter().sum::<f64>() / n;
    let my = y.iter().map(|v| f64::from(*v)).sum::<f64>() / n;
    let (mut num, mut den) = (0.0, 0.0);
    for (t, y) in t.iter().zip(y) {
        num += (t - mt) * (f64::from(*y) - my);
        den += (t - mt) * (t - mt);
    }
    (den > 0.0).then(|| (num / den, my))
}

fn median(v: &mut [f64]) -> Option<f64> {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied()
}

/// Fit T(t) = Tb + (T0 - Tb) e^(-kt) to every long rest of the fans; the
/// median k is the passive rate.
fn fit_passive(rec: &Recorded) -> Option<f64> {
    let mut rates = Vec::new();
    let n = rec.t.len();
    let mut i = 0;
    while i < n && rates.len() < 400 {
        if rec.share[i] > 0.0 {
            i += 1;
            continue;
        }
        let start = i;
        while i < n && rec.share[i] <= 0.0 && (i == start || rec.t[i] - rec.t[i - 1] < 10.0) {
            i += 1;
        }
        // At most ten minutes: later the load has surely changed.
        let end = start + window(&rec.t[start..i], 0.0, rec.t[start] + 600.0).end;
        let (t, y) = (&rec.t[start..end], &rec.temp[start..end]);
        let long = t.len() > 60 && t[t.len() - 1] - t[0] > 150.0;
        if !long || (y[y.len() - 1] - y[0]).abs() < 3.0 || y.iter().any(|v| v.is_nan()) {
            continue;
        }
        let mut best = (f64::MAX, 0.0);
        let mut k = 1.0 / 1500.0;
        while k < 0.05 {
            let (mut s1, mut s2, mut y0, mut y1) = (0.0, 0.0, 0.0, 0.0);
            for (t, y) in t.iter().zip(y) {
                let x = (-k * (t - rec.t[start])).exp();
                s1 += x;
                s2 += x * x;
                y0 += f64::from(*y);
                y1 += f64::from(*y) * x;
            }
            let m = t.len() as f64;
            let det = m * s2 - s1 * s1;
            if det.abs() > 1e-9 {
                let base = (y0 * s2 - y1 * s1) / det;
                let part = (m * y1 - s1 * y0) / det;
                let err: f64 = t
                    .iter()
                    .zip(y)
                    .map(|(t, y)| (f64::from(*y) - base - part * (-k * (t - rec.t[start])).exp()).powi(2))
                    .sum::<f64>()
                    / m;
                if err < best.0 {
                    best = (err, k);
                }
            }
            k *= 1.15;
        }
        if best.0 < 0.5 {
            rates.push(best.1);
        }
    }
    if rates.len() < 5 { None } else { median(&mut rates) }
}

/// What a run of the controller comes to, in the terms a listener cares about:
/// what the fans did, not what they were told.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Stats {
    pub hours: f64,
    /// Starts from standing still.
    pub starts: u32,
    /// Changes of the level that the fans glide to.
    pub changes: u32,
    /// Share of the time with the fans standing still, 0 to 1.
    pub silent: f64,
    /// Mean duty while they run, in percent.
    pub mean_running: f64,
    /// Highest rolling average, and the level it stays under 99 % of the time.
    pub peak_c: f64,
    pub p99_c: f64,
}

impl Stats {
    pub fn starts_per_day(&self) -> f64 {
        if self.hours > 0.0 { f64::from(self.starts) * 24.0 / self.hours } else { 0.0 }
    }
}

/// The run that would have been.
#[derive(Debug, Clone, Default)]
pub struct Replay {
    /// Temperature, rolling average and duty for every recorded moment; NaN
    /// in gaps.
    pub temp: Vec<f32>,
    pub average: Vec<f32>,
    pub out: Vec<f32>,
    pub stats: Stats,
}

/// From here on a graphics driver keeps its fans on, whatever it did when the
/// card was cool.
const DRIVER_RUNS_C: f64 = 62.0;

/// Gaps longer than this start the controller afresh, as a restart does.
const GAP_SECONDS: f64 = 60.0;

/// Run the channel's settings over the record.
pub fn replay(rec: &Recorded, cooling: &Cooling, ch: &ChannelConfig, app: &Profile) -> Replay {
    let n = rec.t.len();
    let mut out = Replay {
        temp: Vec::with_capacity(n),
        average: Vec::with_capacity(n),
        out: Vec::with_capacity(n),
        stats: Stats::default(),
    };
    let curve = FanCurve::new(&ch.points);
    let mut controller = ChannelController::default();
    let mut deviation = 0.0;
    let (mut seconds, mut silent, mut duty_seconds) = (0.0, 0.0, 0.0);
    struct Before {
        t: f64,
        output: f64,
        target: f64,
        share: f64,
    }
    let mut before: Option<Before> = None;
    for i in 0..n {
        let (t, recorded) = (rec.t[i], f64::from(rec.temp[i]));
        let dt = before.as_ref().map_or(0.0, |b| t - b.t);
        if recorded.is_nan() || !(0.0..GAP_SECONDS).contains(&dt) {
            controller = ChannelController::default();
            deviation = 0.0;
            before = None;
        }
        if recorded.is_nan() {
            out.temp.push(f32::NAN);
            out.average.push(f32::NAN);
            out.out.push(f32::NAN);
            continue;
        }
        let temp = recorded + deviation;
        let d = controller.step(t, temp, &curve, ch, app, true);
        let turning = before.as_ref().is_some_and(|b| b.share > 0.0);
        // A GPU driver that gets running fans back may keep them on, and the
        // record shows when it did. It hardly ever starts them by itself; it
        // counts here only where the record shows just that.
        let driver_started = i > 0 && rec.share[i - 1] <= 0.0 && rec.hands_off[i] > 0.0;
        let share = if d.output > 0.01 {
            rec.fans.share(d.output)
        } else if rec.fans.min_percent > 0.0 && temp >= DRIVER_RUNS_C {
            rec.fans.share(rec.fans.min_percent).max(rec.hands_off[i].into())
        } else if turning || driver_started || before.is_none() {
            f64::from(rec.hands_off[i])
        } else {
            0.0
        };
        out.temp.push(temp as f32);
        out.average.push(d.average as f32);
        out.out.push(d.output as f32);
        if let Some(b) = &before {
            seconds += dt;
            if b.share <= 0.0 { silent += dt } else { duty_seconds += b.output * dt }
            out.stats.starts += u32::from(b.share <= 0.0 && share > 0.0);
            out.stats.changes += u32::from((b.target - d.target).abs() > 0.5);
        }
        before = Some(Before { t, output: d.output, target: d.target, share });

        let next = rec.t.get(i + 1).map_or(0.0, |next| (next - t).min(10.0));
        let was = cooling.rate(f64::from(rec.share[i]));
        let is = cooling.rate(share);
        deviation += next * ((was - is) * (recorded - AMBIENT_C).max(0.0) - is * deviation);
    }
    let mut averages: Vec<f32> = out.average.iter().copied().filter(|v| !v.is_nan()).collect();
    averages.sort_by(f32::total_cmp);
    let at = |q: f64| averages.get((q * averages.len().saturating_sub(1) as f64) as usize).map_or(0.0, |v| f64::from(*v));
    out.stats.hours = seconds / 3600.0;
    out.stats.silent = if seconds > 0.0 { silent / seconds } else { 0.0 };
    out.stats.mean_running = if seconds > silent { duty_seconds / (seconds - silent) } else { 0.0 };
    out.stats.peak_c = at(1.0);
    out.stats.p99_c = at(0.99);
    out
}

/// A calmer version of a channel whose fans start too often, with what it
/// comes to.
#[derive(Debug, Clone)]
pub struct Calmer {
    pub points: Vec<crate::CurvePoint>,
    /// The first step that runs the fans: where it is, and where it would be
    /// (the same when only the calm stops change something).
    pub from_c: f64,
    pub to_c: f64,
    /// Whether the calm stops must be switched on for this.
    pub calm_stops: bool,
    pub now: Stats,
    pub then: Stats,
}

/// More starts a day than this are worth a word.
pub const MANY_STARTS_PER_DAY: f64 = 40.0;
/// The highest temperature to which the first step may move: warm to the
/// touch, far from any limit of a CPU or GPU.
const CALM_LIMIT_C: f64 = 54.0;

/// Look for the smallest change that ends most of the starts: the calm stops,
/// and a first running step a few degrees higher. Steps that it passes are
/// dropped; everything above stays as it is. Fewer starts must not be paid
/// for with silence: a version that runs the fans more than now loses against
/// any that does not.
pub fn calmer(rec: &Recorded, cooling: &Cooling, ch: &ChannelConfig, app: &Profile) -> Option<Calmer> {
    let snap = if app.zero_snap_enabled { app.zero_snap_percent } else { 0.0 };
    let runs = |p: &crate::CurvePoint| p.percent > 0.01 && p.percent >= snap;
    let first = ch.points.iter().position(runs)?;
    let from_c = ch.points[first].temp_c;
    let now = replay(rec, cooling, ch, app).stats;
    if now.starts_per_day() < MANY_STARTS_PER_DAY {
        return None;
    }
    let calm = Profile { calm_stops_enabled: true, channels: Vec::new(), names: Default::default(), ..app.clone() };
    let curve = FanCurve::new(&ch.points);
    let mut best: Option<((bool, f64), Calmer)> = None;
    let mut to_c = from_c;
    while to_c <= CALM_LIMIT_C.max(from_c) {
        let mut points = ch.points.clone();
        if to_c > from_c {
            // The level that the old curve asks at the new place, so the fans
            // start at the speed that this temperature deserves.
            points.retain(|p| !(runs(p) && p.temp_c <= to_c));
            points.push(crate::CurvePoint::new(to_c, curve.evaluate(to_c)));
            points.sort_by(|a, b| a.temp_c.total_cmp(&b.temp_c));
        }
        let trial = ChannelConfig { points: points.clone(), ..ch.clone() };
        let then = replay(rec, cooling, &trial, &calm).stats;
        // A small change is better than a large one that gains little more.
        let louder = then.silent < now.silent - 0.02;
        let score = (louder, then.starts_per_day() / 24.0 + 0.03 * (to_c - from_c));
        if best.as_ref().is_none_or(|(s, _)| score < *s) {
            best = Some((score, Calmer { points, from_c, to_c, calm_stops: !app.calm_stops_enabled, now, then }));
        }
        to_c = to_c.floor() + 2.0;
    }
    best.map(|(_, c)| c).filter(|c| c.then.starts * 2 <= c.now.starts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::curve::CurvePoint;

    /// A part that behaves exactly like the model, driven by a controller:
    /// what the recorder would have seen.
    fn machine(ch: &ChannelConfig, app: &Profile, truth: &Cooling, seconds: usize, min_percent: f64) -> Recorded {
        let curve = FanCurve::new(&ch.points);
        let mut c = ChannelController::default();
        let mut temp = 40.0;
        let fans = FanMap { min_percent, ..Default::default() };
        let (mut t, mut temps, mut out, mut rpm) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for s in 0..seconds {
            let d = c.step(s as f64, temp, &curve, ch, app, true);
            let share = fans.share(d.output);
            t.push(s as f64);
            temps.push(temp as f32);
            out.push(d.output as f32);
            rpm.push((share * 2500.0) as f32);
            // The load swings slowly around a level that the fans-off balance
            // puts at about 48°.
            let heat = 0.0484 * (1.0 + 0.10 * (s as f64 / 900.0).sin());
            temp += heat - truth.rate(share) * (temp - AMBIENT_C);
        }
        Recorded::new(t, temps, &out, &rpm, min_percent)
    }

    fn cycling() -> (ChannelConfig, Profile, Cooling) {
        let ch = ChannelConfig {
            name: "GPU fans".into(),
            control_ids: vec!["/nvidiagpu/0/control/0".into()],
            points: vec![CurvePoint::new(22.0, 0.0), CurvePoint::new(40.0, 10.0), CurvePoint::new(60.0, 40.0)],
            averaging_seconds: 30.0,
            ..Default::default()
        };
        let app = Profile { stop_probe_enabled: false, zero_snap_enabled: false, ..Default::default() };
        (ch, app, Cooling { passive: 2.2e-3, full: 1.3e-2, measured: true })
    }

    #[test]
    fn cooling_is_measured_from_the_starts_and_stops() {
        let (ch, app, truth) = cycling();
        let rec = machine(&ch, &app, &truth, 40_000, 30.0);
        let fit = Cooling::fit(&rec);
        assert!(fit.measured);
        assert!((fit.full / truth.full - 1.0).abs() < 0.25, "{fit:?}");
        assert!((fit.passive / truth.passive - 1.0).abs() < 0.35, "{fit:?}");
        assert!(!Cooling::fit(&Recorded::default()).measured);
    }

    #[test]
    fn replaying_the_same_settings_gives_the_same_run() {
        let (ch, app, truth) = cycling();
        let rec = machine(&ch, &app, &truth, 20_000, 30.0);
        let r = replay(&rec, &truth, &ch, &app);
        let worst = r.temp.iter().zip(&rec.temp).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(worst < 0.01, "no change in, no deviation out: {worst}");
        assert!(r.stats.starts > 20);
    }

    #[test]
    fn it_predicts_what_a_different_curve_really_does() {
        let (ch, app, truth) = cycling();
        let rec = machine(&ch, &app, &truth, 40_000, 30.0);
        let mut other = ch.clone();
        other.points[1].temp_c = 46.0;
        // The same machine with the other curve, for real.
        let real = machine(&other, &app, &truth, 40_000, 30.0);
        let real_starts = real.share.windows(2).filter(|w| w[0] == 0.0 && w[1] > 0.0).count() as f64;
        let real_mean = real.temp.iter().map(|t| f64::from(*t)).sum::<f64>() / real.temp.len() as f64;
        // The prediction from the record of the first curve, with rates
        // measured from that record.
        let r = replay(&rec, &Cooling::fit(&rec), &other, &app);
        let mean = r.temp.iter().map(|t| f64::from(*t)).sum::<f64>() / r.temp.len() as f64;
        assert!((mean - real_mean).abs() < 1.5, "mean {mean} vs {real_mean}");
        let ratio = f64::from(r.stats.starts) / real_starts;
        assert!((0.6..1.6).contains(&ratio), "starts {} vs {real_starts}", r.stats.starts);
    }

    #[test]
    fn a_calmer_first_step_is_found_and_keeps_the_rest_of_the_curve() {
        let (ch, app, truth) = cycling();
        let rec = machine(&ch, &app, &truth, 40_000, 30.0);
        let c = calmer(&rec, &truth, &ch, &app).expect("a hundred starts a day are worth a word");
        assert!(c.then.starts * 2 <= c.now.starts);
        assert!(c.calm_stops);
        assert!(c.to_c >= 40.0 && c.to_c <= CALM_LIMIT_C);
        assert_eq!(c.points.first(), Some(&CurvePoint::new(22.0, 0.0)));
        assert_eq!(c.points.last(), Some(&CurvePoint::new(60.0, 40.0)));
        assert!(c.points.iter().all(|p| p.percent < 0.01 || p.temp_c >= c.to_c));
        // A channel that hardly ever starts gets no advice.
        let mut quiet = ch.clone();
        quiet.points[1].temp_c = 55.0;
        let rec = machine(&quiet, &app, &truth, 40_000, 30.0);
        assert!(calmer(&rec, &truth, &quiet, &app).is_none());
    }

    #[test]
    fn a_gap_in_the_record_is_a_restart() {
        let (ch, app, truth) = cycling();
        let mut rec = machine(&ch, &app, &truth, 2000, 30.0);
        for t in &mut rec.t[1000..] {
            *t += 40_000.0; // the PC was off
        }
        rec.temp[1500] = f32::NAN;
        let r = replay(&rec, &truth, &ch, &app);
        assert!(r.out[1500].is_nan() && !r.out[1501].is_nan());
        assert!(r.stats.hours < 0.6, "the time it was off does not count: {}", r.stats.hours);
    }

    #[test]
    fn a_driver_that_keeps_the_fans_on_is_not_taken_for_silence() {
        // The channel asks 0 % all the time; the driver spins the fans for the
        // first half.
        let n = 2000;
        let t: Vec<f64> = (0..n).map(f64::from).collect();
        let rpm: Vec<f32> = (0..n).map(|i| if i < 1000 { 1400.0 } else { 0.0 }).collect();
        let mut out = vec![0.0f32; n as usize];
        out[1500..1600].fill(30.0); // so that a speed is known
        let mut rpm = rpm;
        rpm[1500..1600].fill(1400.0);
        let rec = Recorded::new(t, vec![35.0; n as usize], &out, &rpm, 30.0);
        let (ch, app, truth) = cycling();
        let s = replay(&rec, &truth, &ch, &app).stats;
        assert!((s.silent - 0.5).abs() < 0.02, "{s:?}");
        assert_eq!(s.starts, 0);
    }

    #[test]
    fn fan_speeds_are_read_from_the_record() {
        // The RTX 5080 of 2026: 1400 rpm at its minimum, 2498 at full speed.
        let duties = [(10.0f32, 1400.0f32), (40.0, 1557.0), (60.0, 1871.0)];
        let (mut t, mut out, mut rpm) = (Vec::new(), Vec::new(), Vec::new());
        for (duty, speed) in duties {
            for _ in 0..60 {
                t.push(t.len() as f64);
                out.push(duty);
                rpm.push(speed);
            }
        }
        let map = FanMap::measure(&t, &out, &rpm, 30.0);
        let full = map.full_rpm.unwrap();
        assert!((full - 2499.0).abs() < 30.0, "carried on from the slope: {full}");
        assert_eq!(map.share(10.0), map.share(30.0), "nothing below the minimum");
        assert!((map.share(50.0) * full - 1714.0).abs() < 2.0);
        assert_eq!(map.share(0.0), 0.0);
        assert!((map.share(100.0) - 1.0).abs() < 1e-9);
        // A PWM fan below the slowest visible speed slows in proportion.
        let map = FanMap::measure(&t, &out.iter().map(|d| d * 2.0).collect::<Vec<_>>(), &rpm, 0.0);
        assert!((map.share(10.0) - map.share(20.0) / 2.0).abs() < 1e-9);
    }
}
