//! The daemon's end of the socket. The language is in `fan_core::proto`.
//!
//! Binding the socket is also the check for a second daemon: it fails while
//! one runs. That comes before anything touches the hardware.

use std::io::{BufRead, BufReader, Write};
use std::sync::Arc;

use fan_core::journal::{self, Kind};
use fan_core::proto::{Ack, JournalReply, Overrides, ProfileReply, Recent, Request};
use fan_core::{FixedUntil, GuardTrip, Profile};
use interprocess::local_socket::traits::{ListenerExt as _, Stream as _};
use interprocess::local_socket::{GenericNamespaced, Listener, ListenerOptions, Stream, ToNsName};
use serde::Serialize;
use serde_json::json;

use crate::legacy;
use crate::shared::Shared;

/// The daemon runs elevated and its clients do not, and the default rights of
/// an elevated process's pipe lock them out. So the pipe says who may use it:
///   D:(A;;GA;;;IU)  allow, everything, interactive users
/// Interactive, not everyone: a service or a remote session cannot command
/// the fans.
#[cfg(windows)]
fn options(name: interprocess::local_socket::Name<'_>) -> ListenerOptions<'_> {
    use interprocess::os::windows::local_socket::ListenerOptionsExt;
    use interprocess::os::windows::security_descriptor::SecurityDescriptor;
    let sddl = widestring::U16CString::from_str("D:(A;;GA;;;IU)").expect("no NUL in it");
    let rights = SecurityDescriptor::deserialize(&sddl).expect("a constant that is known to parse");
    ListenerOptions::new().name(name).security_descriptor(rights)
}

#[cfg(not(windows))]
fn options(name: interprocess::local_socket::Name<'_>) -> ListenerOptions<'_> {
    ListenerOptions::new().name(name)
}

pub fn bind() -> std::io::Result<Listener> {
    options(fan_core::ipc_socket_name().to_ns_name::<GenericNamespaced>()?).create_sync()
}

pub fn serve(listener: Listener, shared: Arc<Shared>) {
    for connection in listener.incoming() {
        // An error here must not become a loop that burns a core.
        let Ok(connection) = connection else {
            std::thread::sleep(std::time::Duration::from_millis(100));
            continue;
        };
        let shared = Arc::clone(&shared);
        // A client that leaves is not an error.
        std::thread::spawn(move || talk(connection, &shared));
    }
}

fn talk(connection: Stream, shared: &Shared) -> std::io::Result<()> {
    let (receive, mut send) = connection.split();
    let mut receive = BufReader::new(receive);
    let mut line = String::new();
    loop {
        line.clear();
        if receive.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let mut answer = respond(&line, shared);
        answer.push('\n');
        send.write_all(answer.as_bytes())?;
        send.flush()?;
    }
}

fn text(answer: &impl Serialize) -> String {
    serde_json::to_string(answer).expect("an answer serializes")
}

fn respond(line: &str, shared: &Shared) -> String {
    let request = match serde_json::from_str::<Request>(line) {
        Ok(r) => r,
        Err(e) => {
            return legacy::respond(line, shared)
                .map_or_else(|| text(&Ack::failed(format!("bad request: {e}"))), |v| v.to_string())
        }
    };
    let ack = match request {
        Request::Ping => {
            return shared.view(|v| {
                let i = &v.inventory;
                text(&json!({ "ok": true, "version": i.version, "simulated": i.simulated, "backend": i.backend }))
            })
        }
        Request::Status { after } => {
            let mut status = serde_json::to_value(shared.status(after)).expect("a status serializes");
            status["history"] = legacy::bounds(shared);
            return status.to_string();
        }
        Request::Profile => {
            return shared.view(|v| {
                text(&ProfileReply {
                    ok: true,
                    read_only: shared.read_only,
                    revision: v.status.profile_revision,
                    profile: v.profile.clone(),
                })
            })
        }
        Request::Inventory => {
            let mut inventory = shared.view(|v| v.inventory.clone());
            inventory.autostart = shared.autostart();
            return text(&inventory);
        }
        Request::Recent { from } => {
            let waiting = shared.record.lock().unwrap().store().waiting();
            let first = waiting.t.partition_point(|t| *t < from);
            let some = |v: &f32| (!v.is_nan()).then_some(*v);
            return text(&Recent {
                ok: true,
                columns: waiting.names().to_vec(),
                times: waiting.t[first..].to_vec(),
                values: waiting
                    .names()
                    .iter()
                    .filter_map(|n| waiting.column(n))
                    .map(|c| c[first..].iter().map(some).collect())
                    .collect(),
            });
        }
        Request::Journal { after } => {
            let events = shared.record.lock().unwrap().journal().since(after);
            return text(&JournalReply { ok: true, events });
        }
        Request::ClearHistory => {
            shared.record.lock().unwrap().clear_history();
            shared.old_history.lock().unwrap().iter_mut().for_each(|h| h.clear());
            shared.event(Kind::User, "history cleared");
            Ack::done()
        }
        Request::UpdateProfile { mut profile } => {
            if profile.channels.is_empty() {
                Ack::failed("the profile has no channels")
            } else {
                profile.sanitize();
                let revision = shared.change_profile(|engine| engine.apply_settings(&profile));
                Ack { revision: Some(revision), ..Ack::done() }
            }
        }
        Request::Preset { name } => {
            let preset = match name.as_str() {
                "quiet" => Profile::mac_book_like(),
                "performance" => Profile::performance(),
                other => return text(&Ack::failed(format!("unknown preset: {other}"))),
            };
            let revision = shared.change_profile(|engine| engine.profile_mut().adopt_tuning(&preset));
            Ack { revision: Some(revision), ..Ack::done() }
        }
        Request::Apply => {
            shared.change(|engine| engine.apply());
            shared.event(Kind::User, "running: the curves drive the fans");
            Ack::done()
        }
        Request::Pause => {
            shared.change(|engine| engine.stop_applying());
            shared.event(Kind::User, "paused: the BIOS drives the fans");
            Ack::done()
        }
        Request::SetFixedSpeed { percent, until } => match (percent.map(f64::round), until) {
            (Some(p), _) if !(1.0..=100.0).contains(&p) => Ack::failed("percent must be 1 to 100, or null for off"),
            (_, FixedUntil::Seconds(s)) if !(s > 0.0 && s <= 86_400.0) => {
                Ack::failed("seconds must be more than 0 and at most a day")
            }
            (p, until) => change_override(shared, Change::Fixed(p.map(|p| p as u8), until)),
        },
        Request::SetFansStopped { enabled } => change_override(shared, Change::Stop(Some(enabled))),
        Request::ToggleFansStopped => change_override(shared, Change::Stop(None)),
        Request::Identify { control } => {
            if shared.change(|engine| engine.identify(&control, 5.0)) {
                Ack::done()
            } else {
                Ack::failed("no such fan")
            }
        }
        Request::SetAutostart { enabled } => set_autostart(shared, enabled),
        Request::Shutdown => {
            shared.stop("a client asked for it");
            Ack::done()
        }
    };
    text(&ack)
}

enum Change {
    Fixed(Option<u8>, FixedUntil),
    /// None flips it.
    Stop(Option<bool>),
}

/// Change an override. The answer carries the state that resulted: one
/// override replaces the other, and the stop guard can refuse a stop or a
/// slow fixed speed.
fn change_override(shared: &Shared, change: Change) -> Ack {
    let (what, trip, state) = shared.change(|engine| {
        let what = match change {
            Change::Fixed(percent, until) => {
                engine.set_fixed_speed_until(percent, until);
                match (percent, until) {
                    (None, _) => "fixed speed off".to_string(),
                    (Some(p), FixedUntil::Off) => format!("fixed speed {p}%"),
                    (Some(p), FixedUntil::Cool) => format!("fixed speed {p}% until everything is cool"),
                    (Some(p), FixedUntil::Seconds(s)) => format!("fixed speed {p}% for {}", journal::minutes(s)),
                }
            }
            Change::Stop(on) => {
                // Decided under the lock, so two quick clicks are two changes.
                let on = on.unwrap_or(!engine.fans_stopped());
                engine.set_fans_stopped(on);
                if on { "fans stopped by hand".into() } else { "fan stop off".into() }
            }
        };
        let state = Overrides {
            fixed_speed: engine.fixed_speed(),
            fixed_until: engine.fixed_until(),
            fans_stopped: engine.fans_stopped(),
        };
        (what, engine.take_guard_trip(), state)
    });
    shared.event(Kind::User, what);
    if let Some(trip) = trip {
        shared.event(Kind::Guard, guard_message(&trip));
    }
    Ack { overrides: Some(state), ..Ack::done() }
}

/// The journal's words for an override that the stop guard ended or refused.
pub fn guard_message(trip: &GuardTrip) -> String {
    format!("{} ended: {} reached {:.1}° (stop guard)", trip.what, trip.channel, trip.temp_c)
}

#[cfg(windows)]
fn set_autostart(shared: &Shared, enabled: bool) -> Ack {
    let result = if enabled { crate::autostart::install() } else { crate::autostart::uninstall() };
    if let Err(e) = result {
        return Ack::failed(e.to_string());
    }
    shared.event(Kind::User, format!("start with Windows {}", if enabled { "on" } else { "off" }));
    // Look again now, so that this answer and the next inventory agree.
    let now = crate::shared::AutostartCache::checked(crate::autostart::installed());
    let ack = Ack { autostart: Some(now.installed), ..Ack::done() };
    *shared.autostart.lock().unwrap() = now;
    ack
}

#[cfg(not(windows))]
fn set_autostart(_: &Shared, _: bool) -> Ack {
    Ack::failed("only Windows has this switch; on Linux, enable a systemd service")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::Backend;
    use crate::record::Record;
    use crate::shared::AutostartCache;
    use fan_core::history::HistorySample;
    use fan_core::{FanEngine, SimulatedBackend};
    use serde_json::Value;

    struct Daemon {
        shared: Shared,
        dir: std::path::PathBuf,
    }

    impl Drop for Daemon {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn daemon(name: &str) -> Daemon {
        let dir = std::env::temp_dir().join(format!("fan-curves-ipc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut p = Profile::mac_book_like();
        p.channels[0].sensor_ids = vec!["sim/cpu".into()];
        p.channels[0].control_ids = vec!["sim/fan/cpu".into()];
        let engine = FanEngine::new(Backend::Sim(Box::new(SimulatedBackend::new())), p.clone());
        // A fresh autostart state, so that no test asks Windows for it.
        let autostart = AutostartCache::checked(false);
        let shared = Shared::new(engine, Record::open(&dir), dir.join("profile.json"), false, autostart, p);
        Daemon { shared, dir }
    }

    impl Daemon {
        fn ask(&self, request: &str) -> Value {
            serde_json::from_str(&respond(request, &self.shared)).unwrap()
        }

        fn journal(&self) -> Vec<String> {
            let record = self.shared.record.lock().unwrap();
            record.journal().since(0).into_iter().map(|(_, e)| e.text).collect()
        }
    }

    #[test]
    fn commands_that_read_do_not_wait_for_the_engine() {
        let d = daemon("read");
        // A tick in progress holds the engine while the chip works.
        let _tick = d.shared.engine.lock().unwrap();
        for cmd in ["ping", "status", "profile", "inventory", "recent", "journal"] {
            assert_eq!(d.ask(&format!(r#"{{"cmd":"{cmd}"}}"#))["ok"], true, "{cmd}");
        }
        let i = d.ask(r#"{"cmd":"inventory"}"#);
        assert_eq!(i["sensors"][0]["role"], "cpu_die");
        assert_eq!(i["controls"][0]["tach_floor_rpm"], 293.0);
    }

    #[test]
    fn commands_show_at_once_and_reach_the_journal() {
        let d = daemon("show");
        assert_eq!(d.ask(r#"{"cmd":"status"}"#)["applying"], false);
        d.ask(r#"{"cmd":"apply"}"#);
        let status = d.ask(r#"{"cmd":"status"}"#);
        assert_eq!(status["applying"], true);
        assert_eq!(status["journal"], 1);
        assert_eq!(d.ask(r#"{"cmd":"journal","after":0}"#)["events"][0][1]["text"], "running: the curves drive the fans");
        d.ask(r#"{"cmd":"pause"}"#);
        assert_eq!(d.ask(r#"{"cmd":"status"}"#)["applying"], false);
    }

    #[test]
    fn an_edit_is_saved_once_it_has_settled_and_told_in_words() {
        let d = daemon("edit");
        let mut p: Profile = serde_json::from_value(d.ask(r#"{"cmd":"profile"}"#)["profile"].clone()).unwrap();
        for seconds in [80.0, 75.0, 70.0] {
            p.channels[0].averaging_seconds = seconds;
            let request = text(&Request::UpdateProfile { profile: Box::new(p.clone()) });
            assert_eq!(d.ask(&request)["ok"], true);
        }
        assert_eq!(d.ask(r#"{"cmd":"status"}"#)["profile_revision"], 3);
        d.shared.save_if_due(false);
        assert!(!d.dir.join("profile.json").exists(), "the hand is still on the slider");
        d.shared.save_if_due(true);
        assert_eq!(Profile::load(&d.dir.join("profile.json")).profile.channels[0].averaging_seconds, 70.0);
        assert_eq!(d.journal(), ["CPU cooler: averaging 90 s → 70 s"], "one line for the three steps");
        d.ask(r#"{"cmd":"preset","name":"performance"}"#);
        d.shared.save_if_due(true);
        assert_eq!(d.journal()[1], "preset: Performance");
        assert_eq!(d.ask(r#"{"cmd":"status"}"#)["profile_name"], "Performance");
        assert_eq!(d.ask(r#"{"cmd":"preset","name":"loud"}"#)["ok"], false);
    }

    #[test]
    fn overrides_replace_each_other_and_end_with_a_pause() {
        let d = daemon("over");
        let state = |v: Value| (v["fixed_speed"].clone(), v["fans_stopped"].clone());
        let status = || d.ask(r#"{"cmd":"status"}"#);
        assert_eq!(state(status()), (json!(null), json!(false)));
        assert_eq!(state(d.ask(r#"{"cmd":"set_fixed_speed","percent":44.6}"#)), (json!(45), json!(false)));
        assert_eq!(state(d.ask(r#"{"cmd":"set_fixed_speed","percent":100,"until":"cool"}"#)), (json!(100), json!(false)));
        assert_eq!(status()["fixed_until"], "cool");
        assert_eq!(state(d.ask(r#"{"cmd":"toggle_fans_stopped"}"#)), (json!(null), json!(true)));
        assert_eq!(state(d.ask(r#"{"cmd":"toggle_fans_stopped"}"#)), (json!(null), json!(false)));
        assert_eq!(state(d.ask(r#"{"cmd":"set_fans_stopped","enabled":true}"#)), (json!(null), json!(true)));
        assert_eq!(state(d.ask(r#"{"cmd":"set_fixed_speed","percent":60}"#)), (json!(60), json!(false)));
        assert_eq!(state(d.ask(r#"{"cmd":"set_fixed_speed"}"#)), (json!(null), json!(false)));
        d.ask(r#"{"cmd":"set_fixed_speed","percent":60}"#);
        d.ask(r#"{"cmd":"pause"}"#);
        assert_eq!(state(status()), (json!(null), json!(false)));
        for bad in [r#""percent":0"#, r#""percent":101"#, r#""percent":50,"until":{"seconds":0}"#] {
            assert_eq!(d.ask(&format!(r#"{{"cmd":"set_fixed_speed",{bad}}}"#))["ok"], false, "{bad}");
        }
    }

    #[test]
    fn a_client_can_wait_for_the_next_state() {
        let d = daemon("wait");
        let first = d.shared.status(None).tick;
        std::thread::scope(|s| {
            let waiting = s.spawn(|| d.shared.status(Some(first)).tick);
            std::thread::sleep(std::time::Duration::from_millis(50));
            assert!(!waiting.is_finished());
            d.shared.change(|e| e.apply());
            assert!(waiting.join().unwrap() > first);
        });
    }

    #[test]
    fn the_last_minutes_come_over_the_socket() {
        let d = daemon("recent");
        for t in 0..5 {
            let mut engine = d.shared.engine.lock().unwrap();
            let statuses = engine.tick(f64::from(t));
            d.shared.record.lock().unwrap().tick(1000.0 + f64::from(t), engine.backend(), &statuses);
        }
        let r = d.ask(r#"{"cmd":"recent","from":1002.0}"#);
        assert_eq!(r["times"], json!([1002.0, 1003.0, 1004.0]));
        let columns: Vec<String> = serde_json::from_value(r["columns"].clone()).unwrap();
        for name in ["t|sim/cpu", "r|sim/fan/cpu", "ch|0|avg", "ch|1|why", "c|cpu"] {
            assert!(columns.iter().any(|c| c == name), "{name}");
        }
        let at = columns.iter().position(|c| c == "ch|1|raw").unwrap();
        assert_eq!(r["values"][at], json!([null, null, null]), "a channel without a sensor");
    }

    #[test]
    fn identify_knows_only_real_fans() {
        let d = daemon("identify");
        assert_eq!(d.ask(r#"{"cmd":"identify","control":"sim/fan/case2"}"#)["ok"], true);
        assert_eq!(d.ask(r#"{"cmd":"identify","control":"nothing"}"#)["ok"], false);
    }

    #[test]
    fn the_window_of_version_0_4_still_gets_its_history() {
        let d = daemon("legacy");
        let status = |avg: f64| {
            let mut s = d.shared.engine.lock().unwrap().tick(0.0).remove(0);
            s.effective_temp = avg;
            s
        };
        for i in 0..5 {
            let avg = if i == 2 { f64::NAN } else { 40.0 };
            legacy::record(&d.shared, 100.0 + f64::from(i), &[status(avg)], (Some(4.5), None));
        }
        assert_eq!(d.ask(r#"{"cmd":"status"}"#)["history"], json!([{ "first": 0, "total": 5 }]));
        let r = d.ask(r#"{"cmd":"history","channel":0,"start":1,"count":2}"#);
        assert_eq!((r["start"].clone(), r["samples"].as_array().unwrap().len()), (json!(1), 2));
        assert_eq!(r["samples"][1][1], Value::Null);
        assert_eq!(r["samples"][0][4], 4.5);
        assert_eq!(d.ask(r#"{"cmd":"history","channel":9}"#)["ok"], false);
        let _ = HistorySample { wall: 0.0, avg: 0.0, raw: None, out: 0.0, cpu_ghz: None, gpu_ghz: None };
    }

    #[test]
    fn nonsense_gets_an_answer_and_not_a_crash() {
        let d = daemon("nonsense");
        for line in ["", "{", "[]", r#"{"cmd":"explode"}"#, "\u{0}"] {
            assert_eq!(d.ask(line)["ok"], false, "{line:?}");
        }
    }
}
