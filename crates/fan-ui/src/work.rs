//! Work that takes longer than a picture may: reading days of history, running
//! a curve over them, the checkup. One thread does it, and only the newest
//! question of each kind counts.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

use fan_core::cooling::Cooling;
use fan_core::insight::{self, Facts, Finding};
use fan_core::proto::{Inventory, Recent};
use fan_core::store::{self, col};
use fan_core::whatif::{self, Recorded, Stats};
use fan_core::{DieTemps, Profile};

use crate::app::News;
use crate::history::{Coarse, History, Piece};

pub enum Job {
    /// The last day of every channel, after a connection.
    Day {
        dir: PathBuf,
        recent: Recent,
    },
    /// The last month of one channel.
    Month {
        dir: PathBuf,
        channel: usize,
    },
    /// Every tick of one channel between two moments.
    Piece {
        dir: PathBuf,
        channel: usize,
        from: f64,
        to: f64,
    },
    Preview(Box<Question>),
    Checkup {
        dir: PathBuf,
        profile: Box<Profile>,
        inventory: Box<Inventory>,
        dies: DieTemps,
    },
}

/// "What would the last week have been with these settings?"
pub struct Question {
    pub dir: PathBuf,
    pub channel: usize,
    pub settled: Profile,
    /// Settings to compare with them.
    pub changed: Option<Profile>,
    pub inventory: Inventory,
    /// Counts how often the history was deleted: what is known from before is
    /// no answer any more.
    pub era: u32,
}

impl Question {
    /// The sensors and fans that count are the newest ones.
    fn newest(&self) -> &Profile {
        self.changed.as_ref().unwrap_or(&self.settled)
    }
}

pub struct Answer {
    pub channel: usize,
    pub era: u32,
    /// Hours of record behind it, and the days from the first to the last.
    pub hours: f64,
    pub days: f64,
    pub settled: Stats,
    pub changed: Option<Stats>,
    /// The run of the changed settings.
    pub ghost: Option<Ghost>,
    /// One for each whole degree of the average, from 0° up, with the settled
    /// settings.
    pub usual: Vec<Degree>,
    pub peak: f32,
    /// False when the record does not tell how well these fans cool.
    pub measured: bool,
}

/// What the PC did while the average was at one whole degree.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Degree {
    /// Share of the time.
    pub share: f32,
    /// Mean clocks in GHz; NaN = not known, or for a moment only.
    pub cpu: f32,
    pub gpu: f32,
}

pub struct Ghost {
    pub t: Arc<Vec<f64>>,
    pub temp: Vec<f32>,
    pub out: Vec<f32>,
}

const PREVIEW_SECONDS: f64 = 7.0 * 86_400.0;
/// A record this old is read again.
const REFRESH_SECONDS: f64 = 900.0;
/// The mean of a clock over less than this says nothing.
const LEAST_SECONDS: f64 = 10.0;

#[derive(Default)]
struct Desk {
    day: Option<Job>,
    piece: Option<Job>,
    month: Option<Job>,
    preview: Option<Job>,
    checkup: Option<Job>,
}

#[derive(Clone, Default)]
pub struct Worker {
    desk: Arc<(Mutex<Desk>, Condvar)>,
}

impl Worker {
    pub fn start(tell: impl Fn(News) + Send + 'static) -> Self {
        let me = Self::default();
        let desk = Arc::clone(&me.desk);
        let _ = std::thread::Builder::new().name("history".into()).spawn(move || {
            let mut memory = None;
            loop {
                let job = {
                    let (desk, bell) = &*desk;
                    // What a person waits for comes first.
                    let next = |d: &mut Desk| {
                        let all = [&mut d.day, &mut d.piece, &mut d.preview, &mut d.month, &mut d.checkup];
                        all.into_iter().find_map(Option::take)
                    };
                    let mut d = desk.lock().unwrap();
                    loop {
                        match next(&mut d) {
                            Some(job) => break job,
                            None => d = bell.wait(d).unwrap(),
                        }
                    }
                };
                if let Some(news) = work(job, &mut memory) {
                    tell(news);
                }
            }
        });
        me
    }

