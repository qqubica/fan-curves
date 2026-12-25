//! The window's state, and what its buttons do. Nothing in here draws, and
//! nothing talks to the daemon: questions go into the outbox, answers come in
//! as news.

use std::path::PathBuf;

use fan_core::insight::{Finding, Fix};
use fan_core::journal::Event;
use fan_core::proto::{Ack, Inventory, ProfileReply, Recent, Request, Status};
use fan_core::store::Series;
use fan_core::{ChannelConfig, ChannelStatus, FixedUntil, Profile};

use crate::history::{Coarse, History, Piece};
use crate::work::{Answer, Job, Question};

pub enum News {
    Status(Box<Status>),
    Inventory(Box<Inventory>),
    Profile(Box<ProfileReply>),
    Recent(Box<Recent>),
    /// New entries, or `all` that the daemon remembers.
    Journal {
        events: Vec<(u64, Event)>,
        all: bool,
    },
    /// The answer to a command.
    Ack(Box<Request>, Ack),
    /// The daemon cannot be reached, and why.
    Down {
        why: String,
        orphaned: bool,
    },
    /// Something that the person asked for did not work.
    Trouble(String),
    // From the worker.
    Day(Series),
    Month(Coarse),
    Piece(Piece),
    Preview(Answer),
    Checkup(Vec<Finding>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Response,
    Fans,
    Journal,
    Checkup,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Link {
    Searching,
    Up,
    Down { why: String, orphaned: bool },
}

/// The stretch of time that the history shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub seconds: f64,
    /// Its right end; None follows the clock.
    pub end: Option<f64>,
}

/// What the hand does with the history that it holds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Grip {
    /// It moves the time; this moment stays under it.
    Move(f64),
    /// It marks a part, from the first moment to the second.
    Mark(f64, f64),
}

pub const RANGES: [(&str, f64); 6] =
    [("10 min", 600.0), ("1 h", 3600.0), ("6 h", 21_600.0), ("24 h", 86_400.0), ("7 d", 604_800.0), ("30 d", 2_592_000.0)];

const SHORTEST: f64 = 30.0;
const LONGEST: f64 = 2_592_000.0;

pub struct App {
    pub link: Link,
    pub status: Status,
    pub inventory: Inventory,
    /// The settings as the daemon has them, or will in a moment.
    pub profile: Profile,
    /// The settings that the daemon has confirmed.
    in_force: Profile,
    /// The settings under the hand, while it drags something.
    pub draft: Option<Profile>,
    /// The settings before the last change, for a while: the preview then
    /// shows what the change did.
    before: Option<(Profile, f64)>,
    revision: Option<u64>,
    /// Changes of ours that the daemon has not confirmed. Until it has, a
    /// profile from the daemon can be older than ours.
    unconfirmed: u32,
    late: Option<Box<ProfileReply>>,
    undo: Vec<Profile>,
    redo: Vec<Profile>,

    pub channel: usize,
    pub developer: bool,
    pub tab: Tab,
    /// Commands for all fans that the daemon has not answered. Until it has,
    /// its reports can be older than the click.
    unanswered: u32,
    /// When the next fixed speed ends. Follows the one that runs.
    pub until: FixedUntil,

    pub history: History,
    /// The recorded part of the last day has come.
    day_read: bool,
    pub view: View,
    /// The views from before each zoom into a marked part, the oldest first.
    wider: Vec<View>,
    /// The stretch that the last such step left, and how many there were: the
    /// history glides from the one to the other.
    pub left: (f64, f64),
    pub steps: u32,
    month_asked: Option<(usize, f64)>,
    /// Channel and stretch of the ticks that the worker was asked for.
    piece_asked: Option<(usize, f64, f64)>,
    pub preview: Option<Answer>,
    preview_at: f64,
    /// Counts how often the history was deleted.
    era: u32,
    pub findings: Option<Vec<Finding>>,
    checkup_at: f64,
    pub journal: Vec<(u64, Event)>,
    /// A line at the bottom, until this time.
    pub hint: Option<(String, f64)>,
    /// The question whether the history shall really go stands until then.
    pub sure_until: f64,
    pub grip: Option<Grip>,
    /// A view shows readings of every sensor, so they must be fresh.
    pub wants_inventory: bool,

    /// Unix time of this step.
    pub now: f64,
    /// The person wants the daemon to run.
    pub start_daemon: bool,
    pub outbox: Vec<Request>,
    pub jobs: Vec<Job>,
}

fn same(a: &Profile, b: &Profile) -> bool {
    a.name == b.name && a.changes_from(b).is_empty()
}

/// The choice "15 min".
pub const TIME_LIMIT: FixedUntil = FixedUntil::Seconds(900.0);
/// So long the preview compares with the settings before a change.
const COMPARE_SECONDS: f64 = 45.0;
const LOOK_AGAIN_SECONDS: f64 = 900.0;

