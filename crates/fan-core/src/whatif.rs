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
//! the load. What it needs is g, and `cooling` measures that from the record
//! itself.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use crate::controller::ChannelController;
use crate::cooling::{Airs, Cooling, AMBIENT_C};
use crate::curve::{CurvePoint, FanCurve};
use crate::filter::countable;
use crate::profile::{ChannelConfig, Profile};
use crate::proto::ControlInfo;
use crate::store::{col, Series};
use crate::threads;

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
    /// fans back can keep them on. Where the channel drove them itself, what
    /// the driver did at the nearest stop within a minute, or 0.
    pub hands_off: Vec<f32>,
    pub fans: FanMap,
}

impl Recorded {
    /// From the recorded columns: duty in percent (NaN = the BIOS had the
    /// fans), and the speed of the fastest fan (NaN = unknown). `min_percent`
    /// is the slowest speed that the fans can hold.
    pub fn new(t: Vec<f64>, temp: Vec<f32>, out: &[f32], rpm: &[f32], min_percent: f64) -> Self {
        let fans = FanMap::measure(&t, out, rpm, min_percent);
        let share = fans.shares(out, rpm);
        let hands_off = hands_off(&t, out, &share);
        Self { t, temp, share, hands_off, fans }
    }

    /// The columns that `read` needs.
    pub fn columns(profile: &Profile, channel: usize) -> Vec<String> {
        let mut names = vec![col::channel(channel, "raw")];
        if let Some(ch) = profile.channels.get(channel) {
            names.extend(ch.sensor_ids.iter().map(|id| col::temp(id)));
        }
        for (i, ch) in profile.channels.iter().enumerate() {
            names.extend(["out", "on"].map(|what| col::channel(i, what)));
            names.extend(ch.control_ids.iter().map(|id| col::rpm(id)));
        }
        names
    }

    /// A channel's past from the history, and how well its fans cool. None
    /// when it is not recorded.
    pub fn read(s: &Series, profile: &Profile, channel: usize, controls: &[ControlInfo]) -> Option<(Self, Cooling)> {
        Self::with_fans(&Blowing::read(s, profile, controls), s, profile, channel)
    }

    /// The same, when several channels are asked for: `blowing` is one for all
    /// of them.
    pub fn with_fans(blowing: &Blowing, s: &Series, profile: &Profile, channel: usize) -> Option<(Self, Cooling)> {
        let ch = profile.channels.get(channel)?;
        // The sensors as they are assigned NOW; what the channel saw at the
        // time stands in where they were not recorded.
        let mut temp = vec![f32::NAN; s.len()];
        for c in ch.sensor_ids.iter().filter_map(|id| s.column(&col::temp(id))) {
            temp.iter_mut().zip(c).for_each(|(all, one)| *all = all.max(*one));
        }
        if let Some(raw) = s.column(&col::channel(channel, "raw")) {
            temp.iter_mut().zip(raw).filter(|(t, _)| t.is_nan()).for_each(|(t, raw)| *t = *raw);
        }
        let own = blowing.channels.get(channel)?.as_ref()?;
        let hands_off = hands_off(&s.t, &s.duty(channel)?, &own.share);
        let rec = Self { t: s.t.clone(), temp, share: own.share.clone(), hands_off, fans: own.fans.clone() };
        let others = profile.channels.iter().zip(&blowing.channels).enumerate();
        let others = others.filter(|(i, (other, _))| *i != channel && !other.control_ids.is_empty());
        let mut air = vec![&own.air[..]];
        air.extend(others.filter_map(|(_, (_, blows))| Some(&blows.as_ref()?.air[..])));
        let cooling = Cooling::fit_among(&rec, &air);
        Some((rec, cooling))
    }
}

/// What the fans of every channel did. The cooling of one channel is told apart
/// from that of all others, so each of them needs all.
pub struct Blowing {
    /// None for a channel that is not recorded.
    channels: Vec<Option<Blows>>,
}

struct Blows {
    fans: FanMap,
    /// See [`Recorded::share`].
    share: Vec<f32>,
    /// The air that they moved.
    air: Vec<f32>,
}

