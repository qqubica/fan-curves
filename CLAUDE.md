# fan-curves — fan control with a MacBook-like default

Drives motherboard fan headers and NVIDIA GPU fans the way a MacBook manages
its fans: fully stopped at idle, no reaction to short temperature spikes, a
smooth ramp only under sustained load. Written in Rust: a headless daemon that
owns the hardware, a tray launcher, and an on-demand egui UI. Built for Kuba's
2026 PC (ASRock X870 Steel Legend WiFi, 9950X3D, NH-D15, 4× Noctua NF-A14 in a
Phanteks P600S, RTX 5080); Windows is the verified platform, Linux (hwmon)
compiles but has never run on real hardware.

Temperature-only: every channel follows its temperature staircase through the
response filter, full stop.

History, journals and the documentation of removed parts live in
`docs/history.md`. The original WPF/.NET app was removed; its last tree is tag
`v0.3.1`. Do not reintroduce compatibility shims for it or for older daemons.

This file holds only what every session needs. The details are in the `CLAUDE.md` of the folder that they are about, and Claude
Code loads that file when you read a file there. If you work in another way, read it yourself before you change the folder.

| Folder | Its `CLAUDE.md` has |
| --- | --- |
| `crates/fan-core` | the behaviour contract of the engine (curve, filter, probe, kick, overrides, presets, auto-assign), the reference traces, the profile, Linux hwmon |
| `crates/fan-daemon` | flags, IPC, locks, history, clocks, telemetry; PawnIO, NCT6686D, CPU temperatures, NVML |
| `crates/fan-ui` | window, design language, layout, curve editing, undo, history strip, egui gotchas |
| `crates/fan-tray` | what the tray does and why it is not elevated |
| `windows` | install, update without elevation, logon tasks, crash restart, PawnIO install |

Write a new rule in the file of its folder. It goes here only when it holds for the whole project.

## Repo

- **Public GitHub repo `qqubica/fan-curves`** (MIT), a nested repo; the workspace
  folder around it is not a git repository. No PRs, push straight to main. CLAUDE.md and
  `docs/` are published — keep them accurate, nothing secret in them.
- Commits carry no `Co-Authored-By` / `Claude-Session` trailers.
- `AGENTS.md` only points here. Project instructions live in this file and in the
  `CLAUDE.md` of each folder; reusable lessons go in `docs/lessons/`, one per file with a one-line summary
  first. Do not duplicate one in the other.
- Releases so far (v0.1.0–v0.3.1) are WPF builds. The Rust app is installed
  from source with `windows/install.ps1`; there is no packaged Rust release
  yet. Workspace version is in `Cargo.toml` (`[workspace.package]`).
  `gh release create` makes the tag remotely — run `git fetch --tags` after.

## Layout

- `crates/fan-core` — the engine, no platform code except the Linux backend:
  `curve` (staircase), `filter` (the MacBook feel), `kick`, `probe`, `profile`,
  `engine` (the tick), `backend` (hardware trait), `sim` (thermal-plant
  simulation), `hwmon` (Linux sysfs backend), `history` (two-tier strip
  history), `icon` (the app mark as pixels, shared by UI, tray and daemon, plus the
  `.res` encoder that the `build.rs` of all three programs includes by path to
  embed it as the executables' icon; MSVC links a `.res` directly, no `rc.exe`).
- `crates/fan-daemon` — the resident process: tick loop, IPC server, telemetry
  log, autostart, and the Windows backends (`pawnio` + `nct6686` for the
  motherboard, `nvml` for NVIDIA GPU fans).
- `crates/fan-tray` — Windows tray launcher (hand-rolled `Shell_NotifyIcon`).
- `crates/fan-ui` — on-demand egui UI over the IPC socket.
- `windows/` — `install.ps1`, and the two files it copies beside the binaries:
  `register-autostart.ps1` (creates the logon tasks) and `start-daemon.vbs`
  (hidden launcher + crash restart).
- `docs/` — `history.md`, `lessons/`, `this-pc.md` (Kuba's hardware, open faults),
  README screenshot.

## Build, test, run

```
cargo test --workspace                       # unit tests + reference traces
cargo clippy --workspace --all-targets       # keep at zero warnings
cargo check -p fan-core -p fan-daemon --target x86_64-unknown-linux-gnu
cargo run --release -p fan-ui -- --sim       # full UI on simulated hardware
cargo run -p fan-daemon -- --sim --ticks 10  # headless simulation
```

- **Simulation is explicit and isolated**: `fan-ui --sim` picks its own socket
  (`fan-curves-sim-<pid>.sock`) and spawns a sibling `fan-daemon --sim`. A
  simulation runs the built-in default profile and saves nothing unless
  `--profile <path>` names a file of its own; its logs get `-sim` names. A
  production UI never spawns a simulator — it waits for the hardware daemon.
- **Running a second stack beside the live one**: set `FAN_CURVES_SOCKET` for
  the daemon and UI. The socket name lives in one place,
  `fan_core::ipc_socket_name()`; binding it is the daemon's single-instance
  lock, and the UI's own lock is `<socket>.ui`.
- Screenshot the UI without stealing focus with `PrintWindow(hwnd, hdc, 2)`
  (`PW_RENDERFULLCONTENT`). README screenshot: `fan-ui --sim`, wait a few
  minutes for history, capture to `docs/screenshot.png`.
- PowerShell 5.1 strips the quotes from JSON arguments; use bare command
  words (`fan-daemon --send status`) or run from Bash.

## Rules that hold everywhere

- **Never run two controllers on the same headers**: the last writer wins. This includes a `--selftest-write` or
  `--selftest-gpu` beside a daemon that owns the fans.
- **Every exit path gives the fans back** (firmware or driver control). `panic` stays "unwind" in the release profile for this.
- **A failing reference trace means that control behaviour changed.** Update the trace only when the change is intended, say so
  in the commit, and never loosen the comparison.
- **Do not rename a profile field or change a sensor or control id.** There is no migration: the saved setting or assignment is lost.
- **No file write per tick, and no engine lock in a read-only IPC command.**
- Production binaries never run from the checkout or a worktree. Deploy with `windows/install.ps1` only.

## This machine

Details, measurements and the open faults: `docs/this-pc.md`. Read it before you look for a fan or temperature fault.

- Preserve Kuba's curves and header assignments in every deployment.
- The CPU cooler channel drives `control/0` and `control/1` (the second fan sits on the board's "Pump Fan" header, a manual
  assignment). Its sensor is the board's CPU temperature, not the hotter Tctl.
- BIOS: every fan header is explicitly on PWM, never Auto, and no chassis setting has a fan-stop, 0 % or "silent" region. Suspect
  the BIOS first when a fan stalls at a low duty.
- `System Fan #1` (`control/2`) often reads 0 rpm at 20 %. The cause is not known. Do not add a start boost before it is.
- The LED of the GPU has no software switch. Do not add a toggle for it, and never write to the I2C bus of the card on a guess
  (VRM controllers sit on it).
- The GPU driver is unstable on this PC (bugcheck 0x116 on 2026-11-13), and an NVML fault can take the daemon down.
