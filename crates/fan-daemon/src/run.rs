//! The engine process: takes over the fans, ticks about once a second, and
//! gives the fans back on every way out.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fan_core::backend::HardwareBackend as _;
use fan_core::journal::{self, Event, Kind};
use fan_core::rng::Rng;
use fan_core::{clock, FanEngine, Profile, SimulatedBackend};

use crate::exit;
use crate::machine::Backend;
use crate::record::Record;
use crate::shared::{AutostartCache, Shared};
use crate::{assign, import, ipc, legacy};

pub struct Options {
    pub sim: bool,
    pub apply: bool,
    pub verbose: bool,
    /// Run a guardian also over a simulation, to try it out.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub guard: bool,
    /// A guardian listens to this process's standard output.
    pub guarded: bool,
    pub ticks: Option<u64>,
    pub profile: Option<PathBuf>,
}

/// Why the engine does not start.
struct Refusal {
    code: i32,
    why: String,
}

pub fn unix_now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// `%AppData%\FanCurves` on Windows, `$XDG_CONFIG_HOME/FanCurves` (or
/// `~/.config/FanCurves`) elsewhere.
pub fn config_dir() -> PathBuf {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    #[cfg(windows)]
    let base = var("APPDATA");
    #[cfg(not(windows))]
    let base = var("XDG_CONFIG_HOME").or_else(|| Some(var("HOME")?.join(".config")));
    base.unwrap_or_else(|| PathBuf::from(".")).join("FanCurves")
}

pub fn history_dir(config: &Path) -> PathBuf {
    config.join("history")
}

/// The firmware's own fan settings, while this program has the fans.
#[cfg(windows)]
pub fn firmware_record(config: &Path) -> PathBuf {
    config.join("firmware.json")
}

