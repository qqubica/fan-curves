//! The middle: one channel, from its fans down to its past.

use fan_core::whatif::Stats;

use super::parts::{self, number};
use super::{curve, past};
use crate::app::App;
use crate::paint::*;
use crate::theme::*;
use crate::ui::{id, Ui};

pub fn draw(ui: &mut Ui, app: &mut App, mut r: Rect) {
    let mut head = r.take_top(32.0);
    let steps = head.take_right(64.0);
    let names: Vec<String> = app.shown().channels.iter().map(|c| c.name.clone()).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let bar = rect(head.x, head.y, (names.len() as f32 * 122.0).min(head.w - 12.0), head.h);
    if let Some(i) = ui.choice(bar, &names, Some(app.channel), NAME) {
        app.select(i);
    }
    // A fan that stands still must be seen from every channel.
    for (i, name) in names.iter().enumerate() {
        let Some(fan) = stands(app, i) else { continue };
        let tab = rect(bar.x + bar.w / names.len() as f32 * i as f32, bar.y, bar.w / names.len() as f32, bar.h);
        let edge = tab.mid_x() + ui.p.width(name, NAME) / 2.0;
        ui.p.disc(pt((edge + 8.0).min(tab.right() - 7.0), tab.mid_y() - 5.0), 2.8, STRONG);
        ui.tip(id(("tab", i)), tab, &format!("{fan} gets power and does not turn."));
    }
    let (back, forth) = app.can_undo();
    let (mut a, mut b) = (steps, steps);
    if parts::icon(ui, a.take_left(32.0), "undo", back, "Undo (Ctrl+Z)", |ui, c, ink| parts::turn_arrow(ui, c, ink, -1.0)) {
        app.undo();
    }
    if parts::icon(ui, b.take_right(32.0), "redo", forth, "Redo (Ctrl+Y)", |ui, c, ink| parts::turn_arrow(ui, c, ink, 1.0)) {
        app.redo();
    }

    // The help is where the eye is not, and only while it can be used.
    if curve::is_under_pointer(ui) {
        let place = rect(bar.right() + 10.0, head.y, head.right() - bar.right() - 14.0, head.h);
        ui.p.text(place, "Drag a point; double-click adds, right-click removes", SMALL, QUIET, Align::Right);
    }

    r.take_top(14.0);
    fans(ui, app, r.take_top(36.0));
    r.take_top(10.0);
    let below = if app.developer { 296.0 } else { 240.0 };
    let mut bottom = r.take_bottom(below);
    let stats_row = r.take_bottom(50.0);
    r.take_bottom(10.0);
    curve::draw(ui, app, r);
    stats(ui, app, stats_row);
    bottom.take_top(16.0);
    past::draw(ui, app, bottom);
}

/// The first fan of a channel that gets power and does not turn.
fn stands(app: &App, channel: usize) -> Option<String> {
    let i = app.status.channels.get(channel)?.stuck.iter().position(|s| *s)?;
    app.shown().channels.get(channel)?.control_ids.get(i).map(|fan| app.fan_name(fan).to_string())
}

/// Every fan of the channel with its own speed: one that stands still must
/// not hide behind the others.
fn fans(ui: &mut Ui, app: &App, r: Rect) {
    let Some(ch) = app.config() else { return };
    if ch.control_ids.is_empty() {
        let text = "This channel has no fan yet. Developer mode, “Fans”, has the list.";
        ui.p.text(r, text, TEXT, QUIET, Align::Left);
        return;
    }
    let state = app.state();
    let n = ch.control_ids.len();
    let w = (r.w / n as f32).min(176.0);
    for (i, fan) in ch.control_ids.iter().enumerate() {
        let mut cell = rect(r.x + w * i as f32, r.y, w - 10.0, r.h);
        let rpm = state.and_then(|s| s.rpms.get(i).copied().flatten());
        let stuck = state.is_some_and(|s| s.stuck.get(i).copied().unwrap_or(false));
        let driven = state.is_some_and(|s| s.applied && s.output_percent > 0.01);
        let info = app.inventory.controls.iter().find(|c| c.id == *fan);
        let floor = info.and_then(|c| c.tach_floor_rpm);
        let (speed, ink) = match rpm {
            _ if stuck => ("stands still".to_string(), STRONG),
            None if app.inventory.ok && info.is_none() => ("not found".into(), QUIET),
            None => ("–".into(), QUIET),
            Some(v) if v > 0.0 => (format!("{v:.0}"), STRONG),
            // Driven, but too slow for the tachometer.
            Some(_) => match floor {
                Some(f) if driven => (format!("below {f:.0}"), BODY),
                _ => ("0".into(), QUIET),
            },
        };
        let turning = rpm.is_some_and(|v| v > 0.0) || (driven && floor.is_some() && !stuck);
        // Each tick finds it at another angle. That costs no picture of its
        // own, and a fan that stands is seen at once.
        let turn = if turning { app.status.tick as f32 * (0.7 + rpm.unwrap_or(200.0) as f32 * 0.000_31) } else { 0.4 };
        let mark = cell.take_left(30.0);
        parts::fan(ui, pt(mark.x + 11.0, mark.mid_y()), 11.0, turn, if turning { BODY } else { FAINT });
        let name = app.fan_name(fan).to_string();
        ui.p.text(cell.take_top(16.0), &name, SMALL, QUIET, Align::Left);
        cell.take_top(1.0);
        ui.p.text(cell, &speed, NUMBER, ink, Align::Left);
        if rpm.is_some() && !stuck {
            let x = ui.p.width(&speed, NUMBER) + 5.0;
            cell.take_left(x);
            ui.p.text(rect(cell.x, cell.y + 3.0, cell.w, cell.h - 3.0), "rpm", SMALL, QUIET, Align::Left);
        }
        let whole = rect(r.x + w * i as f32, r.y, w - 10.0, r.h);
        let mut tip = format!("{name}: {speed}{}", if rpm.is_some() && !stuck { " rpm" } else { "" });
        if stuck {
            tip = format!("{name} gets power and does not turn. Start help can give it a push; if that does not help, look at the fan.");
        } else if app.inventory.ok && info.is_none() {
            tip = format!("{name} belongs to this channel, and the daemon does not find it on this PC.");
        } else if driven && rpm == Some(0.0) {
            tip.push_str(". It turns more slowly than the board can count.");
        } else if !driven && info.is_some_and(|c| c.zero_is_automatic) && turning {
            tip.push_str(". The curve asks for a stop; the graphics driver decides when that is.");
        }
        ui.tip(id(("fan", fan)), whole, &tip);
    }
}

