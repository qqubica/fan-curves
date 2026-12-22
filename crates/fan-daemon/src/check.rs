//! `fan-daemon --check`: does the running daemon really drive the fans? The
//! installer asks this after an update and goes back to the old version when
//! the answer is no.
//!
//! It believes the chip and not the daemon: every command is compared with
//! what the hardware said when it was read back.

use std::io::{Error, Result};
use std::time::{Duration, Instant};

use fan_core::client::Client;
use fan_core::proto::{Inventory, ProfileReply, Request, Status};
use fan_core::Profile;

/// So many ticks in a row must be right. The driver needs eight to be sure
/// that an output does not follow its command.
const GOOD_TICKS: u32 = 12;
/// A command is a byte in the chip, so percent do not come back exactly.
const ROUNDING: f64 = 1.0;

/// What is wrong at this moment, one line each. Empty = nothing.
pub fn judge(s: &Status, i: &Inventory, p: &Profile) -> Vec<String> {
    let by_hand = s.fixed_speed.is_some() || s.fans_stopped;
    if !s.applying && !by_hand {
        return vec!["the curves are paused".into()];
    }
    let mut wrong = Vec::new();
    for (ch, now) in p.channels.iter().zip(&s.channels) {
        if !ch.enabled || ch.control_ids.is_empty() {
            continue;
        }
        if now.raw_temp.is_none() {
            wrong.push(format!("{} has no temperature", ch.name));
            continue;
        }
        for id in &ch.control_ids {
            let Some(c) = i.controls.iter().find(|c| c.id == *id) else {
                wrong.push(format!("{} belongs to {} and is not there", id, ch.name));
                continue;
            };
            let Some(truth) = c.truth else { continue };
            // A graphics card at 0 % is its driver's business.
            let want = now.output_percent;
            if c.zero_is_automatic && want <= 0.0 {
                continue;
            }
            let want = want.max(if want > 0.0 { c.min_percent.unwrap_or(0.0) } else { 0.0 });
            match truth.command {
                _ if !truth.ours => wrong.push(format!("{} is not driven by this program", c.name)),
                Some(has) if (has - want).abs() > ROUNDING => {
                    wrong.push(format!("{} holds {has:.0}% instead of {want:.0}%", c.name));
                }
                Some(_) if truth.astray => {
                    let is = truth.driven.unwrap_or(0.0);
                    wrong.push(format!("{} was told {want:.0}%, and the hardware puts out {is:.0}%", c.name));
                }
                None => wrong.push(format!("{} does not say what it was told", c.name)),
                Some(_) => {}
            }
        }
    }
    wrong
}

pub fn run(seconds: f64) -> Result<()> {
    let late = |e: Error| Error::other(format!("the daemon does not answer: {e}"));
    let mut c = Client::connect().map_err(late)?;
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    let (mut good, mut state, mut time) = (0, None, 0.0);
    let mut wrong = vec!["the daemon has not ticked yet".to_string()];
    while Instant::now() < end {
        // The answer comes right after a tick, so all three are of the same.
        let s: Status = c.ask(&Request::Status { after: state }).map_err(late)?;
        let i: Inventory = c.ask(&Request::Inventory).map_err(late)?;
        let p: ProfileReply = c.ask(&Request::Profile).map_err(late)?;
        // Commands and events make a new state too, and a daemon that hangs
        // answers with the old one. Only a tick is a tick.
        state = Some(s.tick);
        if s.time <= time {
            continue;
        }
        time = s.time;
        wrong = judge(&s, &i, &p.profile);
        good = if wrong.is_empty() { good + 1 } else { 0 };
        if good >= GOOD_TICKS {
            print(&s, &i, &p.profile);
            return Ok(());
        }
    }
    if wrong.is_empty() {
        wrong.push(format!("the daemon ticked only {good} times in {seconds:.0} s"));
    }
    Err(Error::other(wrong.join("\n")))
}

fn print(s: &Status, i: &Inventory, p: &Profile) {
    println!("version {}, {}", i.version, i.backend);
    for (ch, now) in p.channels.iter().zip(&s.channels) {
        let fans: Vec<String> = ch
            .control_ids
            .iter()
            .zip(&now.rpms)
            .map(|(id, rpm)| {
                let name = i.controls.iter().find(|c| c.id == *id).map_or(id.as_str(), |c| c.name.as_str());
                format!("{name} {}", rpm.map_or("--".into(), |r| format!("{r:.0} rpm")))
            })
            .collect();
        println!("{}: {:.0}° at {:.0}% ({})", ch.name, now.effective_temp, now.output_percent, fans.join(", "));
    }
    println!("the hardware holds what the curves ask, {GOOD_TICKS} ticks in a row");
}

#[cfg(test)]
mod tests {
    use fan_core::{FanEngine, SimulatedBackend};

    use super::*;
    use crate::machine::Backend;
    use crate::record::Record;
    use crate::shared::{AutostartCache, Shared};

    #[test]
    fn a_daemon_that_works_passes_and_one_that_does_not_says_why() {
        let dir = std::env::temp_dir().join(format!("fan-curves-check-{}", std::process::id()));
        let mut p = Profile::mac_book_like();
        p.channels[0].sensor_ids = vec!["sim/cpu".into()];
        p.channels[0].control_ids = vec!["sim/fan/cpu".into()];
        p.safety_floor_enabled = true;
        p.channels[0].min_percent = 30.0;
        let mut engine = FanEngine::new(Backend::Sim(Box::new(SimulatedBackend::new())), p.clone());
        engine.apply();
        let shared =
            Shared::new(engine, Record::open(&dir), dir.join("p.json"), true, AutostartCache::checked(false), p.clone());
        for i in 0..20 {
            let mut engine = shared.engine.lock().unwrap();
            let channels = engine.tick(f64::from(i));
            shared.publish(&engine, Some((1e9 + f64::from(i), channels)));
        }
        let look = || shared.view(|v| (v.status.clone(), v.inventory.clone()));
        let (s, i) = look();
        assert_eq!(judge(&s, &i, &p), Vec::<String>::new());

        // The chip holds something else than what it was told.
        let mut changed = i.clone();
        let truth = changed.controls[0].truth.as_mut().unwrap();
        truth.command = Some(12.0);
        assert_eq!(judge(&s, &changed, &p), ["CPU Fan holds 12% instead of 30%"]);
        // It has the command and does not act on it.
        *changed.controls[0].truth.as_mut().unwrap() =
            fan_core::ControlTruth { ours: true, command: Some(30.0), driven: Some(18.0), astray: true, overwritten: 0 };
        assert_eq!(judge(&s, &changed, &p), ["CPU Fan was told 30%, and the hardware puts out 18%"]);
        changed.controls[0].truth.as_mut().unwrap().ours = false;
        assert_eq!(judge(&s, &changed, &p), ["CPU Fan is not driven by this program"]);
        changed.controls.clear();
        assert_eq!(judge(&s, &changed, &p), ["sim/fan/cpu belongs to CPU cooler and is not there"]);

        let mut blind = s.clone();
        blind.channels[0].raw_temp = None;
        assert_eq!(judge(&blind, &i, &p), ["CPU cooler has no temperature"]);
        shared.change(|e| e.stop_applying());
        let (s, i) = look();
        assert_eq!(judge(&s, &i, &p), ["the curves are paused"]);
        let _ = std::fs::remove_dir_all(dir);
    }
}
