//! What the window looks like. Each view draws the state of the `App` and turns
//! what the person does into calls on it.

mod channel;
mod curve;
mod panel;
mod parts;
mod past;
mod sidebar;
mod usual;

use crate::app::{App, Link};
use crate::paint::*;
use crate::theme::*;
use crate::ui::{id, Cursor, Key, Ui};

/// The part at the top where the window is taken and moved.
pub const HEAD: f32 = 34.0;
const MARGIN: f32 = 14.0;
const GAP: f32 = 12.0;
const SIDEBAR: f32 = 246.0;
const CENTER: f32 = 738.0;
const PANEL: f32 = 300.0;

/// One size for each mode: every part has its place, and nothing reflows.
pub fn size(developer: bool) -> (f32, f32) {
    let w = 2.0 * MARGIN + SIDEBAR + GAP + CENTER;
    if developer {
        (w + GAP + PANEL, 900.0)
    } else {
        (w, 784.0)
    }
}

/// What the person asks of the window itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    Minimize,
    Close,
}

const BUTTON: f32 = 44.0;

/// Whether the window can be taken here and moved.
pub fn is_handle(p: Point, developer: bool) -> bool {
    p.y < HEAD && p.x < size(developer).0 - 2.0 * BUTTON
}

pub fn window(ui: &mut Ui, app: &mut App) -> Option<Ask> {
    let (w, h) = size(app.developer);
    let whole = rect(0.0, 0.0, w, h);
    shortcuts(ui, app);
    let mut r = whole;
    let head = r.take_top(HEAD);
    r.take_bottom(MARGIN);
    r.take_left(MARGIN);
    r.take_right(MARGIN);
    let side = r.take_left(SIDEBAR);
    r.take_left(GAP);
    let center = r.take_left(CENTER);
    r.take_left(GAP);

    sidebar::draw(ui, app, side);
    ui.card(center);
    if app.config().is_some() {
        channel::draw(ui, app, center.inset(16.0, 14.0));
    } else if let Link::Down { orphaned, .. } = app.link {
        let who = if orphaned { "Nobody drives the fans: they stay at their last speed." } else { "The BIOS has the fans." };
        parts::empty(
            ui,
            center,
            "The daemon is not running",
            &format!("{who} The curves come back here as soon as the daemon runs."),
        );
    }
    if app.developer {
        ui.card(r);
        panel::draw(ui, app, r);
    }
    if let Some((text, until)) = app.hint.clone() {
        hint(ui, whole, &text);
        ui.again_in(until - app.now);
    }
    let ask = head_buttons(ui, head);
    ui.finish(whole);
    // A draft lives in the hand. If the hand is gone without a word (the
    // window was minimized), what is shown must be what is in force.
    if !ui.holding() {
        app.drop_draft();
    }
    ask
}

fn shortcuts(ui: &mut Ui, app: &mut App) {
    if ui.typing() {
        return;
    }
    if ui.key(Key::Undo) {
        app.undo();
    }
    if ui.key(Key::Redo) {
        app.redo();
    }
}

fn head_buttons(ui: &mut Ui, mut head: Rect) -> Option<Ask> {
    let mut ask = None;
    for (what, name) in [(Ask::Close, "close"), (Ask::Minimize, "minimize")] {
        let r = head.take_right(BUTTON);
        let id = id(("head", name));
        let t = ui.touch(id, r);
        let glow = ui.motion(id, f32::from(u8::from(t.over)), 0.1);
        ui.p.fill(r, 0.0, WHITE.alpha(0.09 * glow));
        let ink = QUIET.mix(STRONG, glow);
        let c = pt(r.mid_x(), r.mid_y());
        if what == Ask::Close {
            for s in [-1.0, 1.0] {
                ui.p.line(pt(c.x - 4.5, c.y - 4.5 * s), pt(c.x + 4.5, c.y + 4.5 * s), 1.1, ink, Dash::Solid);
            }
        } else {
            ui.p.line(pt(c.x - 5.0, c.y), pt(c.x + 5.0, c.y), 1.1, ink, Dash::Solid);
        }
        if t.focused {
            ui.focus_ring(r.inset(4.0, 4.0), 4.0);
        }
        if t.clicked {
            ask = Some(what);
        }
    }
    ask
}

