//! The GPU's side of the machine, in a process of its own.
//!
//! nvml.dll belongs to the GPU driver, and the GPU driver of this project's PC
//! is not stable: a driver reset on 2026-11-13 killed the daemon from inside
//! that library, with every fan of the machine frozen at its last speed. So
//! `fan-daemon --gpu-host` is the only process that loads it. The engine talks
//! to it over pipes, never waits long for an answer, and starts it again when
//! it dies or hangs. The rest of the machine does not notice.
//!
//! The host gives the fans back to the driver when its pipe closes, so they
//! are safe when the engine dies as well.
#![cfg(windows)]

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use fan_core::backend::{ControlTruth, HwControl, HwSensor, SensorRole};
use fan_core::journal::Kind;
use fan_core::proto::{ControlInfo, SensorInfo};
use serde::{Deserialize, Serialize};

use crate::nvml::{self, Nvml};

/// The host's first line.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Hello {
    error: Option<String>,
    name: String,
    sensors: Vec<SensorInfo>,
    controls: Vec<ControlInfo>,
}

/// Change these fans, then tell everything.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Ask {
    n: u64,
    set: Vec<(String, Option<u32>)>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Answer {
    n: u64,
    values: HashMap<String, f64>,
    ghz: Option<f64>,
    fans: HashMap<String, FanState>,
    notes: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FanState {
    /// This program holds the fan at a fixed speed.
    pub manual: bool,
    pub percent: Option<u32>,
    pub driver_says_manual: Option<bool>,
    pub overwritten: u32,
}

/// The `--gpu-host` process.
pub fn host() -> i32 {
    crate::os::leave_interrupts_to_the_parent();
    crate::os::raise_priority();
    crate::os::close_first(false);
    let mut out = io::stdout();
    let mut say = |line: String| writeln!(out, "{line}").and_then(|()| out.flush()).is_ok();
    let mut nvml = match Nvml::open() {
        Ok(n) => n,
        Err(e) => {
            say(text(&Hello { error: Some(e.to_string()), ..Default::default() }));
            return 1;
        }
    };
    // Whatever an earlier process left behind.
    nvml.reset_all();
    let hello = Hello { error: None, name: nvml.name(), sensors: nvml.sensors(), controls: nvml.controls() };
    if !say(text(&hello)) {
        return 1;
    }
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(ask) = serde_json::from_str::<Ask>(&line) else { continue };
        for (id, percent) in ask.set {
            nvml.set(&id, percent);
        }
        let r = nvml.read();
        if !say(text(&Answer { n: ask.n, values: r.values, ghz: r.ghz, fans: r.fans, notes: r.notes })) {
            break;
        }
    }
    0 // Drop gives the fans back.
}

fn text(line: &impl Serialize) -> String {
    serde_json::to_string(line).expect("plain data serializes")
}

/// One connection to a host, so that the link can be tested without a GPU.
trait Wire: Send {
    fn send(&mut self, line: &str) -> io::Result<()>;
    /// None = nothing within the time; an error = the other end is gone.
    fn receive(&mut self, wait: Duration) -> io::Result<Option<String>>;
}

struct ChildWire {
    /// Both are there until the wire is dropped.
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
}

impl ChildWire {
    fn start() -> io::Result<Self> {
        let mut child = Command::new(std::env::current_exe()?)
            .arg("--gpu-host")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdout = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let stdin = child.stdin.take();
        let (tx, lines) = channel();
        std::thread::Builder::new().name("gpu answers".into()).spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        })?;
        Ok(Self { child: Some(child), stdin, lines })
    }
}

impl Wire for ChildWire {
    fn send(&mut self, line: &str) -> io::Result<()> {
        let stdin = self.stdin.as_mut().ok_or(io::ErrorKind::BrokenPipe)?;
        stdin.write_all(format!("{line}\n").as_bytes())
    }

