//! The journal: what the program did and why, one line per event, in words
//! that make sense without the source code.

use std::collections::VecDeque;
use std::fs;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::engine::{ChannelStatus, OutputReason};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A fan started or stopped.
    Start,
    Stop,
    /// The curve moved to another level.
    Step,
    /// The user (or a client) changed something.
    User,
    /// The program protected the machine.
    Guard,
    /// Something does not work as it should.
    Fault,
    /// The daemon's own life: starts, stops, recoveries.
    System,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Unix time.
    pub t: f64,
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    pub text: String,
}

impl Event {
    /// The event with its channel, as one reads it: "GPU fans stopped: the
    /// average fell to 34.9°", "CPU cooler: 20% → 40%: …".
    pub fn sentence(&self) -> String {
        let verb = self.text.starts_with("started") || self.text.starts_with("stopped");
        match &self.channel {
            Some(c) if verb => format!("{c} {}", self.text),
            Some(c) => format!("{c}: {}", self.text),
            None => {
                let mut text = self.text.chars();
                text.next().map_or(String::new(), |first| first.to_uppercase().chain(text).collect())
            }
        }
    }
}

const FILE: &str = "journal.jsonl";
const OLD_FILE: &str = "journal-old.jsonl";
/// About half a year of ordinary use.
const MAX_BYTES: u64 = 4 * 1024 * 1024;
/// Entries that a client can ask for without reading the file.
const RECENT: usize = 400;

/// The writing side. A line goes to disk at once: it is rare, and it is what
/// one looks for after a crash.
pub struct Journal {
    path: PathBuf,
    recent: VecDeque<(u64, Event)>,
    next: u64,
    /// Write lines to the file; off = keep them in memory only.
    pub on_disk: bool,
    /// Lines that wait for [`release`](Self::release); None = each goes to
    /// the file at once.
    held: Option<String>,
    /// The last line could not be written.
    failed: bool,
}

impl Journal {
    pub fn open(dir: &Path) -> Self {
        let _ = fs::create_dir_all(dir);
        let path = dir.join(FILE);
        let mut me = Self { path, recent: VecDeque::new(), next: 1, on_disk: true, held: None, failed: false };
        for e in tail(&me.path, 200_000) {
            me.remember(e);
        }
        me
    }

    fn remember(&mut self, e: Event) {
        self.recent.push_back((self.next, e));
        self.next += 1;
        while self.recent.len() > RECENT {
            self.recent.pop_front();
        }
    }

    pub fn add(&mut self, e: Event) {
        if self.on_disk {
            let line = serde_json::to_string(&e).expect("an event serializes") + "\n";
            match &mut self.held {
                Some(held) => held.push_str(&line),
                None => self.write(e.t, line),
            }
        }
        self.remember(e);
    }

    /// Collect the lines from now on, for a stretch that is lived faster than
    /// the clock: opening the file for every line takes longer than all the
    /// rest of a simulated day. What waits is lost in a crash, so this is
    /// nothing for a journal of real events.
    pub fn hold(&mut self) {
        self.held.get_or_insert_default();
    }

    /// Write what was collected, and every later line at once again.
    pub fn release(&mut self) {
        if let Some(lines) = self.held.take().filter(|lines| !lines.is_empty()) {
            let t = self.recent.back().map_or(0.0, |(_, e)| e.t);
            self.write(t, lines);
        }
    }

    fn write(&mut self, t: f64, lines: String) {
        let failed = self.append(lines).is_err();
        if failed && !self.failed {
            // Said where it can still be read: in memory.
            let text = "the journal cannot be written; it is only kept until the program ends".into();
            self.remember(Event { t, kind: Kind::Fault, channel: None, text });
        }
        self.failed = failed;
    }

    fn append(&self, mut lines: String) -> std::io::Result<()> {
        if fs::metadata(&self.path).is_ok_and(|m| m.len() > MAX_BYTES) {
            let _ = fs::rename(&self.path, self.path.with_file_name(OLD_FILE));
        }
        let mut f = fs::OpenOptions::new().create(true).read(true).append(true).open(&self.path)?;
        // A power cut can have torn the last line. It must not take this one
        // with it.
        let mut last = *b"\n";
        if f.metadata()?.len() > 0 {
            f.seek(SeekFrom::End(-1))?;
            f.read_exact(&mut last)?;
        }
        if last != *b"\n" {
            lines.insert(0, '\n');
        }
        f.write_all(lines.as_bytes())
    }

    /// Number of the newest entry.
    pub fn last(&self) -> u64 {
        self.next - 1
    }

    pub fn since(&self, after: u64) -> Vec<(u64, Event)> {
        self.recent.iter().filter(|(n, _)| *n > after).cloned().collect()
    }
}