    pub fn ask(&self, job: Job) {
        let (desk, bell) = &*self.desk;
        let mut d = desk.lock().unwrap();
        match &job {
            Job::Day { .. } => d.day = Some(job),
            Job::Piece { .. } => d.piece = Some(job),
            Job::Month { .. } => d.month = Some(job),
            Job::Preview(_) => d.preview = Some(job),
            Job::Checkup { .. } => d.checkup = Some(job),
        }
        bell.notify_one();
    }
}

fn unix_now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

fn work(job: Job, memory: &mut Option<Week>) -> Option<News> {
    let now = unix_now();
    Some(match job {
        Job::Day { dir, recent } => News::Day(History::load(&dir, &recent, now)),
        Job::Month { dir, channel } => News::Month(Coarse::load(&dir, channel, now - 31.0 * 86_400.0, now)),
        Job::Piece { dir, channel, from, to } => News::Piece(Piece::load(&dir, channel, from, to)),
        Job::Preview(q) => News::Preview(answer(&q, memory, now)?),
        Job::Checkup { dir, profile, inventory, dies } => News::Checkup(checkup(&dir, &profile, &inventory, dies, now)),
    })
}

pub fn checkup(dir: &Path, profile: &Profile, inventory: &Inventory, dies: DieTemps, now: f64) -> Vec<Finding> {
    let facts = Facts { profile, sensors: &inventory.sensors, controls: &inventory.controls, dies };
    insight::checkup(&facts, &|names| store::read(dir, now - PREVIEW_SECONDS, now + 60.0, |n| names.iter().any(|w| w == n)))
}

/// The recorded week of one channel, and the run of its settled settings.
struct Week {
    key: (u32, PathBuf, usize, Vec<String>, Vec<String>),
    read_at: f64,
    record: Recorded,
    t: Arc<Vec<f64>>,
    /// CPU and GPU, in MHz; 0 = not known.
    clocks: [Vec<u16>; 2],
    cooling: Cooling,
    settled: Option<(String, Stats, Vec<Degree>, f32)>,
}

impl Week {
    fn read(q: &Question, now: f64) -> Option<Self> {
        let (i, newest) = (q.channel, q.newest());
        let ch = newest.channels.get(i)?;
        let clocks = [col::CPU_CLOCK, col::GPU_CLOCK];
        let names = Recorded::columns(newest, i);
        let want = |n: &str| clocks.contains(&n) || names.iter().any(|w| w == n);
        let s = store::read(&q.dir, now - PREVIEW_SECONDS, now + 60.0, want);
        let (record, cooling) = Recorded::read(&s, newest, i, &q.inventory.controls)?;
        // A NaN becomes 0.
        let mhz =
            |name| s.column(name).map_or(vec![0; s.len()], |c| c.iter().map(|v| (v * 1000.0).round() as u16).collect());
        Some(Self {
            key: (q.era, q.dir.clone(), i, ch.sensor_ids.clone(), ch.control_ids.clone()),
            read_at: now,
            clocks: clocks.map(mhz),
            t: Arc::new(s.t),
            cooling,
            record,
            settled: None,
        })
    }
}

fn answer(q: &Question, memory: &mut Option<Week>, now: f64) -> Option<Answer> {
    let ch = q.settled.channels.get(q.channel)?;
    let changed = q.changed.as_ref().and_then(|p| p.channels.get(q.channel).map(|ch| (ch, p)));
    let newest = q.newest().channels.get(q.channel)?;
    let key = (q.era, q.dir.clone(), q.channel, newest.sensor_ids.clone(), newest.control_ids.clone());
    if memory.as_ref().is_none_or(|w| w.key != key || now - w.read_at > REFRESH_SECONDS) {
        *memory = Week::read(q, now);
    }
    let week = memory.as_mut()?;
    let settings = serde_json::to_string(&(ch, app_part(&q.settled))).unwrap_or_default();
    if week.settled.as_ref().is_none_or(|(s, ..)| *s != settings) {
        let run = whatif::replay(&week.record, &week.cooling, ch, &q.settled);
        let usual = by_degree(&week.t, &run.average, &week.clocks);
        week.settled = Some((settings, run.stats, usual, run.stats.peak_c as f32));
    }
    let (_, settled, usual, peak) = week.settled.clone()?;
    let run = changed.map(|(ch, app)| whatif::replay(&week.record, &week.cooling, ch, app));
    Some(Answer {
        channel: q.channel,
        era: q.era,
        hours: settled.hours,
        days: week.t.last().zip(week.t.first()).map_or(0.0, |(b, a)| (b - a) / 86_400.0),
        settled,
        changed: run.as_ref().map(|r| r.stats),
        ghost: run.map(|r| Ghost { t: Arc::clone(&week.t), temp: r.temp, out: r.out }),
        usual,
        peak,
        measured: week.cooling.measured,
    })
}

