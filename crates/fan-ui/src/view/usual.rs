//! What the PC usually does at each temperature, on the axis of the curve: how
//! long the average stays there, and how fast the CPU and the GPU run then.

use fan_core::proto::Status;
use fan_core::HeatSources;

use super::curve::{Plot, COLD, WARM};
use super::parts::plate;
use crate::app::App;
use crate::paint::*;
use crate::theme::*;
use crate::ui::{id, Ui};
use crate::work::{Answer, Degree};

/// A part of the PC with a clock. Each has a lane of its own.
struct Part {
    name: &'static str,
    /// As fast as such a part gets; its lane is so tall.
    most_ghz: f32,
    cooled: fn(HeatSources) -> bool,
    usual: fn(&Degree) -> f32,
    now: fn(&Status) -> Option<f64>,
}

const PARTS: [Part; 2] = [
    Part { name: "CPU", most_ghz: 6.0, cooled: |c| c.cpu, usual: |d| d.cpu, now: |s| s.cpu_ghz },
    Part { name: "GPU", most_ghz: 3.4, cooled: |c| c.gpu, usual: |d| d.gpu, now: |s| s.gpu_ghz },
];

/// Pixels. One scale for both lanes: the same height is the same speed.
const PER_GHZ: f32 = 5.0;
/// Above each lane. Points of the curve reach down into the first one.
const GAP: f32 = 9.0;

/// The last days of this channel, once they are enough to say "usually".
fn week(app: &App) -> Option<&Answer> {
    app.preview.as_ref().filter(|a| a.channel == app.channel && a.hours >= 1.0)
}

/// The parts that the fans of this channel cool, as in the history: the CPU
/// cooler has the CPU, the GPU fans the GPU, the case fans both. A part whose
/// clock is not known has no lane, like the GPU of a PC without an NVIDIA card.
fn parts(app: &App) -> Vec<&'static Part> {
    let recorded = |p: &Part| week(app).is_some_and(|a| a.usual.iter().any(|d| !(p.usual)(d).is_nan()));
    let Some(cools) = app.config().map(|c| c.heat_sources()) else { return Vec::new() };
    PARTS.iter().filter(|p| (p.cooled)(cools) && ((p.now)(&app.status).is_some() || recorded(p))).collect()
}

/// The room that the lanes need below the plot.
pub fn height(app: &App) -> f32 {
    parts(app).iter().map(|p| GAP + p.most_ghz * PER_GHZ).sum()
}

/// The bar of a whole degree between two heights.
fn bar(plot: Plot, degree: usize, top: f32, bottom: f32) -> Rect {
    let (from, to) = (plot.x(degree as f32 - 0.5).max(plot.r.x), plot.x(degree as f32 + 0.5).min(plot.r.right()));
    rect(from + 0.5, top, to - from - 1.0, bottom - top)
}

/// `lanes` is the room below the plot, `at` the temperature that the pointer
/// or the hand is at.
pub fn draw(ui: &mut Ui, app: &App, plot: Plot, lanes: Rect, at: Option<f64>) {
    let at = at.map(|t| t.round() as usize);
    let parts = parts(app);
    let mut rest = lanes;
    for part in &parts {
        rest.take_top(GAP);
        lane(ui, app, plot, rest.take_top(part.most_ghz * PER_GHZ), part, at);
    }
    let Some(a) = week(app) else { return };
    // Where the average has been: the taller, the longer. It lies under the
    // curve like sediment. The square root, so that a rare hot hour is still
    // seen.
    let most = a.usual.iter().map(|d| d.share).fold(0.0, f32::max);
    let tall = |share: f32| if most > 0.0 { (share / most).sqrt() * plot.r.h * 0.24 } else { 0.0 };
    for degree in COLD as usize..=WARM as usize {
        let share = a.usual[degree].share;
        if share > 0.0 {
            let bar = bar(plot, degree, plot.r.bottom() - tall(share), plot.r.bottom());
            ui.p.fill(bar, 1.5, WHITE.alpha(if at == Some(degree) { 0.26 } else { 0.105 }));
        }
    }
    if let Some(degree) = at.filter(|d| a.usual.get(*d).is_some_and(|d| d.share > 0.0)) {
        // The whole column answers, and the tip comes up below the axis.
        let top = plot.r.bottom() - tall(a.usual[degree].share).max(10.0);
        let column = bar(plot, degree, top, lanes.bottom() + 20.0).grow(0.5);
        ui.tip(id(("usual", degree)), column, &in_words(a, degree, &parts));
    }
}

