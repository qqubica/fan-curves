//! IPC endpoint for the on-demand UI (and CLI): a local socket — named pipe on
//! Windows, Unix socket elsewhere — speaking line-delimited JSON. One request
//! line in, one response line out; connections may pipeline.
//!
//! Commands (read-only ones answer from the published view and never wait for
//! a tick — see [`Shared::view`]):
//!   {"cmd":"ping"}                     → version, backend, simulated
//!   {"cmd":"status"}                   → applying, fixed_speed, fans_stopped, profile name, the latest tick's
//!                                        channel statuses, and per-channel history {first,total}
//!                                        so a client knows how far behind its mirror is
//!   {"cmd":"profile"}                  → the full profile (same schema as profile.json)
//!   {"cmd":"inventory"}                → every sensor and control with its live reading,
//!                                        plus backend, config path and autostart state
//!   {"cmd":"history","channel":N,"start":S,"count":C} → up to C samples from absolute
//!                                        index S (clamped to what is retained; the reply
//!                                        says where the samples really start); a row is
//!                                        [wall, avg|null, raw|null, out%, cpu load%|null, gpu load%|null]
//!   {"cmd":"clear_history"}            → wipe every channel's recorded history
//!   {"cmd":"update_profile","profile":…} → apply edited settings in place and save
//!   {"cmd":"preset","name":"quiet"|"performance"} → adopt tuning, keep assignments
//!   {"cmd":"apply"} / {"cmd":"pause"}  → start/stop writing PWM (pause = BIOS control)
//!   {"cmd":"set_fixed_speed","percent":1..100|null} → temporary fixed-speed override
//!                                        (null = off; 100 = every discovered control;
//!                                        below 100 only owned fans, ends itself at the stop guard)
//!   {"cmd":"set_fans_stopped","enabled":true|false} → temporary 0% override of every
//!                                        fan a channel owns (ends itself at the stop guard)
//!   {"cmd":"toggle_fans_stopped"}      → atomically flip the temporary stop
//!   (the override commands reply with the actual fixed_speed (null = off) and fans_stopped)
//!   {"cmd":"set_autostart","enabled":true|false} → register/remove the logon tasks
//!   {"cmd":"shutdown"}                 → hand the headers back and exit
//!
//! Binding the socket also serves as the single-instance check: a second daemon
//! fails to create the listener and exits.

