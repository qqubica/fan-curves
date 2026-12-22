//! What the icon shows and when it speaks up. Nothing in here knows Windows.

use std::collections::HashMap;

use fan_core::journal::{Event, Kind};
use fan_core::proto::Status;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mood {
    Fine,
    /// The curves do not run: paused, or no daemon.
    #[default]
    Off,
    /// A fan stands still, or the heat guard had to step in.
    Alarm,
}

/// What the person can see and choose now.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shown {
    pub mood: Mood,
    pub tip: String,
    pub up: bool,
    pub applying: bool,
    pub stopped: bool,
    pub full_speed: bool,
}

/// Windows takes 127 characters and cuts the rest off in the middle of a word.
const TIP_UNITS: usize = 127;

/// `orphaned` counts only without a status: then nobody drives the fans, and
/// the BIOS has not got them either.
pub fn describe(status: Option<&Status>, orphaned: bool) -> Shown {
    let Some(s) = status else {
        let (mood, fans) = if orphaned {
            (Mood::Alarm, "Nobody drives the fans: they stay at their last speed.")
        } else {
            (Mood::Off, "The BIOS has the fans.")
        };
        return Shown { mood, tip: format!("Fan Curves: the daemon is not running.\n{fans}"), ..Shown::default() };
    };
    let mut lines = Vec::new();
    if s.fans_stopped {
        lines.push("All fans stopped by hand".into());
    } else if let Some(p) = s.fixed_speed {
        lines.push(format!("All fans at {p}%"));
    } else if !s.applying {
        lines.push("Paused: the BIOS has the fans".into());
    } else if s.heat_guard.cpu || s.heat_guard.gpu {
        lines.push(format!("Heat guard: the {} stays hot", if s.heat_guard.cpu { "CPU" } else { "GPU" }));
    }
    let mut stuck = false;
    for c in &s.channels {
        let still = c.stuck.iter().filter(|s| **s).count();
        stuck |= still > 0;
        let temp = if c.effective_temp.is_nan() { "–".into() } else { format!("{:.0}°", c.effective_temp) };
        let fault = match still {
            0 => String::new(),
            1 => ", a fan stands still".into(),
            n => format!(", {n} fans stand still"),
        };
        lines.push(format!("{}  {temp}  {:.0}%{fault}", c.name, c.output_percent));
    }
    let mut tip = String::new();
    let mut units = 0;
    for line in lines {
        let more = line.encode_utf16().count() + 1;
        if units + more > TIP_UNITS {
            break;
        }
        if !tip.is_empty() {
            tip.push('\n');
        }
        tip.push_str(&line);
        units += more;
    }
    let guard = s.heat_guard.cpu || s.heat_guard.gpu;
    let running = s.applying || s.fixed_speed.is_some() || s.fans_stopped;
    Shown {
        mood: if stuck || guard {
            Mood::Alarm
        } else if running {
            Mood::Fine
        } else {
            Mood::Off
        },
        tip,
        up: true,
        applying: s.applying,
        stopped: s.fans_stopped,
        full_speed: s.fixed_speed == Some(100),
    }
}

/// How long the daemon may be away before it is worth a word. Its guardian
/// brings it back within seconds after a crash.
const AWAY_SECONDS: f64 = 20.0;
/// The same thing is said once in this time.
const AGAIN_SECONDS: f64 = 86_400.0;
/// How often to start a daemon that left the fans alone.
const START_SECONDS: f64 = 60.0;

/// What to do about a daemon that does not answer.
#[derive(Debug, Default, PartialEq)]
pub struct Missed {
    pub say: Option<String>,
    pub start: bool,
}

/// Decides what is worth interrupting somebody for: a fault, and nothing else.
#[derive(Default)]
pub struct Watch {
    /// The last journal entry that is known; None before the first contact.
    pub seen: Option<u64>,
    told: HashMap<String, f64>,
    away_since: Option<f64>,
    started: Option<f64>,
}

impl Watch {
    /// The daemon answered. Its journal is at `last`.
    pub fn met(&mut self, last: u64) {
        self.away_since = None;
        // What happened before is in the window's journal; a restarted daemon
        // counts from the start.
        if self.seen.is_none_or(|seen| last < seen) {
            self.seen = Some(last);
        }
    }

