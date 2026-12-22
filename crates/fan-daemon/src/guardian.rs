//! The process that Windows starts, and that keeps the fans safe when the
//! engine cannot.
//!
//! It has no other duty: it starts `fan-daemon --engine`, listens to its
//! heartbeat, and when the engine crashes or hangs it gives the fan headers
//! back to the BIOS and starts a new one. The chip keeps the last speed for
//! ever, so without this a crash during idle would leave a hot PC with idle
//! fans until somebody notices.
//!
//! The engine in turn ends in good order when the guardian's end of its pipe
//! closes, so neither outlives the other.
#![cfg(windows)]

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::time::{Duration, Instant};

use fan_core::journal::{Event, Journal, Kind};

use crate::exit;
use crate::run::unix_now;

/// The engine beats every five seconds. Three of these waits without a beat are a hang. They are counted and not
/// measured as one: after a sleep of the PC the first one is over at once.
const WAIT: Duration = Duration::from_secs(8);
const WAITS: u32 = 3;

const GOOD_RUN: Duration = Duration::from_secs(120);
const LONGEST_PAUSE: Duration = Duration::from_secs(60);
/// How often to start again when the hardware is not there at all.
const HARDWARE_TRIES: u32 = 5;

enum Line {
    Beat { applying: bool },
    Bye(i32),
}

fn parse(line: &str) -> Option<Line> {
    match line.trim().split_once(' ')? {
        ("beat", state) => Some(Line::Beat { applying: state != "paused" }),
        ("bye", code) => code.parse().ok().map(Line::Bye),
        _ => None,
    }
}

/// `config` is where the daemon keeps its files; None for a simulated engine,
/// which has no fans to give back.
pub fn run(config: Option<&Path>, pass_on: &[String]) -> i32 {
    crate::os::leave_interrupts_to_the_parent();
    crate::os::raise_priority();
    crate::os::close_first(false);
    let report = |text: String| {
        eprintln!("{text}");
        if let Some(config) = config {
            let e = Event { t: unix_now(), kind: Kind::Fault, channel: None, text };
            Journal::open(&crate::run::history_dir(config)).add(e);
        }
    };
    let (mut applying, mut failures, mut refusals) = (true, 0u32, 0u32);
    loop {
        let started = Instant::now();
        let how = match watch_one(pass_on, &mut applying) {
            Ok(End::Bye(exit::TRY_AGAIN)) => {
                refusals += 1;
                if refusals >= HARDWARE_TRIES {
                    return exit::REFUSED;
                }
                std::thread::sleep(Duration::from_secs(5 * u64::from(refusals)));
                continue;
            }
            Ok(End::Bye(code)) => return code,
            Ok(End::Crash(code)) => format!("crashed (code {code})"),
            Ok(End::Hang) => "stopped responding".to_string(),
            Err(e) => format!("could not be started ({e})"),
        };
        // The engine is gone for certain now, so there is one controller only.
        let hand_back = |c| crate::nct6686::hand_back(&crate::run::firmware_record(c));
        let back = match config.map_or(Ok(0), hand_back) {
            Ok(0) => String::new(),
            Ok(n) => format!("; the BIOS has its {n} fan headers back"),
            Err(e) => format!("; the BIOS could NOT take the fan headers back ({e})"),
        };
        failures = if started.elapsed() > GOOD_RUN { 0 } else { failures + 1 };
        let pause = Duration::from_secs(1 << failures.min(6)).min(LONGEST_PAUSE);
        report(format!("the fan control {how}{back}; it starts again in {} s", pause.as_secs()));
        std::thread::sleep(pause);
    }
}

enum End {
    /// The engine gave everything back itself and told its exit code.
    Bye(i32),
    Crash(i32),
    Hang,
}

fn watch_one(pass_on: &[String], applying: &mut bool) -> std::io::Result<End> {
    let mut command = Command::new(std::env::current_exe()?);
    command.arg("--engine").args(pass_on).stdin(Stdio::piped()).stdout(Stdio::piped());
    if !*applying && !pass_on.iter().any(|a| a == "--no-apply") {
        // It was paused when it crashed, and stays so.
        command.arg("--no-apply");
    }
    let mut engine = command.spawn()?;
    // Held open for as long as this process lives.
    let _lifeline = engine.stdin.take();
    let stdout = engine.stdout.take().expect("it is piped");
    let (tx, lines) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(line) = parse(&line) {
                let _ = tx.send(line);
            }
        }
    });
    let (mut silent, mut bye) = (0, None);
    loop {
        match lines.recv_timeout(WAIT) {
            Ok(Line::Beat { applying: now }) => {
                *applying = now;
                silent = 0;
            }
            Ok(Line::Bye(code)) => bye = Some(code),
            Err(RecvTimeoutError::Timeout) => {
                silent += 1;
                if silent >= WAITS {
                    let _ = engine.kill();
                    let _ = engine.wait();
                    return Ok(bye.map_or(End::Hang, End::Bye));
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                let code = engine.wait()?.code().unwrap_or(-1);
                return Ok(bye.map_or(End::Crash(code), End::Bye));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heartbeat_lines() {
        assert!(matches!(parse("beat applying"), Some(Line::Beat { applying: true })));
        assert!(matches!(parse("beat paused\r"), Some(Line::Beat { applying: false })));
        assert!(matches!(parse("bye 0"), Some(Line::Bye(0))));
        assert!(parse("anything else").is_none());
    }
}