/// A simulation leaves nothing behind.
struct Scratch(Option<PathBuf>);

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Some(dir) = &self.0 {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

pub fn run(options: &Options) -> i32 {
    let code = match start(options) {
        Ok(()) => exit::DONE,
        Err(refusal) => {
            eprintln!("{}", refusal.why);
            refusal.code
        }
    };
    if options.guarded {
        tell_guardian(&format!("bye {code}"));
    }
    code
}

/// A guardian that is gone is noticed elsewhere, so an error here is none.
fn tell_guardian(line: &str) {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{line}").and_then(|()| out.flush());
}

fn hardware(options: &Options) -> Result<Backend, Refusal> {
    if options.sim {
        return Ok(Backend::Sim(Box::new(SimulatedBackend::new())));
    }
    #[cfg(windows)]
    {
        crate::machine::windows::WindowsBackend::detect(&firmware_record(&config_dir()))
            .map(|b| Backend::Windows(Box::new(b)))
            .map_err(|e| {
                let denied = e.kind() == std::io::ErrorKind::PermissionDenied;
                Refusal {
                    code: if denied { exit::REFUSED } else { exit::TRY_AGAIN },
                    why: format!(
                        "no control over the fan headers: {e}\n{}",
                        if denied {
                            "The daemon needs administrator rights."
                        } else {
                            "Is the PawnIO driver installed (https://pawnio.eu)? Use --sim for a simulation."
                        }
                    ),
                }
            })
    }
    #[cfg(target_os = "linux")]
    {
        Ok(Backend::Hwmon(fan_core::hwmon::HwmonBackend::new()))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    Err(Refusal { code: exit::REFUSED, why: "no hardware support on this system; use --sim".into() })
}

fn start(options: &Options) -> Result<(), Refusal> {
    // Before anything touches the hardware: two controllers on the same fans
    // undo each other's work.
    let listener = ipc::bind().map_err(|e| Refusal {
        code: exit::REFUSED,
        why: format!("another fan-daemon seems to run already ({e})"),
    })?;
    #[cfg(windows)]
    {
        crate::os::raise_priority();
        crate::os::close_first(true);
    }
    let config = config_dir();
    let mut hw = hardware(options)?;
    let real = !hw.is_simulated();

    // A simulation runs on the built-in profile and saves nothing, unless
    // `--profile` names a file of its own: its sensors mean nothing to the
    // real machine.
    let read_only = !real && options.profile.is_none();
    let profile_path = options.profile.clone().unwrap_or_else(|| config.join("profile.json"));
    let loaded = if read_only { None } else { Some(Profile::load(&profile_path)) };
    let trouble = loaded.as_ref().and_then(|l| l.note.clone());
    let mut profile = loaded.map_or_else(Profile::mac_book_like, |l| l.profile);
    let saved = profile.clone();
    hw.update(); // assignments want to see plausible readings
    let assigned = assign::auto_assign(&mut profile, &hw);

    let scratch = Scratch((!real).then(|| std::env::temp_dir().join(format!("fan-curves-sim-{}", std::process::id()))));
    let history = scratch.0.clone().unwrap_or_else(|| history_dir(&config));
    let mut record = Record::open(&history);
    record.set_on_disk(profile.telemetry_logging_enabled);
    let mut engine = FanEngine::new(hw, profile);
    if options.apply {
        engine.apply();
    }
    let past = if real || options.ticks.is_some() { 0.0 } else { live_through_a_day(&mut engine, &mut record) };
    if !options.guarded {
        record.echo = Some(print_event);
    }

    let version = env!("CARGO_PKG_VERSION");
    record.event(unix_now(), Kind::System, format!("fan control {version} started: {}", engine.backend().description()));
    if let Some(trouble) = trouble {
        record.event(unix_now(), Kind::Fault, trouble);
    }
    #[cfg(windows)]
    let autostart = AutostartCache::checked(real && crate::autostart::installed());
    #[cfg(not(windows))]
    let autostart = AutostartCache::checked(false);
    let shared = Arc::new(Shared::new(engine, record, profile_path, read_only, autostart, saved));
    if assigned {
        shared.change_profile(|_| {});
    }
    if real {
        take_over_old_logs(&shared, &config, &history);
    }
    listen_to_the_system(&shared, options);
    {
        let shared = Arc::clone(&shared);
        std::thread::spawn(move || ipc::serve(listener, shared));
    }

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tick_until_stopped(&shared, options, past)));
    give_back(&shared);
    drop(scratch);
    shared.end();
    match result {
        Ok(()) => Ok(()),
        // The guardian takes it from here.
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

fn tick_until_stopped(shared: &Shared, options: &Options, past: f64) {
    let mut jitter = Rng::new(SystemTime::now().duration_since(UNIX_EPOCH).map_or(1, |d| u64::from(d.subsec_nanos()) | 1));
    let start = Instant::now();
    let mut last_awake = awake_seconds();
    let mut beaten: Option<Instant> = None;
    let mut ticks = 0;
    while !shared.stopping() {
        let began = Instant::now();
        let awake = awake_seconds();
        if awake - last_awake > 6.0 {
            shared.event(Kind::System, format!("the PC left the fan control no time for {:.0} s", awake - last_awake));
        }
        last_awake = awake;
        tick(shared, past + start.elapsed().as_secs_f64(), options.verbose);
        shared.save_if_due(false);
        ticks += 1;
        if options.ticks.is_some_and(|limit| ticks >= limit) {
            return;
        }
        if options.guarded && beaten.is_none_or(|t| t.elapsed() >= BEAT) {
            beaten = Some(began);
            let applying = shared.view(|v| v.status.applying);
            tell_guardian(if applying { "beat applying" } else { "beat paused" });
        }
        // Uneven, so that the readings never fall into step with something
        // else that happens once a second.
        let next = began + Duration::from_millis(jitter.range(850, 1151));
        let soon = Instant::now() + Duration::from_millis(50); // clients want the engine too
        shared.rest(next.max(soon), soon.max(began + Duration::from_millis(150)));
    }
}

const BEAT: Duration = Duration::from_secs(5);

fn tick(shared: &Shared, now: f64, verbose: bool) {
    let mut engine = shared.engine.lock().unwrap();
    if shared.take_resumed() {
        engine.after_resume();
    }
    let channels = engine.tick(now);
    let t = unix_now();
    let clocks = (engine.backend().cpu_clock_ghz(), engine.backend().gpu_clock_ghz());
    let mut record = shared.record.lock().unwrap();
    record.set_on_disk(engine.profile().telemetry_logging_enabled);
    if let Some(trip) = engine.take_guard_trip() {
        record.event(t, Kind::Guard, ipc::guard_message(&trip));
    }
    for (kind, note) in engine.take_notes() {
        record.event(t, kind, note);
    }
    record.tick(t, engine.backend(), &channels);
    let last = record.journal().last();
    drop(record);
    legacy::record(shared, t, &channels, clocks);
    if verbose {
        print_tick(t, &channels);
    }
    shared.publish(&engine, Some((t, channels)));
    drop(engine);
    shared.show_journal(last);
}

/// Every way out of the engine leads through here.
fn give_back(shared: &Shared) {
    // A panic can have left the locks poisoned; the fans go back all the same.
    let mut engine = shared.engine.lock().unwrap_or_else(PoisonError::into_inner);
    engine.stop_applying();
    for _ in 0..3 {
        engine.backend_mut().commit(); // what a busy bus left undone
    }
    let notes = engine.take_notes();
    drop(engine);
    if let Ok(mut record) = shared.record.lock() {
        for (kind, note) in notes {
            record.event(unix_now(), kind, note);
        }
        let why = shared.stop_reason().unwrap_or("it failed");
        record.event(unix_now(), Kind::System, format!("fan control ended ({why}); the BIOS drives the fans"));
        record.flush();
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| shared.save_if_due(true)));
}

#[cfg(windows)]
fn listen_to_the_system(shared: &Arc<Shared>, options: &Options) {
    use crate::os::{self, Event as Os};
    let theirs = Arc::clone(shared);
    os::watch(move |event| match event {
        Os::Interrupt => theirs.stop("Ctrl+C"),
        Os::SessionEnd => {
            theirs.stop("the session ends");
            theirs.wait_for_the_end(Duration::from_secs(4));
        }
        Os::Suspend => {
            theirs.event(Kind::System, "the PC goes to sleep");
            if let Ok(mut record) = theirs.record.lock() {
                record.flush();
            }
        }
        Os::Resume => {
            theirs.event(Kind::System, "the PC woke up");
            theirs.resumed();
        }
    });
    if options.guarded {
        let theirs = Arc::clone(shared);
        std::thread::spawn(move || {
            // Nothing is ever sent here; the read ends with the guardian.
            let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
            theirs.stop("its guardian is gone");
        });
    }
}

#[cfg(not(windows))]
fn listen_to_the_system(shared: &Arc<Shared>, _: &Options) {
    let theirs = Arc::clone(shared);
    ctrlc::set_handler(move || theirs.stop("a signal asked for it")).expect("no other signal handler");
}

/// Seconds that the PC has been awake, for finding gaps between ticks.
#[cfg(windows)]
fn awake_seconds() -> f64 {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryUnbiasedInterruptTime(time: *mut u64) -> i32;
    }
    let mut t = 0;
    unsafe { QueryUnbiasedInterruptTime(&mut t) };
    t as f64 / 1e7
}

