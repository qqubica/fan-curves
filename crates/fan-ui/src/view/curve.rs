//! The curve, and the machine on it: where the temperature is, where it has
//! been in the last week, and which steps it never reached.

use fan_core::{journal, ChannelConfig, CurvePoint, FanCurve, OutputReason};

use super::parts::{number, plate};
use crate::app::App;
use crate::paint::*;
use crate::theme::*;
use crate::ui::{id, Cursor, Id, Key, Ui};

const COLD: f32 = 20.0;
const WARM: f32 = 100.0;
/// So near counts as on the point.
const REACH: f32 = 15.0;
const MOST_POINTS: usize = 12;
const LEAST_POINTS: usize = 2;

#[derive(Clone, Copy)]
struct Plot {
    r: Rect,
}

impl Plot {
    fn x(&self, temp: f32) -> f32 {
        self.r.x + (temp - COLD) / (WARM - COLD) * self.r.w
    }

    fn y(&self, percent: f32) -> f32 {
        self.r.bottom() - percent / 100.0 * self.r.h
    }

    fn at(&self, temp: f64, percent: f64) -> Point {
        pt(self.x(temp as f32), self.y(percent as f32))
    }

    fn temp(&self, x: f32) -> f64 {
        f64::from(COLD + (x - self.r.x) / self.r.w * (WARM - COLD))
    }

    fn percent(&self, y: f32) -> f64 {
        f64::from((self.r.bottom() - y) / self.r.h * 100.0)
    }
}

fn point_id(channel: usize, i: usize) -> Id {
    id(("point", channel, i))
}

pub fn draw(ui: &mut Ui, app: &mut App, mut r: Rect) {
    let scale = r.take_left(34.0);
    let axis = r.take_bottom(20.0);
    let plot = Plot { r: rect(r.x, r.y + 6.0, r.w - 2.0, r.h - 6.0) };
    grid(ui, plot, scale, axis);
    let Some(ch) = app.config().cloned() else { return };
    usual(ui, app, plot);
    let peak = app.preview.as_ref().filter(|a| a.channel == app.channel && a.hours >= 24.0).map(|a| a.peak);
    if let Some(old) = app.draft.as_ref().and(app.profile.channels.get(app.channel)) {
        if old.points != ch.points {
            let line = staircase(plot, |t| FanCurve::new(&old.points).evaluate(t), &old.points);
            ui.p.polyline(&line, 1.2, FAINT, Dash::Dashed);
        }
    }
    line(ui, app, plot, &ch, peak);
    let busy = points(ui, app, plot, &ch, peak);
    machine(ui, app, plot);
    if !busy {
        crosshair(ui, app, plot);
    }
    why(ui, app, plot);
}

fn grid(ui: &mut Ui, plot: Plot, scale: Rect, axis: Rect) {
    for percent in [0, 25, 50, 75, 100] {
        let y = plot.y(percent as f32);
        ui.p.line(pt(plot.r.x, y), pt(plot.r.right(), y), 1.0, HAIR, Dash::Solid);
        let label = rect(scale.x, y - 8.0, scale.w - 8.0, 16.0);
        ui.p.text(label, &format!("{percent}%"), AXIS, QUIET, Align::Right);
    }
    for temp in (20..=100).step_by(10) {
        let x = plot.x(temp as f32);
        ui.p.line(pt(x, plot.r.y), pt(x, plot.r.bottom()), 1.0, HAIR.fade(0.7), Dash::Solid);
        let align = match temp {
            20 => Align::Left,
            100 => Align::Right,
            _ => Align::Center,
        };
        let label = match align {
            Align::Left => rect(x, axis.y + 5.0, 40.0, 14.0),
            Align::Right => rect(x - 40.0, axis.y + 5.0, 40.0, 14.0),
            Align::Center => rect(x - 20.0, axis.y + 5.0, 40.0, 14.0),
        };
        ui.p.text(label, &format!("{temp}°"), AXIS, QUIET, align);
    }
}