    pub fn news(&mut self, events: &[(u64, Event)], now: f64) -> Vec<String> {
        let mut out = Vec::new();
        for (n, e) in events {
            self.seen = Some(self.seen.map_or(*n, |s| s.max(*n)));
            if matches!(e.kind, Kind::Fault | Kind::Guard) {
                out.extend(self.once(e.sentence(), now));
            }
        }
        out
    }

    /// The daemon does not answer. `orphaned`: it left the fans at their last
    /// speed.
    pub fn missed(&mut self, now: f64, orphaned: bool) -> Missed {
        let since = *self.away_since.get_or_insert(now);
        if now - since < AWAY_SECONDS {
            return Missed::default();
        }
        // Everything behind it has failed (somebody ended all its processes).
        // A daemon that was ended in good order left no fans behind and stays
        // ended.
        let start = orphaned && self.started.is_none_or(|t| now - t >= START_SECONDS);
        if start {
            self.started = Some(now);
        }
        // Said once, until it is back; and never when it did not run while
        // this did.
        let ran = self.seen.take().is_some();
        let say = if start && ran {
            Some("The daemon is gone and has left the fans at their last speed. It starts again now.".into())
        } else if ran {
            Some("The daemon has stopped, and the BIOS has the fans. A click opens the window, which can start it.".into())
        } else {
            None
        };
        Missed { say, start }
    }

    /// The same thing with other numbers is still the same thing.
    fn once(&mut self, text: String, now: f64) -> Option<String> {
        self.told.retain(|_, at| now - *at < AGAIN_SECONDS);
        let what: String = text.chars().filter(|c| !c.is_ascii_digit()).collect();
        if self.told.contains_key(&what) {
            return None;
        }
        self.told.insert(what, now);
        Some(text)
    }
}

/// The app mark at this size, as RGBA rows; an alarm has a dot in the corner.
pub fn picture(size: usize, mood: Mood) -> Vec<u8> {
    let mut rgba = fan_core::icon::rgba_sized(size);
    match mood {
        Mood::Fine => {}
        Mood::Off => rgba.chunks_exact_mut(4).for_each(|p| p[3] = (u32::from(p[3]) * 100 / 255) as u8),
        Mood::Alarm => {
            let s = size as f32;
            let (cx, cy, r) = (s * 0.77, s * 0.77, s * 0.21);
            for (i, p) in rgba.chunks_exact_mut(4).enumerate() {
                let (x, y) = ((i % size) as f32 + 0.5, (i / size) as f32 + 0.5);
                let d = (x - cx).hypot(y - cy);
                // A gap around the dot, so that it stands off the mark.
                let clear = (d - r - s * 0.07 + 0.5).clamp(0.0, 1.0);
                p[3] = (f32::from(p[3]) * clear) as u8;
                let dot = (r - d + 0.5).clamp(0.0, 1.0);
                if dot > 0.0 {
                    p.copy_from_slice(&[0xff, 0x9e, 0x5e, (dot * 255.0) as u8]);
                }
            }
        }
    }
    rgba
}

#[cfg(test)]
mod tests {
    use fan_core::{ChannelStatus, OutputReason};

    use super::*;

    fn channel(name: &str, temp: f64, stuck: bool) -> ChannelStatus {
        ChannelStatus {
            name: name.into(),
            raw_temp: Some(temp),
            effective_temp: temp,
            target_percent: 20.0,
            output_percent: 20.0,
            applied: true,
            in_charge: true,
            reason: OutputReason::None,
            reason_level: 0.0,
            reason_seconds: 0.0,
            rpms: vec![],
            stuck: vec![stuck, false],
        }
    }

    fn event(kind: Kind, text: &str) -> Event {
        Event { t: 0.0, kind, channel: Some("Case fans".into()), text: text.into() }
    }

