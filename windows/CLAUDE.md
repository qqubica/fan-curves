# Install and deploy (Windows)

`windows/install.ps1` builds the release binaries, keeps the running version aside, copies the new one into
`%LOCALAPPDATA%\Programs\FanCurvesRust`, starts it, and **keeps it only if it proves that it drives the fans**.

- **First install needs an elevated PowerShell** (registering the tasks). **Updates need no elevation**: the tasks already point at the
  install directory, so the script only swaps files and runs the tasks.
- **The proof is `fan-daemon --check`**: twelve ticks in a row in which every fan header holds the duty that its curve asks and puts it
  out, read back from the chip. If it does not come within 45 s, the version before comes back by itself and the script says what was
  wrong. New code for the chip cannot be tested anywhere else than on the chip, so do not weaken this.
- The version before stays in the folder `previous` (with a copy of the profile); `install.ps1 -Undo` brings it back. Commands to the
  old daemon go through that copy too, never through the new file: the new one can be what is broken.
- **Only a version that works becomes `previous`.** One that never passed its check (the file `unproven` is there), or that runs and does
  not answer, is nothing to go back to.
- **Ending the running daemon**: over the socket, and when it does not answer, with the file `fan-daemon.stop`, which its guardian looks
  for. When that does not help either, the script changes nothing. `fan-daemon.exe` is never renamed away under a running guardian: it
  would go on with whatever has the name.
- A tray or window that cannot be closed (one that runs elevated) does not stop an update: its file is renamed to `*.old`, the new one
  takes the name, and the next run cleans up.
- Whatever goes wrong, the script ends with a daemon started.
- **An unknown option is an error** (`CmdletBinding`). The script of 0.4 has no `-Undo` and drops it without a word: called like
  that from an old checkout it installs the old generation.
- Production binaries never run from the checkout or a worktree. A task that captured a build-directory path was the cause of a stale
  deployment once.
- Two logon tasks: `FanCurvesDaemon` (highest rights, runs `wscript start-daemon.vbs`, hidden) and `FanCurvesTray` (ordinary rights).
  Only the tray icon appears at logon. Changing a task needs elevation, so behaviour belongs in the binaries and in the launcher script,
  which an unelevated update can replace (`docs/lessons/tray-only-startup.md`).
- Registration is always explicit: the installer, `fan-daemon --install-autostart`, or "Start with Windows" in the window (the
  `set_autostart` command; the daemon is already elevated). Both tasks are registered and removed together.
- **After a crash** the daemon's guardian gives the fans back and starts the engine again within seconds
  (`crates/fan-daemon/CLAUDE.md`). `start-daemon.vbs` is behind that, for a guardian that crashed or was ended in Task Manager: it starts
  the daemon again after any exit code other than 0, 2 and 4, five quick ones in a row at most. The tray is behind that one.
- Between shutdown and restart the fans are on the BIOS curve, the state of Pause. The installer never touches the profile.
- The install directory keeps the name `FanCurvesRust`: the registered tasks point at it.
- The scripts are ASCII. PowerShell 5.1 reads a file without a mark as ANSI.
- **To test the installer**, run a copy of it with its paths and `Start-Stack` replaced, so that it starts `fan-daemon --sim --guard` in a
  folder of its own on a socket of its own. The cases: a first install, a good update, a version started with `--no-apply` (the check
  must fail and the old one must run again), a file that is no program, `fan-ui.exe` in use, an engine that something kills at every
  start, a program that holds `fan-daemon.exe` and does not end, and `-Undo`.
- Windows 11 Memory Integrity (HVCI) blocks WinRing0; the daemon needs **PawnIO** (https://pawnio.eu, silent install flags
  `-install -silent`). If locally built binaries fail to start with 0x800711C7, Smart App Control went back to enforcement (registry
  `VerifiedAndReputablePolicyState`).

## The setup

`crates/fan-setup` is the installer that the download button in the README gives: one file that carries the folder of the zip,
unpacks it into `%TEMP%`, runs `install.ps1` without a window and says in a dialog what came out.

- **It decides nothing about an installation.** What an install or an update does belongs in `install.ps1`, so that there is one way.
- **`install.ps1` ends with exit code 5**, before it changes anything, when it needs administrator rights and has none. The setup
  then starts itself again with them (`--install-for <LOCALAPPDATA>`). An update never gets there. When the rights come from another
  Windows account it stops, because the programs would go to that account.
- It asks for PawnIO before the installation, and goes on by itself when the driver is there. It does not download anything.
- It opens the browser and the window through Explorer: with administrator rights of its own, it would hand them on.
- The task dialog needs the manifest that `build.rs` embeds. A program without it does not even start (no `TaskDialogIndirect`), so
  the crate has no test program.
- An ordinary `cargo build` makes an empty setup that says so. `FAN_SETUP_PAYLOAD=<folder>` fills it; `package.ps1` sets it.
- **To test it**, fill it with a folder whose `install.ps1` is changed as described above, and start it with `LOCALAPPDATA` and
  `FAN_CURVES_SOCKET` of its own, on a desktop of its own (`CreateDesktop`): nothing shows on the screen, `PrintWindow` takes the picture
  and `TDM_CLICK_BUTTON` clicks.

## A release

`windows/package.ps1` makes `target\FanCurves-Setup.exe` and `target\FanCurves-<version>-win-x64.zip`: the three programs, `install.ps1`
with its two files, `INSTALL.txt` and the licenses. Commit and push first, because the script names the commit that it was built from.

- **Never put the files of `target\release` into a release.** They need `vcruntime140.dll`, which many PCs do not have, and they contain
  paths of the user who built them. The script builds with other flags into `target\package` and refuses a program that has either.
- `install.ps1` is the same file in the source and in the zip. With `fan-daemon.exe` beside it, it installs that one and builds nothing.
- `THIRD-PARTY.txt` is made from `cargo tree`. The release number of the PawnIO modules in it is written by hand: change it together with
  the `.bin` files.
- **Every release needs `FanCurves-Setup.exe` under exactly this name.** The download button points at
  `releases/latest/download/FanCurves-Setup.exe`, so a latest release without it breaks the button.
- Publish: `gh release create v<version> <setup> <zip> --title "Fan Curves <version>" --notes-file <file>`.