/// Every entry between two moments, oldest first.
pub fn read(dir: &Path, from: f64, to: f64) -> Vec<Event> {
    let mut out: Vec<Event> =
        [OLD_FILE, FILE].iter().flat_map(|f| tail(&dir.join(f), u64::MAX)).filter(|e| e.t >= from && e.t <= to).collect();
    out.sort_by(|a, b| a.t.total_cmp(&b.t));
    out
}

/// The entries in the last `bytes` of a file; lines that cannot be read (one
/// was cut off, a newer version wrote another kind) are left out.
fn tail(path: &Path, bytes: u64) -> Vec<Event> {
    let Ok(mut f) = fs::File::open(path) else { return Vec::new() };
    let len = f.metadata().map_or(0, |m| m.len());
    let from = len.saturating_sub(bytes);
    let mut raw = Vec::new();
    if f.seek(SeekFrom::Start(from)).is_err() || f.read_to_end(&mut raw).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&raw);
    text.lines().skip(usize::from(from > 0)).filter_map(|l| serde_json::from_str(l).ok()).collect()
}

/// The words for a reason, as they follow a speed ("20 % — …"). None when the
/// fan simply follows its curve.
pub fn why(s: &ChannelStatus) -> Option<String> {
    Some(match s.reason {
        OutputReason::None => return None,
        OutputReason::RampUp => format!("ramping up to {:.0}%", s.target_percent),
        OutputReason::RampDown => format!("ramping down to {:.0}%", s.target_percent),
        OutputReason::StepDownHold => format!("steps down to {:.0}% in {:.0} s", s.reason_level, s.reason_seconds.ceil()),
        OutputReason::Hysteresis => "waits until the average is clear of the step".into(),
        OutputReason::StepDownDepth => format!("steps down when the curve asks {:.0}% or less", s.reason_level),
        OutputReason::ZeroSnap => format!("stopped: the curve's {:.0}% is under the stop threshold", s.reason_level),
        OutputReason::MinFloor => format!("safety floor; the curve asks {:.0}%", s.reason_level),
        OutputReason::IdleKick => "kick: the stopped fan turns briefly".into(),
        OutputReason::StopProbe => "trial stop: resumes as soon as the temperature rises".into(),
        OutputReason::FixedSpeed => "fixed speed".into(),
        OutputReason::FansStopped => "stopped by hand".into(),
        OutputReason::HeatGuard => format!("heat guard; the curve asks {:.0}%", s.reason_level),
        OutputReason::StartHelp => "a short push to start".into(),
        OutputReason::CalmStop => format!("keeps running for {}: the last rest was short", minutes(s.reason_seconds)),
    })
}

/// "40 s", "9 min", "1 h 5 min".
pub fn minutes(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as u64;
    match s {
        0..=89 => format!("{s} s"),
        90..=3599 => format!("{} min", (s + 30) / 60),
        _ if (s % 3600) / 60 == 0 => format!("{} h", s / 3600),
        _ => format!("{} h {} min", s / 3600, (s % 3600) / 60),
    }
}