use std::io::{BufRead, BufReader, BufWriter, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use interprocess::local_socket::traits::{ListenerExt as _, Stream as _};
use interprocess::local_socket::{
    GenericNamespaced, Listener, ListenerOptions, Stream, ToNsName,
};
use serde::Deserialize;
use serde_json::json;

use fan_core::backend::SensorKind;
use fan_core::history::ChannelHistory;
use fan_core::{ChannelStatus, FanEngine, GuardTrip, HardwareBackend as _, Profile};

use crate::telemetry::TelemetryLog;
use crate::Backend;

/// The most samples one `history` reply will carry (~110 KB of JSON); a
/// backfilling client loops until it has caught up.
const HISTORY_CHUNK: usize = 4096;

/// How old the cached start-with-Windows state may get before an inventory
/// request triggers a background re-check.
#[cfg(windows)]
const AUTOSTART_TTL: std::time::Duration = std::time::Duration::from_secs(30);

/// Everything the tick loop and the IPC handlers share.
///
/// Lock order: `engine` before `view`. Read-only commands take `view` (and
/// `latest`/`history`) and never `engine`.
pub struct Shared {
    pub engine: Mutex<FanEngine<Backend>>,
    /// What the read-only commands answer from, republished after every tick
    /// and every command that changes the engine. A tick holds the engine lock
    /// through the header writes (two 50 ms EC handshake waits per header, so
    /// ~600 ms on this board), and a `status` that waited for it took most of
    /// a second; a UI opening paid that several times over before it could
    /// show anything.
    pub view: Mutex<View>,
    /// Start-with-Windows state. Checking it spawns `schtasks`, far too slow
    /// for the UI's once-a-second inventory poll, so replies use this copy.
    pub autostart: Arc<Mutex<AutostartCache>>,
    pub latest: Mutex<Vec<ChannelStatus>>,
    /// Per-channel strip history, recorded every tick. The daemon is the only
    /// resident process, so this is the only place a sample can survive while
    /// no UI window is open — the UI backfills its mirror from here on connect
    /// instead of starting the strip from scratch.
    pub history: Mutex<Vec<ChannelHistory>>,
    pub telemetry: Mutex<TelemetryLog>,
    pub profile_path: std::path::PathBuf,
    pub read_only: bool,
    /// Set by Ctrl+C or the `shutdown` command; the tick loop exits on it and
    /// hands the headers back to the BIOS.
    pub stop: AtomicBool,
}

impl Shared {
    pub fn new(
        engine: FanEngine<Backend>,
        telemetry: TelemetryLog,
        profile_path: std::path::PathBuf,
        read_only: bool,
        autostart: AutostartCache,
    ) -> Self {
        Self {
            view: Mutex::new(View::of(&engine)),
            engine: Mutex::new(engine),
            autostart: Arc::new(Mutex::new(autostart)),
            latest: Mutex::new(Vec::new()),
            history: Mutex::new(Vec::new()),
            telemetry: Mutex::new(telemetry),
            profile_path,
            read_only,
            stop: AtomicBool::new(false),
        }
    }

    /// Refresh the read-only view. Call with the engine lock held, after
    /// anything that changed the engine.
    pub fn publish(&self, engine: &FanEngine<Backend>) {
        *self.view.lock().unwrap() = View::of(engine);
    }
}

/// Engine state as of the last tick or command (see [`Shared::view`]).
pub struct View {
    simulated: bool,
    backend: String,
    applying: bool,
    fixed_speed: Option<u8>,
    fans_stopped: bool,
    profile: Profile,
    sensors: Vec<serde_json::Value>,
    controls: Vec<serde_json::Value>,
}

impl View {
    fn of(engine: &FanEngine<Backend>) -> Self {
        let hw = engine.backend();
        // Readings come from the backend's last update, so a copy taken right
        // after the tick is exactly as fresh as asking the backend later.
        let sensors = hw
            .sensors()
            .iter()
            .map(|s| {
                json!({
                    "id": s.id,
                    "name": s.name,
                    "kind": match s.kind { SensorKind::Temp => "temp", SensorKind::Rpm => "rpm" },
                    "value": hw.read_value(&s.id),
                })
            })
            .collect();
        let controls = hw
            .controls()
            .iter()
            .map(|c| json!({ "id": c.id, "name": c.name, "rpm": hw.read_control_rpm(&c.id) }))
            .collect();
        Self {
            simulated: hw.is_simulated(),
            backend: hw.description().to_string(),
            applying: engine.applying(),
            fixed_speed: engine.fixed_speed(),
            fans_stopped: engine.fans_stopped(),
            profile: engine.profile().clone(),
            sensors,
            controls,
        }
    }
}

/// Autostart exists on Windows only; elsewhere this stays "not installed".
#[derive(Default)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct AutostartCache {
    /// The start-with-Windows tasks are registered.
    pub installed: bool,
    checked: Option<Instant>,
    refreshing: bool,
}

impl AutostartCache {
    pub fn checked(installed: bool) -> Self {
        Self { installed, checked: Some(Instant::now()), refreshing: false }
    }
}

/// Re-check the task state on a background thread when the cached copy is
/// stale. The request that noticed keeps the old answer; the next poll gets
/// the new one.
fn refresh_autostart_if_stale(cache: &Arc<Mutex<AutostartCache>>) {
    #[cfg(windows)]
    {
        let mut c = cache.lock().unwrap();
        let fresh = c.checked.is_some_and(|t| t.elapsed() < AUTOSTART_TTL);
        if fresh || c.refreshing {
            return;
        }
        c.refreshing = true;
        drop(c);
        let cache = Arc::clone(cache);
        std::thread::spawn(move || {
            let installed = crate::autostart::installed();
            *cache.lock().unwrap() = AutostartCache::checked(installed);
        });
    }
    #[cfg(not(windows))]
    let _ = cache;
}