/// Sort the recorded time by the whole degree that the average had.
fn by_degree(t: &[f64], average: &[f32], clocks: &[Vec<u16>; 2]) -> Vec<Degree> {
    #[derive(Clone, Copy, Default)]
    struct Sum {
        seconds: f64,
        /// For each clock: the seconds in which it is known, and its cycles.
        known: [f64; 2],
        cycles: [f64; 2],
    }
    let mut sums = [Sum::default(); 111];
    for (i, a) in average.iter().enumerate().filter(|(_, a)| !a.is_nan()) {
        let next = t.get(i + 1).map_or(0.0, |next| (next - t[i]).min(5.0));
        let sum = &mut sums[(a.round().max(0.0) as usize).min(110)];
        sum.seconds += next;
        for (k, clock) in clocks.iter().enumerate().filter(|(_, c)| c[i] > 0) {
            sum.known[k] += next;
            sum.cycles[k] += next * f64::from(clock[i]) / 1000.0;
        }
    }
    let total = sums.iter().map(|s| s.seconds).sum::<f64>().max(1.0);
    let mean = |s: &Sum, k: usize| if s.known[k] < LEAST_SECONDS { f32::NAN } else { (s.cycles[k] / s.known[k]) as f32 };
    sums.iter().map(|s| Degree { share: (s.seconds / total) as f32, cpu: mean(s, 0), gpu: mean(s, 1) }).collect()
}

