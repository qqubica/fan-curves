//! What the tick loop and the clients' threads share.

use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use fan_core::backend::HardwareBackend as _;
use fan_core::journal::Kind;
use fan_core::proto::{ControlInfo, HeatGuardState, Inventory, SensorInfo, Status};
use fan_core::{ChannelStatus, FanEngine, Profile};

use crate::machine::Backend;
use crate::record::Record;
use crate::run::unix_now;

type Engine = FanEngine<Backend>;

/// Lock order: `engine`, `record`, `view`. A tick holds the engine for as
/// long as the chip takes, so nothing that only reads may take it: those
/// commands answer from the view.
pub struct Shared {
    pub engine: Mutex<Engine>,
    pub record: Mutex<Record>,
    view: Mutex<View>,
    /// With `view`: there is a new state.
    changed: Condvar,
    control: Mutex<Control>,
    /// With `control`: the tick loop has something to do now.
    wake: Condvar,
    saver: Mutex<Saver>,
    pub autostart: Arc<Mutex<AutostartCache>>,
    pub profile_path: PathBuf,
    pub read_only: bool,
}

/// The state after the last tick or command.
pub struct View {
    pub status: Status,
    pub inventory: Inventory,
    pub profile: Profile,
}

#[derive(Default)]
struct Control {
    stop: Option<&'static str>,
    nudged: bool,
    resumed: bool,
    ended: bool,
}

struct Saver {
    /// The profile as the journal knows it.
    told: Profile,
    /// When to write the file; None = it is up to date.
    due: Option<Instant>,
    failed: bool,
}

/// Edits come in bursts; the file is written once they have settled.
const SETTLE: Duration = Duration::from_secs(1);
/// Another program can hold the file for a while.
const SAVE_AGAIN: Duration = Duration::from_secs(10);
/// A client that waits for news gets an answer after this long in any case.
const LONG_POLL: Duration = Duration::from_secs(3);

impl Shared {
    pub fn new(
        engine: Engine,
        record: Record,
        profile_path: PathBuf,
        read_only: bool,
        autostart: AutostartCache,
        saved: Profile,
    ) -> Self {
        let hw = engine.backend();
        let inventory = Inventory {
            ok: true,
            version: env!("CARGO_PKG_VERSION").into(),
            simulated: hw.is_simulated(),
            config_path: profile_path.display().to_string(),
            history_dir: record.store().dir().display().to_string(),
            read_only,
            ..Default::default()
        };
        let me = Self {
            view: Mutex::new(View {
                status: Status { ok: true, ..Default::default() },
                inventory,
                profile: engine.profile().clone(),
            }),
            engine: Mutex::new(engine),
            record: Mutex::new(record),
            changed: Condvar::new(),
            control: Mutex::default(),
            wake: Condvar::new(),
            saver: Mutex::new(Saver { told: saved, due: None, failed: false }),
            autostart: Arc::new(Mutex::new(autostart)),
            profile_path,
            read_only,
        };
        me.publish(&me.engine.lock().unwrap(), None);
        me
    }

    pub fn view<R>(&self, read: impl FnOnce(&View) -> R) -> R {
        read(&self.view.lock().unwrap())
    }