/// What the settings would have made of the last week.
fn stats(ui: &mut Ui, app: &App, mut r: Rect) {
    let Some(a) = app.preview.as_ref().filter(|a| a.channel == app.channel) else {
        ui.p.text(r, "", TEXT, QUIET, Align::Left);
        return;
    };
    if a.hours < 1.0 {
        ui.p.paragraph(
            r.inset(0.0, 8.0),
            "What these settings would have done in the last days shows here once an hour is recorded.",
            TEXT,
            QUIET,
        );
        return;
    }
    let title = if a.days >= 1.5 {
        format!("Last {} days", number(a.days.round()))
    } else {
        format!("Last {} hours", number(a.hours.round()))
    };
    let mut head = r.take_left(128.0);
    let settled = app.compared_with().is_none() || a.changed.is_none();
    ui.p.text(head.take_top(22.0), &title, NAME, STRONG, Align::Left);
    ui.p.text(
        head.take_top(20.0),
        if settled { "with these settings" } else { "before and with it" },
        SMALL,
        QUIET,
        Align::Left,
    );
    let changed = a.changed.filter(|_| !settled);

    type Read = fn(&Stats) -> f64;
    let cells: [(&str, Read, &str, &str); 4] = [
        ("starts a day", |s| s.starts_per_day(), "", "How often the fans start from a standstill. This is what one hears."),
        ("of the time off", |s| s.silent * 100.0, "%", "Share of the time in which the fans stand still."),
        ("speed while running", |s| s.mean_running, "%", "The average speed in the time in which they turn."),
        ("highest average", |s| s.peak_c, "°", "The highest value of the averaged temperature, which the curve follows."),
    ];
    let w = r.w / cells.len() as f32;
    let guess = if a.measured { "" } else { "~" };
    for (name, read, unit, tip) in cells {
        let mut cell = r.take_left(w);
        let whole = cell;
        let mut line = cell.take_top(22.0);
        let show = |v: f64| format!("{v:.0}{unit}");
        let (was, is) = (read(&a.settled), changed.map(|c| read(&c)));
        if let Some(is) = is.filter(|is| show(*is) != show(was)) {
            let old = show(was);
            let x = ui.p.width(&old, NUMBER);
            ui.p.text(line.take_left(x + 1.0), &old, NUMBER, FAINT, Align::Left);
            let arrow = line.take_left(24.0);
            let (x, y) = (arrow.x + 7.0, arrow.mid_y());
            ui.p.line(pt(x, y), pt(x + 9.0, y), 1.2, QUIET, Dash::Solid);
            ui.p.polyline(&[pt(x + 6.0, y - 3.0), pt(x + 9.0, y), pt(x + 6.0, y + 3.0)], 1.2, QUIET, Dash::Solid);
            ui.p.text(line, &format!("{guess}{}", show(is)), NUMBER, STRONG, Align::Left);
        } else {
            ui.p.text(line, &show(was), NUMBER, STRONG, Align::Left);
        }
        // 1 start a day
        let one = name.strip_prefix("starts").filter(|_| show(is.unwrap_or(was)) == "1").map(|rest| format!("start{rest}"));
        ui.p.text(cell.take_top(20.0), one.as_deref().unwrap_or(name), SMALL, QUIET, Align::Left);
        let rough = " With the changed settings this is a rough guess: the record does not tell how well these fans cool.";
        ui.tip(id(("stat", name)), whole, &format!("{tip}{}", if changed.is_some() && !a.measured { rough } else { "" }));
    }
}