/// The settings that apply to every channel, without the channels.
fn app_part(p: &Profile) -> Profile {
    Profile { channels: Vec::new(), names: Default::default(), name: String::new(), ..p.clone() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_degree_knows_its_time_and_its_clocks() {
        // Two hours at 40°, one at 60°, 5 s at 80°. For the first hour nobody
        // recorded a clock, and the GPU was asleep at 60°.
        let n = 3 * 3600 + 5;
        let t: Vec<f64> = (0..=n).map(f64::from).collect();
        let average: Vec<f32> = (0..=n).map(|i| [40.4, 39.6, 60.0, 80.0][i as usize / 3600]).collect();
        let cpu = (0..=n).map(|i| if i < 3600 { 0 } else { 4000 + 1000 * (i % 2) as u16 }).collect();
        let gpu = (0..=n).map(|i| if (3600..7200).contains(&i) { 2800 } else { 0 }).collect();
        let d = by_degree(&t, &average, &[cpu, gpu]);
        let shares: f32 = d.iter().map(|d| d.share).sum();
        assert!((d[40].share - 2.0 * d[60].share).abs() < 1e-6 && (shares - 1.0).abs() < 1e-5);
        assert!((d[40].cpu - 4.5).abs() < 1e-3 && (d[40].gpu - 2.8).abs() < 1e-3, "the hour without clocks does not count");
        assert!((d[60].cpu - 4.5).abs() < 1e-3 && d[60].gpu.is_nan());
        assert!(d[80].share > 0.0 && d[80].cpu.is_nan(), "5 s are not enough for a mean");
        assert_eq!(d[50].share, 0.0);
        // A PC that was off counts for five seconds, not for the night.
        let d = by_degree(&[0.0, 30_000.0, 30_005.0], &[40.0, 60.0, f32::NAN], &[vec![0; 3], vec![0; 3]]);
        assert_eq!((d[40].share, d[60].share), (0.5, 0.5));
    }

    /// The jobs of the worker on a recorded history, with a clock on each. A measurement and not a test:
    /// `FAN_CURVES_TIMING=<folder> cargo test --release -p fan-ui timing -- --ignored --nocapture`.
    /// The folder holds `history/`, `profile.json`, and the answers of `fan-daemon --send inventory`,
    /// `status` and `recent` as `inventory.json`, `status.json` and `recent.json`. The end of the record
    /// counts as now, so the same folder is the same work on any day. The lines after the times say what
    /// came out, to compare two versions.
    #[test]
    #[ignore = "a measurement, and it needs a recorded history"]
    fn timing_of_the_jobs_on_a_recorded_history() {
        use std::time::Instant;
        let folder = PathBuf::from(std::env::var_os("FAN_CURVES_TIMING").expect("FAN_CURVES_TIMING names the folder"));
        let dir = folder.join("history");
        let text = |name: &str| std::fs::read_to_string(folder.join(name)).unwrap_or_default();
        let mut profile: Profile = serde_json::from_str(&text("profile.json")).expect("profile.json");
        profile.sanitize();
        let inventory: Inventory = serde_json::from_str(&text("inventory.json")).expect("inventory.json");
        let recent: Recent = serde_json::from_str(&text("recent.json")).unwrap_or_default();
        let dies = serde_json::from_str::<fan_core::proto::Status>(&text("status.json")).map(|s| s.dies).unwrap_or_default();
        let now = store::read(&dir, 0.0, f64::MAX / 2.0, |_| false).t.last().copied().expect("a history") + 1.0;
        let runs: usize = std::env::var("FAN_CURVES_TIMING_RUNS").ok().and_then(|v| v.parse().ok()).unwrap_or(7);

        let total = std::cell::Cell::new(0.0);
        let time = |name: &str, counts: bool, job: &mut dyn FnMut()| {
            let mut ms: Vec<f64> = (0..runs)
                .map(|_| {
                    let began = Instant::now();
                    job();
                    began.elapsed().as_secs_f64() * 1e3
                })
                .collect();
            ms.sort_by(f64::total_cmp);
            total.set(total.get() + if counts { ms[runs / 2] } else { 0.0 });
            println!("{name:<44} median {:>9.2} ms   fastest {:>9.2} ms", ms[runs / 2], ms[0]);
        };
        let question = |channel: usize, changed: Option<Profile>| Question {
            dir: dir.clone(),
            channel,
            settled: profile.clone(),
            changed,
            inventory: inventory.clone(),
            era: 0,
        };

        println!("{} runs of each, now = {now:.0}", runs);
        time("the last day (History::load)", true, &mut || drop(History::load(&dir, &recent, now)));
        for channel in 0..profile.channels.len() {
            let q = question(channel, None);
            time(&format!("preview of channel {channel}, first time"), channel == 0, &mut || {
                drop(answer(&q, &mut None, now))
            });
        }
        time("checkup", true, &mut || drop(checkup(&dir, &profile, &inventory, dies, now)));
        println!("{:<44} median {:>9.2} ms   (day + preview of channel 0 + checkup)", "a window opens", total.get());
        for channel in 0..profile.channels.len() {
            let mut memory = None;
            drop(answer(&question(channel, None), &mut memory, now));
            let mut step = 0.0f64;
            time(&format!("preview of channel {channel}, a step of a drag"), false, &mut || {
                step += 1.0;
                let mut changed = profile.clone();
                changed.channels[channel].points[1].temp_c += step.min(5.0);
                drop(answer(&question(channel, Some(changed)), &mut memory, now));
            });
        }
        time("the month of channel 0 (Coarse::load)", false, &mut || {
            drop(Coarse::load(&dir, 0, now - 31.0 * 86_400.0, now))
        });

        // What came out.
        let day = History::load(&dir, &recent, now);
        println!("day: {} ticks, {} columns", day.len(), day.names().len());
        for channel in 0..profile.channels.len() {
            let mut changed = profile.clone();
            changed.channels[channel].points[1].temp_c += 3.0;
            let a = answer(&question(channel, Some(changed)), &mut None, now).expect("an answer");
            let ghost =
                a.ghost.as_ref().map_or(0.0, |g| g.out.iter().filter(|v| !v.is_nan()).map(|v| f64::from(*v)).sum::<f64>());
            let usual: f64 = a.usual.iter().enumerate().map(|(i, d)| i as f64 * f64::from(d.share)).sum();
            println!(
                "preview {channel}: {:.3} h, {:.4} d, measured {}, settled {:?}, changed {:?}, ghost {ghost:.3}, usual {usual:.6}, peak {}",
                a.hours, a.days, a.measured, a.settled, a.changed, a.peak
            );
        }
        let month = Coarse::load(&dir, 0, now - 31.0 * 86_400.0, now);
        let seen = month.cells.iter().filter(|c| !c.is_empty()).count();
        let sum: f64 = month.cells.iter().filter(|c| !c.average.1.is_nan()).map(|c| f64::from(c.average.1)).sum();
        println!("month: {} cells, {seen} with a record, sum of the highest averages {sum:.2}", month.cells.len());
        for f in checkup(&dir, &profile, &inventory, dies, now) {
            println!(
                "finding: {:?} {:?} | {} | {} | {:?}",
                f.weight,
                f.channel,
                f.title,
                f.text,
                f.fix.map(|x| (x.label, x.effect))
            );
        }
    }

    /// Where the time of those jobs goes: the parts of one preview and one checkup, each alone.
    #[test]
    #[ignore = "a measurement, and it needs a recorded history"]
    fn timing_inside_the_jobs() {
        use std::time::Instant;
        let folder = PathBuf::from(std::env::var_os("FAN_CURVES_TIMING").expect("FAN_CURVES_TIMING names the folder"));
        let dir = folder.join("history");
        let text = |name: &str| std::fs::read_to_string(folder.join(name)).unwrap_or_default();
        let mut profile: Profile = serde_json::from_str(&text("profile.json")).expect("profile.json");
        profile.sanitize();
        let inventory: Inventory = serde_json::from_str(&text("inventory.json")).expect("inventory.json");
        let now = store::read(&dir, 0.0, f64::MAX / 2.0, |_| false).t.last().copied().expect("a history") + 1.0;
        let runs: usize = std::env::var("FAN_CURVES_TIMING_RUNS").ok().and_then(|v| v.parse().ok()).unwrap_or(7);
        let time = |name: &str, job: &mut dyn FnMut()| {
            let mut ms: Vec<f64> = (0..runs)
                .map(|_| {
                    let began = Instant::now();
                    job();
                    began.elapsed().as_secs_f64() * 1e3
                })
                .collect();
            ms.sort_by(f64::total_cmp);
            println!("{name:<52} median {:>9.2} ms   fastest {:>9.2} ms", ms[runs / 2], ms[0]);
        };
        let (from, to) = (now - PREVIEW_SECONDS, now + 60.0);
        time("the week, no column (files, checksums, times)", &mut || drop(store::read(&dir, from, to, |_| false)));
        time("the week, every column", &mut || drop(store::read(&dir, from, to, |_| true)));
        for channel in 0..profile.channels.len() {
            let ch = &profile.channels[channel];
            let names = Recorded::columns(&profile, channel);
            let want = |n: &str| n == col::CPU_CLOCK || n == col::GPU_CLOCK || names.iter().any(|w| w == n);
            time(&format!("channel {channel}: the week, its {} columns", names.len() + 2), &mut || {
                drop(store::read(&dir, from, to, want))
            });
            let s = store::read(&dir, from, to, want);
            time(&format!("channel {channel}: fans and cooling (Recorded::read)"), &mut || {
                drop(Recorded::read(&s, &profile, channel, &inventory.controls))
            });
            let (record, cooling) = Recorded::read(&s, &profile, channel, &inventory.controls).expect("a record");
            time(&format!("channel {channel}: one run of the curve (whatif::replay)"), &mut || {
                drop(whatif::replay(&record, &cooling, ch, &profile))
            });
            time(&format!("channel {channel}: a calmer version (whatif::calmer)"), &mut || {
                std::hint::black_box(whatif::calmer(&record, &cooling, ch, &profile));
            });
            println!("channel {channel}: {} ticks, cooling {cooling:?}", s.len());
        }
    }
}
