//! The right side: how the channel reacts, what belongs to it, what happened,
//! and what could be better.

use fan_core::insight::Weight;
use fan_core::journal::Kind;
use fan_core::proto::Request;
use fan_core::{Profile, SensorKind};

use super::parts::{self, local, number, weekday};
use crate::app::{App, Tab};
use crate::paint::*;
use crate::theme::*;
use crate::ui::{id, Cursor, Look, Scale, Slide, Ui};

const TABS: [Tab; 4] = [Tab::Response, Tab::Fans, Tab::Journal, Tab::Checkup];

pub fn draw(ui: &mut Ui, app: &mut App, r: Rect) {
    let mut r = r.inset(14.0, 14.0);
    let open = app.findings.as_ref().map_or(0, |f| f.iter().filter(|f| f.weight != Weight::Note).count());
    let checkup = if open > 0 { format!("Checkup {open}") } else { "Checkup".into() };
    let names = ["Reaction", "Fans", "Journal", checkup.as_str()];
    let on = TABS.iter().position(|t| *t == app.tab);
    if let Some(i) = ui.choice(r.take_top(30.0), &names, on, SMALL) {
        app.tab = TABS[i];
    }
    r.take_top(14.0);
    let tab = app.tab;
    ui.scroll(("panel", tab as u8), r, |ui, content| match tab {
        Tab::Response => reaction(ui, app, content),
        Tab::Fans => fans(ui, app, content),
        Tab::Journal => diary(ui, app, content),
        Tab::Checkup => checkup_list(ui, app, content),
    });
}

/// Cuts rows off the content and knows at the end how tall it was.
struct Column {
    r: Rect,
    top: f32,
}

impl Column {
    fn new(r: Rect) -> Self {
        Self { r: rect(r.x, r.y, r.w, 1e6), top: r.y }
    }

    fn row(&mut self, h: f32) -> Rect {
        self.r.take_top(h)
    }

    fn height(&self) -> f32 {
        self.r.y - self.top
    }
}

// ---- reaction ----

type Get = fn(&Profile, usize) -> f64;
type Set = fn(&mut Profile, usize, f64);
type Show = fn(f64) -> String;

struct Knob {
    name: &'static str,
    tip: &'static str,
    scale: Scale,
    show: Show,
    get: Get,
    set: Set,
}

const fn even(from: f64, to: f64, step: f64) -> Scale {
    Scale::Even { from, to, step }
}

fn percent(v: f64) -> String {
    format!("{}%", number(v))
}

fn celsius(v: f64) -> String {
    format!("{}°", number(v))
}

fn time(v: f64) -> String {
    let s = v.round() as u64;
    match s {
        0..=59 => format!("{s} s"),
        _ if s.is_multiple_of(60) => format!("{} min", s / 60),
        _ => format!("{} min {} s", s / 60, s % 60),
    }
}

fn speed(v: f64) -> String {
    format!("{}% a second", number(v))
}

/// Fine where it matters: 5 s steps to two minutes, then 30 s to five.
const WINDOWS: Scale = Scale::Notches(&[
    0.0, 5.0, 10.0, 15.0, 20.0, 25.0, 30.0, 35.0, 40.0, 45.0, 50.0, 55.0, 60.0, 65.0, 70.0, 75.0, 80.0, 85.0, 90.0, 95.0,
    100.0, 105.0, 110.0, 115.0, 120.0, 150.0, 180.0, 210.0, 240.0, 270.0, 300.0,
]);

/// `channel field` and `profile field` knobs, without writing each closure out.
macro_rules! knob {
    ($name:literal, ch.$field:ident, $scale:expr, $show:expr, $tip:literal) => {
        Knob {
            name: $name,
            tip: $tip,
            scale: $scale,
            show: $show,
            get: |p, i| p.channels.get(i).map_or(0.0, |c| f64::from(c.$field)),
            set: |p, i, v| {
                if let Some(c) = p.channels.get_mut(i) {
                    c.$field = v as _;
                }
            },
        }
    };
    ($name:literal, $field:ident, $scale:expr, $show:expr, $tip:literal) => {
        Knob { name: $name, tip: $tip, scale: $scale, show: $show, get: |p, _| p.$field, set: |p, _, v| p.$field = v }
    };
}

struct Group {
    name: &'static str,
    tip: &'static str,
    get: fn(&Profile) -> bool,
    set: fn(&mut Profile, bool),
    knobs: &'static [Knob],
}

