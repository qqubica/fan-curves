# Fan Curves

MacBook-like fan control for desktops. Fans sit **fully stopped at idle**,
ignore short temperature spikes entirely, and ramp up smoothly only under
*sustained* load — the way Apple laptops manage their fans, applied to your
motherboard's fan headers and NVIDIA GPU fans.

<a href="https://github.com/qqubica/fan-curves/releases/latest/download/FanCurves-Setup.exe">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/download-dark.svg">
    <img src="docs/download-light.svg" width="300" height="68" alt="Download FanCurves-Setup.exe for Windows">
  </picture>
</a>

For Windows 10 and 11, on a motherboard with a Nuvoton NCT6686D fan chip
([hardware support](#hardware-support)). The setup needs the free driver
[PawnIO](https://pawnio.eu) and says so when it is missing.

![The window: the curve over the temperatures of the last day](docs/screenshot.png)

## Why

Motherboard "smart fan" curves react to the *instantaneous* CPU temperature. On a
modern CPU that value jumps 15–20 °C for half a second every time a browser tab
opens, so the fans audibly surge and settle all day — the classic desktop
"whoosh… whoosh…" that a MacBook never does. A MacBook drives its fans from a
slow-moving average and simply doesn't care about spikes.

Fan Curves does the same for a desktop:

- **The curve is driven by a rolling average** (up to 5 minutes; the default
  Quiet preset uses 90 s for the CPU). A brief compile or a game loading screen
  barely moves it; fan speed only follows heat that *stays*.
- **Staircase curves, not slopes.** Each curve point opens a flat band — the fan
  holds one speed across a whole temperature range instead of constantly
  micro-adjusting.
- **Stepping down is deliberate**: the average must fall below the band by a
  margin *and stay there* for a while before the fan slows. Optionally the fan
  keeps its highest speed until the curve asks for one several steps lower.
- **Every change is a glide**: ramp rates make it barely audible.
- **Stopped means stopped**: 0 % at idle, and a speed too low to do anything
  becomes a stop instead of a slow crawl.
- **Trial stops**: a fan that has been running at a steady temperature is
  stopped to see whether it is needed. If the temperature holds, it stays off.
- **Calm stops**: a fan that had to start again soon after a stop runs on for a
  while before the next one. That ends the endless on and off at the first step
  of a curve.

## A window that knows what happened

The curve is drawn over your own PC's temperatures. The gray bars show where the
average was in the last week, and under them how fast the part that these fans
cool ran at each temperature: the CPU, the GPU, or both for the case fans. The steps that the average never reached are dim, and the
orange dot is now.

**Drag a step and see what it would have done.** While you drag, the last seven
days run again with the new curve: how often the fans would have started, how
much of the time they would have been off, how fast they would have turned, how
warm it would have become. The run uses the same controller as the real one, and
it accounts for the heat that other fan speeds would have left behind. How well
your fans cool is measured from your own record; where that cannot be told, the
numbers carry a "~".

![Dragging a step: before and after, over the recorded day](docs/preview.png)

- **Every start and stop has its reason**, in words: "GPU fans stopped: the
  average fell to 34.9°". A click on it goes to that moment in the history.
- **The checkup** reads the last seven days and says what does not work or could
  work better: a CPU cooler that follows a sensor which does not see the CPU, a
  fan that does not start at a low speed, fans that start a hundred times a day.
  Where a setting helps, one click changes it, and Ctrl+Z takes it back.
- **History** from ten minutes to thirty days: temperature, fan speed, and the
  clock of what the fans cool. About 1 MB a day, all of it on your PC.

## Safe by construction

- **Every way out gives the fans back** to the BIOS or the graphics driver:
  pause, exit, shutdown, sleep, a lost sensor, a failed write — and a crash. The
  daemon runs as three processes: a guardian, the engine, and a host for the
  graphics driver's library, which is the part that crashes. When the engine
  dies or hangs, the guardian returns the fans and starts it again within
  seconds.
- **Every command is read back** from the hardware. If another program changes a
  fan, it is noticed, corrected and reported.
- **Heat guard**: when the CPU's or GPU's own temperature stays too high, its fans
  speed up, whatever sensor the curve follows.
- A fan that gets power and does not turn is reported by the tray icon.
- **Pump headers are never assigned automatically.** You can assign one by hand, at
  your own risk.
- An update is kept only when the new version proves on your hardware that it
  drives the fans. Otherwise the old one comes back by itself.

## How it is built

Three small Rust programs, about 5 MB together, without a runtime or a web view:

- **`fan-daemon`** — the only resident part that matters. Runs elevated and hidden,
  reads the sensors, runs the control loop about once a second, writes the fan
  duties and records what happens.
- **`fan-tray`** — an icon at ordinary privilege: the state at a glance, stop,
  pause and full speed in its menu, and a word when something is wrong.
- **`fan-ui`** — the window, drawn with Direct2D in about 50 MB of memory. It opens
  on demand and ends completely when closed; fan control goes on without it.

## Hardware support

| | |
|---|---|
| Motherboard headers (Windows) | Nuvoton **NCT6686D** Super I/O (the NCT6683D and NCT6687D share the code path but are untested), driven natively through [PawnIO](https://pawnio.eu). Built and used on an ASRock X870 Steel Legend WiFi. |
| CPU temperature (Windows) | AMD Tctl and per-CCD temperatures (verified on a 9950X3D). |
| GPU fans (Windows) | NVIDIA cards through the driver's NVML library. Verified on an RTX 5080. A 0 % target hands the fan to the driver's own idle fan-stop. |
| Linux | The daemon compiles with a `hwmon` backend, but has not been run on real hardware yet. It has a command line and no window. |

Other Super I/O chips are not supported.

## Install (Windows)

Requirements: Windows 10/11 and [PawnIO](https://pawnio.eu). Close every other
program that controls fans first; two at the same time work against each other.

1. Download [FanCurves-Setup.exe](https://github.com/qqubica/fan-curves/releases/latest/download/FanCurves-Setup.exe)
   and start it.
2. The program is not signed, so Windows can say "Windows protected your PC".
   Click **More info**, then **Run anyway**. (Smart App Control, where it is on,
   blocks unsigned programs without that choice.)
3. Click **Install**. The first time, Windows asks for administrator rights.

To update, run the newer setup the same way. An update needs no administrator.

The [latest release](https://github.com/qqubica/fan-curves/releases/latest) also has
a zip with the same programs and the PowerShell script that the setup runs. Unzip
it, open PowerShell as administrator in that folder and run

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1
```

To build the programs yourself, install the [Rust toolchain](https://rustup.rs)
and run the same script from the source:

```powershell
git clone https://github.com/qqubica/fan-curves
cd fan-curves
powershell -NoProfile -ExecutionPolicy Bypass -File .\windows\install.ps1
```

The setup and the script do the same: they copy the three programs to
`%LOCALAPPDATA%\Programs\FanCurvesRust`, register two logon tasks (the daemon,
elevated and hidden; the tray icon), start them and check on your hardware that
the fans do what the curves ask. `install.ps1 -Undo` brings back the version
before the last update.

Only the tray icon appears at logon. Click it to open the window. On first start
the daemon detects sensors and fans and applies the **Quiet (MacBook-like)**
preset; every later edit is saved to `%AppData%\FanCurves\profile.json`.

To uninstall: turn **Start with Windows** off in the window (or run
`fan-daemon.exe --uninstall-autostart` elevated), close the tray icon with its
menu, stop the daemon with `fan-daemon.exe --send shutdown`, and delete the
install folder and the Start menu entry.

## Using it

- **Curve**: drag points, double-click to add, right-click to remove. Ctrl+Z and
  Ctrl+Y undo and redo every change, not only those of the curve.
- **Settings**: `Quiet` (the default) or `Performance`. They replace the curves and
  the reaction, and keep which sensors and fans belong where.
- **Developer mode** shows the rest: how each channel reacts, which sensors and
  fans it has (with live values, names of your own, and a button that makes one
  fan loud so that you find it), the journal and the checkup.
- **History**: press and drag to the left or right over a part, and it fills the
  graph, down to single seconds also weeks back. "Zoom out" or a double-click goes one step
  back. The wheel moves, Ctrl and the wheel zooms, Shift and dragging moves,
  Escape lets go of a mark.
- **Pause** hands every fan back to the BIOS. **All fans at one speed** and **Stop
  all fans** are temporary: until you say so, for 15 minutes, or until it is
  cool. At 100 % every fan header of the PC runs at full speed. Below that, and
  for a stop, only fans that a channel drives and that have a temperature are
  held, and heat ends it: a stop when a channel reaches the limit of the trial
  stops (at most 80 °C), a slow speed when the curve asks for more, and both when the
  CPU or the graphics card itself stays at 90 °C.

The daemon has a command line: `fan-daemon --help` lists it. `--journal` prints what
happened and why, `--export` writes the history as CSV, `--check` says whether the
running daemon really drives the fans.

## Build and test

```
cargo test --workspace
cargo build --release
target\release\fan-ui --sim    # everything on a simulated PC
```

`--sim` simulates a PC with a CPU, a graphics card and eight fans, with idle spikes
and load phases, and lets it live through a day first, so that the history and
the previews have something to show. Nothing that a simulation does is saved.

Layout: `crates/fan-core` is the engine, the simulation, the recorded history, the
preview and the checkup; `crates/fan-daemon` the daemon and the Windows backends;
`crates/fan-tray` and `crates/fan-ui` the icon and the window; `crates/fan-setup` the
installer; `windows/` the install scripts.

This is the third generation. The first (v0.1.0–v0.3.1) was a .NET/WPF app, the
second (0.4) the Rust port; both are in the git history.

## License

MIT. The daemon embeds the signed PawnIO modules `LpcIO` and `AMDFamily17`
from [PawnIO.Modules](https://github.com/namazso/PawnIO.Modules) (LGPL-2.1).
