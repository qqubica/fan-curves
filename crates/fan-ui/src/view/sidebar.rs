//! The left side: how it is now, and the few things one does without looking
//! at a curve.

use fan_core::journal::{self, Kind};
use fan_core::{FixedUntil, Profile};

use super::parts::{degrees, local, number};
use crate::app::{App, Link, TIME_LIMIT};
use crate::paint::*;
use crate::theme::*;
use crate::ui::{id, Cursor, Look, Scale, Slide, Ui};

/// From here on a die is hot enough to say so in color.
const HOT_C: f64 = 80.0;

pub fn draw(ui: &mut Ui, app: &mut App, r: Rect) {
    let mut r = r.inset(4.0, 0.0);
    numbers(ui, app, &mut r);
    r.take_top(18.0);
    state(ui, app, r.take_top(20.0));
    r.take_top(20.0);
    let on = app.ready();
    let fade = ui.p.set_fade(if on { 1.0 } else { 0.4 });
    presets(ui, app, &mut r);
    r.take_top(20.0);

    let place = r.take_top(34.0);
    if matches!(app.link, Link::Down { .. }) {
        ui.p.set_fade(fade);
        if ui.button(place, "Start the daemon", Look::On) {
            app.start_daemon = true;
        }
        ui.p.set_fade(0.4);
    } else if app.status.applying || !on {
        if ui.button(place, "Pause", Look::Normal) && on {
            app.pause_or_run();
        }
    } else if ui.button(place, "Let the curves run", Look::On) {
        app.pause_or_run();
    }
    r.take_top(8.0);
    let look = if app.developer { Look::On } else { Look::Normal };
    if ui.button(r.take_top(34.0), "Developer mode", look) {
        app.developer = !app.developer;
    }
    r.take_top(24.0);
    if app.developer {
        by_hand(ui, app, &mut r, on);
        r.take_top(16.0);
    }
    let auto = app.inventory.autostart;
    if ui.switch(r.take_top(26.0), "Start with Windows", TEXT, auto) && on {
        app.outbox.push(fan_core::proto::Request::SetAutostart { enabled: !auto });
        app.inventory.autostart = !auto;
    }
    ui.p.set_fade(fade);
    foot(ui, app, &mut r);
    r.take_top(26.0);
    r.take_bottom(18.0);
    lately(ui, app, r);
}

/// Why the fans did what one just heard: the last events, newest first, as
/// many as there is room for.
fn lately(ui: &mut Ui, app: &mut App, mut r: Rect) {
    const LINE: f32 = 15.5;
    if app.journal.is_empty() || r.h < 60.0 {
        return;
    }
    ui.p.text(r.take_top(18.0), "Lately", SMALL, QUIET, Align::Left);
    r.take_top(4.0);
    let mut go = None;
    for (n, e) in app.journal.iter().rev().filter(|(_, e)| e.kind != Kind::User).take(5) {
        let text = e.sentence();
        let w = r.w - 38.0;
        let h = ui.p.height(&text, SMALL, w).max(LINE);
        if r.h < h {
            break;
        }
        let row = r.take_top(h + 7.0);
        let when = local(e.t);
        let id = id(("lately", n));
        let t = ui.touch(id, rect(row.x, row.y, row.w, h));
        let ink = if t.over { STRONG } else { WHITE.alpha(0.56) };
        ui.p.text(rect(row.x, row.y, 36.0, LINE), &format!("{}:{:02}", when.hour, when.minute), AXIS, FAINT, Align::Left);
        ui.p.paragraph(rect(row.x + 38.0, row.y, w, h), &text, SMALL, ink);
        if t.over {
            ui.cursor = Cursor::Hand;
        }
        if t.focused {
            ui.focus_ring(rect(row.x, row.y, row.w, h), 4.0);
        }
        if t.clicked {
            go = Some(e.t);
        }
    }
    if let Some(t) = go {
        app.go_to(t);
    }
}

