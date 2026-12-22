//! fan-daemon: the resident part of Fan Curves.
//!
//! ```text
//! fan-daemon             the guardian: starts the engine and keeps the fans
//!   └ --engine           safe when that crashes (guardian.rs)
//!       │                the engine: ticks, answers clients (run.rs, ipc.rs)
//!       └ --gpu-host     the only process that loads the GPU driver (gpu.rs)
//! ```
//!
//! On Windows it drives the NCT6686D through PawnIO, which needs
//! administrator rights, and NVIDIA GPU fans through NVML; on Linux it uses
//! hwmon. A simulation is always asked for by name: a daemon that finds no
//! hardware ends and never pretends.

mod assign;
#[cfg(windows)]
mod autostart;
mod check;
#[cfg(windows)]
mod cpuclock;
#[cfg(windows)]
mod gpu;
#[cfg(windows)]
mod guardian;
mod import;
mod ipc;
mod machine;
#[cfg(windows)]
mod nct6686;
#[cfg(windows)]
mod nvml;
#[cfg(windows)]
mod os;
#[cfg(windows)]
mod pawnio;
mod record;
mod run;
mod shared;

use std::path::PathBuf;
use std::sync::OnceLock;

/// Exit codes. `start-daemon.vbs` takes DONE, USAGE and REFUSED as final and
/// starts the daemon again after anything else.
mod exit {
    pub const DONE: i32 = 0;
    /// A command did not work. The daemon itself never ends with this: Task
    /// Manager and `taskkill` give it to every process that they end, and that
    /// is a crash.
    pub const FAILED: i32 = 1;
    pub const USAGE: i32 = 2;
    /// The hardware did not answer; it may a little later (engine only).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub const TRY_AGAIN: i32 = 3;
    /// Another daemon runs, or this one lacks the rights.
    pub const REFUSED: i32 = 4;
    /// Windows ends the session (engine only).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub const SESSION_ENDS: i32 = 5;
}

const USAGE: &str = "\
fan-daemon                          drive the fans (needs administrator rights)
fan-daemon --sim [--profile FILE]   a simulated PC; saves nothing without FILE
  --no-apply     watch only       --ticks N    end after N ticks
  --verbose      print each tick  --guard      with the guardian, to try it

fan-daemon --send COMMAND           ask the running daemon; COMMAND is a word
                                    (status, pause, apply, shutdown) or JSON
fan-daemon --journal [HOURS]        what happened, and why
fan-daemon --export [HOURS]         the recorded history as CSV
fan-daemon --check [SECONDS]        whether the running daemon really drives the
                                    fans, read back from the hardware
fan-daemon --probe                  list sensors and fans; changes nothing

fan-daemon --selftest-write HEADER [PERCENT]   write one motherboard header, give it back
fan-daemon --selftest-gpu FAN [PERCENT]        drive one GPU fan for two seconds
fan-daemon --install-autostart | --uninstall-autostart";

enum Mode {
    Run,
    Help,
    #[cfg(windows)]
    GpuHost,
    Send(String),
    Journal(f64),
    Export(f64),
    Check(f64),
    Probe,
    #[cfg_attr(not(windows), allow(dead_code))]
    TestHeader(usize, f64),
    #[cfg_attr(not(windows), allow(dead_code))]
    TestGpu(usize, f64),
    #[cfg_attr(not(windows), allow(dead_code))]
    Autostart(bool),
}

/// The offset of local time, taken once while there is only one thread: the
/// library cannot ask for it later on every system.
static UTC_OFFSET: OnceLock<i32> = OnceLock::new();

pub fn utc_offset_seconds() -> i32 {
    *UTC_OFFSET.get_or_init(|| time::UtcOffset::current_local_offset().map_or(0, |o| o.whole_seconds()))
}

fn main() {
    utc_offset_seconds();
    std::process::exit(match parse(std::env::args().skip(1).collect()) {
        Ok((mode, options)) => act(mode, &options),
        Err(wrong) => {
            eprintln!("{wrong}\n\n{USAGE}");
            exit::USAGE
        }
    });
}