/// Where the average has been: the taller, the longer. It lies under the
/// curve like sediment.
fn usual(ui: &mut Ui, app: &App, plot: Plot) {
    let Some(a) = app.preview.as_ref().filter(|a| a.channel == app.channel && a.hours >= 1.0) else { return };
    let most = a.usual.iter().copied().fold(0.0, f32::max);
    if most <= 0.0 {
        return;
    }
    let tall = plot.r.h * 0.24;
    let w = plot.r.w / (WARM - COLD);
    let mut told = None;
    for temp in COLD as usize..=WARM as usize {
        let share = a.usual[temp];
        if share <= 0.0 {
            continue;
        }
        // The square root, so that a rare hot hour is still seen.
        let h = (share / most).sqrt() * tall;
        let x = plot.x(temp as f32 - 0.5).max(plot.r.x);
        let bar = rect(x + 0.5, plot.r.bottom() - h, w - 1.0, h);
        let over = ui.over(rect(x, plot.r.bottom() - h.max(10.0), w, h.max(10.0)));
        ui.p.fill(bar, 1.5, WHITE.alpha(if over { 0.26 } else { 0.105 }));
        if over {
            told = Some((temp, share, bar));
        }
    }
    if let Some((temp, share, bar)) = told {
        let days = a.days.round().max(1.0);
        let share = if share < 0.01 { "less than 1%".into() } else { format!("{:.0}%", share * 100.0) };
        let tip = format!(
            "The average was at {temp}° for {share} of the last {}.",
            if days < 2.0 { "day".into() } else { format!("{days:.0} days") }
        );
        ui.tip(id(("usual", temp)), bar, &tip);
    }
}

/// The corners of a staircase that `level` describes, with a corner at each
/// of the points.
fn staircase(plot: Plot, level: impl Fn(f64) -> f64, points: &[CurvePoint]) -> Vec<Point> {
    let mut out = vec![plot.at(COLD.into(), level(COLD.into()))];
    for p in points.iter().filter(|p| p.temp_c > f64::from(COLD)) {
        let before = out.last().map_or(0.0, |l| l.y);
        let x = plot.x(p.temp_c as f32);
        out.push(pt(x, before));
        out.push(pt(x, plot.y(level(p.temp_c) as f32)));
    }
    let last = out.last().map_or(0.0, |l| l.y);
    out.push(pt(plot.r.right(), last));
    out
}

fn line(ui: &mut Ui, app: &App, plot: Plot, ch: &ChannelConfig, peak: Option<f32>) {
    let curve = FanCurve::new(&ch.points);
    let p = app.shown();
    let least = app
        .inventory
        .controls
        .iter()
        .filter(|c| ch.control_ids.contains(&c.id))
        .filter_map(|c| c.min_percent)
        .fold(0.0, f64::max);
    let snap = if p.zero_snap_enabled { p.zero_snap_percent } else { 0.0 };
    let floor = if p.safety_floor_enabled { ch.min_percent } else { 0.0 };
    // What the fans make of a level of the curve.
    let real = |t: f64| {
        let level = curve.evaluate(t);
        let level = if level < snap { 0.0 } else { level }.max(floor);
        if level > 0.0 {
            level.max(least)
        } else {
            0.0
        }
    };
    let drawn = staircase(plot, |t| curve.evaluate(t), curve.points());
    let truth = staircase(plot, real, curve.points());
    let mut area = truth.clone();
    area.push(pt(plot.r.right(), plot.r.bottom()));
    area.push(pt(plot.r.x, plot.r.bottom()));
    ui.p.polygon(&area, Fill::Down(WHITE.alpha(0.075), plot.r.y, WHITE.alpha(0.012), plot.r.bottom()));
    if drawn != truth {
        ui.p.polyline(&drawn, 1.2, WHITE.alpha(0.34), Dash::Dotted);
    }
    // Beyond what the last week has seen, the curve is a reserve.
    let edge = peak.map_or(plot.r.right(), |peak| plot.x((peak + 1.0).clamp(COLD, WARM)));
    let (near, far) = split(&truth, edge);
    ui.p.polyline(&far, 1.6, WHITE.alpha(0.30), Dash::Solid);
    ui.p.polyline(&near, 2.0, STRONG, Dash::Solid);
    if let Some(peak) = peak {
        let days = app.preview.as_ref().map_or(1.0, |a| a.days.round().max(1.0));
        let since = if days < 2.0 { "a day".into() } else { format!("{days:.0} days") };
        let text = format!("not reached in {since}, highest {peak:.0}°");
        let room = plot.r.right() - edge;
        if room > ui.p.width(&text, SMALL) + 24.0 {
            ui.p.line(pt(edge, plot.r.bottom() - 22.0), pt(edge, plot.r.bottom()), 1.0, WHITE.alpha(0.3), Dash::Solid);
            ui.p.text(rect(edge + 8.0, plot.r.bottom() - 24.0, room - 8.0, 16.0), &text, SMALL, QUIET, Align::Left);
        }
    }
}