/// The channel's temperature and speed, large; beside them, what the CPU and
/// GPU themselves say, whatever the channel follows.
fn numbers(ui: &mut Ui, app: &App, r: &mut Rect) {
    let name = app.config().map_or("Fan Curves", |c| c.name.as_str()).to_string();
    ui.p.text(r.take_top(20.0), &name, NAME, BODY, Align::Left);
    r.take_top(8.0);
    let mut big = r.take_top(48.0);
    let average = app.state().map_or(f64::NAN, |s| s.effective_temp);
    let text = degrees(average);
    let speed = app.state().map_or("–".into(), |s| format!("{:.0}%", s.output_percent));
    // "100%" needs a part of the gap.
    let room = big.w - ui.p.width(&speed, HERO).ceil();
    let w = ui.p.width(&text, HERO).max(118.0);
    let gap = (room - w).clamp(6.0, 18.0);
    ui.p.text(big.take_left(w), &text, HERO, STRONG, Align::Left);
    big.take_left(gap);
    ui.p.text(big, &speed, HERO, BODY, Align::Left);
    r.take_top(6.0);
    let mut below = r.take_top(16.0);
    let window = app.config().map_or(0.0, |c| c.averaging_seconds);
    let what = match window {
        w if w <= 0.0 => "right now".into(),
        w if w < 120.0 => format!("average over {} s", number(w)),
        w => format!("average over {} min", number(w / 60.0)),
    };
    ui.p.text(below.take_left(w + gap), &what, SMALL, QUIET, Align::Left);
    let driven = !app.ready() || app.state().is_some_and(|s| s.applied);
    let automatic = app.status.applying
        && app
            .config()
            .is_some_and(|ch| app.inventory.controls.iter().any(|c| c.zero_is_automatic && ch.control_ids.contains(&c.id)));
    let what = match (driven, automatic) {
        (true, _) => "fan speed",
        // A GPU at 0 %.
        (false, true) => "up to the driver",
        (false, false) => "not driven",
    };
    ui.p.text(below, what, SMALL, QUIET, Align::Left);
    r.take_top(18.0);

    let mut row = r.take_top(40.0);
    let raw = app.state().and_then(|s| s.raw_temp);
    let dies = app.status.dies;
    for (name, value, live) in [("Now", raw, true), ("CPU", dies.cpu, false), ("GPU", dies.gpu, false)] {
        let mut cell = row.take_left(r.w / 3.0);
        ui.p.text(cell.take_top(16.0), name, SMALL, QUIET, Align::Left);
        cell.take_top(4.0);
        let ink = match value {
            None => QUIET,
            Some(v) if live || v >= HOT_C => HEAT,
            _ => STRONG,
        };
        ui.p.text(cell, &value.map_or("–".into(), degrees), NUMBER, ink, Align::Left);
    }
}

fn state(ui: &mut Ui, app: &App, r: Rect) {
    let s = &app.status;
    let (text, live) = match &app.link {
        Link::Searching => ("Looking for the daemon".into(), false),
        Link::Down { orphaned: true, .. } => ("Nobody drives the fans".into(), false),
        Link::Down { why, .. } => (why.clone(), false),
        Link::Up if s.fixed_speed.is_some() => {
            let speed = s.fixed_speed.unwrap_or(0);
            let until = match s.fixed_until {
                FixedUntil::Off => String::new(),
                FixedUntil::Seconds(left) => format!(" for {}", journal::minutes(left)),
                FixedUntil::Cool => " until it is cool".into(),
            };
            (format!("All fans at {speed}%{until}"), true)
        }
        Link::Up if s.fans_stopped => ("Fans stopped by hand".into(), true),
        Link::Up if !s.applying => ("Paused: the BIOS has the fans".into(), false),
        Link::Up if s.heat_guard.cpu => ("Heat guard: the CPU stays hot".into(), true),
        Link::Up if s.heat_guard.gpu => ("Heat guard: the GPU stays hot".into(), true),
        Link::Up if app.state().is_some_and(|s| s.raw_temp.is_none()) => {
            ("No temperature: the BIOS has these fans".into(), false)
        }
        Link::Up => ("The curves drive the fans".into(), true),
    };
    let c = pt(r.x + 5.0, r.mid_y());
    if live {
        ui.p.disc(c, 6.5, HEAT.alpha(0.16));
        ui.p.disc(c, 3.2, HEAT);
    } else {
        ui.p.ring(c, 3.4, 1.4, QUIET);
    }
    let mut r = r;
    r.take_left(18.0);
    ui.p.text(r, &text, TEXT, BODY, Align::Left);
}