impl App {
    pub fn new(now: f64) -> Self {
        Self {
            link: Link::Searching,
            status: Status::default(),
            inventory: Inventory::default(),
            profile: Profile::default(),
            in_force: Profile::default(),
            draft: None,
            before: None,
            revision: None,
            unconfirmed: 0,
            late: None,
            undo: Vec::new(),
            redo: Vec::new(),
            channel: 0,
            developer: true,
            tab: Tab::Response,
            unanswered: 0,
            until: FixedUntil::Off,
            history: History::default(),
            day_read: false,
            view: View { seconds: RANGES[0].1, end: None },
            wider: Vec::new(),
            left: (0.0, 0.0),
            steps: 0,
            month_asked: None,
            piece_asked: None,
            preview: None,
            preview_at: 0.0,
            era: 0,
            findings: None,
            checkup_at: 0.0,
            journal: Vec::new(),
            hint: None,
            sure_until: 0.0,
            grip: None,
            wants_inventory: false,
            now,
            start_daemon: false,
            outbox: Vec::new(),
            jobs: Vec::new(),
        }
    }

    // ---- what the views read ----

    /// The settings to draw: the ones under the hand, or the settled ones.
    pub fn shown(&self) -> &Profile {
        self.draft.as_ref().unwrap_or(&self.profile)
    }

    pub fn config(&self) -> Option<&ChannelConfig> {
        self.shown().channels.get(self.channel)
    }

    pub fn state(&self) -> Option<&ChannelStatus> {
        self.status.channels.get(self.channel)
    }

    pub fn ready(&self) -> bool {
        self.link == Link::Up && self.status.ok && !self.profile.channels.is_empty()
    }

