//! The checkup: what the recorded days say about the settings, in words, with
//! a change that helps where there is one.
//!
//! Every finding names its evidence. A guess that the record does not support
//! is not a finding.

use std::sync::Arc;

use crate::backend::SensorRole;
use crate::curve::FanCurve;
use crate::engine::DieTemps;
use crate::health::is_clear;
use crate::journal::minutes;
use crate::profile::{ChannelConfig, Profile};
use crate::proto::{ControlInfo, SensorInfo};
use crate::store::{col, Series};
use crate::threads;
use crate::whatif::{self, Blowing, Recorded, Stats};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Weight {
    /// Something does not work as intended.
    Problem,
    /// It works, and could work better.
    Advice,
    /// Good to know.
    Note,
}

#[derive(Debug, Clone)]
pub struct Finding {
    pub weight: Weight,
    pub channel: Option<usize>,
    pub title: String,
    pub text: String,
    pub fix: Option<Fix>,
}

#[derive(Clone)]
pub struct Fix {
    /// What a button says.
    pub label: String,
    /// Does this one thing to the settings as they are when somebody accepts
    /// it. A whole profile here would take back every edit made since the
    /// checkup ran, a second fix that was accepted right after the first too.
    pub change: Arc<dyn Fn(&mut Profile) + Send + Sync>,
    /// The recorded days as they were settled, and with the change.
    pub effect: Option<(Stats, Stats)>,
}

impl Fix {
    fn new(label: impl Into<String>, change: impl Fn(&mut Profile) + Send + Sync + 'static) -> Self {
        Self { label: label.into(), change: Arc::new(change), effect: None }
    }
}

impl std::fmt::Debug for Fix {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Fix({})", self.label)
    }
}

pub struct Facts<'a> {
    pub profile: &'a Profile,
    pub sensors: &'a [SensorInfo],
    pub controls: &'a [ControlInfo],
    /// The dies now.
    pub dies: DieTemps,
}

/// A part above this is hot, whatever it is.
const HOT_C: f32 = 85.0;
/// A sensor this far below the die does not follow it.
const BLIND_C: f32 = 20.0;

/// `load` reads the named columns of the recorded days. It is asked once, for
/// everything.
pub fn checkup(facts: &Facts, load: &dyn Fn(&[String]) -> Series) -> Vec<Finding> {
    let channels: Vec<(usize, &ChannelConfig)> =
        facts.profile.channels.iter().enumerate().filter(|(_, ch)| !ch.control_ids.is_empty() && ch.enabled).collect();
    let mut names: Vec<String> = [SensorRole::CpuDie, SensorRole::GpuDie]
        .into_iter()
        .filter_map(|role| die(facts, role))
        .map(|id| col::temp(&id))
        .chain(channels.iter().flat_map(|(i, _)| Recorded::columns(facts.profile, *i)))
        .chain(channels.iter().map(|(i, _)| col::channel(*i, "avg")))
        .collect();
    names.sort_unstable();
    names.dedup();
    let record = load(&names);
    let hours = record.t.windows(2).map(|w| w[1] - w[0]).filter(|d| (0.0..60.0).contains(d)).sum::<f64>() / 3600.0;
    let days = record.t.last().zip(record.t.first()).map_or(0.0, |(b, a)| (b - a) / 86_400.0);
    let blowing = (hours >= LEAST_HOURS).then(|| Blowing::read(&record, facts.profile, facts.controls));
    let of_a_channel = |(index, ch): &(usize, &ChannelConfig)| {
        let min_percent = whatif::min_percent(ch, facts.controls);
        let (index, duty) = (*index, record.duty(*index));
        let c = Channel { facts, index, ch, duty, record: &record, blowing: blowing.as_ref(), hours, days, min_percent };
        let blind = c.blind();
        // Steps that never came are the same finding once more then.
        let far = if blind.is_none() { c.steps_out_of_reach() } else { None };
        let found = [
            blind,
            c.starts_too_often(),
            c.fails_to_start(),
            c.nothing_connected(),
            far,
            c.steps_below_minimum(),
            c.driver_keeps_on(),
        ];
        found.into_iter().flatten().collect::<Vec<_>>()
    };
    let mut out: Vec<Finding> = threads::each(&channels, of_a_channel).into_iter().flatten().collect();
    out.extend(hot_without_guard(facts, &record));
    out.extend(nobody_drives(facts));
    out.sort_by_key(|f| f.weight);
    out
}