/// The daemon runs ELEVATED (Super I/O access needs it) while the UI is a
/// normal user process, and a named pipe created by a high-integrity process
/// gets a default DACL a medium-integrity client cannot open — the UI would
/// see nothing but "access denied". So on Windows the pipe is created with an
/// explicit descriptor granting the interactive user full access:
///   D:(A;;GA;;;IU)  — allow, generic-all, Interactive Users
/// Interactive (rather than Everyone) keeps it to whoever is logged in at the
/// console; a service account or remote session cannot command the fans.
#[cfg(windows)]
fn listener_options<'a>(name: interprocess::local_socket::Name<'a>) -> ListenerOptions<'a> {
    use interprocess::os::windows::local_socket::ListenerOptionsExt;
    use interprocess::os::windows::security_descriptor::SecurityDescriptor;

    let opts = ListenerOptions::new().name(name);
    let sddl = widestring::U16CString::from_str("D:(A;;GA;;;IU)").expect("static SDDL");
    match SecurityDescriptor::deserialize(&sddl) {
        Ok(sd) => opts.security_descriptor(sd),
        // Without it the daemon still runs; only a non-elevated UI is locked out.
        Err(e) => {
            eprintln!("could not build the pipe security descriptor ({e}); \
                       a non-elevated UI will not be able to connect");
            opts
        }
    }
}

#[cfg(not(windows))]
fn listener_options<'a>(name: interprocess::local_socket::Name<'a>) -> ListenerOptions<'a> {
    ListenerOptions::new().name(name)
}

pub fn bind() -> std::io::Result<Listener> {
    let name = fan_core::ipc_socket_name().to_ns_name::<GenericNamespaced>()?;
    listener_options(name).create_sync()
}

pub fn serve(listener: Listener, shared: Arc<Shared>) {
    for conn in listener.incoming() {
        let Ok(conn) = conn else { continue };
        let shared = Arc::clone(&shared);
        std::thread::spawn(move || {
            let _ = handle(conn, &shared); // a dropped connection is not an error
        });
    }
}

fn handle(conn: Stream, shared: &Shared) -> std::io::Result<()> {
    let (recv, send) = conn.split();
    let mut reader = BufReader::new(recv);
    let mut writer = BufWriter::new(send);
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let response = respond(&line, shared);
        writer.write_all(response.to_string().as_bytes())?;
        writer.write_all(b"\n")?;
        writer.flush()?;
    }
}

#[derive(Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum Request {
    Ping,
    Status,
    Profile,
    /// Apply an edited profile IN PLACE — the settings fingerprint picks the
    /// change up next tick and instant-applies it. Engine state (averaging
    /// windows, kick/probe clocks) is kept, so a knob tweak is not a
    /// measurement reset.
    UpdateProfile { profile: Box<Profile> },
    /// Everything the SOURCES panel needs: each sensor/control with its live
    /// reading, so rows can lead with the temp/rpm.
    Inventory,
    /// A range of recorded strip samples, addressed by ABSOLUTE sample index
    /// (the same indices a scrolled viewport anchors on — they never rewind).
    History { channel: usize, start: usize, count: usize },
    /// Wipe the recorded history on every channel (the strip's CLEAR).
    ClearHistory,
    Preset { name: String },
    Apply,
    Pause,
    /// `percent` null or missing turns the fixed speed off.
    SetFixedSpeed {
        #[serde(default)]
        percent: Option<f64>,
    },
    SetFansStopped { enabled: bool },
    ToggleFansStopped,
    Shutdown,
    /// Register/remove the start-with-Windows tasks. The daemon already runs
    /// elevated, so the UI can ask for this without elevating itself.
    SetAutostart { enabled: bool },
}

