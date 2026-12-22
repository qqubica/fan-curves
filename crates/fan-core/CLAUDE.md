# fan-core — the engine

The rules of the control behaviour, the profile, the records and the Linux backend. The root `CLAUDE.md` has the build commands
and the rules for the whole project.

| Module | What it is |
| --- | --- |
| `engine` | the tick: readings → one decision per channel → one device transaction |
| `controller` | one channel's whole decision chain, pure: no hardware, no clock. The engine and the preview run the same code |
| `curve`, `filter` | the staircase, and the MacBook feel |
| `probe`, `calm`, `kick`, `start` | trial stops, calm stops, stopped-fan kick, start help |
| `gate`, `guard`, `health` | impossible readings, the heat guard, fans that do not turn |
| `profile` | settings on disk |
| `store`, `journal` | the recorded history, and what happened in words |
| `whatif` | the preview: a curve run over recorded days |
| `cooling` | how well the fans of a channel cool, measured from the record. The preview stands on it |
| `insight` | the checkup: what the record says about the settings, with fixes |
| `proto`, `client` | what the daemon and its clients say to each other, and a client with the standard library only |
| `firmware` | what the BIOS had in each fan header, on disk for as long as this program drives them |
| `threads` | the same work for several things at once: reading, the preview, the checkup. Never the engine |
| `sim`, `hwmon`, `backend` | the simulated PC, Linux, and the trait that both implement |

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
  step down): the target stays at the highest level it reached until the
  average maps at least that many steps lower, then it drops straight to the
  level the curve asks. "Maps lower" in the item above means "maps that many
  steps lower", for the average (starts the hold timer) and for average +
  hysteresis (permits the drop). A step is a distinct level after zero snap,
  so bands that the snap merges into 0 count as one. **The lowest level below
  the target always permits the drop** (required steps = min(setting, levels
  that exist below the target)); without this a fan low on its curve could
  never stop. While the average is lower by too few steps the hold timer does
  not run and the why-chip is StepDownDepth, with the level the curve must
  fall to. A held speed is still a running fan with a stable temperature, so
  the stop probe trial-stops it like any other level; the filter keeps its
  target.
- **Tick**: ~1 s, jittered 850–1150 ms so sampling never phase-locks onto
  periodic system activity, and at once after a client's command. All time
  logic runs on the monotonic clock the daemon passes in as `now`, never on
  tick counts, so tests replay any timeline. Per channel: max of the assigned
  sensors → controller → duty. All channels decide first; then every write and
  release of the tick goes out in one `commit()`.
- **Impossible readings** (`gate`): a temperature that jumps by more than 30°
  in one tick is held back until the next reading confirms it. One sample of
  95° on a 40° GPU once started the fans (2026-12-15). Anything outside 0.5 to
  125° is no reading. The stop guard reads the unfiltered values: there a false
  alarm only cools.