/// Less record than this tells nothing about how often fans start.
const LEAST_HOURS: f64 = 12.0;

fn name<'a>(facts: &'a Facts, id: &'a str) -> &'a str {
    let given = facts.profile.names.get(id).map(String::as_str);
    let sensor = || facts.sensors.iter().find(|s| s.id == id).map(|s| s.name.as_str());
    let control = || facts.controls.iter().find(|c| c.id == id).map(|c| c.name.as_str());
    given.or_else(sensor).or_else(control).unwrap_or(id)
}

fn die(facts: &Facts, role: SensorRole) -> Option<String> {
    facts.sensors.iter().find(|s| s.role == role).map(|s| s.id.clone())
}

struct Channel<'a> {
    facts: &'a Facts<'a>,
    index: usize,
    ch: &'a ChannelConfig,
    record: &'a Series,
    /// What the fans were told; NaN while the BIOS had them.
    duty: Option<Vec<f32>>,
    /// None when too little is recorded.
    blowing: Option<&'a Blowing>,
    /// Hours that are recorded, and the days from the first to the last.
    hours: f64,
    days: f64,
    min_percent: f64,
}

impl Channel<'_> {
    fn column(&self, what: &str) -> Option<&[f32]> {
        self.record.column(&col::channel(self.index, what))
    }

    fn found(&self, weight: Weight, title: String, text: String, fix: Option<Fix>) -> Finding {
        Finding { weight, channel: Some(self.index), title, text, fix }
    }

    /// The CPU's cooler follows something that is not the CPU.
    fn blind(&self) -> Option<Finding> {
        let cools = self.ch.heat_sources();
        if !cools.cpu || cools.gpu {
            return None;
        }
        let cpu = die(self.facts, SensorRole::CpuDie)?;
        if self.ch.sensor_ids.contains(&cpu) || self.ch.sensor_ids.is_empty() {
            return None;
        }
        let mut hot_seconds = 0.0;
        let mut worst: Option<(f32, f32)> = None;
        if let (Some(die), Some(raw)) = (self.record.column(&col::temp(&cpu)), self.column("raw")) {
            for (i, w) in self.record.t.windows(2).enumerate() {
                if die[i] >= HOT_C && die[i] - raw[i] >= BLIND_C {
                    hot_seconds += (w[1] - w[0]).min(5.0);
                    if worst.is_none_or(|(d, _)| die[i] > d) {
                        worst = Some((die[i], raw[i]));
                    }
                }
            }
        }
        let evidence = match worst {
            Some((die, raw)) if hot_seconds >= 120.0 => format!(
                "The CPU was at {die:.0}° while this channel saw {raw:.0}°, and it was hot like that for {} in all.",
                minutes(hot_seconds)
            ),
            // A fresh install has no record of the die yet, but it has now.
            _ => {
                let now = |id: &String| self.facts.sensors.iter().find(|s| s.id == *id)?.value;
                let raw = self.ch.sensor_ids.iter().filter_map(now).fold(f64::NAN, f64::max);
                let die = self.facts.dies.cpu?;
                let (hot, blind) = (f64::from(HOT_C), f64::from(BLIND_C));
                if raw.is_nan() || die < hot - 5.0 || die - raw < blind {
                    return None;
                }
                format!("The CPU is at {die:.0}° now, and this channel sees {raw:.0}°.")
            }
        };
        let sensor = name(self.facts, &self.ch.sensor_ids[0]);
        let i = self.index;
        let fix = Fix::new("Follow the CPU itself, too", move |p| {
            if let Some(ch) = p.channels.get_mut(i).filter(|ch| !ch.sensor_ids.contains(&cpu)) {
                ch.sensor_ids.push(cpu.clone());
            }
        });
        Some(self.found(
            Weight::Problem,
            format!("{} does not see the CPU", self.ch.name),
            format!(
                "{evidence} The channel follows another sensor, {sensor}. That one stays cool, so the upper steps of the \
                 curve never come."
            ),
            Some(fix),
        ))
    }

    fn starts_too_often(&self) -> Option<Finding> {
        let app = self.facts.profile;
        let (rec, cooling) = Recorded::with_fans(self.blowing?, self.record, app, self.index)?;
        // Without a measurement every number here would be a guess.
        let c = Some(cooling).filter(|c| c.measured).and_then(|c| whatif::calmer(&rec, &c, self.ch, app))?;
        let moves = c.to_c > c.from_c;
        let (i, to_c) = (self.index, c.to_c);
        let change = move |p: &mut Profile| {
            p.calm_stops_enabled = true;
            if let Some(ch) = p.channels.get(i).filter(|_| moves) {
                p.channels[i].points = whatif::first_step_at(&ch.points, p, to_c);
            }
        };
        let step = if moves { format!(", first step from {:.0}° to {:.0}°", c.from_c, c.to_c) } else { String::new() };
        let what = if c.calm_stops {
            format!("Turn calm stops on{step}")
        } else {
            format!("Move the first step to {:.0}°", c.to_c)
        };
        Some(self.found(
            Weight::Advice,
            format!("{} start too often", self.ch.name),
            format!(
                "They cool the part below the first step, stop, and it warms up again. Over the last {}, these \
                 settings make about {:.0} starts a day. With this change it would be about {:.0}, with {}.",
                days(self.days),
                c.now.starts_per_day(),
                c.then.starts_per_day(),
                if (c.then.peak_c - c.now.peak_c).abs() < 1.0 {
                    format!("the same peak of {:.0}°", c.then.peak_c)
                } else {
                    format!("a peak of {:.0}° instead of {:.0}°", c.then.peak_c, c.now.peak_c)
                }
            ),
            Some(Fix { effect: Some((c.now, c.then)), ..Fix::new(what, change) }),
        ))
    }

    /// A fan that stands still although its duty is one at which it often
    /// turns.
    fn fails_to_start(&self) -> Option<Finding> {
        let out = self.duty.as_ref()?;
        let mut worst: Option<(&str, Starts)> = None;
        for id in &self.ch.control_ids {
            let Some(rpm) = self.record.column(&col::rpm(id)) else { continue };
            let countable = self.facts.controls.iter().find(|c| c.id == *id).and_then(|c| c.tach_floor_rpm);
            let s = Starts::count(&self.record.t, out, rpm, countable);
            let often = s.fails * 20 >= s.tries || s.still_seconds >= 1800.0;
            // Version 0.4 sent a GPU less than its minimum. That is over.
            if s.duty < self.min_percent as f32 {
                continue;
            }
            if s.fails >= 3 && often && worst.as_ref().is_none_or(|(_, w)| s.fails > w.fails) {
                worst = Some((id, s));
            }
        }
        let (id, s) = worst?;
        let on = self.facts.profile.start_help_enabled;
        Some(self.found(
            Weight::Problem,
            if s.fails == s.tries {
                format!("{} does not start at {:.0}%", name(self.facts, id), s.duty)
            } else {
                format!("{} does not always start", name(self.facts, id))
            },
            format!(
                "It stood still after {} of {} starts at {:.0}%, {} in all, although it goes on turning at that speed once it runs. \
                 A short push gets it going{}.",
                s.fails,
                s.tries,
                s.duty,
                minutes(s.still_seconds),
                if on { "; start help is on since" } else { "" }
            ),
            (!on).then(|| Fix::new("Turn start help on", |p| p.start_help_enabled = true)),
        ))
    }

    /// A header that takes its commands and has never put anything out, as a
    /// board does where there is no fan.
    fn nothing_connected(&self) -> Option<Finding> {
        let empty = |c: &&ControlInfo| {
            let told = c.truth.is_some_and(|t| t.ours && t.command.is_some_and(|p| p > 0.0) && t.driven.is_none());
            told && !c.zero_is_automatic && !c.rpm.is_some_and(|r| r > 0.0) && self.ch.control_ids.contains(&c.id)
        };
        let c = self.facts.controls.iter().find(empty)?;
        Some(self.found(
            Weight::Note,
            format!("{} seems to have no fan", name(self.facts, &c.id)),
            "The board takes the commands for this header and puts nothing out, as it does where nothing is connected. If there is \
             a fan, look at its plug; if not, the header can leave this channel."
                .into(),
            None,
        ))
    }

    fn steps_out_of_reach(&self) -> Option<Finding> {
        if self.hours < 24.0 {
            return None;
        }
        let peak = self.column("avg")?.iter().copied().filter(|v| !v.is_nan()).fold(f32::MIN, f32::max);
        let curve = FanCurve::new(&self.ch.points);
        let far = curve.points().iter().filter(|p| p.temp_c as f32 > peak + 5.0).count();
        if far == 0 || curve.points().len() < 3 {
            return None;
        }
        Some(self.found(
            Weight::Note,
            format!("{far} of {} steps never came", curve.points().len()),
            format!(
                "The average of {} reached {peak:.0}° at most in the last {}. Steps far above that are a reserve, or a sign that \
                 the channel follows the wrong sensor.",
                self.ch.name,
                days(self.days)
            ),
            None,
        ))
    }

    fn steps_below_minimum(&self) -> Option<Finding> {
        let slow = |percent: f64| self.facts.profile.turns(percent) && percent < self.min_percent - 0.5;
        let low = self.ch.points.iter().filter(|p| slow(p.percent)).count();
        (low > 0).then(|| {
            self.found(
                Weight::Note,
                format!("{} turn at {:.0}% at least", self.ch.name, self.min_percent),
                format!(
                    "That is the slowest speed of these fans, so {} of the curve {} at {:.0}% as well.",
                    if low == 1 { "one step".to_string() } else { format!("{low} steps") },
                    if low == 1 { "runs" } else { "run" },
                    self.min_percent
                ),
                None,
            )
        })
    }

    /// At 0 % a GPU's own driver has the fans, and it takes its time.
    fn driver_keeps_on(&self) -> Option<Finding> {
        let automatic = self.facts.controls.iter().any(|c| c.zero_is_automatic && self.ch.control_ids.contains(&c.id));
        let (out, rpm) = (self.duty.as_ref()?, self.record.column(&col::rpm(&self.ch.control_ids[0]))?);
        let (mut stopped, mut turning, mut since) = (0u32, 0u32, None);
        for ((t, out), rpm) in self.record.t.iter().zip(out).zip(rpm) {
            if *out > 0.01 || out.is_nan() {
                since = None;
            } else if t - *since.get_or_insert(*t) > 30.0 {
                stopped += 1;
                turning += u32::from(*rpm > 0.0);
            }
        }
        if !automatic || stopped < 3600 || turning * 10 < stopped {
            return None;
        }
        Some(self.found(
            Weight::Note,
            "The graphics driver keeps its fans on".into(),
            format!(
                "At 0% the driver decides, and there is no way around it. It kept them turning for {:.0}% of the time in which \
                 the curve asked for a stop.",
                f64::from(turning) * 100.0 / f64::from(stopped)
            ),
            None,
        ))
    }
}