fn parse(args: Vec<String>) -> Result<(Mode, run::Options), String> {
    let mut mode = Mode::Run;
    let mut o =
        run::Options { sim: false, apply: true, verbose: false, guard: false, guarded: false, ticks: None, profile: None };
    let mut args = args.into_iter().peekable();
    while let Some(a) = args.next() {
        let mut number = |fallback: Option<f64>| match args.next_if(|v| v.parse::<f64>().is_ok()) {
            Some(v) => Ok(v.parse().expect("just checked")),
            None => fallback.ok_or(format!("{a} needs a number")),
        };
        match a.as_str() {
            "--sim" => o.sim = true,
            "--no-apply" => o.apply = false,
            "--verbose" => o.verbose = true,
            "--ticks" => o.ticks = Some(number(None)? as u64),
            "--profile" => o.profile = Some(args.next().ok_or("--profile needs a file")?.into()),
            "--guard" => o.guard = true,
            "--engine" => o.guarded = true,
            #[cfg(windows)]
            "--gpu-host" => mode = Mode::GpuHost,
            "--send" => mode = Mode::Send(args.next().ok_or("--send needs a command")?),
            "--journal" => mode = Mode::Journal(number(Some(24.0))?),
            "--export" => mode = Mode::Export(number(Some(24.0))?),
            "--check" => mode = Mode::Check(number(Some(30.0))?),
            "--probe" => mode = Mode::Probe,
            "--selftest-write" => mode = Mode::TestHeader(number(None)? as usize, number(Some(40.0))?),
            "--selftest-gpu" => mode = Mode::TestGpu(number(None)? as usize, number(Some(50.0))?),
            "--install-autostart" => mode = Mode::Autostart(true),
            "--uninstall-autostart" => mode = Mode::Autostart(false),
            "--help" | "-h" => mode = Mode::Help,
            _ => return Err(format!("unknown argument: {a}")),
        }
    }
    Ok((mode, o))
}

fn act(mode: Mode, options: &run::Options) -> i32 {
    let result = match mode {
        Mode::Run => return start(options),
        Mode::Help => {
            println!("{USAGE}");
            Ok(())
        }
        #[cfg(windows)]
        Mode::GpuHost => return gpu::host(),
        Mode::Send(command) => send(&command),
        Mode::Journal(hours) => print_journal(hours),
        Mode::Export(hours) => export(hours),
        Mode::Check(seconds) => check::run(seconds),
        #[cfg(windows)]
        Mode::Probe => probe(),
        #[cfg(windows)]
        Mode::TestHeader(header, percent) => test_header(header, percent),
        #[cfg(windows)]
        Mode::TestGpu(fan, percent) => test_gpu(fan, percent),
        #[cfg(windows)]
        Mode::Autostart(on) => {
            let done = if on { autostart::install() } else { autostart::uninstall() };
            done.map(|()| println!("start with Windows: {}", if on { "on" } else { "off" }))
        }
        #[cfg(not(windows))]
        Mode::Probe => probe(),
        #[cfg(not(windows))]
        _ => Err(std::io::Error::other("this command exists on Windows only")),
    };
    match result {
        Ok(()) => exit::DONE,
        Err(e) => {
            eprintln!("{e}");
            exit::FAILED
        }
    }
}

/// The plain start is the resident one and gets a guardian. Everything that a
/// person starts to look at runs by itself.
#[cfg(windows)]
fn start(options: &run::Options) -> i32 {
    let by_hand = options.sim || options.verbose || options.ticks.is_some() || !options.apply;
    if options.guarded || (by_hand && !options.guard) {
        return run::run(options);
    }
    let mut pass_on = Vec::new();
    if let Some(p) = &options.profile {
        pass_on.extend(["--profile".to_string(), p.display().to_string()]);
    }
    if !options.apply {
        pass_on.push("--no-apply".into());
    }
    if options.sim {
        pass_on.push("--sim".into());
        return guardian::run(None, &pass_on);
    }
    guardian::run(Some(&fan_core::config_dir()), &pass_on)
}

/// On Linux the service manager is the guardian.
#[cfg(not(windows))]
fn start(options: &run::Options) -> i32 {
    run::run(options)
}

fn send(command: &str) -> std::io::Result<()> {
    // A bare word is a command without arguments. That spares scripts the
    // quotes, which PowerShell 5.1 takes out of a JSON argument.
    let request =
        if command.trim_start().starts_with('{') { command.to_string() } else { format!(r#"{{"cmd":"{command}"}}"#) };
    let answer = fan_core::client::Client::connect()
        .and_then(|mut c| c.ask_line(&request))
        .map_err(|e| std::io::Error::other(format!("could not reach the daemon: {e}")))?;
    println!("{answer}");
    Ok(())
}

/// Where the running daemon keeps its history; without one, the usual place.
fn history_dir() -> PathBuf {
    let ask = || {
        let mut client = fan_core::client::Client::connect().ok()?;
        let i: fan_core::proto::Inventory = client.ask(&fan_core::proto::Request::Inventory).ok()?;
        (!i.history_dir.is_empty()).then(|| i.history_dir.into())
    };
    ask().unwrap_or_else(|| run::history_dir(&fan_core::config_dir()))
}

fn print_journal(hours: f64) -> std::io::Result<()> {
    let now = run::unix_now();
    for e in fan_core::journal::read(&history_dir(), now - hours * 3600.0, now + 60.0) {
        println!("{}", run::event_line(&e));
    }
    Ok(())
}

fn export(hours: f64) -> std::io::Result<()> {
    use std::io::Write;
    let now = run::unix_now();
    let series = fan_core::store::read(&history_dir(), now - hours * 3600.0, now + 60.0, |_| true);
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    writeln!(out, "time,{}", series.names().join(","))?;
    let columns: Vec<&[f32]> = series.names().iter().filter_map(|n| series.column(n)).collect();
    for (i, t) in series.t.iter().enumerate() {
        write!(out, "{}", run::local_time(*t))?;
        for c in &columns {
            if c[i].is_nan() {
                write!(out, ",")?
            } else {
                write!(out, ",{}", c[i])?
            }
        }
        writeln!(out)?;
    }
    out.flush()
}

#[cfg(not(windows))]
fn probe() -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use fan_core::HardwareBackend;
        let mut hw = fan_core::hwmon::HwmonBackend::new();
        hw.update();
        println!("{}", hw.description());
        for s in hw.sensors() {
            println!("{:<40} {:<40} {:?}", s.id, s.name, hw.read_value(&s.id));
        }
        for c in hw.controls() {
            println!("{:<40} {:<40} {:?} rpm", c.id, c.name, hw.read_control_rpm(&c.id));
        }
    }
    Ok(())
}

