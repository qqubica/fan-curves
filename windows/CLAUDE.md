# Install and deploy (Windows)

`windows/install.ps1` builds the release binaries, stops the running stack,
copies it into `%LOCALAPPDATA%\Programs\FanCurvesRust`, (re)creates the
per-user Start-menu shortcut `Fan Curves.lnk` (opens `fan-ui.exe`, which
carries the embedded icon), starts it and verifies that a non-simulated daemon
answers.

- **First install needs an elevated PowerShell** (registering the tasks).
  **Updates need no elevation**: the tasks already point at the install
  directory, so the script only swaps files and runs the tasks.
- Production binaries never run from the checkout or a worktree. A task that
  captured a build-directory path was the cause of a stale deployment once.
- Two logon tasks: `FanCurvesDaemon` (`/RL HIGHEST`, runs
  `wscript start-daemon.vbs`, hidden) and `FanCurvesTray` (limited
  privilege). Only the tray icon appears at logon; the UI opens from the tray
  and closing it leaves daemon and tray running. Changing a task's action
  needs elevation, so behaviour fixes belong in the binaries and the launcher
  script, which an unelevated update can replace
  (`docs/lessons/tray-only-startup.md`).
- Registration is always explicit: the installer, `fan-daemon
  --install-autostart`, or the UI's "Start with Windows" (the `set_autostart`
  IPC command; the daemon is already elevated). Both tasks are registered and
  removed together.
- **The launcher restarts the daemon after a crash** (any exit code other
  than 0, 1, 2; at most five quick ones in a row). A fault inside a driver
  library kills the process without unwinding, so nothing hands the headers
  back — see `docs/lessons/daemon-crash-restart.md`.
- Between shutdown and restart the fans are on the BIOS curve (the Pause
  state). The profile is never touched by the installer.
- The install directory keeps the name `FanCurvesRust`: the registered tasks
  point at it, and renaming it requires an elevated reinstall.
- Windows 11 Memory Integrity (HVCI) blocks WinRing0; the daemon needs
  **PawnIO** (https://pawnio.eu, silent install flags `-install -silent`).
  If locally built binaries fail to start with 0x800711C7, Smart App Control
  went back to enforcement (registry `VerifiedAndReputablePolicyState`).
