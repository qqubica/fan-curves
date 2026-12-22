//! Work that takes longer than a picture may: reading days of history, running
//! a curve over them, the checkup. One thread does it, and only the newest
//! question of each kind counts.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

use fan_core::insight::{self, Facts, Finding};
use fan_core::proto::{Inventory, Recent};
use fan_core::store::{self, col};
use fan_core::whatif::{self, Cooling, Recorded, Stats};
use fan_core::{ChannelConfig, DieTemps, Profile};

use crate::app::News;
use crate::history::{Coarse, History};

pub enum Job {
    /// The last day of every channel, after a connection.
    Day { dir: PathBuf, recent: Recent },
    /// The last month of one channel.
    Month { dir: PathBuf, channel: usize },
    Preview(Box<Question>),
    Checkup { dir: PathBuf, profile: Box<Profile>, inventory: Box<Inventory>, dies: DieTemps },
}

/// "What would the last week have been with these settings?"
pub struct Question {
    pub dir: PathBuf,
    pub channel: usize,
    pub settled: Profile,
    /// Settings to compare with them.
    pub changed: Option<Profile>,
    pub inventory: Inventory,
}

pub struct Answer {
    pub channel: usize,
    /// Hours of record behind it.
    pub hours: f64,
    pub settled: Stats,
    pub changed: Option<Stats>,
    /// The run of the changed settings.
    pub ghost: Option<Ghost>,
    /// Share of the time per whole degree of the average, from 0° up, with
    /// the settled settings.
    pub usual: Vec<f32>,
    pub peak: f32,
}

pub struct Ghost {
    pub t: Arc<Vec<f64>>,
    pub temp: Vec<f32>,
    pub out: Vec<f32>,
}

const PREVIEW_SECONDS: f64 = 7.0 * 86_400.0;
/// A record this old is read again.
const REFRESH_SECONDS: f64 = 900.0;

#[derive(Default)]
struct Desk {
    day: Option<Job>,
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
                    let empty = |d: &mut Desk| {
                        d.day.is_none() && d.month.is_none() && d.preview.is_none() && d.checkup.is_none()
                    };
                    let mut d = bell.wait_while(desk.lock().unwrap(), empty).unwrap();
                    d.day.take().or_else(|| d.preview.take()).or_else(|| d.month.take()).or_else(|| d.checkup.take())
                };
                if let Some(news) = job.and_then(|j| work(j, &mut memory)) {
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
        Job::Preview(q) => News::Preview(answer(&q, memory, now)?),
        Job::Checkup { dir, profile, inventory, dies } => {
            News::Checkup(checkup(&dir, &profile, &inventory, dies, now))
        }
    })
}

pub fn checkup(dir: &Path, profile: &Profile, inventory: &Inventory, dies: DieTemps, now: f64) -> Vec<Finding> {
    let facts = Facts { profile, sensors: &inventory.sensors, controls: &inventory.controls, dies };
    insight::checkup(&facts, &|names| {
        store::read(dir, now - PREVIEW_SECONDS, now + 60.0, |n| names.iter().any(|w| w == n))
    })
}

/// The recorded week of one channel, and the run of its settled settings.
struct Week {
    key: (PathBuf, usize, Vec<String>, Vec<String>),
    read_at: f64,
    record: Recorded,
    t: Arc<Vec<f64>>,
    cooling: Cooling,
    settled: Option<(String, Stats, Vec<f32>, f32)>,
}

impl Week {
    fn read(q: &Question, ch: &ChannelConfig, now: f64) -> Option<Self> {
        let i = q.channel;
        let mut names = vec![col::channel(i, "raw"), col::channel(i, "out")];
        names.extend(ch.sensor_ids.iter().map(|id| col::temp(id)));
        names.extend(ch.control_ids.iter().map(|id| col::rpm(id)));
        let s = store::read(&q.dir, now - PREVIEW_SECONDS, now + 60.0, |n| names.iter().any(|w| w == n));
        let out = s.column(&names[1])?;
        // The sensors as they are assigned NOW; what the channel saw at the
        // time stands in where they were not recorded.
        let mut temp = vec![f32::NAN; s.len()];
        for id in &ch.sensor_ids {
            let highest = |(all, one): (&mut f32, &f32)| *all = all.max(*one);
            s.column(&col::temp(id)).into_iter().for_each(|c| temp.iter_mut().zip(c).for_each(highest));
        }
        if let Some(raw) = s.column(&names[0]) {
            temp.iter_mut().zip(raw).filter(|(t, _)| t.is_nan()).for_each(|(t, raw)| *t = *raw);
        }
        let mut rpm = vec![f32::NAN; s.len()];
        for c in ch.control_ids.iter().filter_map(|id| s.column(&col::rpm(id))) {
            rpm.iter_mut().zip(c).for_each(|(all, one)| *all = all.max(*one));
        }
        let min = |c: &fan_core::ControlInfo| c.min_percent.filter(|_| ch.control_ids.contains(&c.id));
        let min = q.inventory.controls.iter().filter_map(min).fold(0.0, f64::max);
        let record = Recorded::new(s.t.clone(), temp, out, &rpm, min);
        Some(Self {
            key: (q.dir.clone(), i, ch.sensor_ids.clone(), ch.control_ids.clone()),
            read_at: now,
            t: Arc::new(s.t),
            cooling: Cooling::fit(&record),
            record,
            settled: None,
        })
    }
}

fn answer(q: &Question, memory: &mut Option<Week>, now: f64) -> Option<Answer> {
    let ch = q.settled.channels.get(q.channel)?;
    let changed = q.changed.as_ref().and_then(|p| p.channels.get(q.channel).map(|ch| (ch, p)));
    // The sensors that count are the newest ones.
    let newest = changed.map_or(ch, |(ch, _)| ch);
    let key = (q.dir.clone(), q.channel, newest.sensor_ids.clone(), newest.control_ids.clone());
    if memory.as_ref().is_none_or(|w| w.key != key || now - w.read_at > REFRESH_SECONDS) {
        *memory = Week::read(q, newest, now);
    }
    let week = memory.as_mut()?;
    let settings = serde_json::to_string(&(ch, app_part(&q.settled))).unwrap_or_default();
    if week.settled.as_ref().is_none_or(|(s, ..)| *s != settings) {
        let run = whatif::replay(&week.record, &week.cooling, ch, &q.settled);
        let mut usual = vec![0.0f32; 111];
        for (i, a) in run.average.iter().enumerate().filter(|(_, a)| !a.is_nan()) {
            let next = week.t.get(i + 1).map_or(0.0, |t| (t - week.t[i]).min(5.0));
            usual[(a.round().max(0.0) as usize).min(110)] += next as f32;
        }
        let total: f32 = usual.iter().sum();
        usual.iter_mut().for_each(|u| *u /= total.max(1.0));
        week.settled = Some((settings, run.stats, usual, run.stats.peak_c as f32));
    }
    let (_, settled, usual, peak) = week.settled.clone()?;
    let run = changed.map(|(ch, app)| whatif::replay(&week.record, &week.cooling, ch, app));
    Some(Answer {
        channel: q.channel,
        hours: settled.hours,
        settled,
        changed: run.as_ref().map(|r| r.stats),
        ghost: run.map(|r| Ghost { t: Arc::clone(&week.t), temp: r.temp, out: r.out }),
        usual,
        peak,
    })
}

/// The settings that apply to every channel, without the channels.
fn app_part(p: &Profile) -> Profile {
    Profile { channels: Vec::new(), names: Default::default(), name: String::new(), ..p.clone() }
}