fn respond(line: &str, shared: &Shared) -> serde_json::Value {
    let request = match serde_json::from_str::<Request>(line) {
        Ok(r) => r,
        Err(e) => return json!({ "ok": false, "error": format!("bad request: {e}") }),
    };
    match request {
        Request::Ping => {
            let view = shared.view.lock().unwrap();
            json!({
                "ok": true,
                "version": env!("CARGO_PKG_VERSION"),
                "simulated": view.simulated,
                "backend": view.backend,
            })
        }
        Request::Status => {
            let view = shared.view.lock().unwrap();
            let latest = shared.latest.lock().unwrap();
            // Per-channel retention bounds, so a mirroring client can tell how
            // far behind it is and fetch exactly the missing range.
            let history: Vec<_> = shared
                .history
                .lock()
                .unwrap()
                .iter()
                .map(|h| json!({ "first": h.first_available(), "total": h.total() }))
                .collect();
            json!({
                "ok": true,
                "applying": view.applying,
                "fixed_speed": view.fixed_speed,
                "fans_stopped": view.fans_stopped,
                "profile_name": view.profile.name,
                "channels": *latest,
                "history": history,
            })
        }
        Request::History { channel, start, count } => {
            let mut history = shared.history.lock().unwrap();
            let Some(h) = history.get_mut(channel) else {
                return json!({ "ok": false, "error": format!("no channel {channel}") });
            };
            let (start, samples) = h.read(start, count.min(HISTORY_CHUNK));
            // Compact rows, not objects: a 24 h backfill is ~86k samples and
            // the field names would triple the bytes on the pipe.
            let rows: Vec<_> = samples
                .iter()
                .map(|s| {
                    json!([
                        s.wall,
                        if s.avg.is_nan() { serde_json::Value::Null } else { json!(s.avg) },
                        s.raw,
                        s.out,
                        s.cpu_load,
                        s.gpu_load,
                    ])
                })
                .collect();
            json!({
                "ok": true,
                "start": start,
                "first": h.first_available(),
                "total": h.total(),
                "samples": rows,
            })
        }
        Request::ClearHistory => {
            for h in shared.history.lock().unwrap().iter_mut() {
                h.clear();
            }
            shared.telemetry.lock().unwrap().event("history cleared via IPC");
            json!({ "ok": true })
        }
        Request::Profile => {
            let view = shared.view.lock().unwrap();
            json!({ "ok": true, "read_only": shared.read_only, "profile": view.profile })
        }
        Request::UpdateProfile { profile } => {
            if profile.channels.is_empty() {
                return json!({ "ok": false, "error": "profile has no channels" });
            }
            let mut engine = shared.engine.lock().unwrap();
            engine.apply_settings(&profile);
            shared.publish(&engine);
            let saved = save_if_allowed(shared, engine.profile());
            json!({ "ok": true, "saved": saved })
        }
        Request::Inventory => {
            refresh_autostart_if_stale(&shared.autostart);
            let autostart = shared.autostart.lock().unwrap().installed;
            let view = shared.view.lock().unwrap();
            json!({
                "ok": true,
                "backend": view.backend,
                "simulated": view.simulated,
                "config_path": shared.profile_path.to_string_lossy(),
                "read_only": shared.read_only,
                "autostart": autostart,
                "sensors": view.sensors,
                "controls": view.controls,
            })
        }
        Request::Preset { name } => {
            let preset = match name.as_str() {
                "quiet" => Profile::mac_book_like(),
                "performance" => Profile::performance(),
                other => return json!({ "ok": false, "error": format!("unknown preset: {other}") }),
            };
            let mut engine = shared.engine.lock().unwrap();
            engine.profile_mut().adopt_tuning(&preset);
            shared.publish(&engine);
            // The changed settings fingerprint instant-applies on the next tick.
            let saved = save_if_allowed(shared, engine.profile());
            shared.telemetry.lock().unwrap().event(&format!("preset adopted via IPC: {}", preset.name));
            json!({ "ok": true, "profile_name": engine.profile().name, "saved": saved })
        }
        Request::Apply => {
            let mut engine = shared.engine.lock().unwrap();
            engine.apply();
            shared.publish(&engine);
            drop(engine);
            shared.telemetry.lock().unwrap().event("apply via IPC");
            json!({ "ok": true })
        }
        Request::Pause => {
            let mut engine = shared.engine.lock().unwrap();
            engine.stop_applying();
            shared.publish(&engine);
            drop(engine);
            shared.telemetry.lock().unwrap().event("paused via IPC (headers to BIOS)");
            json!({ "ok": true })
        }
        Request::SetFixedSpeed { percent: None } => set_override(shared, OverrideChange::Fixed(None)),
        Request::SetFixedSpeed { percent: Some(p) } => {
            let p = p.round();
            if !(1.0..=100.0).contains(&p) {
                return json!({ "ok": false, "error": "percent must be 1 to 100, or null for off" });
            }
            set_override(shared, OverrideChange::Fixed(Some(p as u8)))
        }
        Request::SetFansStopped { enabled } => set_override(shared, OverrideChange::Stop(Some(enabled))),
        Request::ToggleFansStopped => set_override(shared, OverrideChange::Stop(None)),
        Request::SetAutostart { enabled } => {
            #[cfg(windows)]
            {
                let r = if enabled {
                    crate::autostart::install()
                } else {
                    crate::autostart::uninstall()
                };
                match r {
                    Ok(()) => {
                        shared.telemetry.lock().unwrap().event(&format!(
                            "autostart {} via IPC",
                            if enabled { "enabled" } else { "disabled" }
                        ));
                        // Re-check now, so this reply and the next inventory
                        // both show the new state.
                        let cache = AutostartCache::checked(crate::autostart::installed());
                        let reply = json!({ "ok": true, "autostart": cache.installed });
                        *shared.autostart.lock().unwrap() = cache;
                        reply
                    }
                    Err(e) => json!({ "ok": false, "error": e.to_string() }),
                }
            }
            #[cfg(not(windows))]
            {
                let _ = enabled;
                json!({ "ok": false, "error": "autostart is Windows-only for now" })
            }
        }
        Request::Shutdown => {
            shared.telemetry.lock().unwrap().event("shutdown requested via IPC");
            shared.stop.store(true, Ordering::SeqCst);
            json!({ "ok": true, "stopping": true })
        }
    }
}