impl Blowing {
    /// The columns "out", "on" and the speed of every fan must be there.
    pub fn read(s: &Series, profile: &Profile, controls: &[ControlInfo]) -> Self {
        let blows = |(i, ch): &(usize, &ChannelConfig)| {
            let duty = s.duty(*i)?;
            // The fastest fan stands for all of them.
            let mut rpm = vec![f32::NAN; s.len()];
            for c in ch.control_ids.iter().filter_map(|id| s.column(&col::rpm(id))) {
                rpm.iter_mut().zip(c).for_each(|(all, one)| *all = all.max(*one));
            }
            let fans = FanMap::measure(&s.t, &duty, &rpm, min_percent(ch, controls));
            let share = fans.shares(&duty, &rpm);
            let mut airs = Airs::new();
            let air = share.iter().map(|s| airs.of(*s)).collect();
            Some(Blows { fans, share, air })
        };
        let channels: Vec<(usize, &ChannelConfig)> = profile.channels.iter().enumerate().collect();
        Self { channels: threads::each(&channels, blows) }
    }
}

/// A replay stops the fans a little earlier or later than they really stopped.
/// What the driver did then is known from the real stop beside it.
fn hands_off(t: &[f64], out: &[f32], share: &[f32]) -> Vec<f32> {
    const NEAR: f64 = 60.0;
    let stopped = |i: usize| out[i] <= 0.01;
    let (mut before, mut after) = (None, 0);
    let nearest = |i: usize| {
        if stopped(i) {
            before = Some(i);
        }
        while after < t.len() && (after < i || !stopped(after)) {
            after += 1;
        }
        let away = |k: &usize| (t[i] - t[*k]).abs();
        let sides = [before, (after < t.len()).then_some(after)];
        // Of two that are as far away, the first.
        let k = sides.into_iter().flatten().filter(|k| away(k) <= NEAR).min_by(|a, b| away(a).total_cmp(&away(b)));
        k.map_or(0.0, |k| share[k])
    };
    (0..t.len()).map(nearest).collect()
}