const REACTION: &[Knob] = &[
    knob!("Averaging", ch.averaging_seconds, WINDOWS, time,
        "The curve follows the average over this time and not the temperature of the moment. The longer it is, the less a short spike moves the fans."),
    knob!("Margin before a step down", ch.hysteresis_c, even(0.0, 8.0, 0.5), celsius,
        "The average must be this far below a step before the fans leave it. That stops them from switching to and fro at an edge."),
    knob!("Wait before a step down", ch.step_down_hold_seconds, even(0.0, 60.0, 5.0), time,
        "The lower step must hold for this long first."),
    knob!("Step down after", ch.step_down_steps, even(1.0, 5.0, 1.0), |v| if v < 1.5 { "1 step".into() } else { format!("{v:.0} steps") },
        "The fans stay at the highest speed they reached until the curve asks for a speed this many steps lower. Then they go straight there. The lowest step always lets them stop."),
    knob!("Ramp up", ch.slew_up_percent_per_sec, even(0.5, 20.0, 0.5), speed,
        "How fast the speed may rise. This turns a step into a swell."),
    knob!("Ramp down", ch.slew_down_percent_per_sec, even(0.5, 10.0, 0.5), speed,
        "How fast the speed may fall."),
];

const GROUPS: &[Group] = &[
    Group {
        name: "Calm stops",
        tip: "A fan that had to start again soon after a stop runs on for a while before the next one. Each short rest in a row doubles the wait, up to an hour; a long rest clears it. This ends the slow on and off at the first step.",
        get: |p| p.calm_stops_enabled,
        set: |p, on| p.calm_stops_enabled = on,
        knobs: &[knob!("A rest is too short under", calm_stops_minutes, even(2.0, 30.0, 1.0), |v| format!("{v:.0} min"),
            "A stop that ended sooner than this did not last, and the next stop waits at least this long.")],
    },
    Group {
        name: "Heat guard",
        tip: "Watches the CPU's and the GPU's own temperature, whatever sensors the curves follow. While one stays too hot, the fans that cool it run at least this fast.",
        get: |p| p.heat_guard_enabled,
        set: |p, on| p.heat_guard_enabled = on,
        knobs: &[
            knob!("Too hot from", heat_guard_temp_c, even(75.0, 100.0, 1.0), celsius, "The limit for the CPU and the GPU themselves."),
            knob!("For at least", heat_guard_seconds, even(5.0, 60.0, 5.0), time, "A short spike above the limit does nothing."),
            knob!("Then run at", heat_guard_percent, even(30.0, 100.0, 5.0), percent, "The least speed while it is too hot. A curve that asks for more gets more."),
        ],
    },
    Group {
        name: "Start help",
        tip: "Some fans do not start at a low speed, although they run at it. Each start begins with a short push, and a fan that stands still gets another one.",
        get: |p| p.start_help_enabled,
        set: |p, on| p.start_help_enabled = on,
        knobs: &[
            knob!("Push at", start_help_percent, even(20.0, 100.0, 5.0), percent, "The speed of the push."),
            knob!("For", start_help_seconds, even(1.0, 10.0, 1.0), time, "How long it lasts."),
        ],
    },
    Group {
        name: "Safety floor",
        tip: "The channel never runs slower than this. With the floor off, or at 0%, its fans may stop.",
        get: |p| p.safety_floor_enabled,
        set: |p, on| p.safety_floor_enabled = on,
        knobs: &[knob!("Never below", ch.min_percent, even(0.0, 60.0, 5.0), percent, "For this channel.")],
    },
    Group {
        name: "Stop instead of slow",
        tip: "A step of the curve under this speed stops the fans: a speed that does something, or silence.",
        get: |p| p.zero_snap_enabled,
        set: |p, on| p.zero_snap_enabled = on,
        knobs: &[knob!("Stop below", zero_snap_percent, even(1.0, 50.0, 1.0), percent, "For all channels.")],
    },
    Group {
        name: "Trial stops",
        tip: "A fan that has run for a while at a steady temperature is stopped, to see whether it is needed. It resumes as soon as the temperature rises.",
        get: |p| p.stop_probe_enabled,
        set: |p, on| p.stop_probe_enabled = on,
        knobs: &[
            knob!("Steady before a trial", stop_probe_run_seconds, even(10.0, 300.0, 10.0), time, "How long the fan must have run."),
            knob!("Trial length", stop_probe_seconds, even(5.0, 60.0, 5.0), time, "A stop that ends within this time and one steady period more has failed."),
            knob!("Steady means within", stop_probe_stable_range_c, even(0.5, 5.0, 0.5), celsius, "The temperature must stay in a band this wide. A rise beyond it ends the trial."),
            knob!("After a failed trial wait", stop_probe_retry_seconds, even(60.0, 900.0, 30.0), time, "So that a loaded fan does not go on and off."),
            knob!("No trials above", stop_probe_max_temp_c, even(50.0, 90.0, 1.0), celsius, "Also the limit at which a stop by hand, or a slow fixed speed, ends."),
        ],
    },
    Group {
        name: "Kick for stopped fans",
        tip: "A fan that has stood for a while turns briefly.",
        get: |p| p.idle_kick_enabled,
        set: |p, on| p.idle_kick_enabled = on,
        knobs: &[
            knob!("After standing for", idle_kick_stopped_seconds, even(10.0, 300.0, 10.0), time, "For all channels."),
            knob!("Kick at", idle_kick_percent, even(5.0, 100.0, 5.0), percent, "The speed of the kick."),
            knob!("For", idle_kick_seconds, even(5.0, 60.0, 5.0), time, "How long it lasts."),
        ],
    },
    Group {
        name: "Changes apply at once",
        tip: "A setting that you change here works on the next tick, without waits and ramps. Off, it works the way the settings themselves say.",
        get: |p| p.instant_apply_enabled,
        set: |p, on| p.instant_apply_enabled = on,
        knobs: &[],
    },
    Group {
        name: "Keep a history",
        tip: "Every reading and every decision, once a second, for 30 days: about 1 MB a day. Off, only the last minutes are known, and the previews and the checkup have nothing to go by.",
        get: |p| p.telemetry_logging_enabled,
        set: |p, on| p.telemetry_logging_enabled = on,
        knobs: &[],
    },
];