/// Reads everything and writes nothing, so it may run beside a daemon.
#[cfg(windows)]
fn probe() -> std::io::Result<()> {
    use fan_core::HardwareBackend;
    match nct6686::Nct6686Backend::detect(&firmware_record()) {
        Ok(mut board) => {
            board.update();
            println!("{}", board.report()?);
            for s in board.sensors() {
                let value = board.read_value(&s.id).map_or("--".into(), |v| format!("{v:.1}"));
                println!("{:<34} {:<62} {value}", s.id, s.name);
            }
        }
        Err(e) => println!("motherboard: {e}"),
    }
    println!();
    match nvml::Nvml::open() {
        Ok(mut gpu) => {
            println!("{}", gpu.name());
            let r = gpu.read();
            for s in gpu.sensors() {
                let value = r.values.get(&s.id).map_or("--".into(), |v| format!("{v:.0}"));
                println!("{:<34} {:<62} {value}", s.id, s.name);
            }
            for c in gpu.controls() {
                println!("{:<34} {:<62} from {:?}%, {:?}", c.id, c.name, c.min_percent.unwrap_or(0.0), r.fans.get(&c.id));
            }
            println!("clock {:?} GHz", r.ghz);
        }
        Err(e) => println!("GPU: {e}"),
    }
    Ok(())
}

#[cfg(windows)]
fn firmware_record() -> PathBuf {
    fan_core::firmware::Record::path_in(&fan_core::config_dir())
}

/// Two controllers on one fan undo each other's work, and a test cannot tell
/// which of them it sees. So a test takes the daemon's place: while it holds
/// the socket, none runs and none can start.
#[cfg(windows)]
fn take_the_place_of_the_daemon() -> std::io::Result<interprocess::local_socket::Listener> {
    let taken =
        |e| std::io::Error::other(format!("a fan-daemon runs and has the fans; stop it first (--send shutdown): {e}"));
    ipc::bind().map_err(taken)
}

#[cfg(windows)]
fn test_header(header: usize, percent: f64) -> std::io::Result<()> {
    let _place = take_the_place_of_the_daemon()?;
    nct6686::Nct6686Backend::detect(&firmware_record())?.selftest_write(header, percent)
}

#[cfg(windows)]
fn test_gpu(fan: usize, percent: f64) -> std::io::Result<()> {
    let _place = take_the_place_of_the_daemon()?;
    let mut gpu = nvml::Nvml::open()?;
    let (id, rpm) = (format!("/nvidiagpu/0/control/{fan}"), format!("/nvidiagpu/0/fan/{fan}"));
    if !gpu.controls().iter().any(|c| c.id == id) {
        return Err(std::io::Error::other(format!("{id} is not a fan that can be driven")));
    }
    let show = |gpu: &mut nvml::Nvml, what: &str| {
        let r = gpu.read();
        println!("{what}: {:?} rpm, {:?} {}", r.values.get(&rpm), r.fans.get(&id), r.notes.join("; "));
        r.fans.get(&id).is_some_and(|f| f.manual)
    };
    show(&mut gpu, "before");
    gpu.set(&id, Some(percent.clamp(30.0, 100.0) as u32));
    let took = show(&mut gpu, "written");
    std::thread::sleep(std::time::Duration::from_secs(2));
    show(&mut gpu, "two seconds later");
    gpu.set(&id, None);
    let kept = show(&mut gpu, "given back");
    if took && !kept {
        Ok(())
    } else {
        Err(std::io::Error::other("the driver did not follow"))
    }
}
