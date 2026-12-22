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
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::time::{Duration, Instant};

use fan_core::firmware::Record;
use fan_core::journal::{Event, Journal, Kind};

use crate::exit;
use crate::run::unix_now;

/// The engine beats every five seconds. Three of these waits without a beat are a hang. They are counted and not
/// measured as one: after a sleep of the PC the first one is over at once.
const WAIT: Duration = Duration::from_secs(8);
const WAITS: u32 = 3;
/// Until the first beat. The engine finds the chip, reads the settings and waits for the graphics driver first, which
/// can take long on a busy PC, and the BIOS has the fans all the while.
const WAITS_TO_START: u32 = 10;
/// After it was asked to end.
const WAITS_TO_END: u32 = 2;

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

/// A file beside the program, `fan-daemon.stop`, that asks this process to end.
///
/// The installer needs it. An update runs without administrator rights, so it cannot end an elevated process, and an
/// engine that crashes at every start cannot be asked over the socket: that is just when the old version must come
/// back.
struct StopRequest(Option<PathBuf>);

impl StopRequest {
    /// Whether it is there. Then it is gone now, which is the answer to the one who left it.
    fn take(&self) -> bool {
        self.0.as_ref().is_some_and(|file| std::fs::remove_file(file).is_ok())
    }
}

struct Guardian<'a> {
    /// Where the daemon keeps its files; None for a simulated engine, which has no fans to give back.
    config: Option<&'a Path>,
    request: StopRequest,
    /// The engine is gone, and the BIOS could not take the fan headers back yet.
    owed: bool,
}

/// `config` is where the daemon keeps its files; None for a simulated engine.
pub fn run(config: Option<&Path>, pass_on: &[String]) -> i32 {
    crate::os::leave_interrupts_to_the_parent();
    crate::os::raise_priority();
    crate::os::close_first(false);
    let request = StopRequest(std::env::current_exe().ok().map(|program| program.with_extension("stop")));
    request.take(); // one from an earlier day was not for this process
    let mut me = Guardian { config, request, owed: false };
    let (mut applying, mut failures, mut refusals) = (true, 0u32, 0u32);
    loop {
        let started = Instant::now();
        let end = me.watch_one(pass_on, &mut applying);
        if started.elapsed() > GOOD_RUN {
            (failures, refusals) = (0, 0);
        }
        let how = match end {
            // Another daemon runs. The fans are its business, and so is the record of what the BIOS had.
            Ok(End::Bye(exit::REFUSED)) if failures == 0 => return exit::REFUSED,
            // After a crash it can also be what is left of the old engine.
            Ok(End::Bye(code @ (exit::REFUSED | exit::TRY_AGAIN))) => {
                refusals += 1;
                me.owed &= code != exit::REFUSED;
                if refusals >= HARDWARE_TRIES {
                    return me.finish(exit::REFUSED);
                }
                if !me.pause(Duration::from_secs(5 * u64::from(refusals))) {
                    return me.finish(exit::DONE);
                }
                continue;
            }
            Ok(End::Bye(exit::SESSION_ENDS)) => {
                me.hand_back();
                if !me.wait_for_a_change_of_mind() {
                    return me.finish(exit::DONE);
                }
                me.report(Kind::System, "the PC did not shut down after all; the fan control starts again".into());
                continue;
            }
            Ok(End::Asked) => return me.finish(exit::DONE),
            Ok(End::Bye(code)) => return me.finish(code),
            Ok(End::Crash(code)) => format!("crashed (code {code})"),
            Ok(End::Hang) => "stopped responding".to_string(),
            Err(e) => format!("could not be started ({e})"),
        };
        let back = me.hand_back();
        failures += 1;
        let pause = Duration::from_secs(1 << failures.min(6)).min(LONGEST_PAUSE);
        me.report(Kind::Fault, format!("the fan control {how}{back}; it starts again in {} s", pause.as_secs()));
        if !me.pause(pause) {
            return me.finish(exit::DONE);
        }
    }
}

enum End {
    /// The engine gave everything back itself and told its exit code.
    Bye(i32),
    Crash(i32),
    Hang,
    /// Somebody asked this process to end, and the engine has.
    Asked,
}