- **Handback on every exit path**: `stop_applying()` and `FanEngine::drop`
  release every control (motherboard headers to the firmware's saved state,
  GPU fans to the driver's automatic policy). A disabled channel, a lost
  temperature or a failed write releases that channel's controls too.
  `panic` stays **"unwind"** in the release profile for this reason.
  A release can fail; the device then owes it and tries again every tick.
  `FanEngine::end(patience)` waits for that and returns the names of what was
  not taken back. Say "gave the fans back" only after that list was empty.
- **One bad fan does not stop its channel**: a control that refuses a speed rests
  (5 s, doubling up to 60 s) and the others go on. A control that the hardware
  does not show now is skipped, and keeps its place in the profile.
- **A GPU fan at 0 % is a stop by design** (`HwControl::zero_is_automatic`): the
  driver has it, so `applied` is false, but the clocks of the trial stops and
  the calm stops keep counting. Treating it as a lost write made both forget
  everything at each stop. `ChannelStatus::in_charge` is true for both; use it,
  not `applied`, for "do the curves have these fans". The journal and the `on`
  column of the history do.
- **Default profile `Quiet (MacBook-like)`** (Kuba's hand-tuned values): CPU
  cooler 0 % below 50 °C average, then 10/20/40/50/65/81/90/100 % at
  50/55/62/70/76/84/88/92 °C, 90 s averaging, 1.5 °C hysteresis, 25 s hold,
  slew 9 up / 8 down; case fans 0 % below 40 °C, then 5/10/20/40/60/82/100 %
  at 40/42/60/70/75/82/86 °C, 25 s averaging, 4 °C hysteresis, 10 s hold,
  slew 7. `Performance` is the louder preset (CPU floor 30 %). A new profile
  from either starts with the heat guard and the calm stops on.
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
  (temperature pinned, perfectly "stable") from being trial-stopped. It counts
  the channel's temperature and that of the CPU or GPU which its fans cool: a
  sensor on the board can be steady at 45° under a die at 95°. Channels
  with an active floor are never probed. Runs before the calm stops, and those
  before the idle kick.
- **Calm stops** (`CalmStopsEnabled` default OFF, `CalmStopsMinutes` 10): a fan
  that had to start again within that time of a stop runs at least as long
  before the next one, at the curve's lowest running speed. Each further short
  rest doubles the wait, up to an hour; one rest that lasted clears it. It ends
  the slow on/off cycle at the first step of a curve. On the recorded week of
  this PC it takes the GPU fans from 111 starts a day to 32 (by the preview;
  91 were recorded). Moving the first step does not end the cycle: with it at
  50° instead of 40° there would be 138.
- **Start help** (`StartHelpEnabled` default OFF, 40 % for 3 s): a fan that
  starts from a stop gets a short push. For fans that need more to break away
  than to keep turning (the Arctic P14 Pros that this PC had needed 27 %). No fan
  of this PC needs it now; the checkup offers it when a record shows the need.
- **Heat guard** (`HeatGuardEnabled`, missing in an old profile = OFF; 90 °C,
  15 s, 60 %): when the CPU's or GPU's OWN temperature stays above the limit,
  every channel that cools that part (`ChannelConfig::heat_sources`) runs at
  least at the guard's speed, whatever sensor its curve follows. Glides in and
  out with the channel's slew. It reads sensors by `SensorRole`, which a backend
  sets from the register it reads and never from a name. The dies are watched
  with the switch off and while paused too, because the overrides below need
  it; "the heat guard is on" is said only while it really holds fans up.
- **Fans that do not turn** (`health`): 0 rpm for a minute at a duty at which
  the same fan has been seen turning clearly, at 1.3 times the slowest speed that
  the tachometer can count. Below that a zero proves nothing
  (`docs/lessons/zero-rpm-is-not-a-standstill.md`). Reported once, shown per fan
  (`ChannelStatus::stuck`), and pushed again when start help is on. "Identify"
  teaches it nothing: a fan at full speed says nothing about 20 %.
- **Stopped-fan kick** (`IdleKickEnabled` default OFF): a driven channel at
  0 % for `IdleKickStoppedSeconds` spins to `IdleKickPercent` for
  `IdleKickSeconds`. Bypasses the slew filter; curve demand cancels it.
- **Instant apply** (`InstantApplyEnabled` default on): the engine
  fingerprints every control-shaping setting each tick (zero snap, per-channel
  tuning, curve, sensor assignments — the parameters of kick, probe, calm stops
  and guard are deliberately excluded, a false positive jumps the fan). A changed
  fingerprint sends every filter a one-shot `apply_now()`: no hold, no
  hysteresis carry-over, no slew. The averaging window is never reset — it is
  evidence, not a setting.
- **Fixed-speed override**: a temporary daemon state that holds the fans at
  one whole percent (1–100; the UI slider offers 10–100 in 5 % steps). Not
  stored in the profile; works while paused; turning it off releases the
  controls and the next tick resumes curves only if they were applying
  before. It can end by itself (`FixedUntil`): after a time, or once every die
  and channel has been below 65° for 30 s. **At 100 %** it drives EVERY
  discovered control, including unassigned ones and channels without a valid
  sensor, with no guard (nothing cools more). **Below 100 %** it has the fan
  stop's scope and guard (next item): only controls a channel owns, while that
  channel has a temperature. The stop guard ends it only for a hot channel
  whose curve asks for MORE than the fixed percent (or has no reading yet);
  otherwise a trip would slow the fans. The same holds for a hot die (next
  item). A change of percent rewrites the
  controls with no release in between (`docs/lessons/fixed-speed-override.md`).
- **Fan-stop override**: the same kind of temporary state, but 0 % and only
  on controls that a channel owns, while that channel has a temperature.
  Unassigned headers (a pump can sit there) and channels without a reading
  stay with the firmware; GPU fans go to driver automatic (the 0 % rule
  above), so they do not stop and are not reported as stopped. Works while
  paused. The averaging windows keep running. The stop guard ends it when any
  channel's RAW temperature reaches `StopProbeMaxTempC`, capped at
  `STOP_ALL_MAX_TEMP_C` (80 °C), **or when the CPU or GPU itself stays hot** (the
  heat guard's 90° for 15 s, whatever its switch says): on Kuba's PC no channel
  sees the CPU, so the first rule alone would have let it cook. The trip is a
  line in the journal. Fixed speed
  and fan stop replace each other; pause and shutdown cancel both
  (`docs/lessons/fan-stop-override.md`).
- **Identify** runs one fan at full speed for a few seconds. More air than
  asked is always safe, so it needs no guard.
- **A fan header belongs to exactly ONE channel.** A header obeys one PWM
  value; with the same id on two channels the last writer silently wins every
  tick and a fan "won't turn on" with nothing to explain it.
  `Profile::assign_control` moves a header rather than duplicating it, and
  auto-assign (`fan-daemon/src/assign.rs`) de-duplicates on every launch (first
  channel listed keeps it). Sensors are deliberately not exclusive.
- **Never run two controllers on the same headers** — last writer wins.

## Reference traces

- `crates/fan-core/tests/golden/*.csv` pin the curve, filter, kick and probe
  behaviour tick by tick (compared at 1e-9). They were generated by the C#
  core and are frozen now that it is gone. A failing trace means control
  behaviour changed — if intended, update the trace and say so in the commit;
  never loosen the comparison.

## Profile

`%AppData%\FanCurves\profile.json` (Linux: `$XDG_CONFIG_HOME/FanCurves`),
PascalCase field names. Missing fields take the defaults in `profile.rs`;
unknown fields are ignored and dropped on the next save. Renaming a field
silently resets it to its default for every existing profile — there is no
migration layer. **A new switch must default to off**, so that an old profile
behaves as before; the presets' constructors turn it on for new users.

A save goes to a new file first and then takes the name in one step; the last
good version stays as `profile.backup.json`. A damaged file is kept
as `profile.damaged.json` and the backup takes its place; the Quiet preset
starts only without that too. **A file that another program holds open is not
damaged**: the daemon waits five seconds for it, then runs without it and never
saves over it. `sanitize()` pulls absurd numbers back, after a
load and after every client's edit.

Sensor and control ids are backend-specific strings stored in the profile.
On Windows they follow LibreHardwareMonitor's scheme
(`/lpc/nct6686d/0/{temperature,fan,control}/N`,
`/amdcpu/0/temperature/{2,3,4}` = Tctl, CCD1, CCD2, `/nvidiagpu/0/...`).
Changing them orphans every saved assignment; manual ones do not come back.
`Names` holds the names that the user gave to sensors and fans, by id.

## Records

- `store`: one file per UTC day in `<config>/history`, made of chunks of up to
  ten minutes, each with its own column names and checksum. The daemon appends
  one chunk every ten minutes (about 1 MB a day, 30 days of record kept, by
  number and not by date) and nothing in between; the minutes that are not on
  disk yet come over the socket (`recent`). Columns: `t|<sensor id>`,
  `r|<control id>`, `c|cpu`, `c|gpu`, `ch|<index>|raw/avg/out/target/why/on`.
  `why` is `OutputReason::code()`, which is append-only for this reason. **Read a
  duty with `Series::duty`**: `out` is what the curve asked for also while the BIOS
  had the fans, and `duty` is NaN then.
- `journal`: `journal.jsonl` in the same folder, one event per line, written at
  once, 4 MB and one older file. `journal::why` has the words for every reason;
  use it everywhere.
- A disk that takes nothing stops neither: both say so once and try again.
- **The UI reads the files itself.** Decoding a month of history is no work for
  an elevated process.

## The preview

`whatif::replay` runs the real controller over recorded temperatures. A plain
replay would lie, because the record contains the cooling of the fans as they
ran. So it carries the difference between "would have been" and "was". The
module's head has the equation. `calmer` searches for the smallest change that
ends most of the starts and never offers one that runs the fans more than now if
any other does.

**The preview is only as good as `cooling::Cooling::fit`**, which measures from
the record how fast the fans cool the part (`docs/lessons/control-group.md`):

- The bend of the temperature's slope at a change of speed is not all the work of
  the fan. A load that ends by itself bends it too, and that is just when fans
  change. So moments without a change are the control group.
- Channels that cool the same part are measured together, in one regression.
  When a channel's fans hardly ever change alone, its effect cannot be told: it
  counts as none, `measured` is false, and the window writes "~".
- `tests/preview.rs` holds the preview against the truth: a simulated day is
  lived again with the changed curve. **Run it after every change here**, and do
  not judge a fit by its numbers, only by what it predicts. Before the control
  group the time off was wrong by 12 points on average, now by 1 (at worst by 6).
  The number of starts is wrong by 10 % on average, and by up to 1.8 times where
  the new first step lies close to the temperature that the part has without fans.
- The checkup gives advice with numbers only when `measured` is true.
- **A week is 300,000 to 600,000 ticks, and `ChannelController::step` runs for each of
  them** at every step of a drag, and ten times more in a checkup. What costs 10 ns
  there costs a person 5 ms. So no list, no text and no walk over the averaging window
  in `controller`, `filter` or `curve`.
- **The average is a running sum only while that is exact** (`filter::Window`): while
  every sample is a whole number of 2^-30 of a degree, as those of every sensor of this PC
  are (thousandths of a degree on Linux are not). With any other value it adds everything
  up, so the mean always has the same bits. Keep it so:
  a sum that is only nearly right moves a step where the average meets a threshold exactly,
  and the reference traces have such a place. The replay rounds the temperature that it
  makes up (`countable`), or it would take the slow way.
- How long all of it takes on a real record: the two ignored timing tests in
  `crates/fan-ui/src/work.rs`. They also print what came out, to compare two versions.
- At 0 % the driver of a graphics card may keep its fans on. The replay takes what
  it did at the nearest recorded stop within a minute. From 62° on the driver is
  taken to keep them on, whatever the record says about cooler hours.

## The checkup

`insight::checkup` looks for what a person would have to dig out of the logs: a CPU cooler
whose sensor does not see the CPU, fans that start too often, a fan that does not always
start, steps that never came, a card's minimum speed, a driver that keeps its fans on, heat
without the heat guard, a fan without a channel, a header without a fan.

- **Every finding needs evidence from the record**, with the numbers in its text. It says
  nothing when it does not know. `Weight::Problem` is for things that do not work,
  `Advice` for a better setting, `Note` for what is good to know.
- **A fix is one change to the settings as they are when the person accepts it**, never a
  whole profile: that would take back whatever was edited since the checkup ran. It can
  be undone. The checkup never changes anything itself.
- One cause gives one finding.

## The firmware record

`firmware.json` holds the BIOS's command and mode of every header that this program
drives, and the number of the boot (`firmware::boot_number`, which Windows keeps in
the page that it shares with every process). The chip never gives a duty back by
itself, so while this file is there and no daemon answers, **nobody drives the
fans**: `firmware::orphaned`, which the tray and the window ask.

## Linux backend

- **Linux hwmon** (`fan-core/src/hwmon.rs`): sysfs enumeration, millidegree
  temps, tach, pwm 0–255 with `pwmN_enable` saved on first write and restored
  on release. Compile-checked only; `nct6683` needs `force=1` for PWM writes
  on many boards.