    /// Whether everything has come that a window asks for by itself: the last
    /// day, the preview of the channel, the checkup, and the month or the
    /// piece of it where the history shows them.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn has_everything(&self) -> bool {
        let (from, to) = self.stretch();
        let month = || self.history.coarse.as_ref().is_some_and(|c| c.channel == self.channel);
        self.ready()
            && self.day_read
            && self.preview.as_ref().is_some_and(|p| p.channel == self.channel)
            && self.findings.is_some()
            && (!History::is_long(from, to, self.now) || month())
            && (!History::is_close(from, to, self.now) || self.history.has_piece(self.channel, from, to))
    }

    /// The settings before the change that the preview talks about.
    pub fn compared_with(&self) -> Option<&Profile> {
        if self.draft.is_some() {
            return Some(&self.profile);
        }
        self.before.as_ref().filter(|(_, until)| self.now < *until).map(|(p, _)| p)
    }

    pub fn can_undo(&self) -> (bool, bool) {
        (!self.undo.is_empty(), !self.redo.is_empty())
    }

    pub fn fan_name<'a>(&'a self, id: &'a str) -> &'a str {
        let hw = || self.inventory.controls.iter().find(|c| c.id == id).map(|c| c.name.as_str());
        self.shown().names.get(id).map(String::as_str).or_else(hw).unwrap_or(id)
    }

    pub fn sensor_name<'a>(&'a self, id: &'a str) -> &'a str {
        let hw = || self.inventory.sensors.iter().find(|s| s.id == id).map(|s| s.name.as_str());
        self.shown().names.get(id).map(String::as_str).or_else(hw).unwrap_or(id)
    }

    /// Average and speed of the last seconds, oldest first.
    pub fn trail(&self, seconds: f64) -> Vec<(f64, f64)> {
        let s = &self.history.fine;
        let column = |what| s.column(&fan_core::store::col::channel(self.channel, what));
        let (Some(average), Some(out)) = (column("avg"), column("out")) else { return Vec::new() };
        let from = s.t.partition_point(|t| *t < self.now - seconds);
        (from..s.t.len())
            .filter(|i| !average[*i].is_nan() && !out[*i].is_nan())
            .map(|i| (average[i].into(), out[i].into()))
            .collect()
    }

    /// The stretch that the history shows now.
    pub fn stretch(&self) -> (f64, f64) {
        let end = self.view.end.unwrap_or(self.now);
        (end - self.view.seconds, end)
    }

    // ---- news ----

    pub fn hear(&mut self, news: News) {
        match news {
            News::Status(s) => {
                if self.link != Link::Up {
                    self.link = Link::Up;
                }
                self.history.push(&s);
                let shown = std::mem::replace(&mut self.status, *s);
                if self.unanswered > 0 {
                    self.status.applying = shown.applying;
                    self.status.fixed_speed = shown.fixed_speed;
                    self.status.fixed_until = shown.fixed_until;
                    self.status.fans_stopped = shown.fans_stopped;
                }
                // Whoever has set the speed: another one must not end later.
                if self.status.fixed_speed.is_some() {
                    self.until = match self.status.fixed_until {
                        FixedUntil::Seconds(_) => TIME_LIMIT,
                        other => other,
                    };
                }
                let last = self.status.channels.len().saturating_sub(1);
                // An answer without channels says nothing about the choice.
                if !self.status.channels.is_empty() {
                    self.channel = self.channel.min(last);
                }
            }
            News::Inventory(i) => {
                let first = !self.inventory.ok;
                self.inventory = *i;
                if first {
                    self.look_again();
                }
            }
            News::Profile(p) if self.unconfirmed > 0 => self.late = Some(p),
            News::Profile(p) => self.take_profile(*p),
            News::Recent(r) => self.jobs.push(Job::Day { dir: self.dir(), recent: *r }),
            News::Journal { events, all } => {
                if all {
                    self.journal.clear(); // after a new connection
                }
                self.journal.extend(events);
                let extra = self.journal.len().saturating_sub(400);
                self.journal.drain(..extra);
            }
            News::Ack(request, ack) => self.answered(&request, ack),
            News::Down { why, orphaned } => {
                self.link = Link::Down { why, orphaned };
                // No old number may look like a live one.
                self.status = Status::default();
                self.inventory.sensors.iter_mut().for_each(|s| s.value = None);
                self.inventory.controls.iter_mut().for_each(|c| c.rpm = None);
                self.unanswered = 0;
                self.revision = None; // the next daemon counts from the start
                self.unconfirmed = 0;
                self.late = None;
            }
            News::Trouble(text) => self.say(text),
            News::Day(mut s) => {
                // Ticks that arrived while the files were being read.
                s.extend(&self.history.fine);
                self.history.fine = s;
                self.day_read = true;
            }
            News::Month(m) => self.history.coarse = Some(m),
            News::Piece(p) => self.history.piece = Some(p),
            News::Preview(p) if p.era != self.era => {}
            News::Preview(p) => self.preview = Some(p),
            News::Checkup(f) => self.findings = Some(f),
        }
    }

    fn take_profile(&mut self, p: ProfileReply) {
        // Our own changes come back as news too, and those are known. So is
        // everything older: with two quick edits the news of the first can
        // arrive after the answer to the second.
        if self.revision.is_some_and(|known| p.revision <= known) {
            return;
        }
        self.revision = Some(p.revision);
        self.in_force = p.profile.clone();
        let first = self.profile.channels.is_empty();
        if !first && !p.profile.changes_from(&self.profile).is_empty() {
            // Somebody else changed it: old steps back lead nowhere.
            self.undo.clear();
            self.redo.clear();
        }
        self.profile = p.profile;
        self.look_again();
    }

    fn answered(&mut self, request: &Request, ack: Ack) {
        if let Some(e) = &ack.error {
            self.say(format!("The daemon refused: {e}"));
        }
        match request {
            Request::Apply | Request::Pause => self.unanswered = self.unanswered.saturating_sub(1),
            Request::SetFixedSpeed { .. } | Request::SetFansStopped { .. } => {
                self.unanswered = self.unanswered.saturating_sub(1);
                // An answer to an earlier click says nothing about the last.
                if let Some(o) = ack.overrides.filter(|_| self.unanswered == 0) {
                    if matches!(request, Request::SetFixedSpeed { percent: Some(_), .. }) && o.fixed_speed.is_none() {
                        self.say("Too hot for that speed: the curves have the fans.".into());
                    }
                    if matches!(request, Request::SetFansStopped { enabled: true }) && !o.fans_stopped {
                        self.say("Too hot to stop the fans: the curves have them.".into());
                    }
                    self.status.fixed_speed = o.fixed_speed;
                    self.status.fixed_until = o.fixed_until;
                    self.status.fans_stopped = o.fans_stopped;
                }
            }
            Request::UpdateProfile { profile } => {
                if ack.ok {
                    self.in_force = (**profile).clone();
                } else {
                    self.take_back(profile);
                }
                self.revision = self.revision.max(ack.revision);
                self.unconfirmed = self.unconfirmed.saturating_sub(1);
                if self.unconfirmed == 0 {
                    if let Some(p) = self.late.take().filter(|p| Some(p.revision) > self.revision) {
                        self.take_profile(*p);
                    }
                }
            }
            Request::SetAutostart { .. } => {
                if let Some(on) = ack.autostart {
                    self.inventory.autostart = on;
                }
            }
            Request::ClearHistory if ack.ok => {
                self.history = History::default();
                self.month_asked = None;
                self.piece_asked = None;
                self.preview = None;
                self.era += 1;
                self.look_again();
                self.say("The history is empty now.".into());
            }
            _ => {}
        }
    }

    /// The daemon did not take an edit: back to what is in force, with the
    /// steps of undo and redo as they were before.
    fn take_back(&mut self, asked: &Profile) {
        let in_force = |p: &Profile| same(p, &self.in_force);
        if self.redo.last().is_some_and(in_force) {
            // It was an undo.
            self.redo.pop();
            self.undo.push(asked.clone());
        } else if let Some(i) = self.undo.iter().rposition(in_force) {
            self.undo.truncate(i);
        }
        self.profile = self.in_force.clone();
        self.before = None;
        self.look_again();
    }

    /// The hand that held a change is gone.
    pub fn drop_draft(&mut self) {
        if self.draft.take().is_some() {
            self.preview_at = 0.0;
        }
        self.grip = None;
    }

    fn dir(&self) -> PathBuf {
        PathBuf::from(&self.inventory.history_dir)
    }

    /// The settings or the channel are new: ask the past again.
    fn look_again(&mut self) {
        self.preview_at = 0.0;
        self.checkup_at = 0.0;
    }

    /// Once per step: ask for what the views will need.
    pub fn plan(&mut self) {
        if self.before.as_ref().is_some_and(|(_, until)| self.now >= *until) {
            self.before = None;
            self.preview_at = 0.0;
        }
        if self.hint.as_ref().is_some_and(|(_, until)| self.now >= *until) {
            self.hint = None;
        }
        if !self.ready() || !self.inventory.ok {
            return;
        }
        if self.now - self.preview_at > LOOK_AGAIN_SECONDS {
            self.preview_at = self.now;
            let (settled, changed) = match (self.compared_with(), &self.draft) {
                (Some(before), Some(draft)) => (before.clone(), Some(draft.clone())),
                (Some(before), None) => (before.clone(), Some(self.profile.clone())),
                _ => (self.profile.clone(), None),
            };
            self.jobs.push(Job::Preview(Box::new(Question {
                dir: self.dir(),
                channel: self.channel,
                settled,
                changed,
                inventory: self.inventory.clone(),
                era: self.era,
            })));
        }
        if self.draft.is_none() && self.now - self.checkup_at > LOOK_AGAIN_SECONDS {
            self.checkup_at = self.now;
            self.jobs.push(Job::Checkup {
                dir: self.dir(),
                profile: Box::new(self.profile.clone()),
                inventory: Box::new(self.inventory.clone()),
                dies: self.status.dies,
            });
        }
        let (from, to) = self.stretch();
        let wanted = History::is_long(from, to, self.now);
        if wanted && self.month_asked.is_none_or(|(c, at)| c != self.channel || self.now - at > LOOK_AGAIN_SECONDS) {
            self.month_asked = Some((self.channel, self.now));
            self.jobs.push(Job::Month { dir: self.dir(), channel: self.channel });
        }
        let outside = |(c, a, b): (usize, f64, f64)| c != self.channel || from < a || to > b;
        if History::is_close(from, to, self.now) && self.piece_asked.is_none_or(outside) {
            // With room on both sides, so that moving on does not ask each time.
            let room = ((to - from) / 2.0).max(1800.0);
            let (from, to) = (from - room, to + room);
            self.piece_asked = Some((self.channel, from, to));
            self.jobs.push(Job::Piece { dir: self.dir(), channel: self.channel, from, to });
        }
    }

    // ---- what the hands do ----

    pub fn say(&mut self, text: String) {
        self.hint = Some((text, self.now + 7.0));
    }

    pub fn select(&mut self, channel: usize) {
        if channel != self.channel && channel < self.profile.channels.len() {
            self.channel = channel;
            self.preview = None;
            self.preview_at = 0.0;
        }
    }

    /// Change the settings. While the hand still moves (`done` is false) only
    /// the window and the preview follow; when it lets go, the daemon does.
    pub fn edit(&mut self, done: bool, change: impl FnOnce(&mut Profile)) {
        let mut next = self.profile.clone();
        change(&mut next);
        if next.name == self.profile.name && next.capture_tuning() != self.profile.capture_tuning() {
            next.name = "Custom".into();
        }
        if done {
            self.draft = None;
            self.adopt(next);
        } else if self.draft.as_ref().is_none_or(|d| !next.changes_from(d).is_empty()) {
            self.draft = Some(next);
            self.preview_at = 0.0;
        }
    }

    /// The same for the channel on the screen.
    pub fn edit_channel(&mut self, done: bool, change: impl FnOnce(&mut ChannelConfig)) {
        let i = self.channel;
        self.edit(done, |p| {
            if let Some(ch) = p.channels.get_mut(i) {
                change(ch);
            }
        });
    }

    fn adopt(&mut self, next: Profile) {
        if same(&next, &self.profile) {
            self.preview_at = 0.0; // the hand came back to where it was
            return;
        }
        self.redo.clear();
        self.undo.push(self.profile.clone());
        if self.undo.len() > 100 {
            self.undo.remove(0);
        }
        self.put(next);
    }

    fn put(&mut self, next: Profile) {
        let old = std::mem::replace(&mut self.profile, next);
        self.before = Some((old, self.now + COMPARE_SECONDS));
        self.draft = None;
        self.look_again();
        self.unconfirmed += 1;
        self.outbox.push(Request::UpdateProfile { profile: Box::new(self.profile.clone()) });
    }

    pub fn undo(&mut self) {
        if let Some(p) = self.undo.pop() {
            self.redo.push(self.profile.clone());
            self.put(p);
        }
    }

    pub fn redo(&mut self) {
        if let Some(p) = self.redo.pop() {
            self.undo.push(self.profile.clone());
            self.put(p);
        }
    }

    pub fn preset(&mut self, preset: &Profile) {
        let mut next = self.profile.clone();
        next.adopt_tuning(preset);
        self.adopt(next);
    }

    /// Do what a finding of the checkup offers.
    pub fn accept(&mut self, fix: &Fix) {
        self.edit(true, |p| (fix.change)(p));
    }

    /// A command for all fans. The window shows it at once; one replaces the
    /// other, and a pause ends both.
    fn command(&mut self, request: Request, fixed: Option<u8>, stopped: bool) {
        self.status.fixed_speed = fixed;
        self.status.fans_stopped = stopped;
        self.unanswered += 1;
        self.outbox.push(request);
    }

    pub fn pause_or_run(&mut self) {
        self.status.applying = !self.status.applying;
        if self.status.applying {
            let (fixed, stopped) = (self.status.fixed_speed, self.status.fans_stopped);
            self.command(Request::Apply, fixed, stopped);
        } else {
            self.command(Request::Pause, None, false);
        }
    }

    pub fn fix_speed(&mut self, percent: Option<u8>, until: FixedUntil) {
        self.until = until;
        self.status.fixed_until = until;
        self.command(Request::SetFixedSpeed { percent: percent.map(f64::from), until }, percent, false);
    }

    pub fn stop_fans(&mut self, stop: bool) {
        self.command(Request::SetFansStopped { enabled: stop }, None, stop);
    }

    /// A channel without a sensor gives its fans away, so the last one stays.
    pub fn toggle_sensor(&mut self, id: &str) {
        let Some(ch) = self.config() else { return };
        let on = ch.sensor_ids.iter().any(|s| s == id);
        let others = ch.sensor_ids.iter().any(|s| s != id && self.inventory.sensors.iter().any(|i| i.id == *s));
        if on && !others {
            self.say("A channel needs a temperature. Choose another sensor first.".into());
            return;
        }
        let id = id.to_string();
        self.edit_channel(true, |ch| if on { ch.sensor_ids.retain(|s| *s != id) } else { ch.sensor_ids.push(id) });
    }

    pub fn toggle_fan(&mut self, id: &str) {
        let on = self.config().is_some_and(|ch| ch.control_ids.iter().any(|c| c == id));
        let (i, id) = (self.channel, id.to_string());
        self.edit(true, |p| p.assign_control(i, &id, !on));
    }

    /// An empty name brings the hardware's own back.
    pub fn rename(&mut self, id: &str, name: &str) {
        let hw = |list: Option<&String>| list.is_some_and(|n| n == name);
        let same = hw(self.inventory.controls.iter().find(|c| c.id == id).map(|c| &c.name))
            || hw(self.inventory.sensors.iter().find(|s| s.id == id).map(|s| &s.name));
        let (id, name) = (id.to_string(), name.to_string());
        self.edit(true, |p| {
            if name.is_empty() || same {
                p.names.remove(&id)
            } else {
                p.names.insert(id, name)
            };
        });
    }

    // ---- moving through time ----

    pub fn pan(&mut self, seconds: f64) {
        let end = self.view.end.unwrap_or(self.now) + seconds;
        self.view.end = (end < self.now - self.view.seconds * 0.002).then_some(end);
    }

    /// Zoom around a moment, which stays where it is.
    pub fn zoom(&mut self, by: f64, around: f64) {
        let (from, to) = self.stretch();
        let seconds = (self.view.seconds * by).clamp(SHORTEST, LONGEST);
        let share = if self.view.end.is_none() && around > to - self.view.seconds * 0.12 {
            1.0 // near the edge of now, now stays
        } else {
            (around - from) / (to - from)
        };
        let end = around + seconds * (1.0 - share);
        self.view.seconds = seconds;
        self.view.end = if share >= 1.0 { None } else { Some(end).filter(|e| *e < self.now) };
        self.wider.retain(|v| v.seconds > seconds);
    }

    /// Show the part between two moments, whichever comes first.
    pub fn zoom_into(&mut self, a: f64, b: f64) {
        let seconds = (b - a).abs().max(SHORTEST);
        if seconds >= self.view.seconds {
            return;
        }
        let end = (a + b + seconds) / 2.0;
        self.wider.push(self.view);
        // A part that reaches to now goes on following the clock.
        self.step_to(View { seconds, end: Some(end).filter(|e| *e < self.now - seconds * 0.002) });
    }

    pub fn is_zoomed(&self) -> bool {
        !self.wider.is_empty()
    }

    /// Back to the view before the last zoom, and without one back to now.
    pub fn zoom_out(&mut self) {
        match self.wider.pop() {
            Some(before) => self.step_to(before),
            None => self.view.end = None,
        }
    }

    fn step_to(&mut self, view: View) {
        self.left = self.stretch();
        self.steps += 1;
        self.view = view;
    }

    pub fn show_range(&mut self, seconds: f64) {
        let middle = self.view.end.map(|end| end - self.view.seconds / 2.0);
        self.view.seconds = seconds;
        self.view.end = middle.map(|m| m + seconds / 2.0).filter(|e| *e < self.now);
        self.wider.clear();
    }

    /// Bring a moment of the journal into the history.
    pub fn go_to(&mut self, t: f64) {
        self.view.seconds = self.view.seconds.min(3600.0);
        self.view.end = Some(t + self.view.seconds * 0.4).filter(|e| *e < self.now);
        self.wider.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fan_core::CurvePoint;

    fn app() -> App {
        let mut a = App::new(1e9);
        let mut p = Profile::mac_book_like();
        p.channels[0].sensor_ids = vec!["cpu".into(), "gone".into()];
        p.channels[0].control_ids = vec!["f1".into()];
        a.hear(News::Profile(Box::new(ProfileReply { ok: true, read_only: false, revision: 1, profile: p })));
        a.hear(News::Status(Box::new(Status { ok: true, tick: 1, ..Default::default() })));
        let sensor = |id: &str| fan_core::SensorInfo {
            id: id.into(),
            name: format!("Sensor {id}"),
            kind: fan_core::SensorKind::Temp,
            role: Default::default(),
            value: Some(40.0),
        };
        let i = Inventory { ok: true, sensors: vec![sensor("cpu"), sensor("gpu")], ..Default::default() };
        a.hear(News::Inventory(Box::new(i)));
        a
    }

    fn sent(a: &mut App) -> Vec<Profile> {
        let all = std::mem::take(&mut a.outbox);
        all.into_iter()
            .filter_map(|r| if let Request::UpdateProfile { profile } = r { Some(*profile) } else { None })
            .collect()
    }

    #[test]
    fn a_drag_shows_at_once_and_is_sent_once() {
        let mut a = app();
        for seconds in [85.0, 80.0, 75.0] {
            a.edit_channel(false, |ch| ch.averaging_seconds = seconds);
            assert_eq!(a.config().unwrap().averaging_seconds, seconds);
        }
        assert!(a.outbox.is_empty());
        a.edit_channel(true, |ch| ch.averaging_seconds = 70.0);
        let all = sent(&mut a);
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].channels[0].averaging_seconds, all[0].name.as_str()), (70.0, "Custom"));
        // One step back for the whole drag, with the old name.
        a.undo();
        let all = sent(&mut a);
        assert_eq!((all[0].channels[0].averaging_seconds, all[0].name.as_str()), (90.0, "Quiet (MacBook-like)"));
        a.redo();
        assert_eq!(a.profile.channels[0].averaging_seconds, 70.0);
        a.undo();
        a.undo(); // nothing more to undo
        assert_eq!(a.can_undo(), (false, true));
    }

    #[test]
    fn what_changes_nothing_is_not_a_step() {
        let mut a = app();
        a.edit_channel(false, |ch| ch.averaging_seconds = 30.0);
        a.edit_channel(true, |ch| ch.averaging_seconds = 90.0); // back where it was
        a.preset(&Profile::mac_book_like());
        assert!(a.outbox.is_empty() && a.draft.is_none());
        assert_eq!(a.can_undo(), (false, false));
    }

    #[test]
    fn a_preset_and_a_switch_are_undone_too() {
        let mut a = app();
        a.preset(&Profile::performance());
        assert_eq!(a.profile.name, "Performance");
        a.edit(true, |p| p.calm_stops_enabled = false);
        assert_eq!(a.profile.name, "Performance", "a switch of the whole program is no tuning");
        a.undo();
        assert!(a.profile.calm_stops_enabled);
        a.undo();
        assert_eq!(a.profile.name, "Quiet (MacBook-like)");
        assert_eq!(a.profile.channels[0].sensor_ids, ["cpu", "gone"], "the machine stays");
    }

    #[test]
    fn somebody_elses_change_wins_and_ends_the_undo() {
        let mut a = app();
        a.edit_channel(true, |ch| ch.hysteresis_c = 3.0);
        let own = sent(&mut a).remove(0);
        a.hear(News::Ack(
            Box::new(Request::UpdateProfile { profile: Box::new(own.clone()) }),
            Ack { revision: Some(2), ..Ack::done() },
        ));
        a.hear(News::Profile(Box::new(ProfileReply { ok: true, read_only: false, revision: 2, profile: own.clone() })));
        assert!(a.can_undo().0, "our own change came back");
        let mut theirs = own;
        theirs.channels[0].points[1] = CurvePoint::new(48.0, 15.0);
        a.hear(News::Profile(Box::new(ProfileReply { ok: true, read_only: false, revision: 3, profile: theirs })));
        assert_eq!(a.profile.channels[0].points[1].temp_c, 48.0);
        assert!(!a.can_undo().0);
    }

    #[test]
    fn a_report_from_before_the_click_does_not_undo_it() {
        let mut a = app();
        let report = |a: &mut App, stopped| {
            let s = Status { ok: true, applying: true, fans_stopped: stopped, ..Default::default() };
            a.hear(News::Status(Box::new(s)));
        };
        let answer = |a: &mut App, enabled: bool, stopped| {
            let o = fan_core::proto::Overrides { fans_stopped: stopped, ..Default::default() };
            a.hear(News::Ack(Box::new(Request::SetFansStopped { enabled }), Ack { overrides: Some(o), ..Ack::done() }));
        };
        report(&mut a, false);
        a.stop_fans(true);
        report(&mut a, false); // it was on its way
        assert!(a.status.fans_stopped);
        a.stop_fans(false); // a second click before the first answer
        answer(&mut a, true, true);
        report(&mut a, true);
        assert!(!a.status.fans_stopped, "the last click counts");
        answer(&mut a, false, false);
        report(&mut a, true);
        assert!(a.status.fans_stopped, "with nothing on its way the daemon knows best");
        // The daemon says no: the CPU is too hot for a stop.
        a.stop_fans(true);
        answer(&mut a, true, false);
        assert!(!a.status.fans_stopped && a.hint.is_some());
    }

    fn echo(revision: u64, profile: &Profile) -> News {
        News::Profile(Box::new(ProfileReply { ok: true, read_only: false, revision, profile: profile.clone() }))
    }

    /// The daemon's answer to an edit; no revision = it refused.
    fn answer(profile: &Profile, revision: Option<u64>) -> News {
        let r = Request::UpdateProfile { profile: Box::new(profile.clone()) };
        News::Ack(Box::new(r), if revision.is_some() { Ack { revision, ..Ack::done() } } else { Ack::failed("no") })
    }

    #[test]
    fn two_quick_changes_are_not_undone_by_the_echo_of_the_first() {
        // The news of an edit and the answer to it come over two connections,
        // so any order can happen.
        for order in [[0, 1, 2, 3], [0, 2, 1, 3], [0, 2, 3, 1], [2, 0, 1, 3], [1, 0, 2, 3], [1, 0, 3, 2]] {
            let mut a = app();
            a.edit_channel(true, |ch| ch.hysteresis_c = 3.0);
            a.edit_channel(true, |ch| ch.hysteresis_c = 4.0);
            let both = sent(&mut a);
            for i in order {
                a.hear(match i {
                    0 => answer(&both[0], Some(2)),
                    1 => echo(2, &both[0]),
                    2 => answer(&both[1], Some(3)),
                    _ => echo(3, &both[1]),
                });
                assert_eq!(a.profile.channels[0].hysteresis_c, 4.0, "{order:?} at {i}");
            }
            assert!(a.can_undo().0, "{order:?}");
        }
    }

    #[test]
    fn a_refused_change_is_taken_back_and_undo_still_knows_the_way() {
        let value = |a: &App| a.profile.channels[0].hysteresis_c;
        let mut a = app();
        a.edit_channel(true, |ch| ch.hysteresis_c = 3.0);
        let taken = sent(&mut a).remove(0);
        a.hear(answer(&taken, Some(2)));
        a.edit_channel(true, |ch| ch.hysteresis_c = 4.0);
        let refused = sent(&mut a).remove(0);
        a.hear(answer(&refused, None));
        assert_eq!((value(&a), a.can_undo()), (3.0, (true, false)));
        // An undo that is refused leaves everything as it was.
        a.undo();
        let back = sent(&mut a).remove(0);
        assert_eq!(value(&a), 1.5);
        a.hear(answer(&back, None));
        assert_eq!((value(&a), a.can_undo()), (3.0, (true, false)));
        a.undo();
        assert_eq!(value(&a), 1.5);
    }

    #[test]
    fn a_daemon_that_is_gone_leaves_no_numbers_and_no_double_journal() {
        let mut a = app();
        let event = |n| (n, Event { t: 1.0, kind: fan_core::journal::Kind::Stop, channel: None, text: "x".into() });
        a.hear(News::Journal { events: vec![event(1), event(2)], all: true });
        a.hear(News::Journal { events: vec![event(3)], all: false });
        a.hear(News::Down { why: "gone".into(), orphaned: false });
        assert!(a.state().is_none() && a.inventory.sensors.iter().all(|s| s.value.is_none()));
        assert_eq!(a.journal.len(), 3, "what happened stays");
        a.hear(News::Journal { events: vec![event(1), event(2), event(3), event(4)], all: true });
        assert_eq!(a.journal.len(), 4);
    }

    #[test]
    fn the_last_sensor_that_exists_cannot_be_taken_away() {
        let mut a = app();
        a.toggle_sensor("cpu");
        assert!(a.outbox.is_empty() && a.hint.is_some(), "the other one is not there");
        a.toggle_sensor("gpu");
        a.toggle_sensor("cpu");
        assert_eq!(a.profile.channels[0].sensor_ids, ["gone", "gpu"]);
    }

    #[test]
    fn a_fan_moves_from_one_channel_to_the_other() {
        let mut a = app();
        a.select(1);
        a.toggle_fan("f1");
        assert!(a.profile.channels[0].control_ids.is_empty());
        assert_eq!(a.profile.channels[1].control_ids, ["f1"]);
        a.rename("f1", "Front");
        assert_eq!(a.fan_name("f1"), "Front");
        a.rename("f1", "");
        assert_eq!(a.fan_name("f1"), "f1");
    }

    #[test]
    fn a_status_without_channels_keeps_the_choice() {
        let mut a = app();
        a.select(1);
        a.hear(News::Status(Box::new(Status { ok: true, tick: 2, ..Default::default() })));
        assert_eq!(a.channel, 1);
    }

    #[test]
    fn a_sent_speed_shows_until_the_daemon_answers() {
        let mut a = app();
        a.fix_speed(Some(60), FixedUntil::Off);
        a.hear(News::Status(Box::new(Status { ok: true, tick: 2, ..Default::default() })));
        assert_eq!(a.status.fixed_speed, Some(60), "a status from before does not pull it back");
        let r = Request::SetFixedSpeed { percent: Some(60.0), until: FixedUntil::Off };
        a.hear(News::Ack(Box::new(r), Ack { overrides: Some(Default::default()), ..Ack::done() }));
        assert_eq!(a.status.fixed_speed, None);
        assert!(a.hint.is_some(), "the guard refused it, and the window says so");
    }

    #[test]
    fn a_new_window_takes_over_when_the_running_speed_ends() {
        for (runs, choice) in [(FixedUntil::Cool, FixedUntil::Cool), (FixedUntil::Seconds(312.0), TIME_LIMIT)] {
            let mut a = app();
            assert_eq!(a.until, FixedUntil::Off);
            let speed = |p, until| Status { ok: true, tick: 2, fixed_speed: p, fixed_until: until, ..Default::default() };
            a.hear(News::Status(Box::new(speed(Some(60), runs))));
            assert_eq!(a.until, choice);
            a.hear(News::Status(Box::new(speed(None, FixedUntil::Off))));
            assert_eq!(a.until, choice, "a speed that has ended leaves the choice alone");
        }
    }

    #[test]
    fn time_moves_under_the_hand() {
        let mut a = app();
        let now = a.now;
        a.pan(-60.0);
        assert_eq!(a.view.end, Some(now - 60.0));
        a.pan(3600.0);
        assert_eq!(a.view.end, None, "it never shows the future");
        a.zoom(2.0, now - 5.0);
        assert_eq!((a.view.seconds, a.view.end), (1200.0, None), "near now, now stays");
        a.pan(-7200.0);
        let (from, to) = a.stretch();
        let at = from + 300.0;
        a.zoom(0.5, at);
        let (f2, t2) = a.stretch();
        assert!(((at - f2) / (t2 - f2) - 300.0 / (to - from)).abs() < 1e-9, "the point under the pointer stays");
        a.zoom(1e9, at);
        assert_eq!(a.view.seconds, LONGEST);
    }

    #[test]
    fn a_zoom_into_a_part_is_taken_back_step_by_step() {
        let mut a = app();
        let now = a.now;
        a.show_range(86_400.0);
        a.zoom_into(now - 7200.0, now - 10_800.0); // marked from right to left
        assert_eq!(a.stretch(), (now - 10_800.0, now - 7200.0));
        a.zoom_into(now - 9000.0, now - 8999.0);
        assert_eq!(a.stretch(), (now - 9014.5, now - 8984.5), "no closer than the ticks have something to show");
        a.zoom_into(now - 9010.0, now - 9000.0);
        assert_eq!(a.stretch(), (now - 9014.5, now - 8984.5));
        a.zoom_out();
        assert_eq!(a.stretch(), (now - 10_800.0, now - 7200.0));
        a.zoom_out();
        assert!(!a.is_zoomed());
        assert_eq!(a.view, View { seconds: 86_400.0, end: None }, "it follows the clock again");
        a.zoom_into(now - 600.0, now);
        assert_eq!(a.view, View { seconds: 600.0, end: None }, "a part that reaches to now does too");
        a.zoom(1000.0, now);
        assert!(!a.is_zoomed(), "the wheel has already gone further out");
    }

    #[test]
    fn a_close_look_at_an_old_day_asks_for_its_ticks_once() {
        let mut a = app();
        let asked = |a: &mut App| {
            a.plan();
            a.jobs.drain(..).filter(|j| matches!(j, Job::Piece { .. })).count()
        };
        a.show_range(2_592_000.0);
        assert_eq!(asked(&mut a), 0);
        let day = a.now - 5.0 * 86_400.0;
        a.zoom_into(day, day + 7200.0);
        assert_eq!((asked(&mut a), asked(&mut a)), (1, 0));
        a.pan(-600.0);
        assert_eq!(asked(&mut a), 0, "there is room beside it");
        a.pan(-7200.0);
        assert_eq!(asked(&mut a), 1);
    }
}
