//! How fast the fans of a channel cool the part that it follows, measured from
//! the recorded days.
//!
//! When a fan changes its speed, the slope of the temperature bends at once,
//! while the load is the same as a moment before. Two things look like the work
//! of the fan and are not:
//!
//! - A fan starts because a load has warmed the part, and such a rise ends by
//!   itself soon after. So there is a control group: moments at which no fan
//!   changed show how much of a slope is left half a minute later.
//! - The fans of another channel often change at the same time. So one
//!   regression over the changes of all channels gives each its own share.

use std::ops::Range;

use crate::whatif::Recorded;

/// How fast a channel's temperature falls towards the air around it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cooling {
    /// Rate with the fans off, per second.
    pub passive: f64,
    /// Additional rate at full speed, per second.
    pub full: f64,
    /// Whether the record had enough fan changes to measure this, or this is
    /// a guess.
    pub measured: bool,
}

/// Air inside a PC case. Its exact value hardly matters: it scales the
/// measured rates and the prediction in the same way.
pub(crate) const AMBIENT_C: f64 = 26.0;
/// Moving air cools with a little less than its speed.
const AIR_EXPONENT: f32 = 0.8;

/// Seconds on each side of a change. In less, the noise is larger than the
/// bend; in more, the load is another one.
const AROUND: f64 = 30.0;
/// The smallest change of moving air that counts as one.
const STEP: f64 = 0.06;

/// Air that fans move at a share of their full speed, as the part feels it.
fn air(share: f32) -> f32 {
    share.max(0.0).powf(AIR_EXPONENT)
}

impl Default for Cooling {
    /// A typical graphics card.
    fn default() -> Self {
        Self { passive: 2.2e-3, full: 1.3e-2, measured: false }
    }
}

impl Cooling {
    pub fn rate(&self, share: f64) -> f64 {
        self.passive + self.full * f64::from(air(share as f32))
    }

    /// Measure from the record. `others`: the speeds of the other channels'
    /// fans at the same moments, as a share of full speed.
    pub fn fit(rec: &Recorded, others: &[Vec<f32>]) -> Self {
        let blows = |share: &Vec<f32>| share.iter().map(|s| air(*s)).collect::<Vec<f32>>();
        let air: Vec<Vec<f32>> = std::iter::once(&rec.share).chain(others).map(blows).collect();
        let changes = moments(rec, &air[..1]).iter().filter(|m| m.steps[0].abs() >= STEP).count();
        let moments = moments(rec, &air);
        let alone = |m: &&Moment| m.steps[0].abs() >= STEP && m.steps[1..].iter().all(|s| s.abs() < STEP);
        let up = moments.iter().filter(alone).filter(|m| m.steps[0] > 0.0).count();
        let down = moments.iter().filter(alone).count() - up;
        if changes >= 20 && (up + down) * 10 < changes {
            // Nearly every time, the fans of another channel changed too. The
            // few times that they did not are special and prove nothing. So
            // these fans get no credit: the temperatures stay as they were.
            return Self { full: 0.0, ..Self::default() };
        }
        if up < 5 || down < 5 {
            return Self::default();
        }
        let work = regress(&moments, air.len());
        let passive = passive_rate(rec, &air, &work).unwrap_or(Self::default().passive);
        Self { passive: passive.clamp(3e-4, 1e-2), full: work[0].clamp(0.0, 0.15), measured: true }
    }
}

/// A moment at which fans changed their speed, or one of the control group.
struct Moment {
    /// How much more air each channel moves after it.
    steps: Vec<f64>,
    /// How much warmer the part is than the air around it.
    above: f64,
    /// Slope of the temperature before it, in degrees per 100 s.
    slope: f64,
    /// By how much the slope, in degrees per second, is less after it.
    bend: f64,
}

fn moments(rec: &Recorded, air: &[Vec<f32>]) -> Vec<Moment> {
    let n = rec.t.len();
    let moved = |i: usize, by: f32| air.iter().any(|a| (a[i] - a[i - 1]).abs() > by);
    let mut out = Vec::new();
    let mut next_control = f64::MIN;
    let mut i = 1;
    while i < n {
        let mut last = i;
        if moved(i, 0.05) {
            // The glide to the new speed belongs to neither side.
            while last + 1 < n && rec.t[last + 1] - rec.t[i] < 25.0 && moved(last + 1, 0.02) {
                last += 1;
            }
        } else if rec.t[i] < next_control {
            i += 1;
            continue;
        } else {
            next_control = rec.t[i] + AROUND;
        }
        out.extend(moment(rec, air, rec.t[i], rec.t[last]));
        i = last + 1;
    }
    out
}

fn moment(rec: &Recorded, air: &[Vec<f32>], from: f64, to: f64) -> Option<Moment> {
    let before = window(&rec.t, from - AROUND, from - 2.0);
    let after = window(&rec.t, to + 4.0, to + 4.0 + AROUND);
    let steps = air.iter().map(|a| Some(steady(&a[after.clone()])? - steady(&a[before.clone()])?)).collect::<Option<_>>()?;
    let ((slope, was), (then, is)) = (trend(rec, before)?, trend(rec, after)?);
    let above = (was + is) / 2.0 - AMBIENT_C;
    // A jump is the load, whatever the fans did.
    (above > 4.0 && (is - was).abs() < 8.0).then_some(Moment { steps, above, slope: slope * 100.0, bend: slope - then })
}

fn window(t: &[f64], from: f64, to: f64) -> Range<usize> {
    t.partition_point(|x| *x < from)..t.partition_point(|x| *x <= to)
}