/// How fast a part runs at each temperature, and its speed now.
fn lane(ui: &mut Ui, app: &App, plot: Plot, r: Rect, part: &Part, at: Option<usize>) {
    let r = rect(plot.r.x, r.y, plot.r.w, r.h);
    ui.p.line(pt(r.x, r.bottom()), pt(r.right(), r.bottom()), 1.0, HAIR, Dash::Solid);
    let name = rect(r.x - 34.0, r.y, 26.0, r.h);
    ui.p.text(name, part.name, AXIS, QUIET, Align::Right);
    let tip = format!("How fast the {} ran at each temperature, on average. At the right: its speed now.", part.name);
    ui.tip(id(("lane", part.name)), name, &tip);
    let usual = |degree: usize| week(app).and_then(|a| a.usual.get(degree)).map_or(f32::NAN, part.usual);
    for degree in COLD as usize..=WARM as usize {
        let ghz = usual(degree);
        if !ghz.is_nan() {
            let bar = bar(plot, degree, r.bottom() - (ghz * PER_GHZ).min(r.h), r.bottom());
            let on = at == Some(degree);
            ui.p.fill(bar, 1.5, WHITE.alpha(if on { 0.26 } else { 0.105 }));
            ui.p.fill(rect(bar.x, bar.y, bar.w, 1.5), 0.7, WHITE.alpha(if on { 0.9 } else { 0.42 }));
        }
    }
    let told = at.filter(|d| !usual(*d).is_nan()).map(|d| (plot.x(d as f32), usual(d)));
    // The speed at the pointer takes the place of the one now, where they meet.
    if let Some(now) = (part.now)(&app.status).filter(|_| told.is_none_or(|(x, _)| x < r.right() - 90.0)) {
        let text = format!("now {now:.1} GHz");
        let w = ui.p.width(&text, SMALL) + 10.0;
        let place = rect(r.right() - w, r.mid_y() - 8.0, w, 16.0);
        // On a hot machine there are bars behind it.
        ui.p.fill(place, 3.0, CARD.alpha(0.88));
        ui.p.text(place, &text, SMALL, BODY, Align::Center);
    }
    if let Some((x, ghz)) = told {
        let (place, side) = if x < r.right() - 150.0 { (x + 8.0, Align::Left) } else { (x - 8.0, Align::Right) };
        plate(ui, pt(place, r.mid_y()), side, &format!("{ghz:.1} GHz"), STRONG);
    }
}

fn in_words(a: &Answer, degree: usize, parts: &[&Part]) -> String {
    let d = &a.usual[degree];
    let days = a.days.round().max(1.0);
    let share = if d.share < 0.01 { "less than 1%".into() } else { format!("{:.0}%", d.share * 100.0) };
    let span = if days < 2.0 { "day".into() } else { format!("{days:.0} days") };
    let speeds: Vec<(&str, f32)> = parts.iter().map(|p| (p.name, (p.usual)(d))).filter(|(_, ghz)| !ghz.is_nan()).collect();
    let ran = match speeds[..] {
        [] if parts.is_empty() => String::new(),
        [] => " How fast the PC ran at that temperature is not recorded yet.".into(),
        [(part, ghz)] => format!(" At that temperature the {part} ran at {ghz:.1} GHz on average."),
        [(a, x), (b, y), ..] => {
            format!(" At that temperature the {a} ran at {x:.1} GHz and the {b} at {y:.1} GHz on average.")
        }
    };
    format!("The average was at {degree}° for {share} of the last {span}.{ran}")
}