    /// Show the engine's state to the clients. With `tick`, the state that a
    /// tick left at that time.
    pub fn publish(&self, engine: &Engine, tick: Option<(f64, Vec<ChannelStatus>)>) {
        let hw = engine.backend();
        let mut view = self.view.lock().unwrap();
        let View { status, inventory, profile } = &mut *view;
        if let Some((time, channels)) = tick {
            status.time = time;
            status.channels = channels;
        }
        status.tick += 1;
        status.applying = engine.applying();
        status.fixed_speed = engine.fixed_speed();
        status.fixed_until = engine.fixed_until();
        status.fans_stopped = engine.fans_stopped();
        let (cpu, gpu) = engine.heat_guard();
        status.heat_guard = HeatGuardState { cpu, gpu };
        status.dies = engine.dies();
        status.cpu_ghz = hw.cpu_clock_ghz();
        status.gpu_ghz = hw.gpu_clock_ghz();
        status.profile_name.clone_from(&profile.name);

        if inventory.sensors.len() != hw.sensors().len() || inventory.controls.len() != hw.controls().len() {
            inventory.backend = hw.description().to_string();
            inventory.sensors = hw
                .sensors()
                .iter()
                .map(|s| SensorInfo { id: s.id.clone(), name: s.name.clone(), kind: s.kind, role: s.role, value: None })
                .collect();
            inventory.controls = hw
                .controls()
                .iter()
                .map(|c| ControlInfo {
                    id: c.id.clone(),
                    name: c.name.clone(),
                    rpm: None,
                    min_percent: c.min_percent,
                    tach_floor_rpm: c.tach_floor_rpm,
                    zero_is_automatic: c.zero_is_automatic,
                    truth: None,
                })
                .collect();
        }
        for s in &mut inventory.sensors {
            s.value = hw.read_value(&s.id);
        }
        for c in &mut inventory.controls {
            c.rpm = hw.read_control_rpm(&c.id);
            c.truth = hw.control_truth(&c.id);
        }
        drop(view);
        self.changed.notify_all();
    }

    /// The state; with `after`, the next one after that.
    pub fn status(&self, after: Option<u64>) -> Status {
        let view = self.view.lock().unwrap();
        let Some(after) = after else { return view.status.clone() };
        let old = |v: &mut View| v.status.tick <= after && !self.stopping();
        self.changed.wait_timeout_while(view, LONG_POLL, old).unwrap().0.status.clone()
    }

    /// Change the engine for a client, and let the tick loop act on it now.
    pub fn change<R>(&self, act: impl FnOnce(&mut Engine) -> R) -> R {
        let mut engine = self.engine.lock().unwrap();
        let r = act(&mut engine);
        self.publish(&engine, None);
        drop(engine);
        self.control.lock().unwrap().nudged = true;
        self.wake.notify_all();
        r
    }

    /// The same for a change of the profile. Returns its new revision.
    pub fn change_profile(&self, act: impl FnOnce(&mut Engine)) -> u64 {
        let revision = self.change(|engine| {
            act(engine);
            let mut view = self.view.lock().unwrap();
            view.profile = engine.profile().clone();
            view.status.profile_revision += 1;
            view.status.profile_revision
        });
        self.saver.lock().unwrap().due = Some(Instant::now() + SETTLE);
        revision
    }

    pub fn event(&self, kind: Kind, text: impl Into<String>) {
        let mut record = self.record.lock().unwrap();
        record.event(unix_now(), kind, text);
        let last = record.journal().last();
        drop(record);
        self.show_journal(last);
    }

    /// Tell the clients the number of the newest journal entry.
    pub fn show_journal(&self, last: u64) {
        let mut view = self.view.lock().unwrap();
        if view.status.journal != last {
            view.status.journal = last;
            view.status.tick += 1;
            drop(view);
            self.changed.notify_all();
        }
    }