#[derive(Clone, Copy)]
enum OverrideChange {
    /// `Some(percent)` sets the fixed speed, `None` turns it off.
    Fixed(Option<u8>),
    /// On (`Some(true)`), off (`Some(false)`), or flip (`None`).
    Stop(Option<bool>),
}

/// Change an override. A stop flip is decided under the engine lock, so rapid
/// toggles cannot act on a stale state. The reply carries the engine's ACTUAL
/// state: one override replaces the other, and the stop guard can refuse a
/// stop or a slow fixed speed.
fn set_override(shared: &Shared, change: OverrideChange) -> serde_json::Value {
    let mut engine = shared.engine.lock().unwrap();
    let event = match change {
        OverrideChange::Fixed(percent) => {
            engine.set_fixed_speed(percent);
            match percent {
                Some(p) => format!("fixed speed {p}% via IPC"),
                None => "fixed speed disabled via IPC".to_string(),
            }
        }
        OverrideChange::Stop(enabled) => {
            let on = enabled.unwrap_or(!engine.fans_stopped());
            engine.set_fans_stopped(on);
            format!("fan stop {} via IPC", if on { "enabled" } else { "disabled" })
        }
    };
    let (fixed_speed, fans_stopped) = (engine.fixed_speed(), engine.fans_stopped());
    let trip = engine.take_guard_trip();
    shared.publish(&engine);
    drop(engine);
    let mut telemetry = shared.telemetry.lock().unwrap();
    telemetry.event(&event);
    if let Some(trip) = trip {
        telemetry.event(&guard_message(&trip));
    }
    json!({ "ok": true, "fixed_speed": fixed_speed, "fans_stopped": fans_stopped })
}

/// The behavior-log line for an override the stop guard ended or refused.
pub fn guard_message(trip: &GuardTrip) -> String {
    format!("{} ended: {} reached {:.1}°C (stop guard)", trip.what, trip.channel, trip.temp_c)
}

fn save_if_allowed(shared: &Shared, profile: &Profile) -> bool {
    if shared.read_only {
        return false;
    }
    profile.save(&shared.profile_path).is_ok()
}