    fn receive(&mut self, wait: Duration) -> io::Result<Option<String>> {
        match self.lines.recv_timeout(wait) {
            Ok(line) => Ok(Some(line)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(io::ErrorKind::BrokenPipe.into()),
        }
    }
}

impl Drop for ChildWire {
    /// Closing the pipe asks the host to give the fans back and end; one that
    /// hangs in the driver gets no second chance. Not on this thread: a
    /// process that hangs in a driver does not even end when it is killed, and
    /// the fans of the motherboard must not wait for that.
    fn drop(&mut self) {
        self.stdin = None;
        let Some(mut child) = self.child.take() else { return };
        let _ = std::thread::Builder::new().name("gpu helper's end".into()).spawn(move || {
            for _ in 0..40 {
                match child.try_wait() {
                    Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                    _ => return,
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        });
    }
}

/// So long a tick waits for an answer.
const ANSWER_WAIT: Duration = Duration::from_millis(400);
/// So long a question may stay open before the host counts as hung.
const PATIENCE: Duration = Duration::from_secs(6);
/// Older than this, a reading is no reading.
const READING_LIFE: Duration = Duration::from_secs(5);
const FIRST_RETRY: Duration = Duration::from_secs(2);
const LONGEST_RETRY: Duration = Duration::from_secs(300);
/// The same while the fans may stand at a fixed speed: the next host frees
/// them.
const LONGEST_RETRY_WITH_FIXED_FANS: Duration = Duration::from_secs(15);
/// A host that answers without the GPU's temperature for so long is no use.
/// After a driver restart NVML can go on like that for ever.
const BLIND_LIMIT: Duration = Duration::from_secs(20);
/// A host that ran this long was a good one.
const GOOD_RUN: Duration = Duration::from_secs(120);

enum State {
    /// There is no NVIDIA driver on this PC.
    Absent,
    Down {
        retry: Instant,
    },
    Starting {
        wire: Box<dyn Wire>,
        since: Instant,
    },
    Up {
        wire: Box<dyn Wire>,
        since: Instant,
        open_question: Option<(u64, Instant)>,
    },
}

type Spawner = Box<dyn Fn() -> io::Result<Box<dyn Wire>> + Send>;

pub struct GpuLink {
    spawn: Spawner,
    state: State,
    failures: u32,
    name: Option<String>,
    sensors: Vec<HwSensor>,
    controls: Vec<HwControl>,
    new_inventory: bool,
    last: Answer,
    heard: Option<Instant>,
    /// Whether the GPU's temperature was ever read, and since when it is not.
    has_seen: bool,
    blind_since: Option<Instant>,
    /// The fans may stand at a speed of ours.
    may_be_fixed: bool,
    /// What the engine wants of each fan it has ever asked for; None = the
    /// driver's policy.
    wants: HashMap<String, Option<u32>>,
    questions: u64,
    notes: Vec<(Kind, String)>,
}

impl GpuLink {
    pub fn start() -> Self {
        let mut me = Self::with(Box::new(|| Ok(Box::new(ChildWire::start()?))));
        if !nvml::library_path().is_ok_and(|p| p.is_file()) {
            me.state = State::Absent;
        }
        me
    }

    fn with(spawn: Spawner) -> Self {
        Self {
            spawn,
            state: State::Down { retry: Instant::now() },
            failures: 0,
            name: None,
            sensors: Vec::new(),
            controls: Vec::new(),
            new_inventory: false,
            last: Answer::default(),
            heard: None,
            has_seen: false,
            blind_since: None,
            may_be_fixed: false,
            wants: HashMap::new(),
            questions: 0,
            notes: Vec::new(),
        }
    }

    pub fn wait_until_up(&mut self, at_most: Duration) {
        let until = Instant::now() + at_most;
        while Instant::now() < until && self.failures == 0 {
            self.keep_alive(Duration::from_millis(50));
            match self.state {
                State::Up { .. } => {
                    self.ask();
                    return self.collect();
                }
                State::Absent => return,
                _ => {}
            }
        }
    }

    /// Start, greet or give up on the host, as its state asks for.
    fn keep_alive(&mut self, wait: Duration) {
        match &mut self.state {
            State::Absent => {}
            State::Down { retry } => {
                if Instant::now() >= *retry {
                    match (self.spawn)() {
                        Ok(wire) => self.state = State::Starting { wire, since: Instant::now() },
                        Err(e) => self.lost(&format!("it does not start ({e})")),
                    }
                }
            }
            State::Starting { wire, since } => match wire.receive(wait) {
                Ok(Some(line)) => match serde_json::from_str::<Hello>(&line) {
                    Ok(Hello { error: None, name, sensors, controls }) => self.welcome(name, sensors, controls),
                    Ok(hello) => self.lost(&hello.error.unwrap_or_default()),
                    Err(e) => self.lost(&format!("it says nonsense ({e})")),
                },
                Ok(None) if since.elapsed() > PATIENCE * 4 => self.lost("the driver does not answer"),
                Ok(None) => {}
                Err(_) => self.lost("it ended at once"),
            },
            State::Up { open_question: Some((_, asked)), .. } if asked.elapsed() > PATIENCE => {
                self.lost("the driver does not answer");
            }
            State::Up { .. } if self.blind_since.is_some_and(|t| t.elapsed() > BLIND_LIMIT) => {
                self.lost("it does not see the GPU any more");
            }
            State::Up { since, .. } => {
                if self.failures > 0 && since.elapsed() > GOOD_RUN && self.blind_since.is_none() {
                    self.failures = 0;
                }
            }
        }
    }

    fn welcome(&mut self, name: String, sensors: Vec<SensorInfo>, controls: Vec<ControlInfo>) {
        let State::Starting { wire, .. } = std::mem::replace(&mut self.state, State::Absent) else { return };
        self.state = State::Up { wire, since: Instant::now(), open_question: None };
        self.new_inventory = self.name.as_ref() != Some(&name)
            || self.sensors.len() != sensors.len()
            || self.controls.len() != controls.len();
        self.name = Some(name);
        self.sensors =
            sensors.into_iter().map(|s| HwSensor { id: s.id, name: s.name, kind: s.kind, role: s.role }).collect();
        self.controls = controls
            .into_iter()
            .map(|c| HwControl {
                id: c.id,
                name: c.name,
                min_percent: c.min_percent,
                tach_floor_rpm: c.tach_floor_rpm,
                zero_is_automatic: c.zero_is_automatic,
            })
            .collect();
        // A host starts by giving every fan to the driver.
        self.last = Answer::default();
        self.may_be_fixed = false;
        if self.failures > 0 {
            self.notes.push((Kind::System, "the GPU helper runs again".into()));
        }
    }

    /// The host is gone or useless. Its readings go with it: a curve must
    /// never follow a temperature that nobody measures any more.
    fn lost(&mut self, why: &str) {
        if self.failures == 0 || matches!(self.state, State::Up { .. }) {
            let fans =
                if self.may_be_fixed { "the GPU fans can stay at their last speed" } else { "the driver has the GPU fans" };
            self.notes.push((Kind::Fault, format!("the GPU helper stopped: {why}; {fans} until it runs again")));
        }
        let longest = if self.may_be_fixed { LONGEST_RETRY_WITH_FIXED_FANS } else { LONGEST_RETRY };
        let wait = (FIRST_RETRY * 2u32.pow(self.failures.min(10))).min(longest);
        self.failures += 1;
        self.state = State::Down { retry: Instant::now() + wait }; // drops the wire
        self.last = Answer::default();
        self.heard = None;
        self.blind_since = None;
    }

    fn question(&mut self, set: Vec<(String, Option<u32>)>) {
        self.questions += 1;
        self.may_be_fixed |= set.iter().any(|(_, percent)| percent.is_some());
        let n = self.questions;
        let line = text(&Ask { n, set });
        let State::Up { wire, open_question, .. } = &mut self.state else { return };
        match wire.send(&line) {
            Ok(()) => *open_question = Some((n, open_question.map_or_else(Instant::now, |(_, asked)| asked))),
            Err(_) => self.lost("it ended"),
        }
    }

    /// Ask for fresh readings; [`Self::collect`] takes them. One open question
    /// at a time.
    pub fn ask(&mut self) {
        self.keep_alive(Duration::ZERO);
        if matches!(self.state, State::Up { open_question: None, .. }) {
            self.question(Vec::new());
        }
    }

    pub fn collect(&mut self) {
        self.hear(ANSWER_WAIT);
    }

    fn hear(&mut self, wait: Duration) {
        let until = Instant::now() + wait;
        loop {
            let State::Up { wire, open_question, .. } = &mut self.state else { return };
            let Some((n, _)) = *open_question else { return };
            match wire.receive(until.saturating_duration_since(Instant::now())) {
                Ok(Some(line)) => {
                    let Ok(answer) = serde_json::from_str::<Answer>(&line) else { continue };
                    if answer.n >= n {
                        *open_question = None;
                        self.may_be_fixed = answer.fans.values().any(|f| f.manual);
                    }
                    self.notes.extend(answer.notes.iter().map(|n| (Kind::Fault, n.clone())));
                    let sees =
                        self.sensors.iter().any(|s| s.role == SensorRole::GpuDie && answer.values.contains_key(&s.id));
                    self.has_seen |= sees;
                    if sees || !self.has_seen {
                        self.blind_since = None;
                    } else {
                        self.blind_since.get_or_insert_with(Instant::now);
                    }
                    self.last = answer;
                    self.heard = Some(Instant::now());
                }
                Ok(None) => return,
                Err(_) => return self.lost("it ended"),
            }
        }
    }

    /// Send what differs from what the fans do.
    pub fn commit(&mut self) {
        if !matches!(self.state, State::Up { .. }) {
            return;
        }
        let set: Vec<(String, Option<u32>)> =
            self.wants.iter().filter(|(id, want)| !self.agrees(id, **want)).map(|(id, want)| (id.clone(), *want)).collect();
        if !set.is_empty() {
            self.question(set);
            self.hear(ANSWER_WAIT);
        }
    }

    fn agrees(&self, id: &str, want: Option<u32>) -> bool {
        let is = self.last.fans.get(id).copied().unwrap_or_default();
        match want {
            Some(p) => is.manual && is.percent == Some(p),
            None => !is.manual,
        }
    }

    fn fresh(&self) -> bool {
        self.heard.is_some_and(|t| t.elapsed() < READING_LIFE)
    }

    /// 0 % means the driver's own policy, which stops the fans of a cool GPU.
    ///
    /// Less than the card's minimum is sent as that minimum. The card takes
    /// 10 % and turns at 30 % all the same, but a STANDING fan does not always
    /// start at it: in one recorded week, 12 of 540 starts failed, and the
    /// fans then stood still for 16 hours in all.
    pub fn set(&mut self, id: &str, percent: f64) {
        if let Some(c) = self.controls.iter().find(|c| c.id == id) {
            let p = if percent.is_finite() { percent.round().clamp(0.0, 100.0) as u32 } else { 0 };
            let least = c.min_percent.unwrap_or(0.0).ceil() as u32;
            self.wants.insert(id.to_string(), (p > 0).then_some(p.max(least)));
        }
    }

    pub fn release(&mut self, id: &str) {
        if let Some(want) = self.wants.get_mut(id) {
            *want = None;
        }
    }

    /// Whether the fan runs at the speed that was asked. False at 0 %: then
    /// the driver decides.
    pub fn holds(&self, id: &str) -> bool {
        self.fresh() && self.wants.get(id).copied().flatten().is_some_and(|p| self.agrees(id, Some(p)))
    }

    pub fn read_value(&self, id: &str) -> Option<f64> {
        self.last.values.get(id).copied().filter(|_| self.fresh())
    }

    pub fn rpm(&self, control_id: &str) -> Option<f64> {
        self.read_value(&control_id.replace("/control/", "/fan/"))
    }

    pub fn clock_ghz(&self) -> Option<f64> {
        self.last.ghz.filter(|_| self.fresh())
    }

    pub fn truth(&self, id: &str) -> Option<ControlTruth> {
        let f = self.last.fans.get(id).filter(|_| self.fresh())?;
        let percent = f.percent.map(f64::from);
        Some(ControlTruth {
            ours: f.manual,
            command: percent,
            driven: percent,
            overwritten: f.overwritten,
            ..Default::default()
        })
    }

    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    pub fn sensors(&self) -> &[HwSensor] {
        &self.sensors
    }

    pub fn controls(&self) -> &[HwControl] {
        &self.controls
    }

    pub fn take_new_inventory(&mut self) -> bool {
        std::mem::take(&mut self.new_inventory)
    }

    /// The driver starts anew after a sleep and may have the fans again; the
    /// next answer tells.
    pub fn after_resume(&mut self) {
        self.heard = None;
        self.blind_since = None;
        if let State::Up { open_question: Some((_, asked)), .. } = &mut self.state {
            *asked = Instant::now();
        }
    }

    pub fn take_notes(&mut self) -> Vec<(Kind, String)> {
        std::mem::take(&mut self.notes)
    }

    /// The program ends: wait until the driver has its fans. Returns whether
    /// it has them.
    pub fn end(&mut self, patience: Duration) -> bool {
        let until = Instant::now() + patience;
        self.wants.values_mut().for_each(|want| *want = None);
        if let State::Down { retry } = &mut self.state {
            if !self.may_be_fixed {
                return true;
            }
            // A host starts by giving every fan to the driver.
            *retry = Instant::now();
        }
        loop {
            self.keep_alive(Duration::from_millis(50));
            self.commit();
            match self.state {
                State::Absent => return true,
                State::Up { open_question: None, .. } if self.wants.keys().all(|id| self.agrees(id, None)) => return true,
                State::Up { .. } => self.hear(ANSWER_WAIT),
                State::Down { .. } | State::Starting { .. } => {}
            }
            std::thread::sleep(Duration::from_millis(50));
            if Instant::now() >= until {
                return false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fan_core::backend::{SensorKind, SensorRole};
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    const FAN: &str = "/nvidiagpu/0/control/0";
    const CORE: &str = "/nvidiagpu/0/temperature/0";

    /// A GPU with a driver that can die, hang, or take its fan back.
    #[derive(Default)]
    struct FakeGpu {
        fan: FanState,
        dead: bool,
        silent: bool,
        blind: bool,
        starts: u32,
        sets: u32,
    }

    struct FakeWire {
        gpu: Arc<Mutex<FakeGpu>>,
        /// Which start this belongs to: a dead process does not come back.
        start: u32,
        lines: VecDeque<String>,
    }

    impl Wire for FakeWire {
        fn send(&mut self, line: &str) -> io::Result<()> {
            let mut gpu = self.gpu.lock().unwrap();
            if gpu.dead || gpu.starts != self.start {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            let ask: Ask = serde_json::from_str(line).unwrap();
            for (id, percent) in ask.set {
                assert_eq!(id, FAN);
                gpu.sets += 1;
                gpu.fan = FanState { manual: percent.is_some(), percent, ..gpu.fan };
            }
            let core = (!gpu.blind).then(|| (CORE.to_string(), 47.0));
            let answer = Answer {
                n: ask.n,
                values: core.into_iter().chain([("/nvidiagpu/0/fan/0".to_string(), 1400.0)]).collect(),
                fans: [(FAN.to_string(), gpu.fan)].into(),
                ..Default::default()
            };
            self.lines.push_back(text(&answer));
            Ok(())
        }

        fn receive(&mut self, _: Duration) -> io::Result<Option<String>> {
            let gpu = self.gpu.lock().unwrap();
            if gpu.dead || gpu.starts != self.start {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            Ok(if gpu.silent { None } else { self.lines.pop_front() })
        }
    }

    fn link() -> (GpuLink, Arc<Mutex<FakeGpu>>) {
        let gpu = Arc::new(Mutex::new(FakeGpu::default()));
        let theirs = Arc::clone(&gpu);
        let link = GpuLink::with(Box::new(move || {
            let mut gpu = theirs.lock().unwrap();
            gpu.starts += 1;
            if gpu.dead {
                return Err(io::Error::other("no driver"));
            }
            gpu.fan = FanState::default(); // a host resets the fans first
            let hello = Hello {
                name: "RTX 5080".into(),
                sensors: vec![SensorInfo {
                    id: CORE.into(),
                    name: "core".into(),
                    kind: SensorKind::Temp,
                    role: SensorRole::GpuDie,
                    value: None,
                }],
                controls: vec![ControlInfo {
                    id: FAN.into(),
                    name: "GPU Fan #1".into(),
                    rpm: None,
                    min_percent: Some(30.0),
                    tach_floor_rpm: None,
                    zero_is_automatic: true,
                    truth: None,
                }],
                error: None,
            };
            let lines = [text(&hello)].into();
            Ok(Box::new(FakeWire { gpu: Arc::clone(&theirs), start: gpu.starts, lines }))
        }));
        (link, gpu)
    }

    fn tick(l: &mut GpuLink, percent: f64) {
        l.ask();
        l.collect();
        l.set(FAN, percent);
        l.commit();
    }

    #[test]
    fn a_speed_is_sent_once_and_known_to_hold() {
        let (mut l, gpu) = link();
        l.wait_until_up(Duration::from_secs(1));
        assert!(l.take_new_inventory());
        assert_eq!(l.read_value(CORE), Some(47.0));
        assert_eq!(l.rpm(FAN), Some(1400.0));
        assert!(!l.holds(FAN));
        for _ in 0..5 {
            tick(&mut l, 40.0);
            assert!(l.holds(FAN));
        }
        assert_eq!(gpu.lock().unwrap().sets, 1);
        tick(&mut l, 10.0);
        assert!(l.holds(FAN));
        assert_eq!(gpu.lock().unwrap().fan.percent, Some(30), "a standing fan does not always start at less");
        // 0 % is the driver's own policy, and that is not a speed of ours.
        tick(&mut l, 0.0);
        assert!(!gpu.lock().unwrap().fan.manual);
        assert!(!l.holds(FAN));
    }

    #[test]
    fn a_fan_that_the_driver_took_back_is_set_again() {
        let (mut l, gpu) = link();
        l.wait_until_up(Duration::from_secs(1));
        tick(&mut l, 40.0);
        gpu.lock().unwrap().fan = FanState { overwritten: 1, ..Default::default() };
        tick(&mut l, 40.0);
        assert!(l.holds(FAN));
        assert_eq!(gpu.lock().unwrap().sets, 2);
        assert_eq!(l.truth(FAN).unwrap().overwritten, 1);
    }

    #[test]
    fn a_dead_host_loses_its_readings_and_comes_back() {
        let (mut l, gpu) = link();
        l.wait_until_up(Duration::from_secs(1));
        tick(&mut l, 40.0);
        gpu.lock().unwrap().dead = true;
        tick(&mut l, 40.0);
        assert_eq!(l.read_value(CORE), None, "nobody measures it any more");
        assert!(!l.holds(FAN));
        let notes = l.take_notes();
        assert!(notes.len() == 1 && notes[0].1.contains("stay at their last speed"), "{notes:?}");
        assert!(!l.controls().is_empty(), "the inventory stays");
        // The driver is back; the link tries again after its wait.
        gpu.lock().unwrap().dead = false;
        let State::Down { retry } = &mut l.state else { panic!("should be down") };
        assert!(*retry > Instant::now());
        *retry = Instant::now();
        for _ in 0..3 {
            tick(&mut l, 40.0);
        }
        assert!(l.holds(FAN), "and the speed is set again");
        assert_eq!(gpu.lock().unwrap().starts, 2);
        assert!(l.take_notes().iter().any(|n| n.0 == Kind::System && n.1.contains("runs again")));
    }

    #[test]
    fn a_host_that_sees_no_gpu_any_more_is_replaced() {
        let (mut l, gpu) = link();
        l.wait_until_up(Duration::from_secs(1));
        tick(&mut l, 0.0);
        gpu.lock().unwrap().blind = true;
        tick(&mut l, 0.0);
        assert!(matches!(l.state, State::Up { .. }), "one missing value is no reason");
        l.blind_since = Some(Instant::now() - BLIND_LIMIT * 2);
        tick(&mut l, 0.0);
        assert!(matches!(l.state, State::Down { .. }));
        assert!(l.take_notes()[0].1.contains("the driver has the GPU fans"));
    }

    /// The host died and left the fan at 40 %. Nobody else would free it.
    #[test]
    fn the_end_waits_until_the_driver_has_its_fans() {
        let (mut l, gpu) = link();
        l.wait_until_up(Duration::from_secs(1));
        tick(&mut l, 40.0);
        assert!(l.end(Duration::from_secs(1)));
        assert!(!gpu.lock().unwrap().fan.manual);
        tick(&mut l, 40.0);
        gpu.lock().unwrap().dead = true;
        tick(&mut l, 40.0);
        assert!(gpu.lock().unwrap().fan.manual && matches!(l.state, State::Down { .. }));
        assert!(!l.end(Duration::from_millis(100)), "no host starts, and it says so");
        gpu.lock().unwrap().dead = false;
        assert!(l.end(Duration::from_secs(5)));
        assert!(!gpu.lock().unwrap().fan.manual);
    }

    #[test]
    fn a_hung_host_is_replaced() {
        let (mut l, gpu) = link();
        l.wait_until_up(Duration::from_secs(1));
        gpu.lock().unwrap().silent = true;
        tick(&mut l, 40.0);
        assert!(matches!(l.state, State::Up { .. }), "one late answer is no hang");
        let State::Up { open_question: Some((_, asked)), .. } = &mut l.state else { panic!("a question is open") };
        *asked = Instant::now() - PATIENCE * 2;
        tick(&mut l, 40.0);
        assert!(matches!(l.state, State::Down { .. }));
        assert!(l.take_notes()[0].1.contains("does not answer"));
    }
}
