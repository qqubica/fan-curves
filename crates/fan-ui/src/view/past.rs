//! What happened: temperature, fan speed and clocks over time, each on a scale
//! of its own, over one clock. Two scales in one picture always tell a story
//! that is not there.

use fan_core::clock::{self, Civil};
use fan_core::journal::minutes;
use fan_core::HeatSources;

use super::parts::{self, degrees, local, weekday};
use crate::app::{App, Grip, RANGES};
use crate::history::Cell;
use crate::paint::*;
use crate::theme::*;
use crate::ui::{id, Cursor, Key, Look, Ui};

/// Left of the lanes, for their scales.
const SCALE: f32 = 34.0;
/// A mark narrower than this is a click with an unsteady hand.
const LEAST_MARK: f32 = 4.0;

/// Time and the lanes that share it.
#[derive(Clone, Copy)]
struct Span {
    r: Rect,
    from: f64,
    to: f64,
}

impl Span {
    fn x(&self, t: f64) -> f32 {
        self.r.x + ((t - self.from) / (self.to - self.from)) as f32 * self.r.w
    }

    fn t(&self, x: f32) -> f64 {
        self.from + f64::from((x - self.r.x) / self.r.w) * (self.to - self.from)
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, mut r: Rect) {
    ui.p.line(pt(r.x, r.y - 8.0), pt(r.right(), r.y - 8.0), 1.0, HAIR, Dash::Solid);
    let head = r.take_top(26.0);
    r.take_top(8.0);
    let clock = r.take_bottom(18.0);
    let lanes = rect(r.x + SCALE, r.y, r.w - SCALE - 2.0, r.h);
    let (from, to) = gliding(ui, app);
    let span = Span { r: lanes, from, to };
    let n = lanes.w as usize;
    let cells = app.history.cells(app.channel, from, to, n, app.now);
    let cools = app.config().map(|c| c.heat_sources()).unwrap_or(HeatSources { cpu: true, gpu: true });

    let mut rest = lanes;
    let clocks = rest.take_bottom(if app.developer { 40.0 } else { 30.0 });
    rest.take_bottom(14.0);
    let speed = rest.take_bottom(rest.h * 0.40);
    rest.take_bottom(14.0);
    let heat = rest;

    let ghost = Ghost::over(app, span, n);
    time_axis(ui, span, clock, &local(app.now));
    if cells.iter().all(|c| c.is_empty() && c.cpu.is_nan() && c.gpu.is_nan()) {
        let text = if app.shown().telemetry_logging_enabled {
            "The daemon was not running then, or this was before its history begins."
        } else {
            "The history is off. “Keep a history”, under Reaction, turns it on."
        };
        parts::empty(ui, lanes, "Nothing recorded here", text);
    } else {
        heat_lane(ui, app, heat, span, &cells, ghost.as_ref());
        speed_lane(ui, app, speed, span, &cells, ghost.as_ref());
        clock_lane(ui, clocks, &cells, cools);
    }
    let hover = hands(ui, app, lanes, span);
    header(ui, app, head, &cells, cools, hover.map(|t| ((t - from) / (to - from) * n as f64) as usize));
    if let Some(t) = hover {
        let x = span.x(t);
        ui.p.line(pt(x, lanes.y), pt(x, lanes.bottom()), 1.0, WHITE.alpha(0.34), Dash::Solid);
        time_plate(ui, lanes, clock, x, &moment(t, app.now, app.view.seconds <= 86_400.0));
        events(ui, app, span, x, heat);
    }
    if let Some(Grip::Mark(a, b)) = app.grip {
        mark(ui, app, span, clock, a.min(b), a.max(b));
    }
}

/// The stretch to draw: the one of the view, or one on the way to it after a
/// zoom into a marked part or back.
fn gliding(ui: &mut Ui, app: &App) -> (f64, f64) {
    let to = app.stretch();
    let left = f64::from(app.steps as f32 - ui.motion(id("past glides"), app.steps as f32, 0.28)).clamp(0.0, 1.0);
    if left == 0.0 {
        return to;
    }
    // The width changes by the same factor in the same time, and one moment
    // stands still: so it looks like coming closer.
    let (w0, w1) = (app.left.1 - app.left.0, to.1 - to.0);
    let w = w0.powf(left) * w1.powf(1.0 - left);
    let way = if (w0 - w1).abs() > 1.0 { (w0 - w) / (w0 - w1) } else { 1.0 - left };
    let from = app.left.0 + (to.0 - app.left.0) * way;
    (from, from + w)
}

/// A moment in words, with its day when that is not today.
fn moment(t: f64, now: f64, seconds: bool) -> String {
    let c = local(t);
    let day = if is_same_day(&c, &local(now)) { String::new() } else { format!("{} {} ", weekday(&c), c.day) };
    let clock =
        if seconds { format!("{}:{:02}:{:02}", c.hour, c.minute, c.second) } else { format!("{}:{:02}", c.hour, c.minute) };
    day + &clock
}

fn is_same_day(a: &Civil, b: &Civil) -> bool {
    (a.year, a.month, a.day) == (b.year, b.month, b.day)
}

/// A plate on the time axis, all of it under the lanes.
fn time_plate(ui: &mut Ui, lanes: Rect, clock: Rect, x: f32, text: &str) {
    let half = ui.p.width(text, AXIS) / 2.0 + 5.0;
    let x = x.clamp(lanes.x + half - 4.0, lanes.right() - half + 2.0);
    parts::plate(ui, pt(x, clock.y + 11.0), Align::Center, text, STRONG);
}

fn how_long(seconds: f64) -> String {
    let hours = (seconds / 3600.0).round() as u64;
    match (hours / 24, hours % 24) {
        (0 | 1, _) => minutes(seconds),
        (days, 0) => format!("{days} days"),
        (days, h) => format!("{days} days {h} h"),
    }
}

/// The part under the hand: the rest steps back, and the axis says what a
/// zoom would show.
fn mark(ui: &mut Ui, app: &App, span: Span, clock: Rect, a: f64, b: f64) {
    let r = span.r;
    let (left, right) = (span.x(a).clamp(r.x, r.right()), span.x(b).clamp(r.x, r.right()));
    ui.p.fill(rect(r.x, r.y, left - r.x, r.h), 0.0, CARD.alpha(0.66));
    ui.p.fill(rect(right, r.y, r.right() - right, r.h), 0.0, CARD.alpha(0.66));
    ui.p.fill(rect(left, r.y, right - left, r.h), 0.0, WHITE.alpha(0.045));
    for x in [left, right] {
        ui.p.line(pt(x, r.y), pt(x, r.bottom()), 1.0, WHITE.alpha(0.62), Dash::Solid);
    }
    // As exact as the pixels are.
    let seconds = span.to - span.from <= 3600.0;
    let one_day = is_same_day(&local(a), &local(b));
    let end = moment(b, if one_day { b } else { app.now }, seconds);
    let text = format!("{} – {end}  ·  {}", moment(a, app.now, seconds), how_long(b - a));
    time_plate(ui, r, clock, (left + right) / 2.0, &text);
}

/// The run that the changed settings would have made of the same time.
struct Ghost {
    temp: Vec<(f32, f32)>,
    out: Vec<(f32, f32)>,
}

impl Ghost {
    fn over(app: &App, span: Span, n: usize) -> Option<Self> {
        app.compared_with()?;
        let g = app.preview.as_ref().filter(|a| a.channel == app.channel)?.ghost.as_ref()?;
        let empty = (f32::NAN, f32::NAN);
        let mut me = Self { temp: vec![empty; n], out: vec![empty; n] };
        for i in g.t.partition_point(|t| *t < span.from)..g.t.partition_point(|t| *t < span.to) {
            let at = (((g.t[i] - span.from) / (span.to - span.from) * n as f64) as usize).min(n - 1);
            for (cell, v) in [(&mut me.temp[at], g.temp[i]), (&mut me.out[at], g.out[i])] {
                *cell = (cell.0.min(v), cell.1.max(v));
            }
        }
        // Between two ticks the line goes on.
        for column in [&mut me.temp, &mut me.out] {
            let mut last = None;
            for (i, c) in column.iter_mut().enumerate() {
                if !c.1.is_nan() {
                    last = Some((i, *c));
                } else if let Some((_, v)) = last.filter(|(at, _)| i - at < 6) {
                    *c = v;
                }
            }
        }
        Some(me)
    }
}

/// Draw a column of values as a line; every hole ends it. Where a pixel holds
/// more than one value, the line covers all of them.
fn trace(
    ui: &mut Ui,
    r: Rect,
    values: impl Iterator<Item = (f32, f32)>,
    y: impl Fn(f32) -> f32,
    width: f32,
    ink: Color,
    dash: Dash,
) {
    let mut run: Vec<Point> = Vec::new();
    let mut flush = |run: &mut Vec<Point>| {
        if let [only] = run[..] {
            run.push(pt(only.x + 1.0, only.y));
        }
        ui.p.polyline(run, width, ink, dash);
        run.clear();
    };
    for (i, (low, high)) in values.enumerate() {
        if high.is_nan() {
            flush(&mut run);
            continue;
        }
        let x = r.x + i as f32 + 0.5;
        let (a, b) = (y(low), y(high));
        // Enter at the end that is nearer.
        let near = run.last().is_none_or(|l| (l.y - a).abs() <= (l.y - b).abs());
        let (first, second) = if near { (a, b) } else { (b, a) };
        run.push(pt(x, first));
        if (first - second).abs() > 0.4 {
            run.push(pt(x, second));
        }
    }
    flush(&mut run);
}

fn heat_lane(ui: &mut Ui, app: &App, r: Rect, span: Span, cells: &[Cell], ghost: Option<&Ghost>) {
    let (mut low, mut high) = (f32::MAX, f32::MIN);
    for c in cells.iter().filter(|c| !c.average.1.is_nan()) {
        low = low.min(c.average.0).min(c.raw.0);
        high = high.max(c.average.1).max(c.raw.1);
    }
    if low > high {
        ui.p.text(r, "No temperature in this time", TEXT, QUIET, Align::Center);
        return;
    }
    // Whole tens, and never a storm in a teacup.
    let middle = (low + high) / 2.0;
    let (low, high) = (low.min(middle - 7.0), high.max(middle + 7.0));
    let (low, high) = (((low - 1.0) / 5.0).floor() * 5.0, ((high + 1.0) / 5.0).ceil() * 5.0);
    let y = |v: f32| r.bottom() - (v - low) / (high - low) * r.h;
    let step = if high - low > 50.0 {
        20.0
    } else if high - low > 22.0 {
        10.0
    } else {
        5.0
    };
    let mut line = (low / step).ceil() * step;
    while line <= high {
        scale_line(ui, r, y(line), &format!("{line:.0}°"));
        line += step;
    }
    let long = span.to - span.from > 5400.0;
    // A long look shows the spread of the readings, a close one the readings.
    if long {
        for (i, c) in cells.iter().enumerate().filter(|(_, c)| !c.raw.1.is_nan()) {
            let (a, b) = (y(c.raw.1), y(c.raw.0));
            ui.p.fill(rect(r.x + i as f32, a, 1.0, (b - a).max(1.0)), 0.0, WHITE.alpha(0.12));
        }
    } else {
        trace(ui, r, cells.iter().map(|c| c.raw), y, 1.0, WHITE.alpha(0.30), Dash::Solid);
    }
    let ink = if ghost.is_some() { WHITE.alpha(0.42) } else { STRONG };
    trace(ui, r, cells.iter().map(|c| c.average), y, 1.6, ink, Dash::Solid);
    if let Some(g) = ghost {
        ui.clip(r);
        trace(ui, r, g.temp.iter().copied(), y, 1.2, WHITE.alpha(0.55), Dash::Dotted);
        ui.unclip();
    }
    if app.view.end.is_none() {
        if let Some(s) = app.state().filter(|s| !s.effective_temp.is_nan()) {
            let place = pt(span.x(app.status.time).min(span.r.right()), y(s.effective_temp as f32));
            ui.p.disc(place, 6.0, HEAT.alpha(0.2));
            ui.p.disc(place, 3.0, HEAT);
        }
    }
}

fn scale_line(ui: &mut Ui, r: Rect, y: f32, label: &str) {
    ui.p.line(pt(r.x, y), pt(r.right(), y), 1.0, HAIR, Dash::Solid);
    ui.p.text(rect(r.x - SCALE - 8.0, y - 8.0, SCALE, 16.0), label, AXIS, QUIET, Align::Right);
}

fn speed_lane(ui: &mut Ui, app: &App, r: Rect, span: Span, cells: &[Cell], ghost: Option<&Ghost>) {
    let y = |v: f32| r.bottom() - v / 100.0 * r.h;
    for v in [0.0, 50.0, 100.0] {
        scale_line(ui, r, y(v), &format!("{v:.0}%"));
    }
    // The area under the speed, run by run: a hole is not a stop.
    let mut run: Vec<Point> = Vec::new();
    let mut close = |run: &mut Vec<Point>| {
        if let (Some(first), Some(last)) = (run.first().copied(), run.last().copied()) {
            run.push(pt(last.x + 1.0, last.y));
            run.push(pt(last.x + 1.0, r.bottom()));
            run.push(pt(first.x, r.bottom()));
            ui.p.polygon(run, Fill::Flat(WHITE.alpha(0.13)));
            run.clear();
        }
    };
    for (i, c) in cells.iter().enumerate() {
        if c.out.1.is_nan() {
            close(&mut run);
        } else {
            run.push(pt(r.x + i as f32, y(c.out.1)));
        }
    }
    close(&mut run);
    let ink = if ghost.is_some() { WHITE.alpha(0.40) } else { WHITE.alpha(0.82) };
    trace(ui, r, cells.iter().map(|c| c.out), y, 1.4, ink, Dash::Solid);
    if let Some(g) = ghost {
        trace(ui, r, g.out.iter().copied(), y, 1.6, STRONG, Dash::Solid);
    }
    if ghost.is_none() {
        not_driven(ui, r, cells);
        if span.to - span.from <= 7200.0 {
            stops(ui, app, r, span, cells);
        }
    }
}

/// Where the BIOS had the fans, the lane has a hole, and says why.
fn not_driven(ui: &mut Ui, r: Rect, cells: &[Cell]) {
    let w = ui.p.width("not driven", SMALL);
    let mut i = 0;
    while i < cells.len() {
        let begin = i;
        while i < cells.len() && cells[i].is_not_driven() {
            i += 1;
        }
        let room = (i - begin) as f32;
        if room > 0.0 {
            let hole = rect(r.x + begin as f32, r.y, room, r.h);
            ui.p.fill(hole, 0.0, WHITE.alpha(0.03));
            if room > w + 8.0 {
                ui.p.text(rect(hole.x, r.bottom() - 18.0, room, 14.0), "not driven", SMALL, FAINT, Align::Center);
            }
        }
        i = i.max(begin + 1);
    }
}

/// How long each stop lasted, where there is room for it.
fn stops(ui: &mut Ui, app: &App, r: Rect, span: Span, cells: &[Cell]) {
    let mut i = 0;
    while i < cells.len() {
        let begin = i;
        while i < cells.len() && cells[i].out.1 <= 0.01 {
            i += 1;
        }
        // A stop that touches an edge or a hole began or ended elsewhere.
        let known = |c: &Cell| !c.out.1.is_nan();
        let whole = begin > 0 && i < cells.len() && known(&cells[begin - 1]) && known(&cells[i]);
        let live = i == cells.len() && app.view.end.is_none();
        if i > begin && (whole || live) && !(live && begin == 0) {
            let seconds = (i - begin) as f64 / cells.len() as f64 * (span.to - span.from);
            let text = format!("off {}:{:02}", seconds as u64 / 60, seconds as u64 % 60);
            let room = (i - begin) as f32;
            if room > ui.p.width(&text, SMALL) + 8.0 {
                ui.p.text(rect(r.x + begin as f32, r.bottom() - 18.0, room, 14.0), &text, SMALL, QUIET, Align::Center);
            }
        }
        i = i.max(begin + 1);
    }
}

const MOST_GHZ: f32 = 6.0;

fn clock_lane(ui: &mut Ui, r: Rect, cells: &[Cell], cools: HeatSources) {
    let y = |v: f32| r.bottom() - v.min(MOST_GHZ) / MOST_GHZ * r.h;
    scale_line(ui, r, y(MOST_GHZ), "6 GHz");
    scale_line(ui, r, y(0.0), "0");
    if cools.cpu {
        trace(ui, r, cells.iter().map(|c| (c.cpu, c.cpu)), y, 1.2, WHITE.alpha(0.62), Dash::Solid);
    }
    if cools.gpu {
        trace(ui, r, cells.iter().map(|c| (c.gpu, c.gpu)), y, 1.4, WHITE.alpha(0.62), Dash::Dotted);
    }
}

/// Steps of the time axis, in seconds.
const STEPS: [f64; 18] = [
    10.0,
    30.0,
    60.0,
    120.0,
    300.0,
    600.0,
    900.0,
    1800.0,
    3600.0,
    7200.0,
    10_800.0,
    21_600.0,
    43_200.0,
    86_400.0,
    172_800.0,
    432_000.0,
    604_800.0,
    1_209_600.0,
];

fn time_axis(ui: &mut Ui, span: Span, r: Rect, today: &Civil) {
    let per_label = (span.to - span.from) / f64::from(span.r.w / 78.0);
    let step = STEPS.into_iter().find(|s| *s >= per_label).unwrap_or(STEPS[STEPS.len() - 1]);
    // A view of one day that is not today says which one it is. Any longer view
    // has a midnight with the name of its day.
    let (first, last) = (local(span.from), local(span.to));
    let mut unnamed = is_same_day(&first, &last) && !is_same_day(&first, today);
    for t in grid(span.from, span.to, step, offset) {
        let x = span.x(t);
        ui.p.line(pt(x, span.r.y), pt(x, span.r.bottom()), 1.0, HAIR.fade(0.8), Dash::Solid);
        let c = local(t);
        let midnight = (c.hour, c.minute, c.second) == (0, 0, 0);
        let label = if step >= 86_400.0 || midnight {
            format!("{} {}", weekday(&c), c.day)
        } else if unnamed && x > span.r.x + 12.0 {
            format!("{} {}  {}:{:02}", weekday(&c), c.day, c.hour, c.minute)
        } else if step < 60.0 {
            format!("{}:{:02}:{:02}", c.hour, c.minute, c.second)
        } else {
            format!("{}:{:02}", c.hour, c.minute)
        };
        let place = rect(x - 36.0, r.y + 4.0, 72.0, 14.0);
        if place.x > span.r.x - 24.0 && place.right() < span.r.right() + 14.0 {
            let names_the_day = midnight || std::mem::take(&mut unnamed);
            ui.p.text(place.grow(20.0), &label, AXIS, if names_the_day { BODY } else { QUIET }, Align::Center);
        }
    }
}

/// Seconds that local time is ahead of UTC at a moment.
fn offset(t: f64) -> f64 {
    let c = local(t);
    clock::unix(c.year, c.month, c.day, c.hour, c.minute, c.second) as f64 - t.floor()
}

/// The round moments of local time in a stretch. The clocks can change within
/// it, so each moment is looked up with the offset of its own.
fn grid(from: f64, to: f64, step: f64, offset: impl Fn(f64) -> f64) -> Vec<f64> {
    let first = ((from + offset(from)) / step).floor() as i64;
    let last = ((to + offset(to)) / step).ceil() as i64;
    let mut out: Vec<f64> = (first..=last)
        .map(|n| n as f64 * step)
        .map(|wall| wall - offset(wall - offset(wall)))
        .filter(|t| (from..=to).contains(t))
        .collect();
    out.dedup(); // the hour that a clock change leaves out
    out
}

/// A drag marks a part and zooms into it, with Shift it moves the time; the
/// wheel, and double-click for the way back. Returns the moment under the
/// pointer.
fn hands(ui: &mut Ui, app: &mut App, lanes: Rect, span: Span) -> Option<f64> {
    let id = id("past");
    let t = ui.touch(id, lanes);
    let seconds = app.view.seconds;
    let m = ui.input.mouse?;
    if t.held {
        if ui.key(Key::Escape) {
            ui.mem.let_go();
            app.grip = None;
            return None;
        }
        if let Some(by) = ui.dragged(3.0) {
            let took = span.t(m.x - by.x);
            let begun = if ui.input.shift { Grip::Move(took) } else { Grip::Mark(took, took) };
            match app.grip.unwrap_or(begun) {
                // The moment that the hand took stays under it.
                Grip::Move(held) => {
                    ui.cursor = Cursor::Move;
                    app.grip = Some(Grip::Move(held));
                    app.pan(held - span.t(m.x));
                }
                Grip::Mark(a, _) => {
                    ui.cursor = Cursor::Cross;
                    let b = span.t(m.x.clamp(lanes.x, lanes.right()));
                    app.grip = Some(Grip::Mark(a, b));
                    if t.released {
                        app.grip = None;
                        if (span.x(b) - span.x(a)).abs() >= LEAST_MARK {
                            app.zoom_into(a, b);
                        }
                        ui.soon();
                    }
                }
            }
            return None;
        }
    } else {
        app.grip = None;
    }
    if !t.over {
        return None;
    }
    let at = span.t(m.x);
    if ui.input.wheel != 0.0 {
        if ui.input.ctrl {
            app.zoom(0.8f64.powf(f64::from(ui.input.wheel)), at);
        } else {
            let share = if ui.input.shift { 1.0 } else { 0.1 };
            app.pan(-f64::from(ui.input.wheel) * seconds * share);
        }
        ui.soon();
    }
    if ui.input.double {
        app.zoom_out();
        ui.soon();
    }
    Some(at)
}

fn header(ui: &mut Ui, app: &mut App, mut r: Rect, cells: &[Cell], cools: HeatSources, hover: Option<usize>) {
    let on = RANGES.iter().position(|(_, s)| (*s - app.view.seconds).abs() < 1.0);
    if let Some(i) = ui.choice(r.take_left(300.0), &RANGES.map(|(n, _)| n), on, SMALL) {
        app.show_range(RANGES[i].1);
    }
    if app.is_zoomed() || app.view.end.is_some() {
        r.take_left(8.0);
        let name = if app.is_zoomed() { "Zoom out" } else { "Back to now" };
        if ui.button(r.take_left(92.0), name, Look::Normal) {
            app.zoom_out();
            ui.soon();
        }
    }
    r.take_left(12.0);
    let Some(i) = hover else { return legend(ui, r, cools) };
    let mut words = Vec::new();
    match cells.get(i).filter(|c| !c.is_empty()) {
        None => words.push(("not recorded".into(), QUIET)),
        Some(c) => {
            words.push((format!("average {}", degrees(c.average.1.into())), BODY));
            words.push((format!("now {}", degrees(c.raw.1.into())), QUIET));
            words.push((if c.is_not_driven() { "not driven".into() } else { format!("fan {:.0}%", c.out.1) }, BODY));
            for (on, name, v) in [(cools.cpu, "CPU", c.cpu), (cools.gpu, "GPU", c.gpu)] {
                if on && !v.is_nan() {
                    words.push((format!("{name} {v:.1} GHz"), QUIET));
                }
            }
        }
    }
    for (text, ink) in words.iter().rev() {
        let w = ui.p.width(text, SMALL);
        if r.w < w {
            break;
        }
        ui.p.text(r.take_right(w), text, SMALL, *ink, Align::Left);
        r.take_right(13.0);
    }
}

fn legend(ui: &mut Ui, mut r: Rect, cools: HeatSources) {
    let mut names = vec![("average", 1.8, STRONG, Dash::Solid), ("now", 1.0, WHITE.alpha(0.4), Dash::Solid)];
    if cools.cpu {
        names.push(("CPU clock", 1.2, WHITE.alpha(0.62), Dash::Solid));
    }
    if cools.gpu {
        names.push(("GPU clock", 1.6, WHITE.alpha(0.62), Dash::Dotted));
    }
    for (name, width, ink, dash) in names.into_iter().rev() {
        let w = ui.p.width(name, SMALL);
        if r.w < w + 34.0 {
            break;
        }
        ui.p.text(r.take_right(w), name, SMALL, QUIET, Align::Left);
        let sample = r.take_right(24.0);
        ui.p.line(pt(sample.x, sample.mid_y()), pt(sample.x + 17.0, sample.mid_y()), width, ink, dash);
        r.take_right(12.0);
    }
}

/// What the journal says about the moment under the pointer.
fn events(ui: &mut Ui, app: &App, span: Span, x: f32, r: Rect) {
    let reach = (span.to - span.from) / f64::from(span.r.w) * 5.0;
    let t = span.t(x);
    let name = app.config().map(|c| c.name.clone());
    let near =
        |e: &&(u64, fan_core::journal::Event)| (e.1.t - t).abs() < reach && (e.1.channel.is_none() || e.1.channel == name);
    let lines: Vec<String> = app.journal.iter().filter(near).take(4).map(|(_, e)| e.text.clone()).collect();
    if lines.is_empty() {
        return;
    }
    let w = lines.iter().map(|l| ui.p.width(l, SMALL)).fold(0.0, f32::max) + 20.0;
    let h = lines.len() as f32 * 17.0 + 10.0;
    let left = if x + w + 10.0 < span.r.right() { x + 10.0 } else { x - w - 10.0 };
    let plate = rect(left, r.y + 4.0, w, h);
    ui.p.fill(plate, 6.0, RAISED);
    ui.p.stroke(plate, 6.0, 1.0, WHITE.alpha(0.14));
    for (i, line) in lines.iter().enumerate() {
        ui.p.text(rect(plate.x + 10.0, plate.y + 5.0 + 17.0 * i as f32, w, 17.0), line, SMALL, BODY, Align::Left);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_begin_at_midnight_on_both_sides_of_a_clock_change() {
        // Warsaw, 2027-03-28 01:00 UTC: from one hour ahead to two.
        let change = clock::unix(2027, 3, 28, 1, 0, 0) as f64;
        let offset = |t: f64| if t < change { 3600.0 } else { 7200.0 };
        let days = grid(change - 2.0 * 86_400.0, change + 2.0 * 86_400.0, 86_400.0, offset);
        let hours: Vec<u8> = days.iter().map(|t| clock::civil(*t as i64).hour).collect();
        assert_eq!(hours, [23, 23, 22, 22], "midnight in UTC, before and after");
        let step = grid(change - 7200.0, change + 7200.0, 3600.0, offset);
        assert!(step.windows(2).all(|w| w[1] - w[0] == 3600.0), "{step:?}");
    }

    #[test]
    fn a_zoom_glides_from_one_stretch_to_the_other() {
        use crate::ui::testing::step;
        let mut a = App::new(1e9);
        a.show_range(2_592_000.0);
        let mut m = crate::ui::Memory::default();
        let mut look = |a: &App, now| {
            step(&mut m, crate::ui::Input { now, ..Default::default() }, |ui| (gliding(ui, a), ui.again.is_some())).0
        };
        let whole = a.stretch();
        assert_eq!(look(&a, 0.0), (whole, false));
        for (begin, change) in [(1.0, true), (3.0, false)] {
            let before = look(&a, begin).0;
            if change {
                a.zoom_into(1e9 - 900_000.0, 1e9 - 896_400.0);
            } else {
                a.zoom_out();
            }
            let goal = a.stretch();
            let (outer, inner) = if change { (before, goal) } else { (goal, before) };
            let mut last = before;
            for i in 1..60 {
                let (at, moves) = look(&a, begin + f64::from(i) * 0.016);
                assert!(at.0 >= outer.0 - 1e-3 && at.1 <= outer.1 + 1e-3, "never beyond the wider one");
                assert!(at.0 <= inner.0 + 1e-3 && at.1 >= inner.1 - 1e-3, "the marked part is always on it");
                assert!(((at.1 - at.0) <= (last.1 - last.0) + 1e-3) == change || !moves, "only one way");
                last = at;
            }
            assert_eq!((last, look(&a, begin + 1.0)), (goal, (goal, false)), "it arrives, and rests");
        }
    }
}