    #[test]
    fn the_tip_has_a_line_for_each_channel() {
        let mut s = Status { ok: true, applying: true, ..Default::default() };
        s.channels = vec![channel("CPU cooler", 49.2, false), channel("Case fans", f64::NAN, true)];
        let d = describe(Some(&s), false);
        assert_eq!(d.tip, "CPU cooler  49°  20%\nCase fans  –  20%, a fan stands still");
        assert_eq!(d.mood, Mood::Alarm);
        s.applying = false;
        s.channels = (0..12).map(|i| channel(&format!("Channel {i}"), 40.0, false)).collect();
        let d = describe(Some(&s), false);
        assert!(
            d.tip.starts_with("Paused") && d.tip.encode_utf16().count() <= TIP_UNITS && d.tip.ends_with('%'),
            "{}",
            d.tip
        );
        assert_eq!((d.mood, d.up), (Mood::Off, true));
        assert!(!describe(None, false).up && describe(None, false).tip.ends_with("The BIOS has the fans."));
        let alone = describe(None, true);
        assert!(alone.mood == Mood::Alarm && !alone.tip.contains("BIOS") && alone.tip.encode_utf16().count() <= TIP_UNITS);
    }

    #[test]
    fn a_fault_is_said_once_a_day_and_an_ordinary_event_never() {
        let mut w = Watch::default();
        w.met(10);
        let fault = (11, event(Kind::Fault, "System Fan #1 does not turn at 20%"));
        let start = (12, event(Kind::Start, "started"));
        assert_eq!(w.news(&[fault.clone(), start], 0.0).len(), 1);
        assert_eq!(w.seen, Some(12));
        for hour in 1..24 {
            assert!(w.news(std::slice::from_ref(&fault), 3600.0 * f64::from(hour)).is_empty());
        }
        assert_eq!(w.news(&[fault], 90_000.0), ["Case fans: System Fan #1 does not turn at 20%"]);
        // The heat guard on a day of heavy work.
        let hot = |n: u64, t: u32| (n, event(Kind::Guard, &format!("heat guard on: the CPU stays hot at {t}°")));
        assert_eq!(w.news(&[hot(13, 91), hot(14, 93), hot(15, 95)], 90_001.0).len(), 1);
    }

    #[test]
    fn a_daemon_that_stays_away_is_worth_one_word() {
        let mut w = Watch::default();
        let nothing = Missed::default;
        assert_eq!((w.missed(0.0, false), w.missed(50.0, false)), (nothing(), nothing()), "it was never there");
        w.met(5);
        assert_eq!(w.missed(100.0, false), nothing());
        w.met(3); // a crash and a restart: that is what the guardian is for
        assert_eq!((w.seen, w.missed(200.0, false)), (Some(3), nothing()));
        let m = w.missed(230.0, false);
        assert!(m.say.unwrap().contains("the BIOS has the fans") && !m.start, "ended in good order, it stays ended");
        assert_eq!(w.missed(260.0, false), nothing());
    }

    #[test]
    fn a_daemon_that_left_the_fans_alone_is_started_again() {
        let mut w = Watch::default();
        w.met(5);
        assert_eq!(w.missed(100.0, true), Missed::default(), "its guardian comes first");
        let m = w.missed(121.0, true);
        assert!(m.start && m.say.unwrap().contains("starts again"));
        assert_eq!(w.missed(130.0, true), Missed::default());
        assert_eq!(w.missed(190.0, true), Missed { say: None, start: true }, "and again, without a word");
    }

    #[test]
    fn the_icon_differs_by_mood() {
        let all = [Mood::Fine, Mood::Off, Mood::Alarm].map(|m| picture(16, m));
        assert!(all[0] != all[1] && all[1] != all[2] && all[0] != all[2]);
        let corner = |p: &[u8]| p[(12 * 16 + 12) * 4..][..4].to_vec();
        assert_eq!(corner(&all[2]), [0xff, 0x9e, 0x5e, 0xff]);
        // For the eyes: TRAY_ICONS=folder cargo test -p fan-tray
        if let Ok(dir) = std::env::var("TRAY_ICONS") {
            for (name, m) in [("fine", Mood::Fine), ("off", Mood::Off), ("alarm", Mood::Alarm)] {
                for size in [16, 20, 24, 32, 48] {
                    std::fs::write(format!("{dir}/{name}-{size}.rgba"), picture(size, m)).unwrap();
                }
            }
        }
    }
}