/// How often a standing fan got a duty at which it is known to turn, and what
/// came of it.
#[derive(Default)]
struct Starts {
    tries: u32,
    fails: u32,
    /// The duty of the last start that failed.
    duty: f32,
    /// Time that it stood still although it should have turned.
    still_seconds: f64,
}

impl Starts {
    fn count(t: &[f64], out: &[f32], rpm: &[f32], countable: Option<f64>) -> Self {
        /// Any fan has run up after this.
        const RUN_UP: f64 = 12.0;
        // At which steady duties it has been seen turning, and so fast that a
        // zero there is a standstill (see `health`). Below the lowest of them
        // nothing is known.
        let mut seen = [0u32; 101];
        let mut since = 0;
        let mut steady = vec![false; t.len()];
        for i in 0..t.len() {
            // NaN is the BIOS's time, and never steady.
            let same = (out[i] - out[since]).abs() <= 0.4;
            if !same || (i > 0 && t[i] - t[i - 1] > 60.0) {
                since = i;
            }
            steady[i] = t[i] - t[since] >= RUN_UP;
            if steady[i] && is_clear(rpm[i].into(), countable) {
                seen[(out[i].round() as usize).min(100)] += 1;
            }
        }
        let mut me = Self::default();
        let Some(lowest) = (1..=100).find(|d| seen[*d] >= 30) else { return me };
        let should_turn = |i: usize| out[i] > lowest as f32 - 0.5;
        let mut standing: Option<f64> = None;
        let mut i = 0;
        while i < t.len() {
            if !should_turn(i) {
                if rpm[i] == 0.0 {
                    standing.get_or_insert(t[i]);
                } else {
                    standing = None
                }
                i += 1;
                continue;
            }
            let begin = i;
            while i < t.len() && should_turn(i) {
                if steady[i] && rpm[i] == 0.0 && i > 0 {
                    me.still_seconds += (t[i] - t[i - 1]).min(5.0);
                }
                i += 1;
            }
            if standing.take().is_none_or(|s| t[begin] - s < 20.0) {
                continue;
            }
            // From when it must turn, for as long as this start is judged.
            let window = &t[begin..i];
            let from = begin + window.partition_point(|x| *x < t[begin] + RUN_UP);
            let to = begin + window.partition_point(|x| *x < t[begin] + 60.0);
            // At the speed that was asked for: a higher one a little later gets
            // any fan going and proves nothing.
            let to = (from..to).find(|i| out[*i] > out[from] + 2.0).unwrap_or(to);
            if to - from >= 5 {
                me.tries += 1;
                if rpm[from..to].iter().all(|r| *r == 0.0) {
                    me.fails += 1;
                    me.duty = out[from];
                }
            }
        }
        me
    }
}