fn reaction(ui: &mut Ui, app: &mut App, r: Rect) -> f32 {
    let mut c = Column::new(r);
    let name = app.config().map_or(String::new(), |c| c.name.clone());
    let verb = if name.ends_with('s') { "react" } else { "reacts" };
    ui.p.text(c.row(20.0), &format!("How {} {verb}", lower_first(&plural(&name))), NAME, STRONG, Align::Left);
    c.row(8.0);
    for k in REACTION {
        knob(ui, app, &mut c, "", k);
    }
    for g in GROUPS {
        c.row(6.0);
        ui.p.line(pt(c.r.x, c.r.y), pt(c.r.right(), c.r.y), 1.0, HAIR, Dash::Solid);
        c.row(8.0);
        let on = (g.get)(app.shown());
        let row = c.row(24.0);
        if ui.switch(row, g.name, NAME, on) {
            app.edit(true, |p| (g.set)(p, !on));
        }
        ui.tip(id(("group", g.name)), row, g.tip);
        if g.knobs.is_empty() {
            continue;
        }
        c.row(6.0);
        // Dim when off, and still in reach: one sets it up before one turns it
        // on.
        let fade = ui.p.set_fade(if on { 1.0 } else { 0.42 });
        for k in g.knobs {
            knob(ui, app, &mut c, g.name, k);
        }
        ui.p.set_fade(fade);
    }
    clear_history(ui, app, c.row(42.0));
    c.row(6.0);
    c.height()
}

/// What it deletes cannot be brought back, so it asks once more, in place.
fn clear_history(ui: &mut Ui, app: &mut App, r: Rect) {
    let mut r = rect(r.x, r.y + 10.0, r.w, 28.0);
    let left = app.sure_until - app.now;
    if left <= 0.0 {
        if ui.button(r.take_left(140.0), "Delete the history", Look::Normal) {
            app.sure_until = app.now + 8.0;
            ui.soon();
        }
        return;
    }
    ui.again_in(left);
    if ui.button(r.take_right(62.0), "Keep", Look::Normal) {
        app.sure_until = 0.0;
        ui.soon();
    }
    r.take_right(6.0);
    if ui.button(r.take_right(66.0), "Delete", Look::On) {
        app.sure_until = 0.0;
        app.outbox.push(Request::ClearHistory);
    }
    ui.p.text(r, "All of it, for good?", TEXT, BODY, Align::Left);
}