fn hint(ui: &mut Ui, whole: Rect, text: &str) {
    let w = ui.p.width(text, TEXT).min(whole.w - 80.0) + 32.0;
    let r = rect(whole.mid_x() - w / 2.0, whole.bottom() - 56.0, w, 34.0);
    ui.p.fill(r, 17.0, RAISED);
    ui.p.stroke(r, 17.0, 1.0, WHITE.alpha(0.18));
    ui.p.text(r.inset(16.0, 0.0), text, TEXT, STRONG, Align::Center);
    ui.cursor = Cursor::Arrow;
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use fan_core::insight::{Finding, Fix, Weight};
    use fan_core::journal::{Event, Kind};
    use fan_core::proto::{ControlInfo, Inventory, ProfileReply, Request, SensorInfo, Status};
    use fan_core::store::col;
    use fan_core::whatif::Stats;
    use fan_core::{ChannelStatus, OutputReason, Profile, SensorKind};

    use super::*;
    use crate::app::{News, Tab, RANGES};
    use crate::ui::testing::*;
    use crate::ui::{Input, Memory};
    use crate::work::{Answer, Degree};

    const NOW: f64 = 1.797e9;

    fn stats() -> Stats {
        Stats { hours: 160.0, starts: 1, ..Default::default() }
    }

    /// Between 40° and 60°, with the clocks known up to 55°.
    fn degree(t: i32) -> Degree {
        let known = |ghz| if (40..55).contains(&t) { ghz } else { f32::NAN };
        Degree { share: if (40..60).contains(&t) { 0.05 } else { 0.0 }, cpu: known(4.4), gpu: known(2.1) }
    }

    /// A PC with three channels, a day of history and something to say on
    /// every tab.
    fn app() -> App {
        let mut a = App::new(NOW);
        let mut p = Profile::mac_book_like();
        let mut gpu = p.channels[1].clone();
        gpu.name = "GPU fans".into();
        p.channels.push(gpu);
        for (i, ch) in p.channels.iter_mut().enumerate() {
            ch.sensor_ids = vec!["cpu".into()];
            ch.control_ids = vec![format!("f{i}"), format!("g{i}")];
        }
        p.heat_guard_enabled = false;
        a.hear(News::Profile(Box::new(ProfileReply { ok: true, read_only: false, revision: 1, profile: p.clone() })));
        let channel = |name: &str, reason| ChannelStatus {
            name: name.into(),
            raw_temp: Some(61.0),
            effective_temp: 58.0,
            target_percent: 20.0,
            output_percent: 20.0,
            applied: true,
            in_charge: true,
            rpms: vec![Some(0.0), None],
            stuck: vec![true, false],
            reason,
            reason_level: 10.0,
            reason_seconds: 4.0,
        };
        let channels = vec![
            channel("CPU cooler", OutputReason::StepDownHold),
            channel("Case fans", OutputReason::RampUp),
            channel("GPU fans", OutputReason::None),
        ];
        a.hear(News::Status(Box::new(Status {
            ok: true,
            tick: 1,
            time: NOW,
            applying: true,
            cpu_ghz: Some(4.9),
            gpu_ghz: Some(1.7),
            channels,
            ..Default::default()
        })));
        let sensor = |id: &str, name: &str| SensorInfo {
            id: id.into(),
            name: name.into(),
            kind: SensorKind::Temp,
            role: Default::default(),
            value: Some(61.0),
        };
        let control = |id: String| ControlInfo {
            name: format!("Fan {id}"),
            id,
            rpm: Some(700.0),
            min_percent: None,
            tach_floor_rpm: Some(293.0),
            zero_is_automatic: false,
            truth: None,
        };
        a.hear(News::Inventory(Box::new(Inventory {
            ok: true,
            version: env!("CARGO_PKG_VERSION").into(),
            sensors: vec![sensor("cpu", "CPU die"), sensor("b", "Board thermistor 0 (“CPU” in other tools)")],
            controls: ["f0", "f1", "f2", "g0", "spare"].map(|c| control(c.into())).into(),
            ..Default::default()
        })));
        for i in 0..2000 {
            let t = NOW - 60_000.0 + f64::from(i) * 30.0;
            if (400..700).contains(&i) {
                continue; // the PC was off
            }
            let wave = 45.0 + 10.0 * (i as f32 / 60.0).sin();
            let raw = if i % 97 == 0 { f32::NAN } else { wave + 2.0 };
            for ch in 0..3 {
                let names = ["avg", "raw", "out", "on"].map(|what| col::channel(ch, what));
                let out = if wave < 45.0 { 0.0 } else { 20.0 };
                let on = if (1000..1100).contains(&i) { 0.0 } else { 1.0 }; // a pause
                let row = [wave, raw, out, on];
                let mut row: Vec<(&str, f32)> = names.iter().map(String::as_str).zip(row).collect();
                row.push((col::CPU_CLOCK, 4.4));
                a.history.fine.push(t, &row);
            }
        }
        a.preview = Some(Answer {
            channel: 0,
            era: 0,
            hours: 100.0,
            days: 7.0,
            settled: stats(),
            changed: None,
            ghost: None,
            usual: (0..111).map(degree).collect(),
            peak: 59.0,
            measured: true,
        });
        let finding = |title: &str, label: &str, change: fn(&mut Profile)| Finding {
            weight: Weight::Problem,
            channel: Some(1),
            title: title.into(),
            text: "For long.".into(),
            fix: Some(Fix { label: label.into(), change: Arc::new(change), effect: None }),
        };
        a.findings = Some(vec![
            finding("The CPU was hot", "Turn the heat guard on", |p| p.heat_guard_enabled = true),
            finding("The fans start often", "Move the first step", |p| p.channels[1].points[1].temp_c = 41.0),
        ]);
        let event = |n: u32| Event {
            t: NOW - f64::from(n) * 7000.0,
            kind: Kind::Start,
            channel: Some("Case fans".into()),
            text: format!("started {n}"),
        };
        a.hear(News::Journal { events: (0..30).rev().map(|n| (u64::from(30 - n), event(n))).collect(), all: true });
        a
    }

    fn look(a: &mut App, m: &mut Memory, input: Input) -> Sheet {
        let (_, sheet) = step(m, input, |ui| window(ui, a));
        for (_, text) in &sheet.texts {
            assert!(!text.contains("NaN") && !text.contains("inf"), "“{text}” on the screen");
        }
        sheet
    }

    /// Finds a word on the screen and clicks it.
    fn click_on(a: &mut App, word: &str) {
        let mut m = Memory::default();
        let r = look(a, &mut m, Input::default()).find(word).unwrap_or_else(|| panic!("no “{word}” on the screen"));
        let place = pt(r.x + r.w.min(20.0) / 2.0, r.mid_y());
        look(a, &mut m, Input { pressed: true, ..at(place) });
        look(a, &mut m, Input { released: true, ..at(place) });
    }

    fn sent(a: &mut App) -> Option<Profile> {
        a.outbox.drain(..).find_map(|r| if let Request::UpdateProfile { profile } = r { Some(*profile) } else { None })
    }

    #[test]
    fn everything_can_be_drawn_in_every_state() {
        type Change = fn(&mut App);
        let states: [(&str, Change); 10] = [
            ("as usual", |_| {}),
            ("no clocks", |a| {
                (a.status.cpu_ghz, a.status.gpu_ghz) = (None, None);
                a.preview.as_mut().unwrap().usual.iter_mut().for_each(|d| (d.cpu, d.gpu) = (f32::NAN, f32::NAN));
            }),
            ("no daemon yet", |a| *a = App::new(NOW)),
            ("the daemon is gone", |a| a.hear(News::Down { why: "The daemon has stopped".into(), orphaned: true })),
            ("no channels", |a| a.profile.channels.clear()),
            ("no history", |a| a.history = Default::default()),
            ("no readings", |a| {
                for c in &mut a.status.channels {
                    (c.raw_temp, c.effective_temp, c.rpms) = (None, f64::NAN, vec![None, None]);
                }
            }),
            ("fewer channels in the state than in the settings", |a| a.status.channels.truncate(1)),
            ("a channel without anything", |a| {
                for c in &mut a.profile.channels {
                    c.sensor_ids.clear();
                    c.control_ids.clear();
                }
            }),
            ("nothing to say", |a| {
                a.findings = Some(Vec::new());
                a.journal.clear();
            }),
        ];
        for (_, change) in states {
            for tab in [Tab::Response, Tab::Fans, Tab::Journal, Tab::Checkup] {
                for (i, (_, seconds)) in RANGES.iter().enumerate() {
                    let mut a = app();
                    change(&mut a);
                    a.tab = tab;
                    a.developer = i % 3 != 2;
                    a.view.seconds = *seconds;
                    a.select(i % 3);
                    let mut m = Memory::default();
                    look(&mut a, &mut m, Input::default());
                    // With the pointer on the curve, on the speeds under it,
                    // on the history, and on the panel.
                    for p in [pt(560.0, 300.0), pt(560.0, 455.0), pt(620.0, 700.0), pt(1200.0, 300.0)] {
                        look(&mut a, &mut m, Input { wheel: 1.0, now: 1.0, ..at(p) });
                        look(&mut a, &mut m, Input { now: 3.0, ..at(p) });
                    }
                }
            }
        }
    }

    #[test]
    fn words_do_what_they_say() {
        let mut a = app();
        click_on(&mut a, "Pause");
        assert!(matches!(a.outbox.pop(), Some(Request::Pause)));
        click_on(&mut a, "Performance");
        assert_eq!(sent(&mut a).unwrap().name, "Performance");
        click_on(&mut a, "Stop all fans");
        assert!(matches!(a.outbox.pop(), Some(Request::SetFansStopped { enabled: true })));
        click_on(&mut a, "24 h");
        assert_eq!(a.view.seconds, 86_400.0);
        click_on(&mut a, "Case fans");
        assert_eq!(a.channel, 1);
        click_on(&mut a, "Developer mode");
        assert!(!a.developer);
    }

    #[test]
    fn a_drag_over_the_history_zooms_into_what_it_marks() {
        let mut a = app();
        a.view.seconds = 21_600.0;
        let mut m = Memory::default();
        m.still = true;
        let (left, right) = (pt(500.0, 700.0), pt(700.0, 760.0));
        let drag = |a: &mut App, m: &mut Memory, from: Point, to: Point, input: Input| {
            look(a, m, Input { pressed: true, ..at(from) });
            let sheet = look(a, m, Input { mouse: Some(to), ..input.clone() });
            look(a, m, Input { released: true, mouse: Some(to), ..input });
            sheet
        };
        let whole = a.stretch();
        // A click with an unsteady hand is no zoom, and Escape lets go.
        drag(&mut a, &mut m, left, pt(502.0, 700.0), Input::default());
        drag(&mut a, &mut m, left, right, Input { keys: vec![Key::Escape], ..Default::default() });
        assert_eq!(a.stretch(), whole);
        // From right to left it is the same as from left to right.
        let sheet = drag(&mut a, &mut m, right, left, Input::default());
        assert!(sheet.has("·  1 h"), "the axis says how much is marked");
        let (from, to) = a.stretch();
        assert!(from > whole.0 && to < whole.1 && a.grip.is_none());
        // The wheel and Shift move the time without a change of its width.
        drag(&mut a, &mut m, left, right, Input { shift: true, ..Default::default() });
        assert!(a.stretch().0 < from && (a.view.seconds - (to - from)).abs() < 1e-6);
        // Beyond the edge the mark ends at the edge.
        drag(&mut a, &mut m, left, pt(5000.0, 0.0), Input::default());
        assert!(a.stretch().1 <= a.now && a.view.seconds < to - from);
        click_on(&mut a, "Zoom out");
        click_on(&mut a, "Zoom out");
        assert_eq!(a.stretch(), whole);
        assert!(!look(&mut a, &mut m, Input::default()).has("Back to now"));
    }

    #[test]
    fn the_history_is_deleted_only_after_a_second_yes() {
        let mut a = app();
        a.developer = true;
        let mut m = Memory::default();
        // The button is at the very end of a long panel.
        for i in 0..60 {
            look(&mut a, &mut m, Input { wheel: -3.0, now: f64::from(i), ..at(pt(1180.0, 500.0)) });
        }
        let press = |a: &mut App, m: &mut Memory, word: &str| {
            let r =
                look(a, m, Input { now: 99.0, ..Default::default() }).find(word).unwrap_or_else(|| panic!("no “{word}”"));
            for input in [
                Input { pressed: true, ..at(pt(r.mid_x(), r.mid_y())) },
                Input { released: true, ..at(pt(r.mid_x(), r.mid_y())) },
            ] {
                look(a, m, Input { now: 99.0, ..input });
            }
        };
        press(&mut a, &mut m, "Delete the history");
        assert!(a.outbox.is_empty());
        press(&mut a, &mut m, "Keep");
        press(&mut a, &mut m, "Delete the history");
        press(&mut a, &mut m, "Delete");
        assert!(matches!(a.outbox[..], [Request::ClearHistory]));
    }

    #[test]
    fn a_finding_is_fixed_with_one_click_and_taken_back_with_undo() {
        let mut a = app();
        a.tab = Tab::Checkup;
        click_on(&mut a, "Turn the heat guard on");
        assert!(sent(&mut a).unwrap().heat_guard_enabled);
        let mut m = Memory::default();
        let sheet = look(&mut a, &mut m, Input::default());
        assert!(sheet.has("Ctrl+Z takes it back") && !sheet.has("The CPU was hot"));
        look(&mut a, &mut m, Input { keys: vec![Key::Undo], ..Default::default() });
        assert!(!sent(&mut a).unwrap().heat_guard_enabled);
        // Both fixes of one checkup, one right after the other.
        let mut a = app();
        a.tab = Tab::Checkup;
        assert_eq!(a.profile.name, "Quiet (MacBook-like)");
        click_on(&mut a, "Turn the heat guard on");
        a.hint = None;
        click_on(&mut a, "Move the first step");
        a.outbox.remove(0);
        let p = sent(&mut a).unwrap();
        assert!(p.heat_guard_enabled && p.channels[1].points[1].temp_c == 41.0);
        assert_eq!(p.name, "Custom", "the curve is no preset any more");
    }

    /// The middle of all places where the pointer brings up this label.
    fn where_is(a: &mut App, m: &mut Memory, label: &str) -> Point {
        let grid = (30..90).flat_map(|x| (12..46).map(move |y| pt(x as f32 * 11.0, y as f32 * 11.0)));
        let hits: Vec<Point> = grid.filter(|p| look(a, m, at(*p)).has(label)).collect();
        let n = hits.len() as f32;
        assert!(n > 0.0, "“{label}” is nowhere");
        pt(hits.iter().map(|p| p.x).sum::<f32>() / n, hits.iter().map(|p| p.y).sum::<f32>() / n)
    }

    #[test]
    fn a_point_of_the_curve_moves_with_the_hand() {
        let mut a = app();
        let mut m = Memory::default();
        let place = where_is(&mut a, &mut m, "from 50° at 10%");
        look(&mut a, &mut m, Input { pressed: true, ..at(place) });
        // A click that trembles moves nothing.
        look(&mut a, &mut m, at(pt(place.x + 1.0, place.y + 1.0)));
        assert!(a.draft.is_none());
        let there = pt(place.x + 21.0, place.y - 31.0);
        let sheet = look(&mut a, &mut m, at(there));
        assert!(sheet.has("from 53° at 20%"), "it follows: {:?}", sheet.texts.iter().find(|(_, t)| t.starts_with("from ")));
        assert!(a.outbox.is_empty(), "nothing is sent before it lets go");
        look(&mut a, &mut m, Input { released: true, ..at(there) });
        let points = sent(&mut a).unwrap().channels[0].points.clone();
        assert_eq!((points[1].temp_c, points[1].percent), (53.0, 20.0));
        // Right-click removes, double-click adds.
        look(&mut a, &mut m, Input { right_pressed: true, ..at(there) });
        assert_eq!(sent(&mut a).unwrap().channels[0].points.len(), points.len() - 1);
        look(&mut a, &mut m, at(there));
        look(&mut a, &mut m, Input { pressed: true, double: true, ..at(there) });
        assert_eq!(sent(&mut a).unwrap().channels[0].points.len(), points.len());
    }

    #[test]
    fn a_step_beyond_the_chart_breaks_nothing() {
        let mut a = app();
        let mut m = Memory::default();
        let place = where_is(&mut a, &mut m, "from 50° at 10%");
        // A file edited by hand can have it.
        a.profile.channels[0].points.last_mut().unwrap().temp_c = 112.0;
        let there = pt(place.x + 62.0 * 8.375, place.y - 280.0);
        assert!(look(&mut a, &mut m, at(there)).has("from 112° at 100%"));
    }

    #[test]
    fn the_speeds_of_the_cpu_and_the_gpu_lie_under_the_curve() {
        let mut a = app();
        let mut m = Memory::default();
        // Each channel has the parts that its fans cool.
        for (channel, cpu, gpu) in [(0, true, false), (2, false, true), (1, true, true)] {
            a.select(channel);
            a.preview = app().preview.map(|p| Answer { channel, ..p });
            let sheet = look(&mut a, &mut m, Input::default());
            assert_eq!((sheet.has("now 4.9 GHz"), sheet.has("now 1.7 GHz")), (cpu, gpu), "channel {channel}");
        }
        let lane = look(&mut a, &mut m, Input::default()).find("now 4.9 GHz").expect("the speed now").mid_y();
        // Anywhere on the chart the pointer brings up the speeds at its
        // temperature; when it rests on the bars, a sentence says it.
        let x = where_is(&mut a, &mut m, "4.4 GHz").x;
        look(&mut a, &mut m, Input { now: 1.0, ..at(pt(x, lane)) });
        let sheet = look(&mut a, &mut m, Input { now: 2.0, ..at(pt(x, lane)) });
        assert!(sheet.find("4.4 GHz").is_some() && sheet.find("2.1 GHz").is_some());
        assert!(sheet.has("the CPU ran at 4.4 GHz and the GPU at 2.1 GHz on average."), "{:?}", sheet.texts.last());
        // Ten degrees further nobody has recorded a clock.
        look(&mut a, &mut m, Input { now: 3.0, ..at(pt(x + 84.0, lane)) });
        let sheet = look(&mut a, &mut m, Input { now: 4.0, ..at(pt(x + 84.0, lane)) });
        assert!(sheet.has("is not recorded yet") && !sheet.has("4.4 GHz"));
        // A PC without an NVIDIA card has no lane for one.
        a.status.gpu_ghz = None;
        assert!(look(&mut a, &mut m, at(pt(x, lane))).find("2.1 GHz").is_some(), "the record still knows it");
        a.preview.as_mut().unwrap().usual.iter_mut().for_each(|d| d.gpu = f32::NAN);
        let sheet = look(&mut a, &mut m, at(pt(x, lane + 20.0)));
        assert!(sheet.find("4.4 GHz").is_some() && !sheet.has("2.1 GHz"));
    }

    #[test]
    fn a_slider_that_scrolls_away_is_still_in_the_hand() {
        let mut a = app();
        let mut m = Memory::default();
        let r = look(&mut a, &mut m, Input::default()).find("Ramp up").unwrap();
        let bar = pt(r.x + 200.0, r.y + 28.0);
        look(&mut a, &mut m, Input { pressed: true, ..at(bar) });
        for i in 1..20 {
            // The wheel turns while the button is down.
            look(&mut a, &mut m, Input { wheel: if i < 3 { -1.0 } else { 0.0 }, now: f64::from(i), ..at(bar) });
        }
        assert!(a.draft.is_some() && a.outbox.is_empty());
        look(&mut a, &mut m, Input { released: true, now: 20.0, ..at(bar) });
        assert!(sent(&mut a).is_some_and(|p| p.channels[0].slew_up_percent_per_sec > 9.0) && a.draft.is_none());
        // The window is minimized under the hand: nothing half done stays.
        look(
            &mut a,
            &mut m,
            Input { pressed: true, now: 21.0, ..at(where_is(&mut app(), &mut Memory::default(), "from 50° at 10%")) },
        );
        look(&mut a, &mut m, Input { now: 21.0, ..at(pt(700.0, 200.0)) });
        assert!(a.draft.is_some());
        m.let_go();
        look(&mut a, &mut m, Input { now: 22.0, ..Default::default() });
        assert!(a.draft.is_none() && a.outbox.is_empty());
    }

    #[test]
    fn a_fan_that_stands_still_shows() {
        let mut a = app();
        a.select(1);
        let sheet = look(&mut a, &mut Memory::default(), Input::default());
        assert!(sheet.has("stands still"));
        assert!(sheet.has("not found"), "g1 is in the settings and not in the PC");
        assert_eq!(a.link, Link::Up);
    }

    #[test]
    fn a_window_beside_another_fan_control_says_both_versions() {
        let own = env!("CARGO_PKG_VERSION");
        let mut a = app();
        assert!(look(&mut a, &mut Memory::default(), Input::default()).has(&format!("Version {own}")));
        a.inventory.version = "0.9".into();
        let sheet = look(&mut a, &mut Memory::default(), Input::default());
        assert!(sheet.has(&format!("Window {own}")) && sheet.has("Fan control 0.9"));
    }

    #[test]
    fn no_part_of_the_window_answers_where_it_is_taken_to_be_moved() {
        let (w, _) = size(true);
        assert!(is_handle(pt(300.0, 10.0), true) && !is_handle(pt(300.0, HEAD), true));
        assert!(!is_handle(pt(w - 20.0, 10.0), true) && !is_handle(pt(w - 60.0, 10.0), true));
    }
}