/// Client side: send one request line, print the one response line (`--send`).
pub fn send(request: &str) -> std::io::Result<String> {
    let name = fan_core::ipc_socket_name().to_ns_name::<GenericNamespaced>()?;
    let conn = Stream::connect(name)?;
    let (recv, send_half) = conn.split();
    let mut writer = BufWriter::new(send_half);
    writer.write_all(request.as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    let mut reply = String::new();
    BufReader::new(recv).read_line(&mut reply)?;
    Ok(reply.trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fan_core::history::HistorySample;
    use fan_core::SimulatedBackend;

    fn test_shared() -> Shared {
        let dir = std::env::temp_dir().join("FanCurvesIpcTest");
        Shared::new(
            FanEngine::new(Backend::Sim(Box::new(SimulatedBackend::new())), Profile::mac_book_like()),
            TelemetryLog::new(dir.clone(), true, 0),
            dir.join("profile.json"),
            true,
            // Fresh, so the inventory test never spawns schtasks.
            AutostartCache::checked(false),
        )
    }

    #[test]
    fn read_commands_do_not_wait_for_the_engine() {
        let s = test_shared();
        // A tick in progress holds the engine lock through the header writes.
        let _tick = s.engine.lock().unwrap();
        for cmd in ["ping", "status", "profile", "inventory"] {
            let r = respond(&format!(r#"{{"cmd":"{cmd}"}}"#), &s);
            assert_eq!(r["ok"], true, "{cmd}");
        }
        let r = respond(r#"{"cmd":"inventory"}"#, &s);
        assert!(!r["sensors"].as_array().unwrap().is_empty());
    }

    #[test]
    fn commands_republish_the_view() {
        let s = test_shared();
        assert_eq!(respond(r#"{"cmd":"status"}"#, &s)["applying"], false);
        respond(r#"{"cmd":"apply"}"#, &s);
        assert_eq!(respond(r#"{"cmd":"status"}"#, &s)["applying"], true);
        respond(r#"{"cmd":"preset","name":"performance"}"#, &s);
        let name = respond(r#"{"cmd":"status"}"#, &s)["profile_name"].clone();
        assert_eq!(respond(r#"{"cmd":"profile"}"#, &s)["profile"]["Name"], name);
        assert_eq!(name, Profile::performance().name.as_str());
    }

    fn sample(i: usize) -> HistorySample {
        HistorySample {
            wall: 1_700_000_000.0 + i as f64,
            avg: 40.0 + (i % 10) as f64 / 10.0,
            raw: Some(41.5),
            out: if i.is_multiple_of(2) { 20.0 } else { 0.0 },
            cpu_load: Some(12.5),
            gpu_load: None,
        }
    }

    #[test]
    fn fixed_speed_status_and_pause_round_trip() {
        let shared = test_shared();
        assert_eq!(respond(r#"{"cmd":"status"}"#, &shared)["fixed_speed"], json!(null));
        assert_eq!(respond(r#"{"cmd":"set_fixed_speed","percent":100}"#, &shared)["fixed_speed"], 100);
        assert_eq!(respond(r#"{"cmd":"status"}"#, &shared)["fixed_speed"], 100);
        assert_eq!(respond(r#"{"cmd":"set_fixed_speed","percent":44.6}"#, &shared)["fixed_speed"], 45);
        assert_eq!(respond(r#"{"cmd":"status"}"#, &shared)["fixed_speed"], 45);
        assert_eq!(respond(r#"{"cmd":"pause"}"#, &shared)["ok"], true);
        assert_eq!(respond(r#"{"cmd":"status"}"#, &shared)["fixed_speed"], json!(null));
    }

    #[test]
    fn fixed_speed_off_and_out_of_range() {
        let shared = test_shared();
        respond(r#"{"cmd":"set_fixed_speed","percent":60}"#, &shared);
        assert_eq!(respond(r#"{"cmd":"set_fixed_speed","percent":null}"#, &shared)["fixed_speed"], json!(null));
        respond(r#"{"cmd":"set_fixed_speed","percent":60}"#, &shared);
        assert_eq!(respond(r#"{"cmd":"set_fixed_speed"}"#, &shared)["fixed_speed"], json!(null));
        for bad in [r#"{"cmd":"set_fixed_speed","percent":0}"#, r#"{"cmd":"set_fixed_speed","percent":101}"#] {
            assert_eq!(respond(bad, &shared)["ok"], false);
        }
        assert_eq!(respond(r#"{"cmd":"status"}"#, &shared)["fixed_speed"], json!(null));
    }

    #[test]
    fn fans_stopped_round_trip_reports_both_overrides() {
        let shared = test_shared();
        assert_eq!(respond(r#"{"cmd":"status"}"#, &shared)["fans_stopped"], false);
        let r = respond(r#"{"cmd":"set_fixed_speed","percent":100}"#, &shared);
        assert_eq!((r["fixed_speed"].clone(), r["fans_stopped"].clone()), (json!(100), json!(false)));
        let r = respond(r#"{"cmd":"toggle_fans_stopped"}"#, &shared);
        assert_eq!((r["fixed_speed"].clone(), r["fans_stopped"].clone()), (json!(null), json!(true)));
        let status = respond(r#"{"cmd":"status"}"#, &shared);
        assert_eq!((status["fixed_speed"].clone(), status["fans_stopped"].clone()), (json!(null), json!(true)));
        assert_eq!(respond(r#"{"cmd":"set_fans_stopped","enabled":false}"#, &shared)["fans_stopped"], false);
        respond(r#"{"cmd":"toggle_fans_stopped"}"#, &shared);
        respond(r#"{"cmd":"pause"}"#, &shared);
        assert_eq!(respond(r#"{"cmd":"status"}"#, &shared)["fans_stopped"], false);
    }

    #[test]
    fn status_history_and_clear_round_trip() {
        let s = test_shared();
        {
            let mut h = s.history.lock().unwrap();
            h.resize_with(2, Default::default);
            for i in 0..5000 {
                h[0].push(sample(i));
            }
            // A gap: channel 0 sample 100 has no readings at all.
            h[1].push(HistorySample {
                wall: 1_700_000_000.0,
                avg: f64::NAN,
                raw: None,
                out: 0.0,
                cpu_load: None,
                gpu_load: None,
            });
        }

        // status carries per-channel retention bounds.
        let r = respond(r#"{"cmd":"status"}"#, &s);
        assert_eq!(r["ok"], true);
        assert_eq!(r["history"][0]["first"], 0);
        assert_eq!(r["history"][0]["total"], 5000);
        assert_eq!(r["history"][1]["total"], 1);

        // Ranged fetch from the spill, exact position, compact rows.
        let r = respond(r#"{"cmd":"history","channel":0,"start":10,"count":50}"#, &s);
        assert_eq!(r["ok"], true);
        assert_eq!(r["start"], 10);
        let rows = r["samples"].as_array().unwrap();
        assert_eq!(rows.len(), 50);
        assert_eq!(rows[0][0].as_f64().unwrap(), 1_700_000_010.0);
        assert!((rows[0][1].as_f64().unwrap() - sample(10).avg).abs() < 0.051);
        assert_eq!(rows[0][3].as_f64().unwrap(), 20.0);
        assert!((rows[0][4].as_f64().unwrap() - 12.5).abs() < 0.051);
        assert!(rows[0][5].is_null());

        // An oversized request is capped at the chunk size, not refused.
        let r = respond(r#"{"cmd":"history","channel":0,"start":0,"count":100000}"#, &s);
        assert_eq!(r["samples"].as_array().unwrap().len(), HISTORY_CHUNK);

        // Missing readings come back as JSON nulls.
        let r = respond(r#"{"cmd":"history","channel":1,"start":0,"count":10}"#, &s);
        let rows = r["samples"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0][1].is_null());
        assert!(rows[0][2].is_null());
        assert!(rows[0][4].is_null() && rows[0][5].is_null());

        // Unknown channel is an error, not a panic.
        let r = respond(r#"{"cmd":"history","channel":9,"start":0,"count":1}"#, &s);
        assert_eq!(r["ok"], false);

        // clear_history moves every channel's floor to its total.
        let r = respond(r#"{"cmd":"clear_history"}"#, &s);
        assert_eq!(r["ok"], true);
        let r = respond(r#"{"cmd":"status"}"#, &s);
        assert_eq!(r["history"][0]["first"], 5000);
        assert_eq!(r["history"][0]["total"], 5000);
        let r = respond(r#"{"cmd":"history","channel":0,"start":0,"count":10}"#, &s);
        assert_eq!(r["start"], 5000);
        assert!(r["samples"].as_array().unwrap().is_empty());
    }
}
