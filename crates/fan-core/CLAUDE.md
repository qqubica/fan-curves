# fan-core — the engine

The rules of the control behaviour, the profile and the Linux backend. The root `CLAUDE.md` has the build commands and the
rules for the whole project.

## Engine behaviour contract

- **Staircase curves**: each point opens a flat band (at ≥ TempC run at
  Percent until the next point). No interpolation.
- **The MacBook feel lives in `ResponseFilter`, not the curve shape**: the
  curve is driven by the rolling AVERAGE over `AveragingSeconds`; the target
  may jump several steps at once; the step-down hold timer starts the moment
  the average itself maps lower, and the drop fires once
  `StepDownHoldSeconds` are served AND (average + `HysteresisC`) maps lower
  (time served but offset unmet shows the Hysteresis why-chip; the timer
  resets if the average pops back into the band); a slew limit (%/s up and
  down) makes every change a glide.
- **Step-down depth** (`StepDownSteps` per channel, 1–5, default 1 = every
  step down, the behaviour before the setting existed): the target stays at
  the highest level it reached until the average maps at least that many
  steps lower, then it drops straight to the level the curve asks. "Maps
  lower" in the item above means "maps that many steps lower", for the
  average (starts the hold timer) and for average + hysteresis (permits the
  drop). A step is a distinct level after zero snap, so bands that the snap
  merges into 0 count as one. **The lowest level below the target always
  permits the drop** (required steps = min(setting, levels that exist below
  the target)); without this a fan low on its curve could never stop. While
  the average is lower by too few steps the hold timer does not run and the
  why-chip is StepDownDepth, with the level the curve must fall to. A held
  speed is still a running fan with a stable temperature, so the stop probe
  trial-stops it like any other level; the filter keeps its target.
- **Tick**: ~1 s, jittered 850–1150 ms so sampling never phase-locks onto
  periodic system activity. All time logic runs on the monotonic clock the
  daemon passes in as `now`, never on tick counts, so tests replay any
  timeline. Per channel: max of the assigned sensors → filter → write PWM.