    /// Save an edited profile once the edits have settled, and write what
    /// changed into the journal.
    pub fn save_if_due(&self, now: bool) {
        let mut saver = self.saver.lock().unwrap();
        if !saver.due.is_some_and(|t| now || Instant::now() >= t) {
            return;
        }
        saver.due = None;
        let profile = self.view(|v| v.profile.clone());
        let renamed = profile.name != saver.told.name && profile.name != "Custom";
        let inventory = self.view(|v| v.inventory.clone());
        let name = |id: &str| {
            let given = profile.names.get(id).cloned();
            let sensor = || inventory.sensors.iter().find(|s| s.id == id).map(|s| s.name.clone());
            let fan = || inventory.controls.iter().find(|c| c.id == id).map(|c| c.name.clone());
            given.or_else(sensor).or_else(fan).unwrap_or_else(|| id.to_string())
        };
        let changes =
            if renamed { vec![format!("preset: {}", profile.name)] } else { profile.changes_in_words(&saver.told, &name) };
        for text in changes {
            self.event(Kind::User, text);
        }
        if !self.read_only {
            let result = profile.save(&self.profile_path);
            match (&result, saver.failed) {
                (Err(e), false) => {
                    self.event(Kind::Fault, format!("the profile could not be saved ({e}); it is tried again"))
                }
                (Ok(()), true) => self.event(Kind::System, "the profile is saved now"),
                _ => {}
            }
            saver.failed = result.is_err();
            saver.due = result.is_err().then(|| Instant::now() + SAVE_AGAIN);
        }
        saver.told = profile;
    }

    // ---- the tick loop's own state ----

    pub fn stop(&self, why: &'static str) {
        self.control.lock().unwrap().stop.get_or_insert(why);
        self.wake.notify_all();
        self.changed.notify_all();
    }

    pub fn stopping(&self) -> bool {
        self.stop_reason().is_some()
    }

    pub fn stop_reason(&self) -> Option<&'static str> {
        self.control.lock().unwrap().stop
    }

    #[cfg(windows)]
    pub fn resumed(&self) {
        self.control.lock().unwrap().resumed = true;
        self.wake.notify_all();
    }

    pub fn take_resumed(&self) -> bool {
        std::mem::take(&mut self.control.lock().unwrap().resumed)
    }

    /// Sleep until the next tick is due, or until something needs one
    /// earlier, but not before `earliest`.
    pub fn rest(&self, until: Instant, earliest: Instant) {
        let left = |t: Instant| t.saturating_duration_since(Instant::now());
        let control = self.control.lock().unwrap();
        let idle = |c: &mut Control| c.stop.is_none() && !c.nudged && !c.resumed;
        let (control, _) = self.wake.wait_timeout_while(control, left(until), idle).unwrap();
        let hurry = control.stop.is_some();
        drop(control);
        if !hurry {
            std::thread::sleep(left(earliest));
        }
        self.control.lock().unwrap().nudged = false;
    }

    /// The fans are back and everything is on disk.
    pub fn end(&self) {
        self.control.lock().unwrap_or_else(PoisonError::into_inner).ended = true;
        self.wake.notify_all();
    }

    #[cfg(windows)]
    pub fn wait_for_the_end(&self, at_most: Duration) {
        let control = self.control.lock().unwrap();
        let _ = self.wake.wait_timeout_while(control, at_most, |c| !c.ended);
    }
}

/// Start-with-Windows state. Asking Windows starts a program, far too slow
/// for a client that asks every second, so answers use this copy.
#[derive(Default)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct AutostartCache {
    pub installed: bool,
    checked: Option<Instant>,
    refreshing: bool,
}

#[cfg(windows)]
const AUTOSTART_LIFE: Duration = Duration::from_secs(30);

impl AutostartCache {
    pub fn checked(installed: bool) -> Self {
        Self { installed, checked: Some(Instant::now()), refreshing: false }
    }
}

impl Shared {
    /// The cached state. An old copy starts a check in the background, and a
    /// later question gets the new answer.
    pub fn autostart(&self) -> bool {
        #[cfg(windows)]
        if !self.view(|v| v.inventory.simulated) {
            let mut cache = self.autostart.lock().unwrap();
            if !cache.refreshing && cache.checked.is_none_or(|t| t.elapsed() >= AUTOSTART_LIFE) {
                cache.refreshing = true;
                let theirs = Arc::clone(&self.autostart);
                std::thread::spawn(move || {
                    let installed = crate::autostart::installed();
                    *theirs.lock().unwrap() = AutostartCache::checked(installed);
                });
            }
        }
        self.autostart.lock().unwrap().installed
    }
}