/// The slowest speed that a channel's fans can hold.
pub fn min_percent(ch: &ChannelConfig, controls: &[ControlInfo]) -> f64 {
    controls.iter().filter(|c| ch.control_ids.contains(&c.id)).filter_map(|c| c.min_percent).fold(0.0, f64::max)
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
            let same = (out[i] - out[since]).abs() <= 0.4; // false for a NaN
            if !same {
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

    /// The speed that the fans really had, moment by moment.
    fn shares(&self, out: &[f32], rpm: &[f32]) -> Vec<f32> {
        let share = |(out, rpm): (&f32, &f32)| match self.full_rpm {
            Some(full) if *rpm > 0.0 => (f64::from(*rpm) / full).min(1.2) as f32,
            // A slow fan that the tachometer cannot see still turns.
            _ if *out > 0.01 => self.share(f64::from(*out)) as f32,
            _ => 0.0,
        };
        out.iter().zip(rpm).map(share).collect()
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
    /// Mean speed while they run, in percent, as they can hold it: a fan with a
    /// minimum of 30 % does not run at 10 %.
    pub mean_running: f64,
    /// Highest rolling average, and the level it stays under 99 % of the time.
    pub peak_c: f64,
    pub p99_c: f64,
}

impl Stats {
    pub fn starts_per_day(&self) -> f64 {
        if self.hours > 0.0 {
            f64::from(self.starts) * 24.0 / self.hours
        } else {
            0.0
        }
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
    let (mut temp, mut average, mut out) = (Vec::with_capacity(n), Vec::with_capacity(n), Vec::with_capacity(n));
    let stats = run(rec, cooling, ch, app, |now| {
        temp.push(now[0]);
        average.push(now[1]);
        out.push(now[2]);
    });
    Replay { temp, average, out, stats }
}

/// What such a run comes to, without the run itself.
fn outcome(rec: &Recorded, cooling: &Cooling, ch: &ChannelConfig, app: &Profile) -> Stats {
    run(rec, cooling, ch, app, |_| ())
}

/// `tell` gets the temperature, the rolling average and the duty of every
/// moment.
fn run(rec: &Recorded, cooling: &Cooling, ch: &ChannelConfig, app: &Profile, mut tell: impl FnMut([f32; 3])) -> Stats {
    let n = rec.t.len();
    let mut stats = Stats::default();
    let mut averages = Highest::of(n);
    let mut airs = Airs::new();
    // The duty stays the same for minutes, and so does its speed.
    let (mut duty, mut speed_there) = (0.0, 0.0);
    let curve = FanCurve::new(&ch.points);
    let mut controller = ChannelController::default();
    let mut deviation = 0.0;
    let (mut seconds, mut silent, mut duty_seconds) = (0.0, 0.0, 0.0);
    struct Before {
        t: f64,
        /// The speed that they really have, in percent; 0 = standing.
        speed: f64,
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
            tell([f32::NAN; 3]);
            continue;
        }
        // What no sensor has measured gets a value that the averaging can follow
        // quickly.
        let temp = countable(recorded + deviation);
        let d = controller.step(t, temp, None, &curve, ch, app, true);
        let turning = before.as_ref().is_some_and(|b| b.share > 0.0);
        // A GPU driver that gets running fans back may keep them on, and the
        // record shows when it did. It hardly ever starts them by itself; it
        // counts here only where the record shows just that.
        let driver_started = i > 0 && rec.share[i - 1] <= 0.0 && rec.hands_off[i] > 0.0;
        let share = if d.output > 0.01 {
            if d.output != duty {
                (duty, speed_there) = (d.output, rec.fans.share(d.output));
            }
            speed_there
        } else if rec.fans.min_percent > 0.0 && temp >= DRIVER_RUNS_C {
            rec.fans.share(rec.fans.min_percent).max(rec.hands_off[i].into())
        } else if turning || driver_started || before.is_none() {
            f64::from(rec.hands_off[i])
        } else {
            0.0
        };
        tell([temp as f32, d.average as f32, d.output as f32]);
        if !d.average.is_nan() {
            averages.push(d.average as f32);
        }
        if let Some(b) = &before {
            seconds += dt;
            if b.share <= 0.0 {
                silent += dt
            } else {
                duty_seconds += b.speed * dt
            }
            stats.starts += u32::from(b.share <= 0.0 && share > 0.0);
            stats.changes += u32::from((b.target - d.target).abs() > 0.5);
        }
        let speed = if share > 0.0 { d.output.max(rec.fans.min_percent) } else { 0.0 };
        before = Some(Before { t, speed, target: d.target, share });

        let next = rec.t.get(i + 1).map_or(0.0, |next| (next - t).min(10.0));
        let was = cooling.rate_in(airs.of(rec.share[i]));
        let is = cooling.rate_in(airs.of(share as f32));
        deviation += next * ((was - is) * (recorded - AMBIENT_C).max(0.0) - is * deviation);
    }
    stats.hours = seconds / 3600.0;
    stats.silent = if seconds > 0.0 { silent / seconds } else { 0.0 };
    stats.mean_running = if seconds > silent { duty_seconds / (seconds - silent) } else { 0.0 };
    if let Some((peak, p99)) = averages.peak_and_p99() {
        (stats.peak_c, stats.p99_c) = (peak.into(), p99.into());
    }
    stats
}

/// The highest hundredth of many values. It is all that the peak and the 99 %
/// level need, and a list of a whole week for each run would be megabytes.
struct Highest {
    count: usize,
    most: usize,
    kept: BinaryHeap<Reverse<i32>>,
}

impl Highest {
    /// Of `n` values at most.
    fn of(n: usize) -> Self {
        let most = n / 100 + 3;
        Self { count: 0, most, kept: BinaryHeap::with_capacity(most) }
    }

    /// The bits of a float as a number that sorts like `f32::total_cmp`, and
    /// back.
    fn turn(bits: i32) -> i32 {
        bits ^ (((bits >> 31) as u32) >> 1) as i32
    }

    fn push(&mut self, v: f32) {
        self.count += 1;
        let v = Self::turn(v.to_bits() as i32);
        if self.kept.len() < self.most {
            self.kept.push(Reverse(v));
        } else if self.kept.peek().is_some_and(|lowest| v > lowest.0) {
            if let Some(mut lowest) = self.kept.peek_mut() {
                *lowest = Reverse(v);
            }
        }
    }

    fn peak_and_p99(self) -> Option<(f32, f32)> {
        let last = self.count.checked_sub(1)?;
        let from_the_top = last - (0.99 * last as f64) as usize;
        let highest_first = self.kept.into_sorted_vec();
        let value = |i: usize| highest_first.get(i).map(|v| f32::from_bits(Self::turn(v.0) as u32));
        Some((value(0)?, value(from_the_top)?))
    }
}

/// A calmer version of a channel whose fans start too often, with what it
/// comes to.
#[derive(Debug, Clone)]
pub struct Calmer {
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

/// A curve whose fans start at `to_c` and not before, at the speed that it asks
/// there already. The running steps below are dropped; everything above stays.
pub fn first_step_at(points: &[CurvePoint], app: &Profile, to_c: f64) -> Vec<CurvePoint> {
    let there = FanCurve::new(points).evaluate(to_c);
    let mut points = points.to_vec();
    if app.turns(there) {
        points.retain(|p| !app.turns(p.percent) || p.temp_c > to_c);
        points.push(CurvePoint::new(to_c, there));
        points.sort_by(|a, b| a.temp_c.total_cmp(&b.temp_c));
    }
    points
}

/// Look for the smallest change that ends most of the starts: the calm stops,
/// and a first running step a few degrees higher. Steps that it passes are
/// dropped; everything above stays as it is. Fewer starts must not be paid
/// for with silence: a version that runs the fans more than now loses against
/// any that does not.
pub fn calmer(rec: &Recorded, cooling: &Cooling, ch: &ChannelConfig, app: &Profile) -> Option<Calmer> {
    let from_c = ch.points.iter().find(|p| app.turns(p.percent))?.temp_c;
    let now = outcome(rec, cooling, ch, app);
    if now.starts_per_day() < MANY_STARTS_PER_DAY {
        return None;
    }
    let calm = Profile { calm_stops_enabled: true, channels: Vec::new(), names: Default::default(), ..app.clone() };
    let places: Vec<f64> = std::iter::successors(Some(from_c), |to_c| Some(to_c.floor() + 2.0))
        .take_while(|to_c| *to_c <= CALM_LIMIT_C.max(from_c))
        .collect();
    let outcomes = threads::each(&places, |to_c| {
        let trial = ChannelConfig { points: first_step_at(&ch.points, app, *to_c), ..ch.clone() };
        outcome(rec, cooling, &trial, &calm)
    });
    let mut best: Option<((bool, f64), Calmer)> = None;
    for (to_c, then) in places.into_iter().zip(outcomes) {
        // A small change is better than a large one that gains little more.
        let louder = then.silent < now.silent - 0.02;
        let score = (louder, then.starts_per_day() / 24.0 + 0.03 * (to_c - from_c));
        if best.as_ref().is_none_or(|(s, _)| score < *s) {
            best = Some((score, Calmer { from_c, to_c, calm_stops: !app.calm_stops_enabled, now, then }));
        }
    }
    best.map(|(_, c)| c).filter(|c| c.then.starts * 2 <= c.now.starts)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A part that behaves exactly like the model, driven by a controller:
    /// what the recorder would have seen.
    fn machine(ch: &ChannelConfig, app: &Profile, truth: &Cooling, seconds: usize, min_percent: f64) -> Recorded {
        let curve = FanCurve::new(&ch.points);
        let mut c = ChannelController::default();
        let mut temp = 40.0;
        let fans = FanMap { min_percent, ..Default::default() };
        let (mut t, mut temps, mut out, mut rpm) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for s in 0..seconds {
            let d = c.step(s as f64, temp, None, &curve, ch, app, true);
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
        let step = CurvePoint::new;
        assert_eq!(first_step_at(&ch.points, &app, 46.0), [step(22.0, 0.0), step(46.0, 10.0), step(60.0, 40.0)]);
        assert_eq!(first_step_at(&ch.points, &app, 60.0), [step(22.0, 0.0), step(60.0, 40.0)]);
        assert_eq!(first_step_at(&ch.points, &app, 30.0), ch.points, "a curve that starts later already stays");
        // A channel that hardly ever starts gets no advice.
        let mut quiet = ch.clone();
        quiet.points[1].temp_c = 55.0;
        let rec = machine(&quiet, &app, &truth, 40_000, 30.0);
        assert!(calmer(&rec, &truth, &quiet, &app).is_none());
    }

    #[test]
    fn the_highest_hundredth_is_enough_for_the_peak_and_the_level() {
        let mut rng = crate::rng::Rng::new(3);
        for n in [0, 1, 2, 3, 99, 100, 101, 1000, 12_345] {
            // Slow swings, as an average has them, below zero too.
            let all: Vec<f32> = (0..n).map(|i| ((i as f64 / 300.0).sin() * 40.0 + rng.next_f64()) as f32).collect();
            let mut highest = Highest::of(n);
            all.iter().for_each(|v| highest.push(*v));
            let mut sorted = all.clone();
            sorted.sort_by(f32::total_cmp);
            let truth = sorted.last().map(|peak| (*peak, sorted[(0.99 * (n - 1) as f64) as usize]));
            assert_eq!(highest.peak_and_p99(), truth, "of {n}");
        }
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