- **Handback on every exit path**: `stop_applying()` and `FanEngine::drop`
  release every control (motherboard headers to the firmware's saved state,
  GPU fans to the driver's automatic policy). A disabled channel, a lost
  temperature or a failed write releases that channel's controls too.
  `panic` stays **"unwind"** in the release profile for this reason.
- **Default profile `Quiet (MacBook-like)`** (Kuba's hand-tuned values): CPU
  cooler 0 % below 50 °C average, then 10/20/40/50/65/81/90/100 % at
  50/55/62/70/76/84/88/92 °C, 90 s averaging, 1.5 °C hysteresis, 25 s hold,
  slew 9 up / 8 down; case fans 0 % below 40 °C, then 5/10/20/40/60/82/100 %
  at 40/42/60/70/75/82/86 °C, 25 s averaging, 4 °C hysteresis, 10 s hold,
  slew 7. `Performance` is the louder preset (CPU floor 30 %).
- **Presets overwrite tuning, never the machine**: `adopt_tuning` copies
  curve, averaging, hysteresis, hold, step-down depth, slew and floor per channel (matched by
  index) and the profile name; sensor and header assignments and app-level
  switches stay. A GPU channel beyond the preset's two channels is untouched.
- **A tuning edit renames the profile "Custom"** (curve, response knobs,
  floor value); app-level switches and assignments do not.
- **Safety floor** (`SafetyFloorEnabled`, default on) is the master switch of
  the per-channel `MinPercent`: one gated value feeds the output, the
  `MinFloor` why-chip and the stop probe's gate. Off, a floored channel can
  stop and becomes trial-stoppable; the per-channel value is kept.
- **Zero snap** (`ZeroSnapEnabled` default on, `ZeroSnapPercent` default 20):
  a filter target above 0 % but strictly below the threshold runs at 0 % —
  meaningful speed or stopped, never a crawl. Applied to both curve
  evaluations so hysteresis and hold reason about the snapped level; slew
  still glides through the low range. With the default threshold the Quiet
  preset's 5 % and 10 % bands are snapped; Kuba's own profile runs with the
  snap off.
- **Stop probe** (`StopProbeEnabled` default on): after `StopProbeRunSeconds`
  (30) of continuous running with the raw temp inside
  `StopProbeStableRangeC` (3.5 °C), the fan is trial-stopped. While stopped,
  the 5 s average is compared to the pre-stop baseline every tick; a rise
  beyond the band or curve demand above the level at stop resumes at once. A
  stop that dies within probe + run time counts as failed and arms a
  `StopProbeRetrySeconds` (60) backoff. No trial starts above
  `StopProbeMaxTempC` (78) — that guard is also what keeps a die-limited load
  (temperature pinned, perfectly "stable") from being trial-stopped. Channels
  with an active floor are never probed. Runs before the idle kick.
- **Stopped-fan kick** (`IdleKickEnabled` default OFF): a driven channel at
  0 % for `IdleKickStoppedSeconds` spins to `IdleKickPercent` for
  `IdleKickSeconds`. Bypasses the slew filter; curve demand cancels it.
- **Instant apply** (`InstantApplyEnabled` default on): the engine
  fingerprints every control-shaping setting each tick (zero snap, per-channel
  tuning, curve, sensor assignments — kick and probe parameters are
  deliberately excluded, a false positive jumps the fan). A changed
  fingerprint sends every filter a one-shot `apply_now()`: no hold, no
  hysteresis carry-over, no slew. The averaging window is never reset — it is
  evidence, not a setting.
- **Fixed-speed override**: a temporary daemon state that holds the fans at
  one whole percent (1–100; the UI slider offers 10–100 in 5 % steps). Not
  stored in the profile; works while paused; turning it off releases the
  controls and the next tick resumes curves only if they were applying
  before. **At 100 %** it drives EVERY discovered control, including
  unassigned ones and channels without a valid sensor, with no guard
  (nothing cools more). **Below 100 %** it has the fan stop's scope and
  guard (next item): only controls a channel owns, while that channel has a
  temperature. The stop guard ends it only for a hot channel whose curve asks
  for MORE than the fixed percent (or has no reading yet); otherwise a trip
  would slow the fans. A change of percent rewrites the controls with no
  release in between (`docs/lessons/fixed-speed-override.md`).
- **Fan-stop override**: the same kind of temporary state, but 0 % and only
  on controls that a channel owns, while that channel has a temperature.
  Unassigned headers (a pump can sit there) and channels without a reading
  stay with the firmware; GPU fans go to driver automatic (the 0 % rule
  below), so they do not stop and are not reported as stopped. Works while paused. The averaging windows keep running. The stop
  guard ends it when any channel's RAW temperature reaches
  `StopProbeMaxTempC`, capped at `STOP_ALL_MAX_TEMP_C` (80 °C); the trip is
  a behavior-log line. Fixed speed and fan stop replace each other; pause and
  shutdown cancel both (`docs/lessons/fan-stop-override.md`).
- **A fan header belongs to exactly ONE channel.** A header obeys one PWM
  value; with the same id on two channels the last writer silently wins every
  tick and a fan "won't turn on" with nothing to explain it.
  `Profile::assign_control` moves a header rather than duplicating it, and
  auto-assign de-duplicates on every launch (first channel listed keeps it).
  Sensors are deliberately not exclusive.
- **Auto-assign** (daemon startup): keeps ids the backend cannot currently
  see (a transient backend failure must not erase them); wires empty channels
  by name; **never auto-assigns pump headers** (a case curve once slewed a
  live pump toward 0 %); the case channel only takes
  System/Case/Chassis/CHA-named headers. When the driver exposes GPU fan
  controls that no channel claims, a `GPU fans` channel is added (floor 30 %,
  10 s averaging, GPU core temperature).
- **Never run two controllers on the same headers** — last writer wins.

## Reference traces

- **Reference traces**: `crates/fan-core/tests/golden/*.csv` pin the curve,
  filter, kick and probe behaviour tick by tick (compared at 1e-9). They were
  generated by the C# core and are frozen now that it is gone. A failing
  trace means control behaviour changed — if intended, update the trace and
  say so in the commit; never loosen the comparison.

## Profile

`%AppData%\FanCurves\profile.json` (Linux: `$XDG_CONFIG_HOME/FanCurves`),
PascalCase field names, saved on every edit. Missing fields take the defaults
in `profile.rs`; unknown fields are ignored and dropped on the next save. A
missing, corrupt or channel-less file falls back to the Quiet preset.
Renaming a field silently resets it to its default for every existing
profile — there is no migration layer.

Sensor and control ids are backend-specific strings stored in the profile.
On Windows they follow LibreHardwareMonitor's scheme
(`/lpc/nct6686d/0/{temperature,fan,control}/N`,
`/amdcpu/0/temperature/{2,3,4}` = Tctl, CCD1, CCD2, `/nvidiagpu/0/...`).
Changing them orphans every saved assignment; manual ones do not come back.

## Linux backend

- **Linux hwmon** (`fan-core/src/hwmon.rs`): sysfs enumeration, millidegree
  temps, tach, pwm 0–255 with `pwmN_enable` saved on first write and restored
  on release. Compile-checked only; `nct6683` needs `force=1` for PWM writes
  on many boards.