fn presets(ui: &mut Ui, app: &mut App, r: &mut Rect) {
    let now = app.shown().name.clone();
    let all = [("Quiet", Profile::mac_book_like()), ("Performance", Profile::performance())];
    let on = all.iter().position(|(_, p)| p.name == now);
    let mut line = r.take_top(18.0);
    ui.p.text(line.take_left(80.0), "Settings", SMALL, QUIET, Align::Left);
    if on.is_none() && app.ready() {
        let name = if now == "Custom" { "your own" } else { now.as_str() };
        ui.p.text(line, name, VALUE, STRONG, Align::Right);
    }
    r.take_top(6.0);
    let bar = r.take_top(32.0);
    if let Some(i) = ui.choice(bar, &all.each_ref().map(|(n, _)| *n), on, TEXT) {
        if app.ready() {
            app.preset(&all[i].1);
        }
    }
    let tip = "Replaces the curves and the reaction of the CPU cooler and the case fans. Which sensors and fans belong \
               where stays as it is. Ctrl+Z brings your settings back.";
    ui.tip(id("presets"), bar, tip);
}

/// The speeds of the slider: off, then 10 to 100 %.
const SPEEDS: Scale = Scale::Notches(&[
    0.0, 10.0, 15.0, 20.0, 25.0, 30.0, 35.0, 40.0, 45.0, 50.0, 55.0, 60.0, 65.0, 70.0, 75.0, 80.0, 85.0, 90.0, 95.0, 100.0,
]);
const UNTIL: [(&str, FixedUntil); 3] =
    [("I say so", FixedUntil::Off), ("15 min", TIME_LIMIT), ("it is cool", FixedUntil::Cool)];

fn by_hand(ui: &mut Ui, app: &mut App, r: &mut Rect, on: bool) {
    let sent = f64::from(app.status.fixed_speed.unwrap_or(0));
    let mut line = r.take_top(18.0);
    let bar = r.take_top(24.0);
    // The number follows the hand; the fans get it when it lets go.
    let slide = ui.slider("fixed", bar, sent, SPEEDS);
    let shown = match slide {
        Slide::Moving(v) | Slide::Done(v) => v,
        Slide::Rest => sent,
    };
    ui.p.text(line.take_left(150.0), "All fans at one speed", TEXT, BODY, Align::Left);
    ui.p.text(line, &if shown > 0.0 { format!("{}%", number(shown)) } else { "off".into() }, VALUE, STRONG, Align::Right);
    if let Slide::Done(v) = slide {
        if on {
            let until = app.until;
            app.fix_speed((v > 0.0).then_some(v as u8), until);
        }
    }
    r.take_top(4.0);
    let mut row = r.take_top(26.0);
    ui.p.text(row.take_left(34.0), "until", SMALL, QUIET, Align::Left);
    let now = UNTIL.iter().position(|(_, u)| std::mem::discriminant(u) == std::mem::discriminant(&app.until));
    if let Some(i) = ui.choice(row, &UNTIL.map(|(n, _)| n), now, SMALL) {
        app.until = UNTIL[i].1;
        if let (Some(p), true) = (app.status.fixed_speed, on) {
            app.fix_speed(Some(p), UNTIL[i].1);
        }
    }
    ui.tip(
        id("until"),
        row,
        "When a fixed speed ends by itself. “Cool” is when the CPU, the GPU and every channel have been below 65° for half a minute.",
    );
    r.take_top(12.0);
    let stopped = app.status.fans_stopped;
    let row = r.take_top(26.0);
    if ui.switch(row, "Stop all fans", TEXT, stopped) && on {
        app.stop_fans(!stopped);
    }
    ui.tip(
        id("stop"),
        row,
        "Holds every fan of the channels still until a temperature reaches the limit. Pumps and fans without a channel go on.",
    );
}

/// The version, and what is not as usual. The window and the fan control are two programs: while they differ, each one says
/// its own.
fn foot(ui: &mut Ui, app: &App, r: &mut Rect) {
    let i = &app.inventory;
    if !i.ok {
        return;
    }
    let own = env!("CARGO_PKG_VERSION");
    let mut lines = if i.version == own {
        vec![(format!("Version {own}"), FAINT)]
    } else {
        let both = rect(r.x, r.bottom() - 34.0, r.w, 34.0);
        ui.tip(
            id("versions"),
            both,
            "This window and the fan control are two programs. Installing a version replaces both.",
        );
        vec![(format!("Fan control {}", i.version), QUIET), (format!("Window {own}"), QUIET)]
    };
    if i.simulated {
        lines.push(("Simulation: no real fans".into(), QUIET));
    }
    if i.read_only {
        lines.push(("Changes are not saved".into(), QUIET));
    }
    for (text, ink) in lines {
        ui.p.text(r.take_bottom(17.0), &text, SMALL, ink, Align::Left);
    }
}