/// The level of a stretch at which the fans hold one speed; None when they do
/// not.
fn steady(air: &[f32]) -> Option<f64> {
    if air.len() < 10 {
        return None;
    }
    let (lo, hi) = air.iter().fold((f32::MAX, f32::MIN), |(lo, hi), a| (lo.min(*a), hi.max(*a)));
    (hi - lo < 0.06).then(|| air.iter().map(|a| f64::from(*a)).sum::<f64>() / air.len() as f64)
}

/// Slope (°/s) and mean of the temperature over a stretch, least squares.
fn trend(rec: &Recorded, r: Range<usize>) -> Option<(f64, f64)> {
    let (t, y) = (&rec.t[r.clone()], &rec.temp[r]);
    if t.len() < 10 || t.last()? - t.first()? < AROUND / 2.0 || y.iter().any(|v| v.is_nan()) {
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

/// Additional cooling rate of each channel at full speed: least squares for
/// the bend of the slope, from the air of every channel and the slope before.
/// Moments that do not fit (the load changed just then) are left out, round
/// after round.
fn regress(moments: &[Moment], channels: usize) -> Vec<f64> {
    let known = |m: &Moment, k: usize| if k < channels { m.steps[k] * m.above } else { m.slope };
    let mut fits = vec![true; moments.len()];
    let mut x = Vec::new();
    for _ in 0..12 {
        let mut eq = vec![vec![0.0; channels + 2]; channels + 1];
        for (m, _) in moments.iter().zip(&fits).filter(|(_, fits)| **fits) {
            for (a, row) in eq.iter_mut().enumerate() {
                for (b, sum) in row.iter_mut().enumerate() {
                    *sum += known(m, a) * if b <= channels { known(m, b) } else { m.bend };
                }
            }
        }
        x = solve(eq);
        let miss = |m: &Moment| (m.bend - x.iter().enumerate().map(|(k, x)| known(m, k) * x).sum::<f64>()).abs();
        // By the usual miss of the changes, not of the many quiet controls.
        let mut usual: Vec<f64> = moments.iter().filter(|m| m.steps.iter().any(|s| s.abs() >= STEP)).map(miss).collect();
        usual.sort_by(f64::total_cmp);
        let limit = usual.get(usual.len() / 2).map_or(f64::MAX, |m| m * 3.0);
        fits = moments.iter().map(|m| miss(m) <= limit).collect();
    }
    x
}

/// Gauss and Jordan, for normal equations. An unknown that no moment says
/// anything about comes out as 0.
fn solve(mut eq: Vec<Vec<f64>>) -> Vec<f64> {
    for a in 0..eq.len() {
        eq[a][a] += 1.0; // next to thousands: changes nothing, divides safely
        let pivot = eq[a][a];
        eq[a].iter_mut().for_each(|v| *v /= pivot);
        let row = eq[a].clone();
        for (_, other) in eq.iter_mut().enumerate().filter(|(b, _)| *b != a) {
            let times = other[a];
            other.iter_mut().zip(&row).for_each(|(v, r)| *v -= times * r);
        }
    }
    eq.iter().map(|row| row[row.len() - 1]).collect()
}

/// The cooling rate with the fans off. While they stand, the part warms ever
/// more slowly towards its own balance, and at the right rate the heat that
/// must be behind this comes out constant. Rests in which the load kept quiet
/// say the most, so each one is judged by its own scatter.
fn passive_rate(rec: &Recorded, air: &[Vec<f32>], work: &[f64]) -> Option<f64> {
    let n = rec.t.len();
    // Per rest: how fast the part would warm without passive cooling, and how
    // much warmer it is than the air.
    let mut rests: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut i = 0;
    while i < n {
        let start = i;
        // At most a quarter of an hour: later the load is surely another one.
        while i < n
            && rec.share[i] <= 0.0
            && (i == start || rec.t[i] - rec.t[i - 1] < 10.0)
            && rec.t[i] - rec.t[start] < 900.0
        {
            i += 1;
        }
        if i == start {
            i += 1;
            continue;
        }
        let mut rest = Vec::new();
        let mut at = rec.t[start] + 10.0 + AROUND;
        while at + AROUND < rec.t[i - 1] {
            let r = window(&rec.t, at - AROUND, at + AROUND);
            if let Some((slope, mean)) = trend(rec, r.clone()) {
                let of = |a: &Vec<f32>| a[r.clone()].iter().map(|a| f64::from(*a)).sum::<f64>() / r.len() as f64;
                let others: f64 = air.iter().zip(work).skip(1).map(|(a, w)| of(a) * w).sum();
                rest.push((slope + others * (mean - AMBIENT_C), mean - AMBIENT_C));
            }
            at += AROUND;
        }
        if rest.len() >= 4 {
            rests.push(rest);
        }
    }
    if rests.len() < 5 {
        return None;
    }
    let mut heat = Vec::new();
    let mut scatter = |rate: f64| -> f64 {
        let one = |rest: &Vec<(f64, f64)>| {
            heat.clear();
            heat.extend(rest.iter().map(|(warming, above)| warming + rate * above));
            heat.sort_by(f64::total_cmp);
            let middle = heat[heat.len() / 2];
            let mean = heat.iter().map(|h| (h - middle).abs()).sum::<f64>() / heat.len() as f64;
            (heat.len() - 1) as f64 * (mean + 1e-3).ln()
        };
        rests.iter().map(one).sum()
    };
    let rates = std::iter::successors(Some(3e-4), |r| Some(r * 1.08)).take_while(|r| *r < 1.2e-2);
    rates.map(|r| (scatter(r), r)).min_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, r)| r)
}
