//! Small things that several views use.

use fan_core::clock::{self, Civil};

use crate::paint::*;
use crate::theme::*;
use crate::ui::{id, Cursor, Ui};

pub fn degrees(v: f64) -> String {
    if v.is_nan() {
        "–".into()
    } else {
        format!("{v:.1}°")
    }
}

/// Whole numbers without a decimal, others with one.
pub fn number(v: f64) -> String {
    if (v - v.round()).abs() < 0.05 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    }
}

/// "Board thermistor 0 (“CPU” in other tools)" → the name, and what other
/// tools call it.
pub fn alias(name: &str) -> (&str, Option<&str>) {
    match name.split_once(" (“") {
        Some((own, _)) => (own, name.get(own.len() + 2..name.len() - 1)),
        None => (name, None),
    }
}

/// Local time of a moment, with the offset that was in force then.
pub fn local(t: f64) -> Civil {
    use time::{OffsetDateTime, UtcOffset};
    let at = OffsetDateTime::from_unix_timestamp(t as i64).unwrap_or(OffsetDateTime::UNIX_EPOCH);
    let offset = UtcOffset::local_offset_at(at).map_or(0, |o| o.whole_seconds());
    clock::civil(t as i64 + i64::from(offset))
}

pub fn weekday(c: &Civil) -> &'static str {
    let days = clock::unix(c.year, c.month, c.day, 0, 0, 0).div_euclid(86_400);
    ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][days.rem_euclid(7) as usize]
}

/// A fan seen from the front. It stands still when the fan does.
pub fn fan(ui: &mut Ui, c: Point, radius: f32, turn: f32, ink: Color) {
    for blade in 0..3 {
        let base = turn + blade as f32 * std::f32::consts::TAU / 3.0;
        // The leading edge bows forward, the trailing edge follows it: a blade
        // that is broad outside and slim at the hub.
        let at = |r: f32, a: f32| pt(c.x + radius * r * a.cos(), c.y + radius * r * a.sin());
        let steps = 8;
        let part = |i: i32| i as f32 / steps as f32;
        let mut shape: Vec<Point> =
            (0..=steps).map(|i| at(0.30 + 0.70 * part(i), base - 0.95 * part(i).powf(0.8))).collect();
        shape.extend((0..=steps).map(|i| at(1.0, base - 0.95 + 1.02 * part(i))));
        shape.extend((0..=steps).rev().map(|i| at(0.30 + 0.70 * part(i), base + 0.62 - 0.55 * part(i))));
        ui.p.polygon(&shape, Fill::Flat(ink));
    }
    ui.p.disc(c, radius * 0.20, ink);
}

/// A small button with a drawing in it.
pub fn icon(ui: &mut Ui, r: Rect, name: &str, on: bool, tip: &str, draw: impl FnOnce(&mut Ui, Point, Color)) -> bool {
    let id = id(("icon", name, r.x as i32));
    let t = ui.touch(id, r);
    let glow = ui.motion(id, f32::from(u8::from(t.over && on)), 0.1);
    ui.p.fill(r, CONTROL_RADIUS, WHITE.alpha(0.07 * glow));
    draw(ui, pt(r.mid_x(), r.mid_y()), if on { QUIET.mix(STRONG, glow) } else { WHITE.alpha(0.16) });
    if t.focused {
        ui.focus_ring(r, CONTROL_RADIUS);
    }
    if t.over && on {
        ui.cursor = Cursor::Hand;
    }
    ui.tip(id, r, tip);
    t.clicked && on
}

/// An arrow that turns back (`way` = -1) or forth (1).
pub fn turn_arrow(ui: &mut Ui, c: Point, ink: Color, way: f32) {
    let bow: Vec<Point> = (0..=12)
        .map(|i| {
            let a = std::f32::consts::PI * (1.0 + i as f32 / 12.0 * 1.12);
            pt(c.x - way * 5.0 * a.cos(), c.y + 1.5 + 5.0 * a.sin())
        })
        .collect();
    ui.p.polyline(&bow, 1.5, ink, Dash::Solid);
    let tip = pt(c.x + way * 5.0, c.y + 1.8);
    ui.p.polyline(&[pt(tip.x - way * 3.2, tip.y - 2.2), tip, pt(tip.x + way * 2.4, tip.y - 3.0)], 1.5, ink, Dash::Solid);
}

/// Nothing to show here, and what to do about it.
pub fn empty(ui: &mut Ui, r: Rect, title: &str, text: &str) {
    let w = (r.w - 40.0).min(320.0);
    let h = ui.p.height(text, TEXT, w);
    let top = r.mid_y() - (h + 28.0) / 2.0;
    let x = r.mid_x() - w / 2.0;
    ui.p.text(rect(x, top, w, 20.0), title, NAME, STRONG, Align::Left);
    ui.p.paragraph(rect(x, top + 26.0, w, h), text, TEXT, QUIET);
}

/// A plate with a value on it, for the ends of a crosshair.
pub fn plate(ui: &mut Ui, at: Point, align: Align, text: &str, ink: Color) {
    let w = ui.p.width(text, AXIS) + 10.0;
    let x = match align {
        Align::Left => at.x,
        Align::Center => at.x - w / 2.0,
        Align::Right => at.x - w,
    };
    let r = rect(x, at.y - 8.5, w, 17.0);
    ui.p.fill(r, 4.0, RAISED);
    ui.p.stroke(r, 4.0, 1.0, WHITE.alpha(0.14));
    ui.p.text(r, text, AXIS, ink, Align::Center);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weekdays() {
        for (y, m, d, name) in [(1970, 1, 1, "Thu"), (2026, 12, 22, "Tue"), (2024, 2, 29, "Thu")] {
            assert_eq!(weekday(&clock::civil(clock::unix(y, m, d, 12, 0, 0))), name);
        }
    }

    #[test]
    fn numbers() {
        assert_eq!([9.0, 1.5, 89.96].map(number), ["9", "1.5", "90"]);
        assert_eq!(degrees(f64::NAN), "–");
    }

    #[test]
    fn a_name_without_what_others_call_it() {
        assert_eq!(alias("Board thermistor 0 (“CPU” in other tools)"), ("Board thermistor 0", Some("“CPU” in other tools")));
        assert_eq!(alias("CPU, read by the board (AMD TSI) (“PCH” in other tools)").0, "CPU, read by the board (AMD TSI)");
        assert_eq!(alias("CPU die (Tctl)"), ("CPU die (Tctl)", None));
    }
}
