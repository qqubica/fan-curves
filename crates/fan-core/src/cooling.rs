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

/// [`air`] for speeds that come again and again: a week of record has a few
/// hundred different ones, and the power is dear.
#[derive(Clone)]
pub(crate) struct Airs {
    /// The bits of a speed, and its air. What two speeds would share belongs
    /// to the one that came last.
    known: [(u32, f32); 1 << Self::BITS],
}

impl Airs {
    const BITS: u32 = 9;

    pub fn new() -> Self {
        Self { known: [(0f32.to_bits(), air(0.0)); 1 << Self::BITS] }
    }

    pub fn of(&mut self, share: f32) -> f32 {
        let bits = share.to_bits();
        let place = &mut self.known[(bits.wrapping_mul(0x9e37_79b1) >> (32 - Self::BITS)) as usize];
        if place.0 != bits {
            *place = (bits, air(share));
        }
        place.1
    }
}

impl Default for Cooling {
    /// A typical graphics card.
    fn default() -> Self {
        Self { passive: 2.2e-3, full: 1.3e-2, measured: false }
    }
}

impl Cooling {
    pub fn rate(&self, share: f64) -> f64 {
        self.rate_in(air(share as f32))
    }

    /// The same, for the air that the fans move.
    pub(crate) fn rate_in(&self, air: f32) -> f64 {
        self.passive + self.full * f64::from(air)
    }

    /// Measure from the record of a channel that is the only one.
    pub fn fit(rec: &Recorded) -> Self {
        let mut airs = Airs::new();
        let own: Vec<f32> = rec.share.iter().map(|s| airs.of(*s)).collect();
        Self::fit_among(rec, &[&own])
    }

    /// The same among others. `air`: what the fans of each channel moved at the
    /// same moments, first the one that is measured.
    pub(crate) fn fit_among(rec: &Recorded, air: &[&[f32]]) -> Self {
        let changes = moments(rec, &air[..1], |step| step.abs() >= STEP).count();
        let moments = moments(rec, air, |_| true);
        let alone = |steps: &&[f64]| steps[0].abs() >= STEP && steps[1..].iter().all(|s| s.abs() < STEP);
        let up = moments.steps().filter(alone).filter(|steps| steps[0] > 0.0).count();
        let down = moments.steps().filter(alone).count() - up;
        if changes >= 20 && (up + down) * 10 < changes {
            // Nearly every time, the fans of another channel changed too. The
            // few times that they did not are special and prove nothing. So
            // these fans get no credit: the temperatures stay as they were.
            return Self { full: 0.0, ..Self::default() };
        }
        if up < 5 || down < 5 {
            return Self::default();
        }
        let work = regress(&moments);
        let passive = passive_rate(rec, air, &work).unwrap_or(Self::default().passive);
        Self { passive: passive.clamp(3e-4, 1e-2), full: work[0].clamp(0.0, 0.15), measured: true }
    }
}

/// Moments at which fans changed their speed, and the control group.
struct Moments {
    channels: usize,
    /// How much more air each channel moves after a moment: `channels` numbers
    /// for each.
    steps: Vec<f64>,
    /// One row of the regression for each, `channels + 2` numbers: the step of
    /// each channel times how much warmer the part is than the air around it,
    /// the slope of the temperature before the moment (in degrees per 100 s),
    /// and by how much the slope (in degrees per second) is less after it.
    rows: Vec<f64>,
}

impl Moments {
    fn count(&self) -> usize {
        self.rows.len() / (self.channels + 2)
    }

    fn steps(&self) -> impl Iterator<Item = &[f64]> {
        self.steps.chunks_exact(self.channels)
    }

    fn rows(&self) -> impl Iterator<Item = &[f64]> {
        self.rows.chunks_exact(self.channels + 2)
    }
}

/// `counts` looks at the step of the first channel, and saves the work for a
/// moment that nobody asks for.
fn moments(rec: &Recorded, air: &[&[f32]], counts: impl Fn(f64) -> bool) -> Moments {
    let n = rec.t.len();
    let moved = |i: usize, by: f32| air.iter().any(|a| (a[i] - a[i - 1]).abs() > by);
    let mut out = Moments { channels: air.len(), steps: Vec::new(), rows: Vec::new() };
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
        let known = out.steps.len();
        if moment(rec, air, i, last, &counts, &mut out).is_none() {
            out.steps.truncate(known);
        }
        i = last + 1;
    }
    out
}