/// What this tick brought for one channel, compared with the one before.
/// Only what a listener could notice: starts, stops and changes of level.
pub fn changes(t: f64, before: Option<&ChannelStatus>, now: &ChannelStatus) -> Vec<Event> {
    let Some(before) = before else { return Vec::new() };
    // While the BIOS has the fans, the numbers only say what the curve would do.
    if !(before.in_charge && now.in_charge) {
        return Vec::new();
    }
    let event = |kind, text: String| Event { t, kind, channel: Some(now.name.clone()), text };
    let average = |verb: &str| {
        if now.effective_temp.is_nan() {
            String::new()
        } else {
            format!(": the average {verb} {:.1}°", now.effective_temp)
        }
    };
    let on = |s: &ChannelStatus| s.output_percent > 0.01;
    let mut out = Vec::new();
    match (on(before), on(now)) {
        (false, true) => {
            let text = match now.reason {
                OutputReason::IdleKick => "brief kick".into(),
                OutputReason::HeatGuard => "started by the heat guard".into(),
                OutputReason::FixedSpeed => format!("started: fixed speed {:.0}%", now.output_percent),
                _ if before.reason == OutputReason::StopProbe => "trial stop over: the fan is needed".into(),
                _ if before.reason == OutputReason::FansStopped => "started again".into(),
                _ => format!("started, going to {:.0}%{}", now.target_percent, average("reached")),
            };
            out.push(event(Kind::Start, text));
        }
        (true, false) => {
            let text = match now.reason {
                OutputReason::StopProbe => "trial stop: the temperature is steady".into(),
                OutputReason::FansStopped => "stopped by hand".into(),
                _ if before.reason == OutputReason::IdleKick => return out,
                _ => format!("stopped{}", average("fell to")),
            };
            out.push(event(Kind::Stop, text));
        }
        (true, true) if (now.target_percent - before.target_percent).abs() > 0.5 && on(before) => {
            let up = now.target_percent > before.target_percent;
            let fixed = |s: &ChannelStatus| s.reason == OutputReason::FixedSpeed;
            if fixed(now) || fixed(before) {
                return out; // the override has its own entry
            }
            if now.target_percent > 0.01 && before.target_percent > 0.01 {
                out.push(event(
                    Kind::Step,
                    format!(
                        "{:.0}% → {:.0}%{}",
                        before.target_percent,
                        now.target_percent,
                        average(if up { "reached" } else { "fell to" })
                    ),
                ));
            }
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(out: f64, target: f64, reason: OutputReason) -> ChannelStatus {
        ChannelStatus {
            name: "CPU cooler".into(),
            raw_temp: Some(52.0),
            effective_temp: 52.04,
            output_percent: out,
            applied: true,
            in_charge: true,
            target_percent: target,
            reason,
            reason_level: 0.0,
            reason_seconds: 0.0,
            rpms: vec![],
            stuck: vec![],
        }
    }

    fn texts(a: &ChannelStatus, b: &ChannelStatus) -> Vec<String> {
        changes(1.0, Some(a), b).into_iter().map(|e| e.text).collect()
    }

    #[test]
    fn events_say_what_happened_and_why() {
        use OutputReason as R;
        let off = status(0.0, 0.0, R::None);
        assert_eq!(texts(&off, &status(8.0, 20.0, R::RampUp)), ["started, going to 20%: the average reached 52.0°"]);
        assert_eq!(texts(&status(8.0, 0.0, R::RampDown), &off), ["stopped: the average fell to 52.0°"]);
        assert_eq!(
            texts(&status(20.0, 20.0, R::None), &status(28.0, 40.0, R::RampUp)),
            ["20% → 40%: the average reached 52.0°"]
        );
        assert_eq!(
            texts(&status(20.0, 20.0, R::None), &status(0.0, 20.0, R::StopProbe)),
            ["trial stop: the temperature is steady"]
        );
        assert!(texts(&status(20.0, 20.0, R::None), &status(20.0, 20.0, R::StepDownHold)).is_empty());
        assert!(texts(&status(20.0, 20.0, R::None), &status(60.0, 60.0, R::FixedSpeed)).is_empty());
        // Paused: the curve would have started the fan, and nobody did.
        let paused = |s: ChannelStatus| ChannelStatus { in_charge: false, ..s };
        assert!(texts(&paused(off.clone()), &paused(status(20.0, 20.0, R::None))).is_empty());
        assert!(texts(&paused(off), &status(20.0, 20.0, R::None)).is_empty(), "the BIOS had it, at some speed");
    }

    #[test]
    fn the_file_survives_a_cut_off_line_and_numbers_go_on() {
        let dir = std::env::temp_dir().join(format!("fan-curves-journal-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let e = |t: f64| Event { t, kind: Kind::System, channel: None, text: format!("event {t}") };
        let mut j = Journal::open(&dir);
        for t in 0..5 {
            j.add(e(t.into()));
        }
        assert_eq!(j.last(), 5);
        assert_eq!(j.since(3).len(), 2);
        fs::OpenOptions::new().append(true).open(dir.join(FILE)).unwrap().write_all(b"{\"t\":9,\"ki").unwrap();
        let mut j = Journal::open(&dir);
        assert_eq!(j.last(), 5);
        assert_eq!(read(&dir, 1.0, 3.0).len(), 3);
        j.add(e(10.0));
        assert_eq!(read(&dir, 9.0, 11.0), [e(10.0)], "the torn line does not swallow the next one");
        // Without a file it goes on in memory, and says so once.
        fs::remove_dir_all(&dir).unwrap();
        j.add(e(11.0));
        j.add(e(12.0));
        let last: Vec<String> = j.since(6).into_iter().map(|(_, e)| e.text).collect();
        assert!(last[0].contains("cannot be written") && last[1..] == ["event 11", "event 12"], "{last:?}");
        fs::create_dir_all(&dir).unwrap();
        j.add(e(13.0));
        assert_eq!(read(&dir, 0.0, 20.0), [e(13.0)], "and on disk again when it can");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lines_that_waited_are_the_same_lines() {
        let dir = std::env::temp_dir().join(format!("fan-curves-journal-held-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let e = |t: u32| Event { t: t.into(), kind: Kind::System, channel: None, text: format!("event {t}") };
        let write = |name: &str, held: bool| {
            let mut j = Journal::open(&dir.join(name));
            if held {
                j.hold();
            }
            (0..500).for_each(|t| j.add(e(t)));
            assert_eq!(read(&dir.join(name), 0.0, 1e9).len(), if held { 0 } else { 500 });
            j.release();
            j.add(e(500));
            assert_eq!(j.last(), 501);
            fs::read(dir.join(name).join(FILE)).unwrap()
        };
        assert_eq!(write("at-once", false), write("held", true));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(
            [12.0, 89.0, 90.0, 540.0, 3600.0, 3900.0].map(minutes),
            ["12 s", "89 s", "2 min", "9 min", "1 h", "1 h 5 min"]
        );
    }
}