fn plural(channel: &str) -> String {
    if channel.ends_with('s') {
        channel.to_string()
    } else {
        format!("the {channel}")
    }
}

fn lower_first(s: &str) -> String {
    // "Case fans" in a sentence, but "CPU" and "GPU" stay.
    let second = s.chars().nth(1).is_some_and(char::is_lowercase);
    let mut c = s.chars();
    match (c.next(), second) {
        (Some(f), true) => f.to_lowercase().chain(c).collect(),
        _ => s.to_string(),
    }
}

fn knob(ui: &mut Ui, app: &mut App, c: &mut Column, group: &str, k: &Knob) {
    let i = app.channel;
    let row = c.row(17.0);
    let bar = c.row(20.0);
    c.row(7.0);
    let value = (k.get)(app.shown(), i);
    // Not by its place: the panel can scroll while the hand holds it.
    match ui.slider((group, k.name), bar, value, k.scale) {
        Slide::Rest => {}
        Slide::Moving(v) => app.edit(false, |p| (k.set)(p, i, v)),
        Slide::Done(v) => app.edit(true, |p| (k.set)(p, i, v)),
    }
    let value = (k.show)((k.get)(app.shown(), i));
    let mut row = row;
    let w = ui.p.width(&value, VALUE);
    ui.p.text(row.take_right(w + 4.0), &value, VALUE, STRONG, Align::Right);
    ui.p.text(row, k.name, TEXT, BODY, Align::Left);
    ui.tip(id(("knob", group, k.name)), rect(row.x, row.y, bar.w, bar.bottom() - row.y), k.tip);
}

// ---- fans and sensors ----

fn fans(ui: &mut Ui, app: &mut App, r: Rect) -> f32 {
    app.wants_inventory = true;
    let mut c = Column::new(r);
    let channel = app.config().map_or(String::new(), |c| c.name.clone());
    let s = if channel.ends_with('s') { "" } else { "s" };
    ui.p.text(c.row(20.0), &format!("{} follow{s}", capital(&plural(&channel))), NAME, STRONG, Align::Left);
    ui.p.text(c.row(18.0), "The hottest of the ticked ones counts.", SMALL, QUIET, Align::Left);
    c.row(6.0);
    let sensors: Vec<(String, Option<f64>)> =
        app.inventory.sensors.iter().filter(|s| s.kind == SensorKind::Temp).map(|s| (s.id.clone(), s.value)).collect();
    for (id, value) in sensors {
        let on = app.config().is_some_and(|c| c.sensor_ids.contains(&id));
        let other = parts::alias(app.sensor_name(&id)).1.map(str::to_string);
        let mut rest = c.row(if other.is_some() { 40.0 } else { 28.0 });
        if ui.check(rect(rest.x, rest.y, 24.0, 28.0), on, &id) {
            app.toggle_sensor(&id);
        }
        rest.take_left(24.0);
        let mut line = rest.take_top(28.0);
        let shown = value.map_or("–".into(), |v| format!("{v:.1}°"));
        ui.p.text(line.take_right(46.0), &shown, VALUE, if on { STRONG } else { BODY }, Align::Right);
        named(ui, app, line, &id, false, if on { STRONG } else { BODY });
        if let Some(other) = other {
            ui.p.text(rect(rest.x, rest.y - 6.0, rest.w, 14.0), &other, SMALL, FAINT, Align::Left);
        }
    }
    c.row(18.0);
    ui.p.text(c.row(20.0), &format!("{} drive{s}", capital(&plural(&channel))), NAME, STRONG, Align::Left);
    ui.p.text(c.row(18.0), "A fan belongs to one channel only.", SMALL, QUIET, Align::Left);
    c.row(6.0);
    let controls: Vec<(String, Option<f64>)> = app.inventory.controls.iter().map(|c| (c.id.clone(), c.rpm)).collect();
    for (id, rpm) in controls {
        let owner = app.shown().channels.iter().position(|c| c.control_ids.contains(&id));
        let on = owner == Some(app.channel);
        let elsewhere = owner.filter(|_| !on).and_then(|i| app.shown().channels.get(i)).map(|c| c.name.clone());
        let mut rest = c.row(if elsewhere.is_some() { 40.0 } else { 28.0 });
        if ui.check(rect(rest.x, rest.y, 24.0, 28.0), on, &id) {
            app.toggle_fan(&id);
        }
        rest.take_left(24.0);
        let mut line = rest.take_top(28.0);
        let find = line.take_right(26.0);
        if parts::icon(
            ui,
            find.inset(0.0, 1.0),
            &id,
            true,
            "Runs this fan at full speed for five seconds, so that you can hear and see which one it is.",
            |ui, c, ink| {
                parts::fan(ui, c, 7.0, 0.4, ink);
            },
        ) {
            app.outbox.push(Request::Identify { control: id.clone() });
        }
        let speed = rpm.map_or("–".into(), |v| format!("{v:.0}"));
        ui.p.text(line.take_right(42.0), &speed, VALUE, if on { STRONG } else { BODY }, Align::Right);
        line.take_right(4.0);
        named(ui, app, line, &id, true, if on { STRONG } else { BODY });
        if let Some(name) = elsewhere {
            ui.p.text(rect(rest.x, rest.y - 6.0, rest.w, 14.0), &format!("driven by {name}"), SMALL, FAINT, Align::Left);
        }
    }
    c.row(18.0);
    for text in [app.inventory.backend.clone(), app.inventory.config_path.clone()] {
        let h = ui.p.paragraph(rect(c.r.x, c.r.y, c.r.w, 60.0), &text, SMALL, FAINT);
        c.row(h + 6.0);
    }
    c.height()
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
}