/// Add the moment from `first` to `last`. None when it says nothing; its steps
/// may be in `out` already then.
fn moment(
    rec: &Recorded,
    air: &[&[f32]],
    first: usize,
    last: usize,
    counts: &impl Fn(f64) -> bool,
    out: &mut Moments,
) -> Option<()> {
    let (from, to) = (rec.t[first], rec.t[last]);
    let before = window(&rec.t, first, from - AROUND, from - 2.0);
    let after = window(&rec.t, last, to + 4.0, to + 4.0 + AROUND);
    let known = out.steps.len();
    for a in air {
        out.steps.push(steady(&a[after.clone()])? - steady(&a[before.clone()])?);
        if !counts(out.steps[known]) {
            return None;
        }
    }
    let ((slope, was), (then, is)) = (trend(rec, before)?, trend(rec, after)?);
    let above = (was + is) / 2.0 - AMBIENT_C;
    // A jump is the load, whatever the fans did.
    if above <= 4.0 || (is - was).abs() >= 8.0 {
        return None;
    }
    out.rows.extend(out.steps[known..].iter().map(|step| step * above));
    out.rows.extend([slope * 100.0, slope - then]);
    Some(())
}

/// The ticks between two times that are close to the tick `near`.
fn window(t: &[f64], near: usize, from: f64, to: f64) -> Range<usize> {
    place(t, near, |x| x < from)..place(t, near, |x| x <= to)
}

/// `partition_point` for a place that is close to `near`: a search in the whole
/// week jumps through all of its memory.
fn place(t: &[f64], near: usize, before: impl Fn(f64) -> bool) -> usize {
    let (mut low, mut high, mut step) = (near, near, 32);
    while low > 0 && !before(t[low - 1]) {
        high = low - 1;
        low = low.saturating_sub(step);
        step *= 2;
    }
    while high < t.len() && before(t[high]) {
        low = high + 1;
        high = (high + step).min(t.len());
        step *= 2;
    }
    low + t[low..high].partition_point(|x| before(*x))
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
fn regress(moments: &Moments) -> Vec<f64> {
    let known = moments.channels + 1;
    let changes: Vec<bool> = moments.steps().map(|steps| steps.iter().any(|s| s.abs() >= STEP)).collect();
    let mut fits = vec![true; moments.count()];
    let (mut misses, mut usual) = (Vec::new(), Vec::new());
    let mut x = Vec::new();
    for _ in 0..12 {
        let mut eq = vec![vec![0.0; known + 1]; known];
        for (m, _) in moments.rows().zip(&fits).filter(|(_, fits)| **fits) {
            for (a, row) in m.iter().zip(&mut eq) {
                for (b, sum) in m.iter().zip(row) {
                    *sum += a * b;
                }
            }
        }
        x = solve(eq);
        misses.clear();
        misses.extend(moments.rows().map(|m| (m[known] - m.iter().zip(&x).map(|(m, x)| m * x).sum::<f64>()).abs()));
        // By the usual miss of the changes, not of the many quiet controls.
        usual.clear();
        usual.extend(misses.iter().zip(&changes).filter(|(_, changes)| **changes).map(|(miss, _)| *miss));
        let middle = usual.len() / 2;
        let limit = if usual.is_empty() { f64::MAX } else { *usual.select_nth_unstable_by(middle, f64::total_cmp).1 * 3.0 };
        fits.iter_mut().zip(&misses).for_each(|(fits, miss)| *fits = *miss <= limit);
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
fn passive_rate(rec: &Recorded, air: &[&[f32]], work: &[f64]) -> Option<f64> {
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
            let r = window(&rec.t, start, at - AROUND, at + AROUND);
            if let Some((slope, mean)) = trend(rec, r.clone()) {
                let of = |a: &[f32]| a[r.clone()].iter().map(|a| f64::from(*a)).sum::<f64>() / r.len() as f64;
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
