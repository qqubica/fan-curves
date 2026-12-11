//! Developer mode: every tuning knob, the sensor/header assignment and the
//! app-level switches.
//!
//! The organising idea — a single narrow column of titled
//! groups where **the master checkbox IS the group header**, explanations live
//! in tooltips, and a group whose switch is off dims but STAYS EDITABLE
//! (settings must be reachable with the checkbox off).
//!
//! Every widget edits the UI's draft profile; `App` pushes the draft to the
//! daemon whenever it changed, and the engine's settings fingerprint
//! instant-applies it on the next tick.

use eframe::egui::{
    Align, Checkbox, Color32, FontId, Layout, RichText,
    ScrollArea, Slider, Ui,
};

use fan_core::Profile;

use crate::client::{Inventory, SourceItem};
use crate::{AMBER, DIM, FAINT, TEXT};

pub const PANEL_WIDTH: f32 = 300.0;

/// Averaging window slider: a notch index, not seconds — 5 s steps up to
/// 2 min, then 30 s steps to 5 min,
/// so the useful low end is not squeezed into the first tenth of the track.
pub fn avg_notch_to_seconds(notch: i32) -> f64 {
    if notch <= 24 {
        (notch * 5) as f64 // 0 … 120 s
    } else {
        (120 + (notch - 24) * 30) as f64 // 150 … 300 s
    }
}

pub fn avg_seconds_to_notch(secs: f64) -> i32 {
    if secs <= 120.0 {
        (secs / 5.0).round() as i32
    } else {
        24 + ((secs - 120.0) / 30.0).round() as i32
    }
}

const AVG_MAX_NOTCH: i32 = 30; // 5 min

/// "45 s" under a minute, "2 min" on the minute, "1 min 30 s" otherwise. Used
/// for every duration knob.
fn format_duration(secs: f64) -> String {
    let s = secs.round() as i64;
    if s < 60 {
        format!("{s} s")
    } else if s % 60 == 0 {
        format!("{} min", s / 60)
    } else {
        format!("{} min {} s", s / 60, s % 60)
    }
}

fn micro(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(FontId::proportional(9.5)).color(FAINT));
}

fn control_row(ui: &mut Ui, profile: &mut Profile, channel: usize, control: &SourceItem, changed: &mut Edited) {
    let mut on = profile.channels.get(channel)
        .is_some_and(|ch| ch.control_ids.iter().any(|id| id == &control.id));
    let owner = profile.channels.iter()
        .position(|ch| ch.control_ids.iter().any(|id| id == &control.id));
    let elsewhere = owner.filter(|i| *i != channel);
    ui.horizontal_top(|ui| {
        if ui.add(Checkbox::without_text(&mut on)).changed() {
            profile.assign_control(channel, &control.id, on);
            changed.app(true);
        }
        ui.label(RichText::new(control.value.map_or("      \u{2014}".into(), |v| format!("{v:>5.0} r")))
            .font(FontId::monospace(10.5))
            .color(if control.value.is_some() { TEXT } else { FAINT }));
        ui.label(RichText::new(&control.name)
            .font(FontId::monospace(10.5))
            .color(if elsewhere.is_some() { FAINT } else { DIM }));
    });
    if let Some(i) = elsewhere {
        if let Some(other) = profile.channels.get(i) {
            ui.label(RichText::new(format!("         driven by \u{201c}{}\u{201d}", other.name))
                .font(FontId::proportional(9.0))
                .color(FAINT));
        }
    }
}

/// Label on the left, value hard right, on ONE line. Must be inside a
/// `horizontal` scope: a right-to-left layout in a vertical Ui claims all the
/// remaining height and stretches the whole group.
fn label_value_row(ui: &mut Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        micro(ui, label);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(value).font(FontId::monospace(10.5)).color(TEXT));
        });
    });
}

/// Letter-spaced micro-label, the panel's header style ("S A F E T Y  F L O O R").
pub fn tracked(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for (i, c) in text.chars().enumerate() {
        if i > 0 {
            out.push(if c == ' ' { ' ' } else { '\u{2009}' });
        }
        out.push(c);
    }
    out
}