impl Guardian<'_> {
    fn report(&self, kind: Kind, text: String) {
        eprintln!("{text}");
        if let Some(config) = self.config {
            Journal::open(&crate::run::history_dir(config)).add(Event { t: unix_now(), kind, channel: None, text });
        }
    }

    /// Give the BIOS what the last engine left behind. That process is gone for certain, so there is one controller
    /// only. Returns the words for the report.
    fn hand_back(&mut self) -> String {
        let back = self.config.map_or(Ok(0), |c| crate::nct6686::hand_back(&Record::path_in(c)));
        self.owed = back.is_err();
        match back {
            Ok(0) => String::new(),
            Ok(n) => format!("; the BIOS has its {n} fan headers back"),
            Err(e) => format!("; the BIOS could NOT take the fan headers back ({e})"),
        }
    }

    /// Wait, and go on trying to give back what is owed. False = somebody asked for the end.
    fn pause(&mut self, time: Duration) -> bool {
        const TRY_EVERY: Duration = Duration::from_secs(5);
        let until = Instant::now() + time;
        let mut next_try = Instant::now() + TRY_EVERY;
        loop {
            if self.request.take() {
                return false;
            }
            if self.owed && Instant::now() >= next_try {
                let words = self.hand_back();
                if !self.owed {
                    self.report(Kind::System, format!("the fans are safe again{words}"));
                }
                next_try = Instant::now() + TRY_EVERY;
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            std::thread::sleep(left.min(Duration::from_millis(500)));
        }
    }

    /// The engine has ended because the session ends. Windows asks the programs one after the other, so a later one
    /// can still stop it (an editor with unsaved work), and the PC goes on. Returns true when that has happened, false
    /// when somebody asks for the end; a real shutdown ends this process here.
    fn wait_for_a_change_of_mind(&mut self) -> bool {
        let mut calm = 0;
        while calm < 5 {
            if !self.pause(Duration::from_secs(2)) {
                return false;
            }
            calm = if crate::os::session_is_ending() { 0 } else { calm + 1 };
        }
        true
    }

    /// The last thing: nobody comes after this process, so it stays until the fans are back.
    fn finish(mut self, code: i32) -> i32 {
        let words = self.hand_back();
        if !words.is_empty() {
            let kind = if self.owed { Kind::Fault } else { Kind::System };
            self.report(kind, format!("the fan control ended{words}"));
        }
        for _ in 0..24 {
            if !self.owed || !self.pause(Duration::from_secs(5)) {
                break;
            }
        }
        code
    }

    fn watch_one(&self, pass_on: &[String], applying: &mut bool) -> std::io::Result<End> {
        let mut command = Command::new(std::env::current_exe()?);
        command.arg("--engine").args(pass_on).stdin(Stdio::piped()).stdout(Stdio::piped());
        if !*applying && !pass_on.iter().any(|a| a == "--no-apply") {
            // It was paused when it crashed, and stays so.
            command.arg("--no-apply");
        }
        let mut engine = command.spawn()?;
        // Held open for as long as the engine shall live.
        let mut lifeline = engine.stdin.take();
        let stdout = engine.stdout.take().expect("it is piped");
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(line) = parse(&line) {
                    let _ = tx.send(line);
                }
            }
        });
        let (mut silent, mut patience, mut bye) = (0, WAITS_TO_START, None);
        loop {
            let heard = lines.recv_timeout(WAIT);
            if lifeline.is_some() && self.request.take() {
                lifeline = None;
                (silent, patience) = (0, WAITS_TO_END);
            }
            match heard {
                Ok(Line::Beat { applying: now }) => {
                    *applying = now;
                    silent = 0;
                    if lifeline.is_some() {
                        patience = WAITS;
                    }
                }
                Ok(Line::Bye(code)) => bye = Some(code),
                Err(why) => {
                    silent += 1;
                    let gone = why == RecvTimeoutError::Disconnected;
                    if !gone && silent < patience {
                        continue;
                    }
                    let code = end_of(&mut engine, gone);
                    return Ok(match bye {
                        _ if lifeline.is_none() => End::Asked,
                        Some(code) => End::Bye(code),
                        None if gone => End::Crash(code),
                        None => End::Hang,
                    });
                }
            }
        }
    }
}

/// Wait for the end of a process, or force it. A process that hangs inside a driver does not even end when it is
/// killed; it never runs a line of its own again, though, so nothing may wait for it for ever. Returns its exit code.
fn end_of(process: &mut Child, by_itself: bool) -> i32 {
    if !by_itself {
        let _ = process.kill();
    }
    for i in 0..100 {
        if let Ok(Some(status)) = process.try_wait() {
            return status.code().unwrap_or(-1);
        }
        if by_itself && i == 50 {
            let _ = process.kill();
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    -1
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

    #[test]
    fn a_request_is_answered_once_and_ends_a_pause() {
        let file = std::env::temp_dir().join(format!("fan-curves-{}.stop", std::process::id()));
        let mut g = Guardian { config: None, request: StopRequest(Some(file.clone())), owed: false };
        assert!(g.pause(Duration::from_millis(10)));
        std::fs::write(&file, "").unwrap();
        assert!(!g.pause(Duration::from_secs(60)));
        assert!(!file.exists() && g.pause(Duration::from_millis(10)));
    }
}
