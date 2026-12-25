# fan-curves — fan control with a MacBook-like default

Drives motherboard fan headers and NVIDIA GPU fans the way a MacBook manages
its fans: fully stopped at idle, no reaction to short temperature spikes, a
smooth ramp only under sustained load. Written in Rust: a headless daemon that
owns the hardware, a tray icon, and an on-demand native window. Built for Kuba's
2026 PC (ASRock X870 Steel Legend WiFi, 9950X3D, NH-D15, 4× Noctua NF-A14 in a
Phanteks P600S, RTX 5080); Windows is the verified platform. On Linux (hwmon) the daemon
compiles but has never run on real hardware, and there is no window.

Temperature-only: every channel follows its temperature staircase through the
response filter, full stop.

This is the third generation (1.0). The first was a WPF/.NET app (last tree: tag
`v0.3.1`), the second the Rust port with an egui window (0.4). History, journals and
the documentation of removed parts live in `docs/history.md`. Do not reintroduce
compatibility shims for older versions; the import of the 0.4 logs is the only one.

This file holds only what every session needs. The details are in the `CLAUDE.md` of the folder that they are about, and Claude
Code loads that file when you read a file there. If you work in another way, read it yourself before you change the folder.

| Folder | Its `CLAUDE.md` has |
| --- | --- |
| `crates/fan-core` | the behaviour contract of the engine, the reference traces, the profile, the records, the preview, the checkup, Linux hwmon |
| `crates/fan-daemon` | the three processes, commands, IPC, locks, clocks; PawnIO, NCT6686D, CPU temperatures, NVML |
| `crates/fan-ui` | the window: design, structure, editing, history, how to look at a change without a screen, traps |
| `crates/fan-tray` | what the icon shows, when it speaks up, and why it is not elevated |
| `windows` | install, update without elevation, the proof before an update is kept, logon tasks, PawnIO |

Write a new rule in the file of its folder. It goes here only when it holds for the whole project.

## Repo

- **Public GitHub repo `qqubica/fan-curves`** (MIT), a nested repo; the workspace
  folder around it is not a git repository. No PRs, push straight to main. CLAUDE.md and
  `docs/` are published — keep them accurate, nothing secret in them.
- Commits carry no `Co-Authored-By` / `Claude-Session` trailers.
- `AGENTS.md` only points here. Project instructions live in this file and in the
  `CLAUDE.md` of each folder; reusable lessons go in `docs/lessons/`, one per file with a one-line summary
  first. Do not duplicate one in the other.
- Releases v0.1.0–v0.3.1 are builds of the first generation; v1.0.1 is the first of the Rust programs. The setup and the zip come
  from `windows/package.ps1` and nothing else (`windows/CLAUDE.md`, "A release"). Workspace version is in `Cargo.toml`
  (`[workspace.package]`). `gh release create` makes the tag remotely — run `git fetch --tags` after.

## Layout

- `crates/fan-core` — everything that needs no operating system: the engine and its parts, the simulated PC, the
  recorded history and the journal, the preview, the checkup, the language between the programs (`proto`, `client`),
  the Linux backend (`hwmon`), and `icon` (the app mark as pixels, plus the `.res` encoder that the `build.rs` of every
  program includes by path to embed it as the executables' icon; MSVC links a `.res` directly, no `rc.exe`).
- `crates/fan-daemon` — the resident program, in three processes: a guardian, the engine (tick loop, IPC server,
  records, motherboard) and a host for the GPU library.
- `crates/fan-tray` — the icon in the notification area (Windows).
- `crates/fan-ui` — the window (Windows, Direct2D).
- `crates/fan-setup` — the installer as one file (`FanCurves-Setup.exe`), a dialog around `install.ps1`. Its rules are in
  `windows/CLAUDE.md`, "The setup".
- `windows/` — `install.ps1`, and the two files it copies beside the binaries: `register-autostart.ps1` (creates the
  logon tasks) and `start-daemon.vbs` (hidden launcher).
- `docs/` — `history.md`, `lessons/`, `this-pc.md` (Kuba's hardware and what was measured on it), README pictures.

## Build, test, run

```
cargo test --workspace                       # unit tests, reference traces, the preview against the simulated PC
cargo clippy --workspace --all-targets       # keep at zero warnings
cargo fmt --all                              # the rule is in rustfmt.toml: 125 columns
cargo check -p fan-core -p fan-daemon --target x86_64-unknown-linux-gnu
cargo run --release -p fan-ui -- --sim       # the window on a simulated PC
cargo run --release -p fan-ui -- --sim --picture out.png    # the same as a file, also while the screen is off
cargo run -p fan-daemon -- --sim --ticks 10  # headless simulation
```

- `cargo run -p fan-ui` needs the daemon beside it: build `-p fan-daemon` in the same profile first.
- **Simulation is explicit and isolated**: `fan-ui --sim` picks its own socket (`fan-curves-sim-<pid>.sock`) and
  starts a sibling `fan-daemon --sim`. A simulation runs the built-in default profile and saves nothing unless
  `--profile <path>` names a file of its own; its history lives in a temporary folder that goes away with it. A
  production window never starts a simulator — it waits for the hardware daemon.
- **Running a second stack beside the live one**: set `FAN_CURVES_SOCKET` for all three programs. The name lives in one
  place, `fan_core::ipc_socket_name()`; binding it is the daemon's single-instance lock, and window and tray have one
  instance per name.
- README pictures: `fan-ui --sim --picture docs/screenshot.png …` (the exact commands are in `docs/history.md`, 1.0).
- PowerShell 5.1 strips the quotes from JSON arguments; use bare command words (`fan-daemon --send status`) or run
  from Bash.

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
  assignment). Its sensor is a cool one on the board, not the CPU: the curve never sees more than 56°. That is Kuba's choice;
  tell him, do not change it.
- BIOS: every fan header is explicitly on PWM, never Auto, and no chassis setting has a fan-stop, 0 % or "silent" region. Suspect
  the BIOS first when a fan stalls at a low duty.
- `System Fan #1` (`control/2`) reads 0 rpm at 20 % for hours and is well: it turns at about 285, and the board counts from 293.
  A zero is a standstill only where the fan is known to turn well above that (`docs/lessons/zero-rpm-is-not-a-standstill.md`).
- The LED of the GPU has no software switch. Do not add a toggle for it, and never write to the I2C bus of the card on a guess
  (VRM controllers sit on it).
- The GPU driver is unstable on this PC (bugcheck 0x116 on 2026-11-13). An NVML fault once took the daemon down; only the
  process `--gpu-host` loads the library now.
