# Install and deploy (Windows)

`windows/install.ps1` builds the release binaries, keeps the running version aside, copies the new one into
`%LOCALAPPDATA%\Programs\FanCurvesRust`, starts it, and **keeps it only if it proves that it drives the fans**.

- **First install needs an elevated PowerShell** (registering the tasks). **Updates need no elevation**: the tasks already point at the
  install directory, so the script only swaps files and runs the tasks.
- **The proof is `fan-daemon --check`**: six ticks in a row in which every fan header holds the duty that its curve asks, read back from
  the chip. If it does not come within 45 s, the version before comes back by itself and the script says what was wrong. New code for
  the chip cannot be tested anywhere else than on the chip, so do not weaken this.
- The version before stays in the folder `previous` (with a copy of the profile); `install.ps1 -Undo` brings it back. Commands to the
  old daemon go through that copy too, never through the new file: the new one can be what is broken.
- Production binaries never run from the checkout or a worktree. A task that captured a build-directory path was the cause of a stale
  deployment once.
- Two logon tasks: `FanCurvesDaemon` (highest rights, runs `wscript start-daemon.vbs`, hidden) and `FanCurvesTray` (ordinary rights).
  Only the tray icon appears at logon. Changing a task needs elevation, so behaviour belongs in the binaries and in the launcher script,
  which an unelevated update can replace (`docs/lessons/tray-only-startup.md`).
- Registration is always explicit: the installer, `fan-daemon --install-autostart`, or "Start with Windows" in the window (the
  `set_autostart` command; the daemon is already elevated). Both tasks are registered and removed together.
- **After a crash** the daemon's guardian gives the fans back and starts the engine again within seconds
  (`crates/fan-daemon/CLAUDE.md`). `start-daemon.vbs` is behind that, for a crash of the guardian: it starts the daemon again after any
  exit code other than 0, 1 and 2, five quick ones in a row at most.
- Between shutdown and restart the fans are on the BIOS curve, the state of Pause. The installer never touches the profile.
- The install directory keeps the name `FanCurvesRust`: the registered tasks point at it.
- The scripts are ASCII. PowerShell 5.1 reads a file without a mark as ANSI.
- **To test the installer**, run a copy of it with its paths and `Start-Stack` replaced, so that it starts `fan-daemon --sim` in a folder
  of its own on a socket of its own. Three cases: a good version, one started with `--no-apply` (the check must fail and the old one
  must run again), and a program that is no daemon at all.
- Windows 11 Memory Integrity (HVCI) blocks WinRing0; the daemon needs **PawnIO** (https://pawnio.eu, silent install flags
  `-install -silent`). If locally built binaries fail to start with 0x800711C7, Smart App Control went back to enforcement (registry
  `VerifiedAndReputablePolicyState`).