/// Cut a line that runs from left to right in two.
fn split(points: &[Point], x: f32) -> (Vec<Point>, Vec<Point>) {
    let i = points.partition_point(|p| p.x <= x);
    if i == 0 || i == points.len() {
        return if i == 0 { (Vec::new(), points.to_vec()) } else { (points.to_vec(), Vec::new()) };
    }
    let (a, b) = (points[i - 1], points[i]);
    let cut = pt(x, a.y + (b.y - a.y) * (x - a.x) / (b.x - a.x).max(0.001));
    let mut near = points[..i].to_vec();
    near.push(cut);
    let mut far = vec![cut];
    far.extend_from_slice(&points[i..]);
    (near, far)
}

/// The points and their editing. Returns whether a hand or the pointer is on
/// one of them.
fn points(ui: &mut Ui, app: &mut App, plot: Plot, ch: &ChannelConfig, peak: Option<f32>) -> bool {
    let places: Vec<Point> = ch.points.iter().map(|p| plot.at(p.temp_c, p.percent)).collect();
    let far = |a: Point, b: Point| (a.x - b.x).hypot(a.y - b.y);
    let near = ui.input.mouse.and_then(|m| {
        let by = |a: &usize, b: &usize| far(places[*a], m).total_cmp(&far(places[*b], m));
        (0..places.len()).filter(|i| far(places[*i], m) < REACH).min_by(by)
    });
    let mut busy = false;
    for (i, place) in places.iter().enumerate() {
        let id = point_id(app.channel, i);
        // Points can lie close together; only the nearest answers.
        let r = if near == Some(i) || ui.held(id) { rect(place.x, place.y, 0.0, 0.0).grow(REACH) } else { Rect::default() };
        let t = ui.touch(id, r);
        let on = t.over || t.held || t.focused;
        busy |= on;
        if t.held {
            if let Some(by) = ui.dragged(3.0) {
                move_point(app, i, by, plot, t.released);
            }
        } else if t.over && ui.input.right_pressed {
            remove_point(app, i);
        } else if t.focused {
            keys(ui, app, i, ch);
        }
        let grow = ui.motion(id, f32::from(u8::from(on)), 0.12);
        if on {
            ui.cursor = Cursor::Move;
            ui.p.disc(*place, 12.0, WHITE.alpha(0.10 * grow));
        }
        let far = peak.is_some_and(|peak| ch.points[i].temp_c as f32 > peak + 1.0);
        ui.p.disc(*place, 5.4 + 1.2 * grow, CARD);
        ui.p.disc(*place, 3.6 + 1.6 * grow, if far { WHITE.alpha(0.42 + 0.52 * grow) } else { STRONG });
        if t.focused {
            ui.p.ring(*place, 10.0, 1.5, WHITE.alpha(0.8));
        }
    }
    // Labels last, over everything.
    if let Some(i) = (0..places.len()).find(|i| ui.held(point_id(app.channel, *i))).or(near) {
        if let Some(p) = app.config().and_then(|c| c.points.get(i)).copied() {
            let place = plot.at(p.temp_c, p.percent);
            let text = format!("from {}° at {}%", number(p.temp_c), number(p.percent));
            let w = ui.p.width(&text, VALUE) + 20.0;
            let x = (place.x - w / 2.0).clamp(plot.r.x, plot.r.right() - w);
            let y = if place.y - 40.0 > plot.r.y { place.y - 40.0 } else { place.y + 16.0 };
            let r = rect(x, y, w, 24.0);
            ui.p.fill(r, 6.0, RAISED);
            ui.p.stroke(r, 6.0, 1.0, WHITE.alpha(0.18));
            ui.p.text(r, &text, VALUE, STRONG, Align::Center);
        }
    }
    busy
}

/// Whole degrees and whole percent, at least a degree from the neighbours.
fn place_between(points: &[CurvePoint], i: usize, temp: f64, percent: f64) -> CurvePoint {
    let low = if i > 0 { points[i - 1].temp_c + 1.0 } else { f64::from(COLD) };
    let high = points.get(i + 1).map_or(f64::from(WARM), |p| p.temp_c - 1.0);
    CurvePoint::new(temp.round().clamp(low.min(high), high.max(low)), percent.round().clamp(0.0, 100.0))
}