/// A name that a double-click opens for editing.
fn named(ui: &mut Ui, app: &mut App, r: Rect, key: &str, fan: bool, ink: Color) {
    let whole = if fan { app.fan_name(key) } else { app.sensor_name(key) }.to_string();
    let name = parts::alias(&whole).0.to_string();
    if ui.is_editing(key) {
        if let Some(new) = ui.editor(r.inset(0.0, 3.0), &name, TEXT) {
            if new != name {
                app.rename(key, &new);
            }
        }
        return;
    }
    ui.p.text(r, &name, TEXT, ink, Align::Left);
    let id = id(("name", key));
    let t = ui.touch(id, r);
    if t.over {
        ui.cursor = Cursor::Text;
    }
    if (t.over && ui.input.double) || (t.focused && t.clicked) {
        ui.start_editing(key, &name);
    }
    ui.tip(id, r, &format!("{whole}\nDouble-click to give it a name of your own. An empty one brings the old one back."));
}

// ---- journal ----

fn diary(ui: &mut Ui, app: &mut App, r: Rect) -> f32 {
    let mut c = Column::new(r);
    if app.journal.is_empty() {
        parts::empty(
            ui,
            rect(r.x, r.y, r.w, 200.0),
            "Nothing yet.",
            "Every start and stop of a fan, every step and every change of a setting shows here, with the reason.",
        );
        return 200.0;
    }
    let mut day = None;
    let mut go = None;
    for (n, e) in app.journal.iter().rev().take(150) {
        let when = local(e.t);
        if day != Some(when.day) {
            if day.is_some() {
                c.row(8.0);
            }
            day = Some(when.day);
            ui.p.text(c.row(22.0), &format!("{} {}", weekday(&when), when.day), VALUE, QUIET, Align::Left);
        }
        let text = e.sentence();
        let w = r.w - 44.0;
        let h = ui.p.height(&text, SMALL, w) + 7.0;
        let row = c.row(h);
        if row.bottom() < r.y - 2000.0 || row.y > r.y + 40_000.0 {
            continue;
        }
        let id = id(("event", n));
        let t = ui.touch(id, row);
        if t.over {
            ui.p.fill(row.grow(2.0), 5.0, WHITE.alpha(0.05));
            ui.cursor = Cursor::Hand;
        }
        ui.p.text(
            rect(row.x, row.y + 2.0, 40.0, 16.0),
            &format!("{}:{:02}", when.hour, when.minute),
            AXIS,
            FAINT,
            Align::Left,
        );
        let ink = match e.kind {
            Kind::Fault | Kind::Guard => STRONG,
            Kind::User | Kind::System => BODY,
            _ => WHITE.alpha(0.56),
        };
        ui.p.paragraph(rect(row.x + 44.0, row.y + 2.0, w, h), &text, SMALL, ink);
        if t.clicked {
            go = Some(e.t);
        }
    }
    if let Some(t) = go {
        app.go_to(t);
    }
    c.height()
}