/// A titled group. `switch` makes the header a master checkbox; the body dims
/// to 45 % when the switch is off but stays interactive.
///
/// No frame of its own: the whole panel is ONE card, and per-group boxes
/// would read as a stack of panels instead of one.
fn group<R>(
    ui: &mut Ui,
    title: &str,
    tooltip: &str,
    switch: Option<&mut bool>,
    body: impl FnOnce(&mut Ui) -> R,
) -> R {
    let enabled = switch.as_ref().map(|s| **s).unwrap_or(true);
    let header = RichText::new(tracked(title))
        .font(FontId::proportional(9.5))
        .color(if enabled { TEXT } else { DIM });
    match switch {
        Some(flag) => {
            let r = ui.add(Checkbox::new(flag, header));
            if !tooltip.is_empty() {
                r.on_hover_text(tooltip);
            }
        }
        None => {
            ui.label(header);
        }
    }
    ui.add_space(5.0);
    let out = ui
        .scope(|ui| {
            // Dim, don't disable — settings stay reachable with the switch off.
            if !enabled {
                ui.set_opacity(0.45);
            }
            body(ui)
        })
        .inner;
    ui.add_space(14.0);
    out
}

/// How a knob's value is written out.
enum Fmt {
    /// Whole number plus a unit, e.g. "25 %".
    Unit(&'static str),
    /// One optional decimal plus a unit, e.g. "1.5 °C", "9 %/s".
    Decimal(&'static str),
    /// "45 s" / "2 min" / "1 min 30 s".
    Duration,
    /// "1 step" / "3 steps".
    Steps,
}

fn render(value: f64, fmt: &Fmt) -> String {
    match fmt {
        Fmt::Unit(u) => format!("{value:.0}{u}"),
        Fmt::Decimal(u) => {
            if (value - value.round()).abs() < 0.05 {
                format!("{value:.0}{u}")
            } else {
                format!("{value:.1}{u}")
            }
        }
        Fmt::Duration => format_duration(value),
        Fmt::Steps if value.round() == 1.0 => "1 step".into(),
        Fmt::Steps => format!("{value:.0} steps"),
    }
}

/// Slider row: label + value on one line, slider under it. The value snaps
/// to multiples of `step`.
fn knob(
    ui: &mut Ui,
    label: &str,
    tooltip: &str,
    value: &mut f64,
    range: std::ops::RangeInclusive<f64>,
    step: f64,
    fmt: Fmt,
) -> bool {
    label_value_row(ui, label, &render(*value, &fmt));
    let before = *value;
    let r = ui.add(Slider::new(value, range).step_by(step).show_value(false));
    ui.add_space(3.0);
    if !tooltip.is_empty() {
        r.on_hover_text(tooltip);
    }
    (*value - before).abs() > f64::EPSILON
}

/// What a frame of the panel changed. `tuning` means the edit belongs to the
/// profile's tuning (curve/response/floor) and therefore renames it "Custom" —
/// app-level switches deliberately do not (presets don't touch them either).
#[derive(Default)]
pub struct Edited {
    pub any: bool,
    pub tuning: bool,
    /// A refused edit's explanation, shown at the bottom of the window.
    pub hint: Option<String>,
}

impl Edited {
    fn app(&mut self, changed: bool) {
        self.any |= changed;
    }
    fn tuning(&mut self, changed: bool) {
        self.any |= changed;
        self.tuning |= changed;
    }
}

/// True when `sensor` is the only one of the channel's assigned sensors that
/// the backend currently lists. Unticking it would leave the channel without a
/// temperature, and then its fans go back to automatic control. A stale id the
/// backend cannot see gives no reading, so it does not count as another sensor.
fn is_last_sensor(assigned: &[String], listed: &[&SourceItem], sensor: &str) -> bool {
    assigned.iter().any(|id| id == sensor)
        && listed.iter().filter(|s| assigned.contains(&s.id)).count() <= 1
}

fn last_sensor_hint(channel: &str) -> String {
    format!(
        "\u{201c}{channel}\u{201d} needs at least one temperature sensor. Without one, the \
         channel has nothing to follow and its fans go back to automatic control. \
         Tick another sensor first, then untick this one."
    )
}

/// Draw the panel. Returns what changed (the caller pushes to the daemon).
pub fn draw(
    ui: &mut Ui,
    profile: &mut Profile,
    channel: usize,
    inventory: &Inventory,
    daemon_version: &str,
) -> Edited {
    let mut edited = Edited::default();
    let changed = &mut edited;
    ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        // Fit INSIDE the card: the caller fixed the card's content width, and
        // any wider set_width here silently widens the whole card — Frame
        // sizes itself to its child and ScrollArea does not clip the cross
        // axis, which is how the panel's right border ended up off-window.
        ui.set_width(ui.available_width());
        // Full-width slider tracks — egui's default is a fixed ~100 px stub.
        ui.spacing_mut().slider_width = ui.available_width();

        // ---- CHANNEL RESPONSE — the one group with no switch: following the
        // curve at all has no on/off, and its knobs can be flattened one by one.
        if let Some(ch) = profile.channels.get_mut(channel) {
            let title = format!("CHANNEL RESPONSE · {}", ch.name.to_uppercase());
            let c = group(ui, &title, "", None, |ui| {
                let mut c = false;

                let mut notch = avg_seconds_to_notch(ch.averaging_seconds);
                label_value_row(ui, "Averaging window", &format_duration(avg_notch_to_seconds(notch)));
                let r = ui.add(Slider::new(&mut notch, 0..=AVG_MAX_NOTCH).show_value(false));
                ui.add_space(3.0);
                r.on_hover_text(
                    "The curve is driven by the ROLLING AVERAGE over this window, not the live \
                     temperature - the longer it is, the less a short spike can move the fans.",
                );
                let secs = avg_notch_to_seconds(notch);
                if (secs - ch.averaging_seconds).abs() > f64::EPSILON {
                    ch.averaging_seconds = secs;
                    c = true;
                }

                c |= knob(ui, "Step-down hysteresis",
                    "A step down only fires once (average + this) still maps to the lower step - no flapping at a band edge.",
                    &mut ch.hysteresis_c, 0.0..=8.0, 0.5, Fmt::Decimal(" \u{b0}C"));
                c |= knob(ui, "Step-down hold",
                    "The lower band must hold this long before the fan is allowed to step down.",
                    &mut ch.step_down_hold_seconds, 0.0..=60.0, 5.0, Fmt::Unit(" s"));
                let mut steps = f64::from(ch.step_down_steps.clamp(1, 5));
                if knob(ui, "Step down after",
                    "The fan stays at the highest speed it reached until the curve asks for a speed this many steps lower. Then it drops straight to that speed. 1 step = it follows every step down. The lowest step of the curve always lets it drop.",
                    &mut steps, 1.0..=5.0, 1.0, Fmt::Steps)
                {
                    ch.step_down_steps = steps.round() as u8;
                    c = true;
                }
                c |= knob(ui, "Ramp up",
                    "Fastest the commanded % may RISE - this is what makes a ramp audible-smooth instead of stepped.",
                    &mut ch.slew_up_percent_per_sec, 0.5..=20.0, 0.5, Fmt::Decimal(" %/s"));
                c |= knob(ui, "Ramp down",
                    "Fastest the commanded % may FALL.",
                    &mut ch.slew_down_percent_per_sec, 0.5..=10.0, 0.5, Fmt::Decimal(" %/s"));
                c
            });
            changed.tuning(c);
        }

        // ---- SAFETY FLOOR (the switch is app-level; the value is tuning)
        let mut floor_on = profile.safety_floor_enabled;
        let floor_value_changed = group(ui, "SAFETY FLOOR", "", Some(&mut floor_on), |ui| {
            let mut c = false;
            if let Some(ch) = profile.channels.get_mut(channel) {
                c = knob(ui, "Never below",
                    "The engine never writes less than this for the selected channel. With the group off the fans may go all the way to a stop, and the channel becomes trial-stoppable.",
                    &mut ch.min_percent, 0.0..=60.0, 5.0, Fmt::Unit(" %"));
            }
            c
        });
        changed.tuning(floor_value_changed);
        changed.app(floor_on != profile.safety_floor_enabled);
        profile.safety_floor_enabled = floor_on;

        // ---- STOPPED-FAN KICK
        let mut kick_on = profile.idle_kick_enabled;
        let kick_changed = group(ui, "STOPPED-FAN KICK", "", Some(&mut kick_on), |ui| {
            let mut c = false;
            c |= knob(ui, "Kick after stopped for",
                "How long a driven channel must sit at 0 % before it is briefly spun up. All channels.",
                &mut profile.idle_kick_stopped_seconds, 10.0..=300.0, 10.0, Fmt::Duration);
            c |= knob(ui, "Kick speed", "PWM % written while the kick runs.",
                &mut profile.idle_kick_percent, 5.0..=100.0, 5.0, Fmt::Unit(" %"));
            c |= knob(ui, "Kick duration", "How long each kick lasts.",
                &mut profile.idle_kick_seconds, 5.0..=60.0, 5.0, Fmt::Unit(" s"));
            c
        });
        changed.app(kick_changed || kick_on != profile.idle_kick_enabled);
        profile.idle_kick_enabled = kick_on;

        // ---- STOP INSTEAD OF SLOW (zero snap)
        let mut snap_on = profile.zero_snap_enabled;
        let snap_changed = group(ui, "STOP INSTEAD OF SLOW", "", Some(&mut snap_on), |ui| {
            knob(ui, "Stop below",
                "Any curve target above 0 % but under this runs the fan at 0 % instead - meaningful speed or fully stopped, never a slow crawl. All channels.",
                &mut profile.zero_snap_percent, 1.0..=50.0, 1.0, Fmt::Unit(" %"))
        });
        changed.app(snap_changed || snap_on != profile.zero_snap_enabled);
        profile.zero_snap_enabled = snap_on;

        // ---- TRIAL STOPS (stop probe)
        let mut probe_on = profile.stop_probe_enabled;
        let probe_changed = group(ui, "TRIAL STOPS", "", Some(&mut probe_on), |ui| {
            let mut c = false;
            c |= knob(ui, "Steady running before trial",
                "After a fan has run this long with a stable temperature, it is stopped as a trial - if the temperature climbs, curve control resumes at once. All channels.",
                &mut profile.stop_probe_run_seconds, 10.0..=300.0, 10.0, Fmt::Duration);
            c |= knob(ui, "Trial stop length",
                "A stop that dies within this (plus one steady period) counts as failed and arms the retry backoff.",
                &mut profile.stop_probe_seconds, 5.0..=60.0, 5.0, Fmt::Duration);
            c |= knob(ui, "Stable band \u{b7} rise to resume",
                "The temperature must stay inside this band to earn a trial; a rise beyond it while stopped resumes the fan.",
                &mut profile.stop_probe_stable_range_c, 0.5..=5.0, 0.5, Fmt::Decimal(" \u{b0}C"));
            c |= knob(ui, "Retry after failed trial",
                "Wait this long after a failed trial, so a loaded fan never settles into an on/off cycle.",
                &mut profile.stop_probe_retry_seconds, 60.0..=900.0, 30.0, Fmt::Duration);
            c |= knob(ui, "No trials above",
                "Raw-temperature ceiling: a channel hotter than this is never trial-stopped, and a running trial resumes the moment the temperature crosses it.",
                &mut profile.stop_probe_max_temp_c, 50.0..=90.0, 1.0, Fmt::Unit(" \u{b0}C"));
            c
        });
        changed.app(probe_changed || probe_on != profile.stop_probe_enabled);
        profile.stop_probe_enabled = probe_on;

        // ---- INSTANT APPLY (bare header checkbox)
        let mut instant = profile.instant_apply_enabled;
        if ui
            .add(Checkbox::new(&mut instant, RichText::new(tracked("INSTANT APPLY")).font(FontId::proportional(9.5)).color(TEXT)))
            .on_hover_text(
                "A setting you change here is adopted on the very next tick: no step-down hold to \
                 wait out, no slew glide - the fan jumps to what the new setting asks for. Off, the \
                 edit is read at once but only FELT after the normal holds and ramps.",
            )
            .changed()
        {
            profile.instant_apply_enabled = instant;
            changed.app(true);
        }
        ui.add_space(10.0);

        // ---- SOURCES
        group(ui, "SOURCES", "", None, |ui| {
            let temperature_sensors: Vec<_> = inventory.sensors.iter().filter(|s| !s.is_rpm).collect();
            micro(ui, &format!("Temperature sensors ({}) — max wins", temperature_sensors.len()));
            ui.add_space(3.0);
            let mut sensor_rows = 0;
            for s in &temperature_sensors {
                sensor_rows += 1;
                let mut on = profile.channels.get(channel)
                    .is_some_and(|c| c.sensor_ids.contains(&s.id));
                let last = profile.channels.get(channel)
                    .is_some_and(|c| is_last_sensor(&c.sensor_ids, &temperature_sensors, &s.id));
                ui.horizontal_top(|ui| {
                    let r = ui.add(Checkbox::without_text(&mut on));
                    if r.changed() {
                        if let Some(ch) = profile.channels.get_mut(channel) {
                            if on {
                                ch.sensor_ids.push(s.id.clone());
                                changed.app(true);
                            } else if last {
                                // Refused: the next frame draws it ticked again.
                                changed.hint = Some(last_sensor_hint(&ch.name));
                                ui.ctx().request_repaint();
                            } else {
                                ch.sensor_ids.retain(|i| *i != s.id);
                                changed.app(true);
                            }
                            // Assignment describes the machine, not the tuning,
                            // so it must NOT rename the profile "Custom".
                        }
                    }
                    if last {
                        r.on_hover_text("The only sensor of this channel. Tick another sensor first.");
                    }
                    ui.label(RichText::new(s.value.map_or("     \u{2014}".into(), |v| format!("{v:>5.1}\u{b0}")))
                        .font(FontId::monospace(10.5))
                        .color(if s.value.is_some() { TEXT } else { FAINT }));
                    ui.label(RichText::new(&s.name).font(FontId::monospace(10.5)).color(DIM));
                });
            }
            if sensor_rows == 0 {
                micro(ui, "No temperature sensors found.");
            }

            let (gpu_controls, header_controls): (Vec<_>, Vec<_>) = inventory.controls.iter()
                .partition(|c| c.id.to_ascii_lowercase().starts_with("/nvidiagpu/"));
            ui.add_space(9.0);
            if !gpu_controls.is_empty() {
                micro(ui, &format!("GPU fan controls ({})", gpu_controls.len()));
                micro(ui, "Physical fans may share one control.");
                ui.add_space(3.0);
                for c in gpu_controls {
                    control_row(ui, profile, channel, c, changed);
                }
                ui.add_space(7.0);
            }
            micro(ui, &format!("Fan headers ({})", header_controls.len()));
            ui.add_space(3.0);
            if header_controls.is_empty() && inventory.controls.is_empty() {
                micro(ui, "No controllable fans found.");
            }
            for c in header_controls {
                control_row(ui, profile, channel, c, changed);
            }
        });

        // ---- app plumbing
        let mut logging = profile.telemetry_logging_enabled;
        if ui
            .add(Checkbox::new(&mut logging, RichText::new(tracked("REVIEW LOGGING")).font(FontId::proportional(9.5)).color(TEXT)))
            .on_hover_text(
                "The review log: one CSV row per channel per tick (every controller input and \
                 output, daily file, 7 days kept) plus behavior.txt, which records only the \
                 changes - fan on/off, target steps, reason transitions and a full settings line \
                 whenever a knob moves. Off writes nothing.",
            )
            .changed()
        {
            profile.telemetry_logging_enabled = logging;
            changed.app(true);
        }
        ui.add_space(10.0);

        // ---- BACKEND (info only)
        group(ui, "BACKEND", "", None, |ui| {
            let info = |ui: &mut Ui, text: String, color: Color32| {
                ui.label(RichText::new(text).font(FontId::monospace(9.5)).color(color));
            };
            info(ui, inventory.backend.clone(), DIM);
            info(ui, format!("daemon v{daemon_version}"), FAINT);
            info(ui, inventory.config_path.clone(), FAINT);
            if inventory.read_only {
                info(ui, "profile is READ-ONLY - edits apply live, nothing is saved".into(), AMBER);
            }
            if inventory.simulated {
                info(ui, "simulation - no real fans are being driven".into(), AMBER);
            }
        });
    });
    edited
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sensor(id: &str) -> SourceItem {
        SourceItem { id: id.into(), ..Default::default() }
    }

    #[test]
    fn the_only_listed_sensor_is_locked() {
        let (a, b) = (sensor("a"), sensor("b"));
        let listed = [&a, &b];
        let one = vec!["a".to_string()];
        assert!(is_last_sensor(&one, &listed, "a"));
        assert!(!is_last_sensor(&one, &listed, "b")); // not assigned: ticking is free
        let two = vec!["a".to_string(), "b".to_string()];
        assert!(!is_last_sensor(&two, &listed, "a"));
        assert!(!is_last_sensor(&two, &listed, "b"));
    }

    #[test]
    fn a_stale_id_is_not_another_sensor() {
        let a = sensor("a");
        let assigned = vec!["a".to_string(), "gone".to_string()];
        assert!(is_last_sensor(&assigned, &[&a], "a"));
    }
}