fn move_point(app: &mut App, i: usize, by: Point, plot: Plot, done: bool) {
    // From where it was when the hand took it, so it does not jump.
    let Some(ch) = app.profile.channels.get(app.channel) else { return };
    let Some(from) = ch.points.get(i).copied() else { return };
    let temp = from.temp_c + plot.temp(plot.r.x + by.x) - f64::from(COLD);
    let percent = from.percent + plot.percent(plot.r.bottom() + by.y);
    let to = place_between(&ch.points, i, temp, percent);
    app.edit_channel(done, |ch| ch.points[i] = to);
}

fn remove_point(app: &mut App, i: usize) {
    let n = app.config().map_or(0, |c| c.points.len());
    if n > LEAST_POINTS {
        app.edit_channel(true, |ch| {
            ch.points.remove(i);
        });
    } else {
        app.say("A curve needs two steps.".into());
    }
}

fn add_point(app: &mut App, temp: f64, percent: f64) {
    let Some(ch) = app.config() else { return };
    let (temp, percent) = (temp.round().clamp(COLD.into(), WARM.into()), percent.round().clamp(0.0, 100.0));
    if ch.points.len() >= MOST_POINTS {
        app.say(format!("A curve has {MOST_POINTS} steps at most."));
    } else if ch.points.iter().all(|p| (p.temp_c - temp).abs() >= 1.0) {
        app.edit_channel(true, |ch| {
            ch.points.push(CurvePoint::new(temp, percent));
            ch.points.sort_by(|a, b| a.temp_c.total_cmp(&b.temp_c));
        });
    }
}

fn keys(ui: &mut Ui, app: &mut App, i: usize, ch: &ChannelConfig) {
    let step = if ui.input.shift { 5.0 } else { 1.0 };
    let (mut temp, mut percent) = (ch.points[i].temp_c, ch.points[i].percent);
    for key in &ui.input.keys {
        match key {
            Key::Left => temp -= step,
            Key::Right => temp += step,
            Key::Up => percent += step,
            Key::Down => percent -= step,
            Key::Delete => return remove_point(app, i),
            _ => {}
        }
    }
    let to = place_between(&ch.points, i, temp, percent);
    if to != ch.points[i] {
        app.edit_channel(true, |ch| ch.points[i] = to);
    }
}

/// The machine now: the averaged temperature and the speed it runs at, and
/// the unaveraged temperature as a line.
fn machine(ui: &mut Ui, app: &App, plot: Plot) {
    let Some(s) = app.state() else { return };
    if let Some(raw) = s.raw_temp {
        let x = plot.x((raw as f32).clamp(COLD, WARM));
        ui.p.line(pt(x, plot.r.y), pt(x, plot.r.bottom()), 1.2, HEAT.alpha(0.5), Dash::Dashed);
        let w = ui.p.width("now", SMALL) + 6.0;
        // On the side where the top of the curve is not.
        let taken = |p: &CurvePoint| p.percent > 88.0 && (x - 6.0..x + w + 12.0).contains(&plot.x(p.temp_c as f32));
        let left = x > plot.r.right() - 60.0 || app.config().is_some_and(|c| c.points.iter().any(taken));
        let label = rect(if left { x - w - 3.0 } else { x + 3.0 }, plot.r.y - 2.0, w, 14.0);
        // The curve can pass behind it.
        ui.p.fill(label, 3.0, CARD.alpha(0.88));
        ui.p.text(label, "now", SMALL, HEAT.alpha(0.85), Align::Center);
    }
    if s.effective_temp.is_nan() {
        return;
    }
    let place = |temp: f64, percent: f64| plot.at(temp.clamp(COLD.into(), WARM.into()), percent);
    // The way it came in the last two minutes.
    let trail: Vec<Point> = app.trail(60.0).into_iter().map(|(t, p)| place(t, p)).collect();
    ui.p.polyline(&trail, 1.6, HEAT.alpha(0.28), Dash::Solid);
    let c = place(s.effective_temp, s.output_percent);
    ui.p.disc(c, 12.0, HEAT.alpha(0.13));
    ui.p.disc(c, 6.8, CARD);
    ui.p.disc(c, 5.0, HEAT);
}