#[cfg(not(windows))]
fn awake_seconds() -> f64 {
    use std::sync::OnceLock;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// Give a simulation a past: a day of the same simulated PC, lived at full
/// speed, so that the history and the previews have something to show.
/// Returns how long it lasted, in simulated seconds.
fn live_through_a_day(engine: &mut FanEngine<Backend>, record: &mut Record) -> f64 {
    let seconds: u32 = if cfg!(debug_assertions) { 1200 } else { 86_400 };
    let start = unix_now() - f64::from(seconds);
    for s in 0..seconds {
        let channels = engine.tick(s.into());
        let t = start + f64::from(s);
        for (kind, note) in engine.take_notes() {
            record.event(t, kind, note);
        }
        record.tick(t, engine.backend(), &channels);
    }
    seconds.into()
}

/// On the first start after version 0.4, its logs become the start of the
/// history. In the background: the fans come first.
fn take_over_old_logs(shared: &Arc<Shared>, config: &Path, history: &Path) {
    if !fan_core::store::is_empty(history) {
        return;
    }
    let (logs, into, history) = (config.join("logs"), config.join("history-import"), history.to_path_buf());
    let profile = shared.view(|v| v.profile.clone());
    let shared = Arc::clone(shared);
    std::thread::spawn(move || {
        let _ = std::fs::remove_dir_all(&into);
        let offset = i64::from(crate::utc_offset_seconds());
        let ticks = import::telemetry(&logs, &profile, offset, &into).unwrap_or(0);
        if ticks > 0 {
            // The recorder writes its first file after ten minutes; with the
            // lock held it certainly does not write now.
            let mut record = shared.record.lock().unwrap();
            for file in std::fs::read_dir(&into).into_iter().flatten().flatten() {
                let to = history.join(file.file_name());
                if !to.exists() {
                    let _ = std::fs::rename(file.path(), to);
                }
            }
            record.event(unix_now(), Kind::System, format!("took over {ticks} ticks from the logs of version 0.4"));
        }
        let _ = std::fs::remove_dir_all(&into);
    });
}

pub fn local_time(t: f64) -> clock::Civil {
    clock::civil(t as i64 + i64::from(crate::utc_offset_seconds()))
}

pub fn event_line(e: &Event) -> String {
    match &e.channel {
        Some(channel) => format!("{}  {channel}: {}", local_time(e.t), e.text),
        None => format!("{}  {}", local_time(e.t), e.text),
    }
}

fn print_event(e: &Event) {
    println!("{}", event_line(e));
}

fn print_tick(t: f64, channels: &[fan_core::ChannelStatus]) {
    let degrees = |v: f64| if v.is_nan() { "--".to_string() } else { format!("{v:.1}°") };
    let line: Vec<String> = channels
        .iter()
        .map(|c| {
            let why = journal::why(c).map_or(String::new(), |w| format!(" ({w})"));
            let now = degrees(c.raw_temp.unwrap_or(f64::NAN));
            format!("{}: now {now} avg {} → {:.0}%{why}", c.name, degrees(c.effective_temp), c.output_percent)
        })
        .collect();
    println!("{}  {}", local_time(t), line.join(" | "));
}