// ---- checkup ----

fn checkup_list(ui: &mut Ui, app: &mut App, r: Rect) -> f32 {
    let mut c = Column::new(r);
    let Some(findings) = &app.findings else {
        parts::empty(ui, rect(r.x, r.y, r.w, 160.0), "Looking.", "The checkup reads the last seven days.");
        return 160.0;
    };
    if findings.is_empty() {
        parts::empty(
            ui,
            rect(r.x, r.y, r.w, 200.0),
            "All is well.",
            "Nothing in the last seven days asks for a change. The checkup looks again every quarter of an hour.",
        );
        return 200.0;
    }
    let mut accept = None;
    let mut open = None;
    for (i, f) in findings.iter().enumerate() {
        if i > 0 {
            c.row(12.0);
            ui.p.line(pt(c.r.x, c.r.y), pt(c.r.right(), c.r.y), 1.0, HAIR, Dash::Solid);
            c.row(12.0);
        }
        let mut title = c.row(20.0);
        mark(ui, title.take_left(18.0), f.weight);
        let ink = if f.weight == Weight::Note { BODY } else { STRONG };
        ui.p.text(title, &f.title, NAME, ink, Align::Left);
        c.row(4.0);
        let h = ui.p.paragraph(rect(c.r.x, c.r.y, c.r.w, 400.0), &f.text, SMALL, WHITE.alpha(0.62));
        c.row(h);
        let mut buttons = Vec::new();
        if let Some(fix) = &f.fix {
            buttons.push((fix.label.clone(), true));
        }
        if let Some(name) =
            f.channel.filter(|i| *i != app.channel).and_then(|i| app.profile.channels.get(i)).map(|c| c.name.clone())
        {
            buttons.push((format!("Show {name}"), false));
        }
        for (label, fixes) in buttons {
            c.row(8.0);
            let label_w = (ui.p.width(&label, TEXT) + 28.0).min(c.r.w);
            let row = c.row(30.0);
            if ui.button(rect(row.x, row.y, label_w, row.h), &label, if fixes { Look::On } else { Look::Normal }) {
                if fixes {
                    accept = Some(i)
                } else {
                    open = f.channel
                }
            }
        }
    }
    c.row(16.0);
    if let Some(i) = open {
        app.select(i);
    }
    if let Some(i) = accept {
        let f = app.findings.as_mut().map(|f| f.remove(i));
        if let Some(fix) = f.and_then(|f| f.fix) {
            app.accept(&fix);
            app.say(format!("Done: {}. Ctrl+Z takes it back.", lower_first(&fix.label)));
        }
    }
    c.height()
}

/// Filled for a problem, an outline for advice, a dot for a note: the shape
/// says it, and the color stays with the heat.
fn mark(ui: &mut Ui, r: Rect, weight: Weight) {
    let c = pt(r.x + 5.0, r.mid_y());
    match weight {
        Weight::Problem => ui.p.disc(c, 4.5, STRONG),
        Weight::Advice => ui.p.ring(c, 3.8, 1.5, STRONG),
        Weight::Note => ui.p.disc(c, 1.8, QUIET),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_in_sentences() {
        assert_eq!(lower_first(&plural("Case fans")), "case fans");
        assert_eq!(lower_first(&plural("CPU cooler")), "the CPU cooler");
        assert_eq!(lower_first(&plural("GPU fans")), "GPU fans");
    }

    #[test]
    fn every_knob_reads_what_it_writes() {
        let mut p = Profile::mac_book_like();
        let all = REACTION.iter().chain(GROUPS.iter().flat_map(|g| g.knobs));
        for k in all {
            for position in [0.0, 0.37, 1.0] {
                let v = match k.scale {
                    Scale::Even { from, to, step } => from + ((to - from) * position / step).round() * step,
                    Scale::Notches(all) => all[(position * (all.len() - 1) as f64) as usize],
                };
                (k.set)(&mut p, 0, v);
                assert_eq!((k.get)(&p, 0), v, "{}", k.name);
                let before = p.clone();
                p.sanitize();
                assert!(p.changes_from(&before).is_empty(), "{}: {v} is out of the daemon's range", k.name);
            }
        }
        for g in GROUPS {
            let on = (g.get)(&p);
            (g.set)(&mut p, !on);
            assert_eq!((g.get)(&p), !on, "{}", g.name);
        }
    }
}