fn days(days: f64) -> String {
    match days.round() as u32 {
        0 | 1 => "day".into(),
        n => format!("{n} days"),
    }
}

/// The die was hot for a while and nothing would have stepped in.
fn hot_without_guard(facts: &Facts, record: &Series) -> Option<Finding> {
    let p = facts.profile;
    if p.heat_guard_enabled {
        return None;
    }
    let mut out = None;
    for (part, role) in [("CPU", SensorRole::CpuDie), ("GPU", SensorRole::GpuDie)] {
        let Some(id) = die(facts, role) else { continue };
        let name = col::temp(&id);
        let limit = p.heat_guard_temp_c as f32;
        let hot: f64 = record.column(&name).map_or(0.0, |v| {
            record.t.windows(2).zip(v).filter(|(_, v)| **v >= limit).map(|(w, _)| (w[1] - w[0]).min(5.0)).sum()
        });
        if hot >= 120.0 {
            out = Some(Finding {
                weight: Weight::Advice,
                channel: None,
                title: format!("The {part} was above {limit:.0}° for {}", minutes(hot)),
                text: format!(
                    "The heat guard is off. It watches the {part}'s own temperature and runs its fans at {:.0}% or more \
                     while it stays that hot, whatever the curves say.",
                    p.heat_guard_percent
                ),
                fix: Some(Fix::new("Turn the heat guard on", |p| p.heat_guard_enabled = true)),
            });
        }
    }
    out
}