fn crosshair(ui: &mut Ui, app: &mut App, plot: Plot) {
    let id = id("plot");
    let t = ui.touch(id, plot.r);
    let Some(m) = ui.input.mouse.filter(|_| t.over) else { return };
    let (temp, percent) = (plot.temp(m.x), plot.percent(m.y));
    if ui.input.double {
        add_point(app, temp, percent);
    }
    ui.cursor = Cursor::Cross;
    ui.p.line(pt(m.x, plot.r.y), pt(m.x, plot.r.bottom()), 1.0, WHITE.alpha(0.22), Dash::Solid);
    ui.p.line(pt(plot.r.x, m.y), pt(plot.r.right(), m.y), 1.0, WHITE.alpha(0.22), Dash::Solid);
    plate(ui, pt(m.x, plot.r.bottom() + 12.0), Align::Center, &format!("{temp:.0}°"), STRONG);
    plate(ui, pt(plot.r.x - 3.0, m.y), Align::Right, &format!("{percent:.0}%"), STRONG);
}

/// Whether the pointer was over the curve in the last step.
pub fn is_under_pointer(ui: &Ui) -> bool {
    ui.was_over(id("plot"))
}

/// Why the speed is not simply what the curve asks.
fn why(ui: &mut Ui, app: &App, plot: Plot) {
    let Some(s) = app.state().filter(|s| s.reason != OutputReason::None) else { return };
    let Some(text) = why_text(s, app) else { return };
    let w = ui.p.width(&text, TEXT) + 22.0;
    let r = rect(plot.r.x + 10.0, plot.r.y + 24.0, w.min(plot.r.w - 20.0), 26.0);
    ui.p.fill(r, 6.0, RAISED.alpha(0.92));
    ui.p.text(r.inset(11.0, 0.0), &text, TEXT, BODY, Align::Left);
}

/// The journal's words, with the numbers of the settings behind them.
fn why_text(s: &fan_core::ChannelStatus, app: &App) -> Option<String> {
    let ch = app.config()?;
    let out = s.output_percent;
    Some(match s.reason {
        OutputReason::RampUp => {
            format!("Ramping up to {:.0}%, {}% a second", s.target_percent, number(ch.slew_up_percent_per_sec))
        }
        OutputReason::RampDown => {
            format!("Ramping down to {:.0}%, {}% a second", s.target_percent, number(ch.slew_down_percent_per_sec))
        }
        OutputReason::Hysteresis => {
            format!("Holding {out:.0}%: the average is not yet {}° below the step", number(ch.hysteresis_c))
        }
        OutputReason::StepDownHold | OutputReason::StepDownDepth => format!("Holding {out:.0}%: {}", journal::why(s)?),
        _ => {
            let why = journal::why(s)?;
            let mut c = why.chars();
            c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLOT: Plot = Plot { r: rect(100.0, 100.0, 800.0, 200.0) };

    #[test]
    fn the_plot_maps_both_ways() {
        let p = PLOT.at(62.0, 40.0);
        assert_eq!((p.x, p.y), (520.0, 220.0));
        assert!((PLOT.temp(p.x) - 62.0).abs() < 1e-4 && (PLOT.percent(p.y) - 40.0).abs() < 1e-4);
    }

    #[test]
    fn a_staircase_has_flat_steps() {
        let points = [CurvePoint::new(20.0, 0.0), CurvePoint::new(60.0, 50.0)];
        let line = staircase(PLOT, |t| FanCurve::new(&points).evaluate(t), &points);
        assert_eq!(line, [pt(100.0, 300.0), pt(500.0, 300.0), pt(500.0, 200.0), pt(900.0, 200.0)]);
        let (near, far) = split(&line, 300.0);
        assert_eq!((near.last(), far.first()), (Some(&pt(300.0, 300.0)), Some(&pt(300.0, 300.0))));
        assert_eq!(split(&line, 1000.0).1, []);
        assert_eq!(split(&line, 0.0).0, []);
    }

    #[test]
    fn a_point_stays_between_its_neighbours() {
        let p = [CurvePoint::new(20.0, 0.0), CurvePoint::new(50.0, 20.0), CurvePoint::new(60.0, 40.0)];
        assert_eq!(place_between(&p, 1, 75.4, 33.3), CurvePoint::new(59.0, 33.0));
        assert_eq!(place_between(&p, 1, -5.0, 133.0), CurvePoint::new(21.0, 100.0));
        assert_eq!(place_between(&p, 0, 5.0, 0.0), CurvePoint::new(20.0, 0.0));
        assert_eq!(place_between(&p, 2, 180.0, 0.0).temp_c, 100.0);
    }
}