/// A fan that turns and belongs to no channel.
fn nobody_drives(facts: &Facts) -> Option<Finding> {
    let free: Vec<&str> = facts
        .controls
        .iter()
        .filter(|c| c.rpm.is_some_and(|r| r > 0.0))
        .filter(|c| !facts.profile.channels.iter().any(|ch| ch.control_ids.contains(&c.id)))
        .map(|c| name(facts, &c.id))
        .collect();
    (!free.is_empty()).then(|| Finding {
        weight: Weight::Note,
        channel: None,
        title: if free.len() == 1 {
            "One fan is in no channel".into()
        } else {
            format!("{} fans are in no channel", free.len())
        },
        text: if free.len() == 1 {
            format!("{} turns as the BIOS or its driver says. That is right for a pump; a fan can join a channel.", free[0])
        } else {
            format!(
                "{} turn as the BIOS or their driver says. That is right for a pump; a fan can join a channel.",
                free.join(", ")
            )
        },
        fix: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::SensorKind;
    use crate::curve::CurvePoint;

    fn sensor(id: &str, name: &str, role: SensorRole) -> SensorInfo {
        SensorInfo { id: id.into(), name: name.into(), kind: SensorKind::Temp, role, value: None }
    }

    fn control(id: &str, name: &str) -> ControlInfo {
        ControlInfo {
            id: id.into(),
            name: name.into(),
            rpm: Some(700.0),
            min_percent: None,
            tach_floor_rpm: Some(293.0),
            zero_is_automatic: false,
            truth: None,
        }
    }

    fn cooler() -> Profile {
        let mut p = Profile {
            stop_probe_enabled: false,
            channels: vec![ChannelConfig {
                name: "CPU cooler".into(),
                sensor_ids: vec!["board".into()],
                control_ids: vec!["fan1".into(), "fan2".into()],
                points: vec![CurvePoint::new(20.0, 0.0), CurvePoint::new(42.0, 20.0), CurvePoint::new(85.0, 100.0)],
                ..Default::default()
            }],
            ..Default::default()
        };
        p.names.insert("fan1".into(), "Left fan".into());
        p
    }

    /// Records two days, one row a second.
    fn record(row: impl Fn(usize) -> Vec<(&'static str, f32)>) -> Series {
        let mut s = Series::default();
        for i in 0..100_000 {
            s.push(i as f64, &row(i));
        }
        s
    }

    fn accept(p: &Profile, f: &Finding) -> Profile {
        let mut p = p.clone();
        (f.fix.as_ref().unwrap().change)(&mut p);
        p
    }

    fn run(p: &Profile, s: &Series) -> Vec<Finding> {
        let sensors = [sensor("die", "CPU die", SensorRole::CpuDie), sensor("board", "Board sensor", SensorRole::Other)];
        let controls = [control("fan1", "Fan #1"), control("fan2", "Fan #2")];
        let facts = Facts { profile: p, sensors: &sensors, controls: &controls, dies: DieTemps::default() };
        checkup(&facts, &|_| s.clone())
    }

    #[test]
    fn a_cooler_that_does_not_see_the_cpu_is_found_and_fixed() {
        let p = cooler();
        let s = record(|i| {
            let die = if i % 10_000 < 600 { 95.0 } else { 50.0 };
            vec![
                ("t|die", die),
                ("ch|0|raw", 43.0),
                ("ch|0|avg", 43.0),
                ("ch|0|out", 20.0),
                ("r|fan1", 340.0),
                ("r|fan2", 340.0),
            ]
        });
        let all = run(&p, &s);
        let f = &all[0];
        assert_eq!(f.weight, Weight::Problem);
        assert!(f.text.contains("95°") && f.text.contains("43°") && f.text.contains("Board sensor"), "{}", f.text);
        let fixed = accept(&p, f);
        assert_eq!(fixed.channels[0].sensor_ids, ["board", "die"]);
        assert_eq!(accept(&fixed, f).channels[0].sensor_ids, ["board", "die"], "a second click adds nothing");
        assert!(!all.iter().any(|f| f.title.contains("never came")), "one cause, one finding: {all:?}");
        // Two fixes of one checkup: the second one keeps the first.
        let guard = all.iter().find(|f| f.title.starts_with("The CPU was above 90°")).unwrap();
        let both = accept(&fixed, guard);
        assert!(both.heat_guard_enabled && both.channels[0].sensor_ids.len() == 2);
        // Fixed, the finding is gone.
        assert!(run(&fixed, &s).iter().all(|f| !f.title.contains("does not see")));
    }

    #[test]
    fn a_header_without_a_fan_is_noticed() {
        let p = cooler();
        let sensors = [sensor("board", "Board sensor", SensorRole::Other)];
        let mut controls = [control("fan1", "Fan #1"), control("fan2", "Fan #2")];
        let truth = |driven| Some(crate::ControlTruth { ours: true, command: Some(20.0), driven, ..Default::default() });
        controls[0].truth = truth(Some(20.0));
        (controls[1].truth, controls[1].rpm) = (truth(None), Some(0.0));
        let facts = Facts { profile: &p, sensors: &sensors, controls: &controls, dies: DieTemps::default() };
        let all = checkup(&facts, &|_| Series::default());
        assert!(all.len() == 1 && all[0].title == "Fan #2 seems to have no fan", "{all:?}");
    }

    #[test]
    fn a_weak_fan_is_told_from_one_below_the_tach_limit() {
        let p = cooler();
        // A start every 1000 s from a stop to 20 %. Fan 1 fails every third
        // time; fan 2 always turns.
        let s = record(|i| {
            let (n, at) = (i / 1000, i % 1000);
            let on = at >= 500;
            let fails = n % 3 == 0;
            let rpm = |works: bool| if on && works && at > 503 { 620.0 } else { 0.0 };
            vec![
                ("ch|0|raw", 43.0),
                ("ch|0|avg", 43.0),
                ("ch|0|out", if on { 20.0 } else { 0.0 }),
                ("r|fan1", rpm(!fails)),
                ("r|fan2", rpm(true)),
            ]
        });
        let all = run(&p, &s);
        // The same when the curve moves on to 40 % half a minute later, which
        // starts every fan.
        let short = record(|i| {
            let (n, at) = (i / 1000, i % 1000);
            let out = if at < 500 {
                0.0
            } else if at < 530 {
                20.0
            } else {
                40.0
            };
            let rpm = |works: bool| {
                if at > 531 {
                    1100.0
                } else if at > 503 && works {
                    620.0
                } else {
                    0.0
                }
            };
            vec![
                ("ch|0|raw", 43.0),
                ("ch|0|avg", 43.0),
                ("ch|0|out", out),
                ("r|fan1", rpm(n % 3 != 0)),
                ("r|fan2", rpm(true)),
            ]
        });
        assert!(run(&p, &short).iter().any(|f| f.text.contains("34 of 100 starts")));
        let f = all.iter().find(|f| f.title == "Left fan does not always start").expect("by the name that the user gave");
        assert!(f.text.contains("34 of 100 starts at 20%, 4 h 36 min in all"), "{}", f.text);
        assert!(accept(&p, f).start_help_enabled);
        // The same record, but the BIOS had the fans all the time.
        let not_ours = record(|i| {
            let on = i % 1000 >= 500;
            let rpm = if on && (i / 1000) % 3 != 0 { 620.0 } else { 0.0 };
            let out = if on { 20.0 } else { 0.0 };
            vec![
                ("ch|0|raw", 43.0),
                ("ch|0|avg", 43.0),
                ("ch|0|out", out),
                ("ch|0|on", 0.0),
                ("r|fan1", rpm),
                ("r|fan2", 340.0),
            ]
        });
        assert!(run(&p, &not_ours).iter().all(|f| !f.title.contains("not always start")));
        // A fan that never shows a speed at 20 % is only too slow to see.
        let slow = record(|i| {
            let on = i % 1000 >= 500;
            vec![
                ("ch|0|raw", 43.0),
                ("ch|0|avg", 43.0),
                ("ch|0|out", if on { 20.0 } else { 0.0 }),
                ("r|fan1", 0.0),
                ("r|fan2", 0.0),
            ]
        });
        assert!(run(&p, &slow).iter().all(|f| !f.title.contains("not always start")));
        // Nor is one that turns at 306 now and at 285 another time, which
        // reads 0. The recorded "System Fan #1" did that for 17 hours.
        let near = record(|i| {
            let on = i % 1000 >= 500;
            let speed = if on && (i / 1000) % 3 != 0 { 306.0 } else { 0.0 };
            vec![
                ("ch|0|raw", 43.0),
                ("ch|0|avg", 43.0),
                ("ch|0|out", if on { 20.0 } else { 0.0 }),
                ("r|fan1", speed),
                ("r|fan2", 340.0),
            ]
        });
        assert!(run(&p, &near).iter().all(|f| !f.title.contains("not always start")));
    }

    #[test]
    fn a_quiet_machine_gets_no_findings() {
        let mut p = cooler();
        p.channels[0].sensor_ids = vec!["die".into()];
        p.channels[0].points[2].temp_c = 48.0;
        let s = record(|_| {
            vec![
                ("t|die", 45.0),
                ("ch|0|raw", 45.0),
                ("ch|0|avg", 45.0),
                ("ch|0|out", 20.0),
                ("r|fan1", 340.0),
                ("r|fan2", 340.0),
            ]
        });
        let all = run(&p, &s);
        assert!(all.is_empty(), "{all:?}");
        assert!(run(&p, &Series::default()).is_empty(), "and nothing is said without a record");
    }

    #[test]
    fn a_fan_without_a_channel_is_named() {
        let mut p = cooler();
        p.channels[0].control_ids = vec!["fan1".into()];
        let all = run(&p, &Series::default());
        assert_eq!(all.len(), 1);
        assert!(all[0].text.starts_with("Fan #2 turns"));
    }
}
