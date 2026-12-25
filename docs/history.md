# fan-curves — development history & harness logs

Dated narratives, default-change history and scratchpad-harness recaps extracted
from `CLAUDE.md` on 2026-07-29. The standing rules, contracts and gotchas these
events produced live in `CLAUDE.md`; this file records how and when they came to be.

## Layout

### History strip / budget strip evolution

- **History strip** added 2026-07-22 (to make the idle-kick / zero-snap cycling
  cadence readable); demoted to **Developer mode only** later the same day —
  collapsed in simple mode, the curve chart takes the freed space.
- Stopped-time spans: originally measured start-to-start; corrected to
  turn-OFF → next turn-ON after Kuba's correction later that day. An earlier
  gap-width guard silently dropped stop labels under ~1 min at dev-mode width —
  fixed after Kuba's report the same day (the rule became: skip a label only when
  it would overlap the previous span's label).
- **Budget ceiling** dotted reference added 2026-07-25; **sustained aim** dotted
  line added 2026-07-27 (its label seated BELOW the line so it never collides
  with the ceiling's when the margins put them a few pixels apart).
- **Budget strip** (`BudgetChart.cs`) added 2026-07-25. Since 2026-07-27 the
  headroom it plots is measured to the sustained aim, so it drains under a
  sustained fans-off load instead of pinning at ∞ near any under-ceiling
  equilibrium.
- **Headroom axis linear → logarithmic** (2026-07-26, after Kuba's "headroom is
  not decreasing while the avg temp rises"): the old linear axis capped at 3× the
  lead drew "3 hours", "20 min and falling" and "∞" as the same flat line at the
  top — a slow warm-up's drain from hours to minutes was invisible. Replaced with
  the 10 s → 30 min log scale.
- An under-fill below the headroom trace was tried and rejected — a healthy
  buffer pins the trace to the top of the scale and the fill looked like a solid
  block flooding the strip.
- Dev-window growth: 1010×660 → 1320×830 (to fit the second strip) → 1568×830 on
  2026-07-27 (for the two-column dev panel).
- **CLEAR text-button** added 2026-07-27 (Kuba's ask).
- Strip rendering verified by a scratchpad WPF harness that renders the strips to
  PNG from scripted histories (fuse span, hover chip, empty state, 420 px-wide
  window) — it pokes `StripChart._hoverX` by reflection, because `SetCursorPos`
  cannot hover a window that another window covers, and a 4 s `--sim` capture
  never reaches those states.
- **Scroll-back + wall-clock timestamps** added 2026-08-04 (Kuba's asks: "make
  the history graph scrollable, don't keep everything in memory" and "display
  time of the measurement, not only time from now"). `ChannelHistory` became
  two-tier (600-sample RAM ring + ~24 h binary spill file in `%TEMP%\FanCurves`,
  DeleteOnClose), both strips pan as one timeline through a shared
  `HistoryViewport` (wheel / drag / double-click / LIVE button), samples carry
  `DateTime Time`, and the axis + hover chips print wall-clock times. Records
  were doubles (89 B) for a few hours, then quantized to 26 B integers the same
  night (Kuba's ask, "use type that uses less memory") — tenths resolution,
  below anything the strips can display; only the disk is lossy, the ring keeps
  exact doubles. Storage
  and scroll math proved by a 25-check console harness referencing the built
  UI DLL (including a 175k-sample compaction run); interaction verified by the
  UIAutomation + SendInput harness against an 11-minute `--sim --dev` run.
- **Lightweight/fast pass** (2026-08-04, same night — Kuba: "optimize the whole
  way this app so it's very lightweight and fast"). Visible-window baseline was
  4.55 CPU-s/min (~7.6% of one core, LHM hardware polling included). Three
  changes (rules now in CLAUDE.md's render/tick performance entry): all ~83
  per-render `new Pen/SolidColorBrush/Typeface/DashStyle` sites across the four
  charts replaced with frozen statics built by the new `Paint.cs`; per-tick UI
  painting skipped entirely while the window is hidden in the tray or minimized
  (histories/tray/model-save keep running; `RefreshLiveUi()` catches up on
  reopen — before this the hidden app rebuilt hero/chips/charts/dev readouts
  every second for nobody); the title-bar spin animation capped from 60 to
  20 fps and the tray tooltip deduped. Charts verified pixel-identical by the
  WPF render harness (both strips), storage harness ALL PASS unchanged.

### Render-robustness incident (2026-07-27)

Kuba's resize crash: a mid-resize arrange pass handed `CurveEditor` a near-zero
size and its axis-chip `Math.Clamp` threw on an inverted range (min 16 > max
13.8 — ArgumentException), killing the process — which left the Super I/O frozen
at the last written PWM with nothing watching the die while a load pushed it
through 80°. Result: the render-robustness rules in `CLAUDE.md` (minimum-size
render bail, `Math.Max(lo, hi)` clamp guards, `App.DispatcherUnhandledException`
swallowing UI faults).

### Why-chip

Added 2026-07-22; classification verified by a scratchpad console harness
(ramp/hold/hysteresis/snap/floor scenarios) the same day.

### Dev-panel rework journal

- 2026-07-27 (Kuba's ask): the panel became two columns, 520 px wide; the
  CONTROL MODE switch moved to the top of the panel (Kuba's placement).
- 2026-07-28 (Kuba: "grouped in more clear way. Add checkboxes to enable/disable
  all the features"): settings regrouped into titled feature groups whose master
  checkbox is the group header; CHANNEL RESPONSE renamed from BEHAVIOUR; HARD
  OVERRIDE gathered the fuse's trigger + release knobs from POWER CONTROL and
  BUDGET INTERNALS; relief and the power floor got their first enable switches
  (`Profile.ReliefEnabled` / `Profile.PowerFloorEnabled`).
- 2026-07-29 (Kuba: "are there any more functions missing the on/off switch?"):
  switch inventory completed — the futility probe, the Auto floor guard, instant
  apply, review logging and High process priority each got a switch, and
  `LEARNED MODEL`'s existing checkbox became the group header like the rest.
  Same day SAFETY FLOOR became its own group — the floor slider moved out of
  CHANNEL RESPONSE, relabelled "Never below".
- Label collision: the ramp-lead label was shortened from "Ramp when headroom
  under", which had collided with its "1 min 30 s" value.
- The 45 %-dim-but-editable reachability rule dates to 2026-07-21 (Kuba:
  settings must be reachable with the checkbox off).
- Sensor-row alignment/font/wrapping (2026-07-24): rows lead with live temp/rpm
  since that day; the value column was right-aligned through 2026-07-24 and
  switched to left-aligned (Kuba wanted the checkbox-to-value gap smaller); the
  whole row went to Cascadia Mono 11.5 after Kuba's "use uniform font" the same
  day; later that day long names got wrapping and the lists' horizontal
  scrollers were removed (the shared CheckBox template's old horizontal
  StackPanel measured content at infinite width and silently disabled wrapping —
  its root became a Grid with a star content column).

### Design-language origin

The "precision instrument" language is the 2026-07-20 redesign; it grew out of
the speed-pill lookbook after "looks like 2012" feedback. Exactly-three window
sizes was Kuba's choice the same day. The dev-mode raw-temp dashed line and its
"now …°" label joined the amber set on 2026-07-27 — Kuba asked to
colour-differentiate the temp and wattage reference lines, so temperature became
the amber quantity and the power lines stayed monochrome.

## Behaviour contract

### Default profile

Kuba's hand-tuned settings were promoted to default first on 2026-07-21 and
re-promoted from his live profile on 2026-07-22.

### Stopped-fan kick

Default-on at 60 s / 20% / 20 s through 2026-07-21; **default false since
2026-07-22** (Kuba runs with the kick off). The editable-while-disabled rule is
Kuba's 2026-07-21 correction.

### Safety floor switch

Added 2026-07-29, Kuba's ask — "the same way other features have the turn on
turn off option". Verified by a scratchpad harness driving the real engine
against a fake backend: floor holds 30% cool → off stops the fan → curve's own
60% unaffected → back on restores → probe gated on/off with the switch.

### Zero snap

Added 2026-07-22; the threshold default was 30% and dropped to 20% later that
day. The "default curves" referenced by the no-band-snapped note are the
2026-07-22 re-promoted defaults.

### Stop probe

Added 2026-07-22. The continuous in-trial comparison is a superset of Kuba's
"recheck every 30 s" ask. State-machine scenarios verified by a scratchpad
console harness on 2026-07-22 (probe timing, in-trial rise + backoff, late rise
without backoff, unstable temps never probe). The 2026-07-22 defaults
re-promotion changed: stable band 2 → 3.5 °C, trial length 10 → 30 s, retry
backoff 300 → 60 s. "No trials above" (`StopProbeMaxTempC`) added 2026-07-27
(Kuba's ask), verified by a scratchpad harness the same day.

**Demand gate** (2026-07-27, from Kuba's chess-engine report): a CPU clamping
its own temperature reads perfectly "stable" at 180 W, and because the clamped
die can never "rise", an ungated trial held the fan at 0% at 178 W indefinitely
while the CPU throttled; harness C6 documents the latch.

### Thermal-budget control

Added 2026-07-24 ("control with power, not temperature").

**Headroom redefined 2026-07-27** (Kuba: "headroom is almost always at 100% no
matter what the temperature or the fan speed; it should almost only go down — up
without fans only when hot with no load"): the old pair (`E/surplus` +
slope-to-CEILING) read ∞ at any equilibrium under the ceiling — on this cooler,
nearly every real state — and even recovered to ∞ mid-warm-up as the climb
decelerated toward a hotter-than-wanted equilibrium with the fans still parked.
Replaced by the aim-referenced `TauSeconds` (guarded line, model + measured
prongs); headroom now recovers only when the fans step up or the load ends. The
dev-panel readout line was renamed from `lead` to `headroom` the same day.

**Prong gating redesigned later on 2026-07-27** (after Kuba's "temperature
rising and rising through 80° and the fans not kicking in"): the first cut gated
BOTH prongs on burst-quietness, which silenced the whole predictive layer under
a real game — a live draw never stops fluctuating (peak−avg ≈ 55 W for the
entire session), the gate never opened, headroom sat pinned at ∞ and only
reactive StepUpHold caught the climb — late, above the aim (harness S7
reproduces this with a realistic swinging load). The falling-trend veto
(slope < −0.01) was added later that day: the still-hot minute-average of a
just-ended load otherwise computed "seconds to the aim" while the die plunged
1°/s through it and fired a pointless ramp mid-decay — harness C7. The slope
prong's contamination is harness S3: an 8 s spike's die jump reads as a rush
toward the aim for as long as the fit can see it. Learning's long quiet
horizon: the 250 W spike train poisoned R(0) to ~0.78 through 30 s-"stable"
windows by pairing the still-elevated trend with trough power — a poisoned R is
what turns the ungated model prong into a false accuser; with honest learning
the margin alone keeps spike trains silent (150 W and 250 W verified: fans never
move, min tau 632 s). The wall-jump cost: a 188 W step is spike-indistinguishable
early on, fires at ~68° trend and peaks 80° die — the fuse stays the hard stop.

**One ramp step per slope window** (2026-07-26, from Kuba's "fans ramped
instantly to 100%"): the backward-looking measured slope re-firing every tick
used to climb the whole ladder in seconds. The gate-open brand exists because an
optimistically-wrong model otherwise argues the fan straight back down after
every predictive step — slow on/off hunt, harness S5.

**Step-down snap** (Kuba later on 2026-07-27: "after a step-down timer, snap to
the fan curve"): the old one-level-per-hold walk kept the fans dawdling ABOVE
the staircase for a hold per level after a load ended. Harness C10: 90→0 in one
snap, no intermediate levels, never below a branded level, slew still glides the
output. Draw-dimension hysteresis rationale: a constant load equilibrating
exactly AT the aim hunted 20↔40% across the ±HysteresisC temperature band, and a
game's minute-scale swells re-crossed it constantly (harness S7); stacking the
5/4 draw margin WITH the temperature band blocked the final step to silence at
warm idle (harness S5b).

**Upward aim enforcement** (2026-07-26, from Kuba's report "headroom dips
briefly, recovers to max, fans never kick in"): a settled equilibrium that a
frozen or unlearned model believed under the aim used to park a 90 W game at
~84° die with fans stopped forever, and a 188 W load at 86.1° — above its own
ceiling — showing "buffer 0.0 kJ · headroom ∞". Sustained forgiveness replaced
instant forgiveness on 2026-07-27 — instant forgiveness re-armed the descent on
every lull of a fluctuating load (harness S7).

**Model-poisoning incident (2026-07-26)**: found on Kuba's machine as base
52° / R flat ~0.08–0.10 on BOTH channels (the model claimed ~200 W dissipation
at 44 W draw → every energy-side prediction blind; partly legacy of the
pre-2026-07-25 bug where `--sim` runs saved sim-learned models into the real
profile). His profile was healed in place (learned values zeroed; backup
`profile.json.bak-2026-07-26` in `%AppData%\FanCurves\`). His margins —
`SteadyTargetMarginC` 20 (sustained aim 70°) and `RampLeadSeconds` 90 ("fans
should kick in much earlier"; ~70° die should mean fans, stated twice) — were
set the same day.

**Knob exposure**: 2026-07-25, Kuba: "add all the new parameters to be shown in
developer mode" — the former `private const` values in `PowerBudgetController`
became app-level profile settings with BUDGET INTERNALS sliders. 2026-07-27,
Kuba: "add separate line with slider options that are used in new algorithm" —
the `headroom: lead · ±band` readout line. That line was first committed as
concatenated interpolated strings (`Inv($"…" + $"…")`) and the tip didn't build
until the control-mode commit folded it back into a single `$"…\n…"` — origin of
the one-interpolated-string gotcha.

**Harness log**:

- **First harness (2026-07-24)**: burst immunity, predictive ramp, fuse with
  corrupt model, power step-down, C/R learning convergence — all verified.
- **Second harness (2026-07-25, the newly exposed knobs)**: a bigger ceiling
  margin ramps earlier and peaks cooler (first fan at 156/131/87 s for
  4/10/20 °C), a tighter aim settles higher (81/90/100 %), inverted margins
  clamp instead of misbehaving, extreme windows stay finite — but long
  trend/slope windows are the risky end: at 120 s/120 s the ramp waits until
  205 s and the die reaches 89.9 °, i.e. it only just stays under the fuse.
  (The OverrideTempC-below-90 gotcha was found in this harness's scenario 2.)
- **Third harness (2026-07-26, upward enforcement; sim-plant replica,
  deterministic)**: 90 W sustained now steps 0→20% ~8 min in and settles at ~71°
  die (was: parked at 84.2° with fans off forever); 188 W converges to 100%
  holding ~79.7° (the aim); 8 s/150 W spikes still never move the fans;
  learning-off behaves the same as learning-on thanks to the model-free prong +
  the brand; after the load ends the brand is forgiven and the fan winds back
  to 0.
- **Fourth harness (2026-07-27, the aim-referenced headroom; 10 scenarios by the
  end of the day)**, deterministic sim-plant replica, Kuba's margins (aim 70 /
  ceiling 86 / lead 90) plus a preset-defaults scenario: settled idle 44 W reads
  ∞ with fans off; a constant 90 W step gets fans at +70 s (trend 64°) and
  settles 65° at 40% with tau recovering ONLY on the fan steps; a 44→90 W creep
  over 8 min shows a 242 s visible countdown before firing at 66°; 150 W and
  250 W spike trains never move the fans (min tau 632 s, never near the
  trigger); 188 W reaches 100% in ~1 min peaking 80.1° die, no fuse; a frozen
  optimistic-corner model still gets fans via the measured prong and holds a
  stable 40% thanks to the ramp brand; preset defaults fire at 78.9° and settle
  70.7°; **S7, the report repro** — a realistic game (95 W mean swinging
  111↔167 W, bursts to ~155, Kuba's learned values, model reset mid-rise) —
  fires predictively at +58 s / trend 67° and then holds one steady 50% for ten
  minutes straight through the swings; S5b (90 W onto a warm 63° idle) fires at
  +56 s / 68.2° and the warm idle itself unwinds to fully-stopped fans.

**Control-mode default**: Power for its first day (2026-07-27), then Auto by
Kuba's call the same day.

### Futility edge + experiment latch

2026-07-27, Kuba's chess-engine report: fans at 100% "and I don't think it is
doing that much because the radiator is barely hot". His 9950X3D read 85.3° at
81, 90, 100% AND fans-off alike at ~180 W. Harness C1 caught the futility march
resuming at 81→90 exactly through the learning asymmetry the experiment latch
fixes (LearnSteady teaches only the visited anchor). The boost-clamp
observation — draw rose ~7 W per step all session at constant temp — motivated
counting fan-into-watts as futile. Net effect on his curve: 81% at avg 85.3°.
The `FutilityProbeEnabled` switch is from 2026-07-29; harness check: clamped die
at 85.3°/180 W peaks at 90% and settles back to 81% with the probe on, marches
to 100% with it off.

### Downward relief + power floor

Same night (2026-07-27), Kuba: "try lowering the speed; if the parameters stay
the same lower it, if they start rising raise the RPM" + "only if the sustained
load is below 190 W, add a slider" + "step-down hold applies to the first step
only, then instantly snap" — the downward-relief contract. Later that night,
Kuba: "200 sustained draw requires 80% fan, 100 requires 30%" — the power floor.
Both master checkboxes (`ReliefEnabled` / `PowerFloorEnabled`) date to
2026-07-28. With the power floor, the chess repro bottoms out ON the line (~64%
at 168 W — matching his original "lower it to 60%" better than the ladder's 50).

**Seventh harness (2026-07-27)**: C1 chess repro from his actual learned model +
margins in Auto (floor climb → one probe 81→90 → back, 25 s above 81%, then
relief settles ON the power-floor line at 64%, line never undercut); C2 90 W on
a fan-effective plant still fires and settles 40%/64°; C3 188 W from seeds on a
plant where 81% genuinely can't hold the preset aim still climbs to 90% (a
helping step's verdict clears — trend falls); C4 spike train silent; C5
floor-guard 40 W creep still one-steady-ON; C6 the ungated stop probe latching
0% at full load below the 78° probe ceiling (why the demand gate exists); C7
load-end during relief — no fan bump, unwinds to silence; C8 clamp shifting
85.3→88 mid-relief — floor restored in 17 s, no fuse; C9 draw over the relief
cap — floor never undercut; C10 post-load descent = one target snap +
power-floor glide, monotonic 90→0, fans off 94 s after load end.

### Power curve (Curve mode)

2026-07-27, Kuba: "can we create a curve for power consumption?" — the
direct-driver variant was chosen via AskUserQuestion. Verified by the **eighth
scratchpad console harness**: constant 180 W settles 65% steady; ±7 W swing
across a step edge never flaps; 8 s/250 W spike train at idle stays silent; fuse
latches instantly at raw 90° and releases clean; hot-but-low-draw lets the temp
floor win; empty power curve is tick-identical to the pure temp path; load-end
winds down to stopped in ~69 s. Editor render verified by a WPF harness PNG on
both axes.

### Control-mode switch + floor guard

Control-mode switch added 2026-07-27 (Kuba: "switch between temperature-based
and power-based mode" + "automatic option that considers both outputs"); default
was Power for its first day, Auto since Kuba's call later that day. The
inside-the-controller floor design is backed by harness A2's floor-blind
control: the outside-max design taught R(0) 0.55→0.35 by pairing 50 %-cooled
temps with the budget's parked 0%.

**Fifth harness (2026-07-27)**: A1 constant 90 W in Auto: budget target never
below the floor, predictive fire still at +69 s; A2 learning honesty + the
poisoned control; A3a sparse 150 W spikes: nothing moves; A3b dense spike train
whose 90 s average legitimately crosses the 57° step: the staircase's own 20 %
runs, power side silent at ∞ headroom — pure Temperature mode would do the same;
A4 `FloorPercent = 0` is tick-identical to the pre-change controller, so Power
mode is untouched. Plus a WPF reflection harness that clicks the switch (profile
follows, segments render; the `--screenshot` flow can't scroll the dev panel
that far down).

**Floor guard** (later on 2026-07-27, Kuba: "the power mode should take into
consideration that the heat buffer is being drove down by the temperature — add
this calculation to auto mode"): his telemetry that night showed the limit
cycle — ~37 W of desktop draw settles the die at 57–58°, exactly on the 57°
first step, so the floor cycled the fans on/off every 2–4 min all evening while
the budget read "headroom ∞ · demand 0" (model equilibrium 51° — optimistic, and
aim-referenced headroom only watches 70°). A model arm for the guard was tried
and cut the same day: one transient of ridge-inflated R(0)≈1.0 turned the 57°
line's small clearance into a false fire during a spike, and a model-eq floor
term in demand/step-down LATCHED a pessimistic model's fan on at true idle —
harness F4. The `FloorGuardEnabled` switch is from 2026-07-29.

**Sixth harness** (plant tuned to the telemetry: passive die eq ≈ 60° at 38 W):
old Auto 9 ON/OFF cycles per hour → guarded Auto one ON then steady 20 %, die
54.9°; true idle 26 W stays silent; draw-drop to 27 W stops the fan for good;
sparse 150 W spikes never move it; 90 W load parity with A1; a settled 40 W
creep fires the measured prong at +33 s so the budget glides in before the floor
ever rises (model-free — works from unlearned seeds); pure Power mode still
tolerates the same creep (58° < the 70° aim).

### Instant apply

2026-07-29, Kuba: "after a change is done in the developer settings, apply it
instantly". Motivating session: Kuba's 01:21–01:28 curve-editing session, where
the target followed a curve edit 27 s late. Verified by a scratchpad harness
(15 checks): filter snap down/up mid-hold and mid-slew, budget snap with output
jump, fingerprint stability against per-tick learned-value writes; harness C3:
the snap stopped at a still-branded level, correctly. The `InstantApplyEnabled`
switch is from the same day's switch inventory.

### Process priority High

Added 2026-07-29. A 32-core chess run starved the normal-priority UI thread
until Windows ghosted the window (blank → reappear), which read as "the app
closed and opened again"; the process never actually restarted (same PID across
the session — events.txt showed no startup line). Separate finding from that
night's logs: the 2026-07-28 14:10 reboot was an OS-level hard crash —
Kernel-Power 41, "restarted without clean shutdown" — not the app.

### `--sim` ReadOnly

Bug found 2026-07-25: every `--sim` run rewrote the real `profile.json` —
AutoAssign pruned the hardware IDs the sim backend doesn't know and saved
`sim/*` in their place. Auto-assignable headers heal on the next real launch,
but manual assignments do not — Kuba's Pump Fan header (never auto-assigned by
design) was silently lost that way. Fixed with `Profile.ReadOnly`.

## Status / open items

### Install verification (2026-07-23)

Installed & verified on real hardware 2026-07-23 (the X870 Steel Legend /
9950X3D build): v0.1.0 exe at `%LOCALAPPDATA%\Programs\FanCurves\FanCurves.exe`,
autostart task registered, PawnIO 2.2.0 installed. Control worked — the Quiet
preset stopped the CPU fans at idle within the first minute. Kuba manually
assigned the "Pump Fan" header (physically the second NH-D15 fan) to the CPU
cooler channel, as on the previous test setup.

### Chassis headers switched to DC — measured sweep (2026-07-30 ~02:00)

Kuba set **all four chassis headers to DC (voltage) mode** in the BIOS to test the
2026-07-29 hypothesis that the dead-at-low-duty header was one header left in DC.
Rebooted at 01:56; the case channel drove `control/2,/4,/5,/3` (four fans, all four
tachs alive). The header SET changed at 01:14:49 that night (was six headers with
fans on two), so only the same night's own before/after is comparable — the
2026-07-29 numbers refer to different headers.

Both eras' duty sweeps are hand-made: Kuba dragged the case curve points while
instant-apply snapped the output, so the telemetry is a break-away ladder.

Steady holds (duty unchanged ≥15 s), rpm per header:

| duty | PWM (01:14–01:47) | DC (01:56–02:06) |
|------|-------------------|------------------|
| ≤25% | all four stopped (25% held 5 min, all dead) | all four stopped |
| 26%  | —                 | stopped; `/5` crept to ~334 rpm once after 47 s, then died |
| 27%  | `/2 /4 /5` ~350 rpm, `/3` dead | stalls (part of a 42→32→27→26 glide) |
| 28%  | —                 | **all four ~570–630 rpm** |
| 30%  | —                 | commanded 22 s from a stop → never started |
| 35%  | —                 | all four ~890–950 |
| 37%  | all four ~960–1020 | — |
| 42–43% | all four, `/3` lagging 581 vs ~1120 | all four ~1109–1126, `/1` 592 mid-ramp |
| 45–50% | all four ~1150–1230 | all four ~1290–1390 |
| 100% | all four ~2320–2470 | — |

Break-away lag from a dead stop (time the duty had been held):

- PWM: 27% → `/2 /4 /5` at 14–15 s; `/3` first turned at 43% (9 s); 100% → 2–3 s.
- DC: 28% → 12–13 s; 35% → 3–5 s; 42% → staggered 1 / 9 / 12 s; 50% → 0–2 s.

So the long break-away lag is a **low-duty property in both modes** (14 s at 27% PWM
≈ 13 s at 28% DC), not a DC artifact. Spin-up to steady rpm at a fixed duty takes
~20 s in DC (298 → ~1300 rpm at 50%) — a fan crawling off stall, board-side voltage
ramp, or both; not distinguishable from this data.

Sustain failures in DC (fan already spinning, duty lowered): 50→14% died in 1 s,
28→24% in 1 s, and a 42→32→27→26% glide shed all four at 26% (`/5` lingered ~380 rpm
to 02:04:34).

CPU headers were NOT switched and are unchanged: at 20%, `CPU_FAN1` 331 rpm in 100%
of 271 steady samples, Pump Fan 0 rpm in 100%; at 40% both run (693/731).

Verdict: DC **cured the odd-header-out** (no header is the exception any more) and
lowered the all-four floor from 37% to 28%, but it **cost the quiet operating point**
— PWM held ~350 rpm at 27% on three headers, DC's slowest sustainable speed is
~600 rpm at 28%, because DC cannot run a P14 below its stall voltage while PWM
pulses full 12 V. Whether PWM's `/3` would have started somewhere in 30–37% was
never tested (the sweep jumped 27 → 43), so "43% floor in PWM" is a lower bound on
the untested range, not a measurement.

### Two low-duty header faults — full diagnosis (2026-07-29) and resolution (2026-07-30)

Moved here from CLAUDE.md when the faults were resolved; CLAUDE.md keeps the
condensed verdict and the enduring rules.

Both faults were diagnosed 2026-07-29 from the telemetry's `rpm_per_header`
column, and both reproduced under BIOS control — never an app bug.

(1) **The `CPU_FAN2/WP_3A` "Pump Fan" header could not hold a fan at the curve's
20% first step — proven header-side, not fan-side.** At a constant 20% the CPU
Fan header held its fan rock steady while the Pump Fan header alternated
0 rpm ↔ ~370 rpm every 10–60 s; both headers got the SAME duty from one channel.
**Swap test 2026-07-29 16:40** (the two NF-A15 exchanged headers): the rpm
signatures traded (CPU_FAN1 355→330, Pump 345→370) while the dropouts STAYED on
the Pump header — post-swap, at duty>0, CPU_FAN1 read zero in 1% of samples and
the Pump header in 64%. Both fans are good. Steady and matched from 40% up
(711/700) and at 100% (1544/1564) — a low-duty limit of that header. **The
header was healthy the same morning** (share of 20%-duty samples reading 0 rpm,
per hour: h04 0% and h05 0% over 3556 samples, then h14 68%, h15 98%, h16 67%,
h17 74%) and only went flaky from 14:12 on — after the BIOS session in which
every header was set to PWM output — so a setting on that header was a likelier
cause than a dying board. When it did turn it turned at the normal ~355–380 rpm,
so the duty reaching the fan was right; it was the drive that lapsed. (Fallback
fix if it had been the board: Noctua Y-cable, both NH-D15 fans off CPU_FAN1 —
~0.25 A, fine on a 1 A header; costs the second tach.)

(2) **`System Fan #1` (`/lpc/nct6686d/0/control/2`) was dead below ~40% duty.**
At 5% two case fans turned ~423 rpm and the third read 0; at 20% it was
705/706/0; only from 53% did all three run (1454/1435/1368), matching at 100%
(2366/2352/2398).

**Both faults were SUSTAIN failures, not start-up failures** (established from
ramp-down episodes in the telemetry — the break-away test for free): a fan
already spinning STALLED within one second of the duty reaching ~20%, while
identical fans on sibling headers held ~700 rpm there. Case channel
04:10:49→51, 53%→23%→20%: `1142|1116|…|1225` → `778|744|…|0`. CPU channel
14:09:14→15, 23%→20%: Pump `696` → `0`; same at 14:46:12, 16:23:55, 18:00:03.
Conversely the healthy headers **started these same fans from a dead stop at
5%** (17:36:56 0%→5%: two fans broke away within 2 s and settled at ~420) — so
no fan on this board needs a 20%+ "minimum duty", stiction was not the
mechanism, and no BIOS minimum-duty / PWM-gate value could fix a header that
cannot hold a turning fan. (A BIOS minimum-duty setting only governs the BIOS's
own control loop anyway — LHM writes the duty register directly, bypassing it
entirely while the app drives.) The remaining candidate was the header's drive
MODE: in DC mode "20%" is ~2.4 V, below stall — exactly the observed behaviour
and exactly the ~40–53% (≈5–6 V) break-away. The DC-mode sweep above confirmed
it: every header delivers exactly what its configured mode predicts, and DC
made all four chassis headers behave identically — which a failing header
cannot be argued into. Likely trigger: ASRock's **Auto** drive mode re-probing
3-pin vs 4-pin at each boot and guessing DC (explains the header measuring
perfect at 04:00 and flaky from 14:12 after a BIOS session, the culprit
appearing to move between sessions, and the Pump header surviving a "set
everything to PWM" pass — the water-pump header has its own menu entry).

**Resolution (2026-07-30, verified over the following morning).** After the DC
sweep, every header was set explicitly to PWM in the BIOS (~02:45; app session
from 02:51:49). Telemetry 03:00–11:53 (63 112 rows): Pump Fan header **0%
dropouts in 28 336 samples at 20% duty** (~371 rpm beside CPU_FAN1's ~334; the
previous afternoon it read 0 rpm in 64–98% of same-duty samples), and **all
four chassis headers statistically identical at every duty** — same stop/spin
pattern and rpm at 5/6/10% (~424 rpm when turning), no odd header out. Also
confirmed on PWM: an already-spinning P14 sustains rotation down to ~5% duty
(the 5%-duty samples split all-four-spinning vs all-four-stopped, i.e. history
dependence, not header variance), while from a dead stop nothing starts below
break-away (~27%).

## 2026-08-06 — power/budget control removed; the app is temperature-only again

Kuba's ask: "Remove all modes except for the temperature mode." Everything the
power side had grown since 2026-07-25 was deleted wholesale rather than hidden —
the modes ceased to exist, and `ResponseFilter` on the temperature staircase is
once again the only control path (plus the courtesy features it always had:
safety floor, zero snap, stop probe, idle kick, instant apply).

Removed (code lives in git history before this date):

- **`PowerBudget.cs`** — `ThermalModel` (learned mass / R anchors / base, with
  the learning guardrails) and `PowerBudgetController` (thermal-budget control:
  heatsink credit, aim-referenced headroom with model + slope prongs, StepUpHold
  branding with sustained forgiveness, the futility probe + experiment latch,
  downward relief, the power floor line, the Auto floor guard, and the
  hard-override fuse).
- **Power-curve ("Curve") mode** — the watts staircase (`PowerPoint`,
  `ChannelConfig.PowerPoints`, `FanCurve.FromPower` + the axis-generic bounds),
  its `ResponseFilter` instance in the watts dimension, the per-channel
  `FuseState` in the engine, and `CurveEditor`'s power axis + `CURVE °C/W`
  toggle.
- **The CONTROL MODE switch** (`ControlMode` enum, the `PowerControlEnabled`
  JSON bridge) and every power profile setting: averaging/hysteresis/lead,
  override + release, ceiling/aim margins, trend/slope/now windows, learning,
  futility, floor guard, relief, power floor.
- **UI**: the dev panel's right column (POWER CONTROL, AUTO FLOOR GUARD,
  FUTILITY PROBE, DOWNWARD RELIEF, POWER FLOOR, HARD OVERRIDE, BUDGET
  INTERNALS, LEARNED MODEL + reset button) — the panel is single-column 300 px
  again and the dev window shrank 1568×830 → 1336×830; the budget strip
  (`BudgetChart.cs`) — the history strip is the only strip, and the freed row
  goes to the curve editor; the ceiling/aim reference lines in the history
  strip; the power reference lines + right-hand watts scale in the curve chart;
  the power-sensor SOURCES list; the why-chip reasons StepUpHold / BudgetHold /
  BudgetRamp / HardOverride / PowerCurve.
- **Telemetry**: the CSV dropped trend_c, watts, watts_avg, budget_kj,
  headroom_s, demand_pct, ceiling_c, aim_c, slope_cps, base_c, r_cpw, mass_jpc
  (12 of 24 columns); the settings line dropped the power tokens; the day's
  real CSV was deleted so the header matches (documented schema-change rule).
  The history spill record shrank 26 → 10 bytes (~0.9 MB/channel/day).
- **Backends**: power sensors are no longer enumerated (LhmBackend's
  `SensorType.Power` case, the sim's `sim/cpu-pwr`/`sim/gpu-pwr`); AutoAssign
  no longer wires package power. The sim keeps its honest thermal plant — only
  the sensors went.
- The stop probe's power-demand gate went with `DemandLevel`; its protection
  against trial-stopping a die-limited load falls to the "No trials above"
  temperature ceiling (default 78°, well under a clamped die), which is exactly
  what Temperature mode relied on before this change too.

One deliberate tuning consequence: the Quiet preset's CPU staircase used to cap
at 50% ("sustained-load speed comes from the power side in Auto"). With the
power side gone that cap would be the ceiling forever, so the preset grafts the
original v0.1.0 temperature-only top steps above Kuba's hand-tuned low/mid
bands: 20:0 · 50:10 · 55:20 · 62:40 (his) + 70:50 · 76:65 · 84:81 · 88:90 ·
92:100 (v0.1.0). Kuba's live profile.json was not touched — at removal time it
held a hand-made high-duty test curve (90% from ~21–24° avg, floors/snap/probe
off), presumably part of the chassis-header EC investigation.

Saved profiles keep loading: only fields were deleted, none renamed, so the
orphaned power values are ignored and dropped on the next save.

## Rust port — phase 1: core + parity (2026-08-06)

Kuba's decision after a resource-usage review: port the app to Rust, with the
goal of minimal footprint and a universal (Windows + Linux) build. Target
architecture from that discussion: a small headless engine daemon per OS plus
an on-demand egui UI, native hardware backends (PawnIO + NCT6686D on Windows,
hwmon/sysfs on Linux) replacing LibreHardwareMonitorLib eventually. The
same-day temperature-only removal shrank the port surface considerably — the
thermal-budget controller no longer needed porting.

Phase 1 landed the `rust/` cargo workspace: `fan-core` (curve, filter, kick,
probe, profile, engine, backend trait, sim plant — one module per C# file) and
`fan-daemon` (jittered tick loop, auto-assign port, BIOS handback on drop).
Parity with C# is enforced by `rust/parity-harness`, which drives the REAL
FanCurves.Core through deterministic scenarios (~5,500 ticks: spikes, band
descents, zero-snap bands, apply-now jumps, probe fail/backoff/max-temp,
kick cycles) and writes golden CSVs that `cargo test` replays through the port
— matching at 1e-9, in practice bit-identical. First run: 29 unit + 6 golden
tests green; the daemon loaded the real profile.json unchanged.

Toolchain installed the same day (rustup 1.29 + VS Build Tools 17.14 via
winget). Smart App Control had been switched off earlier that morning, which
unblocked local builds generally.

## Rust port — phase 2: telemetry + IPC (2026-08-06)

The daemon became a complete headless engine. TelemetryLog ported with the
C# schema, number formats ("0.#"/"0.0"/"0" trims) and behavior vocabulary kept
identical — verified live when the Rust daemon appended rows to the same
telemetry-sim CSV a C# --sim run had created that morning, header untouched.
Local-time offset is captured once at startup (std has no timezone database;
the `time` crate's lookup is only safe pre-threads), so a DST flip mid-run
shifts log timestamps until restart — accepted, documented.

IPC: local socket `fan-curves-daemon.sock` (named pipe on Windows) speaking
line-delimited JSON — ping/status/profile/set_profile/preset/apply/pause/
shutdown. Binding the socket doubles as the single-instance check, and
`shutdown` is the daemon's exit.signal. `--send` makes the binary its own
client. Verified end-to-end: preset adoption over IPC instant-applied within a
tick (Quiet → Performance, CPU 0% → 45% at the same temp), pause released to
BIOS, shutdown exited cleanly with the "headers to BIOS" marker flushed.
Read-only guard confirmed: preset via IPC on the real profile answered
"saved":false. Footprint with IPC + telemetry live: 5.6 MB working set / 1.0 MB
private. Service/autostart wiring deferred to the hardware-backend phase.

## Rust port — phases 3 + 5: egui UI v1, Linux hwmon (2026-08-06)

Phase 3 (fan-ui): the precision-instrument look translated to egui — layered
near-black cards, monochrome white, amber strictly live-data. Hero average,
channel selector, readouts, why-chip line, staircase chart with the amber
operating dot and raw-temp dashed vertical, a 10-min client-fed history strip,
presets/apply/pause over IPC. Repaint only on fresh poll data (1 Hz). Verified
live against the daemon (screenshot in docs/screenshot-rust-ui.png). Two
gotchas earned their comments: egui Color32 is premultiplied (white-at-alpha
via equal components — components above alpha render as a solid white pill),
and from_white_alpha is not const so palette constants use the premultiplied
form. v1 excludes curve editing/undo/dev panel/scrollback. UI process costs
~115 MB WS while open; acceptable because it is on-demand and exits — the
resident budget stays the daemon's ~6 MB.

Phase 5 (hwmon.rs): the Linux backend in ~200 lines of std::fs — hwmon
enumeration, temp/tach reads, pwm writes with pwmN_enable save/restore as the
handback. The daemon's new Backend enum keeps FanEngine statically dispatched.
Cross-checked with cargo check --target x86_64-unknown-linux-gnu (which caught
a real move bug); honest status: not yet exercised on a Linux machine.

## Rust port — phase 4: native Windows backend (2026-08-06)

LibreHardwareMonitorLib replaced by ~600 lines of Rust talking to the same
signed PawnIO driver. Transport is DeviceIoControl on \?\GLOBALROOT\Device\PawnIO
(LHM's own approach — no PawnIOLib.dll link); the official signed LpcIO and
AMDFamily17 0.2.10 modules are embedded with include_bytes!, because the driver
verifies module signatures and refuses self-compiled ones.

Protocol transcribed from LHM's Nct677X.cs (the NCT668x branch) and
cross-checked against Linux nct6683.c. Sequence gotchas worth remembering:
ioctl_find_bars must run while the chip is still in config mode (otherwise
every later port access is ACCESS_DENIED, which reads as "EC dead" rather than
an error), ioctl_select_slot wipes discovered BARs, and the EC page register
must always be released to 0xFF — including on error paths — or other tools
block on it.

Deliberate deviations from LHM: (a) errors are never masked as zeros (LHM's
Execute returns a zero-filled buffer on failure — that is precisely how "Tctl
reads 0" once hid a dead driver for a session); (b) the restore path writes
back the firmware's saved mode bit explicitly instead of LHM's `mode & ~saved`
shorthand; (c) all 8 headers are exposed — the FANOUT_CFG capability probe
suggested by the Linux driver hid two headers this board really does drive.

Identifier compatibility became a design rule after a near-miss: the first
implementation invented its own id namespace, and a real-backend run would have
saved profile.json with ids the C# app cannot resolve — whose AutoAssign would
then prune them and re-assign, silently destroying the manual Pump Fan pick.
The backend now emits LHM's exact strings (/lpc/nct6686d/0/... and
/amdcpu/0/temperature/{2,3,4}), and the daemon treats the shared profile as
read-only unless --save-profile.

Verified live against the running WPF app (elevated, monitor-only, scratch
profile): NCT6686D id D441, EC base 0xA20, PawnIO 2.2.0; CCD1 55-58 deg and VRM
53 deg matched the C# telemetry rows second-for-second, both apps computed 20%
CPU / 10% case, and profile.json was untouched. The PWM write path remains
hardware-unverified — the elevated self-test (--selftest-write 7 40, on the
empty System Fan #6 header) is the pending step.

### Write-path verification (2026-08-06, same day)

The first self-test run was inconclusive and worth recording as a lesson in
choosing the right readback. It printed only the mode register and the duty
register: mode read 0xFF (so `mode | (1<<7)` changed nothing — the BIOS already
marks every channel manual on this board) and duty read 0% before, after the
write, and after restore. Nothing in that output could distinguish "the write
failed" from "the write worked and this register doesn't show it".

Dumping ALL eight channels' command byte (0xA28+i), output duty (0x160+i), mode
bit and rpm settled it in one run:

- ch7's COMMAND register went 0x80 -> 0x66 (the 40% asked for) -> 0x80 after
  restore, with channels 0-6 untouched throughout. Write handshake and handback
  both correct.
- ch7's OUTPUT duty stayed 0x00 the whole time: the EC does not drive a header
  with nothing attached, so 0x160+i can never prove a write landed. The command
  register is the authoritative readback.
- The live control group validated the whole register map: ch0/ch1 read 0x33
  (20%) and ch2-ch5 read 0x19 (10%) — exactly what the running WPF app was
  commanding at that moment through LibreHardwareMonitor. Two independent
  implementations agreeing on the same registers.
- 0xA00 = 0xFF on this board, i.e. all eight channels already flagged manual by
  firmware. The restore path leaving the saved bit alone is therefore the
  correct behaviour, not a no-op bug.

Windows backend is now verified end to end (detect, reads, writes, handback).
Still untested: the daemon actually holding the headers for a sustained period,
which needs the WPF app stopped first.

### First live handover: the Rust daemon takes the fans (2026-08-06 evening)

Kuba's ask, "run it and close the .NET version". exit.signal stopped the WPF
app (headers to BIOS), then the Rust daemon started elevated on the real
backend, loaded the same profile.json, auto-assigned the identical sensors and
headers, and drove the full MacBook sequence on real hardware: 40% at 64.8 deg
avg, step-down hold 25 s, hysteresis, slew ramp down to 20%, both NH-D15 fans
at ~330/373 rpm — the same speeds the C# app produced at the same duty. Real
telemetry-*.csv and behavior.txt rows written in the shared schema, and
profile.json was NOT modified (read-only default held).

One real bug surfaced only in this configuration: the elevated daemon's named
pipe was unreachable from a non-elevated client (access denied), so the UI —
which is deliberately a normal user process — showed OFFLINE and its
auto-spawned fallback daemon could not bind either. A high-integrity process's
default pipe DACL excludes medium-integrity clients. Fixed by creating the
listener with an explicit descriptor, SDDL D:(A;;GA;;;IU): generic-all for
Interactive Users, i.e. whoever is logged in at the console, rather than
Everyone (a fan controller should not take orders from a service account or a
remote session). After the fix the non-elevated UI connected immediately and
showed live hardware: 60.7 deg average, 20%, 329 rpm.

Footprint in the live configuration: daemon 6.5 MB working set, UI 105 MB while
its window is open (the reason the UI is a separate process that exits).

Not done: autostart. The Rust daemon has no scheduled task and no tray, so a
reboot brings the WPF app back through its existing task — the intended safe
default while the port is still new.

## Rust UI phase 2: developer mode (2026-08-06 night)

Kuba's feedback after the live handover: "the app is not feature complete
comparing to the .NET version ... e.g. no developer mode". A full inventory of
the WPF UI was extracted first (simple mode, every dev group with exact ranges
/ steps / value formats / tooltips, curve-editor interactions, strip drawing
and scrollback rules, chrome, and the Custom/undo state rules) and used as the
port spec rather than working from memory — several ranges guessed beforehand
were wrong (hysteresis is 0-8 not 0-10, ramp up 0.5-20, ramp down 0.5-10,
step-down hold 0-60).

Landed: all eleven groups in the original order, master-checkbox-as-header,
45% dim when off but still editable, WPF label text and FormatAvg duration
wording, the non-linear averaging notch mapping, the sensor-history notch list
with the RAM estimate, and SOURCES with live per-row readings plus the
one-header-one-channel exclusivity.

Three supporting pieces were needed underneath. Profile::apply_settings copies
settings IN PLACE — the existing set_profile path calls FanEngine::replace_
profile, which clears the filters and would turn every slider nudge into an
averaging-window reset. Profile::assign_control centralises header exclusivity
(its first version had the unassign branch inverted; the unit test caught it).
The daemon grew update_profile and inventory.

Two egui layout lessons worth keeping: a child Ui inside a horizontal parent
inherits horizontal flow, so the panel column needs an explicit
allocate_ui_with_layout(top_down) or the groups tile sideways; and
with_layout(right_to_left) inside a vertical Ui claims ALL remaining height,
which stretched one group to the full window until the value labels were moved
into a horizontal row.

Still missing versus the WPF app, in priority order: curve editing (drag/add/
remove) and undo/redo, why-chip parity in the chart corner, history scrollback
+ hover crosshair with the two-tier spill storage behind it, tray presence and
the three-size window cycle.

## Rust UI phase 3: editing, undo, and layout matched to the .NET app (2026-08-06 night)

Kuba: "look at the old application and look at the Rust version, it's looking
different, it has different layout, make the layout of the Rust version similar
to the .NET." Done by literally screenshotting the WPF app (--sim --dev
--screenshot, safe while the Rust daemon drove the real fans) and comparing.

Structural corrections that came out of that comparison: the WPF grid is
252 | * | Auto, so the dev panel belongs on the RIGHT, not between the hero and
the chart; the channel selector is a segmented control in the CHART CARD
header, not a list in the sidebar; presets are CARDS in the sidebar with title
+ subtitle and a tick, not top-bar chips; pause is a full-width sidebar button;
and everything in the middle column - channel header, curve, hint, history
strip - lives inside ONE card, while the dev panel is one card with
letter-spaced headers rather than eleven separate boxes.

Also landed: curve editing (drag, double-click add, right-click remove) with
the WPF hit radius, snapping and band clamps, committing on mouse-RELEASE so a
drag is one undo entry; undo/redo with both entry kinds (TuningSnapshot moved
into fan-core so a preset overwrite and an undo restore share one definition);
the why-chip in the chart corner with the original wordings; and chart fixes
found in the inventory - the strip now uses the curve chart's 15-100 C scale,
index-based X, the 0/50/100 grid, fan ON/OFF ticks, and breaks the raw trace on
missing samples instead of bridging them.

Two egui specifics worth remembering: a Frame inside a horizontal row does NOT
constrain its own width - a right-to-left layout inside it claimed the space
reserved for the dev panel, so the exact region has to be allocated first with
allocate_ui_with_layout; and the default font has no U+2713, so the preset
tick is drawn with two line segments rather than typed.

Still open: history scrollback + hover chip (needs the two-tier spill storage),
CLEAR/LIVE, stopped-time spans, tray presence, and the three-size window cycle.

## Rust UI phase 4: icon, strip interaction, window sizes (2026-08-07)

Icon: read the exact geometry out of the C# source rather than eyeballing it —
MainWindow.xaml's canvas (blade ellipses centred at (10, 4.8), radii 2.5 x 4.2,
rotated 0/120/240 about the centre, hub 2.1, white alpha 0xD9) and
TrayIcon.DrawIcon's 32x32 (near-black disc, white ring at alpha 80, same
blades, hub radius 3). One module serves both. egui has no rotated-ellipse
primitive, so a blade is a sampled convex polygon; the icon is rasterised at 4x
supersampling with a rotate-into-blade-space ellipse test. Verified by cropping
and zooming both title bars: one blade up, two spreading down, in both apps.

Strip interaction: hover crosshair with markers on both traces and the readout
chip (clock, ago, avg, now, fan %), one-line wording with a two-line fallback
when the plot is narrow. Samples now carry a wall clock, and the local UTC
offset is captured once at startup (std has no timezone database, same
constraint the daemon's telemetry hit). Fan turn-OFF to next turn-ON draws as a
dim span with an m:ss label that skips when it would collide with the previous
one and stays open while the stop is still running. CLEAR wipes every channel.

Window: the three-size cycle (fixed, quarter, maximised) with the button
labelling the NEXT size, and dev-mode toggling re-applying that mode's fixed
size.

Deliberately NOT ported: the title-bar glyph's perpetual spin. The WPF app caps
it at 20 fps; in the port it would mean 20 composition passes a second for as
long as the window is open, against a UI whose rule is to paint once per engine
tick. The glyph is static.

Still open: history SCROLLBACK (wheel/drag/LIVE), which needs the two-tier
spill-file storage first — the port holds 600 samples in RAM and nothing on
disk; tray presence and the close-to-tray / autostart switches, which need a
decision about whether the daemon or a tray helper owns residency; and custom
window chrome.

## Rust port: autostart, and the residency question answered (2026-08-07)

The port could not survive a reboot — the WPF app's logon task brought it back
and the daemon stayed dead — so "which process is resident" had to be settled
before autostart meant anything. Answer: the DAEMON is resident, the UI is
on-demand and exits. That is why there is no close-to-tray in the port: the
window is not the thing that needs to stay alive, and keeping a 100 MB egui
process parked in the tray would undo the reason for the port.

Mechanism is the WPF app's: a Task Scheduler logon task with /RL HIGHEST,
because a HKCU Run key cannot elevate and Super I/O access needs administrator.
Registered under its OWN name (FanCurvesDaemon) so both apps' tasks can coexist
and be toggled separately.

Deliberately not automatic. Two controllers writing the same headers every
second is last-writer-wins, so enabling autostart is an explicit act:
--install-autostart, the set_autostart IPC command (the daemon is already
elevated, so a normal-privilege UI can ask), or the sidebar checkbox. The
daemon prints the residency situation at startup, detects the WPF task, and
warns when both would start; the UI repeats the warning above the switch.
Verified: non-elevated attempts fail with a clear message rather than
half-working, and the daemon correctly reported "daemon off, WPF app's task
ALSO registered" on this machine.

## Rust UI phase 5: two-tier history and scrollback (2026-08-07)

The strip could only ever show ten minutes, because the port held 600 samples
in RAM and nothing else — so scrollback was a STORAGE task before it was a UI
task. Ported the C# two-tier design: the ring stays exact for the live window,
and every sample is also appended to a per-channel spill file as a fixed
10-byte quantized record (u32 seconds since 2020, three i16 tenths). Only the
disk copy is lossy, deliberately below display resolution. Delete-on-close on
Windows, unlinked immediately on Unix, so a crash cannot leave a file behind;
any file error degrades silently to RAM-only, because history is a convenience
and must never take the UI down.

The viewport anchors on ABSOLUTE sample indices, which is what makes incoming
ticks leave a scrolled window alone and lets CLEAR strand an anchor harmlessly
rather than silently re-pointing it at different data. Wheel pans ~1 min per
notch (10x with Shift), drag follows the cursor with a fractional remainder so
slow drags still move, double-click and LIVE return to now, and reaching the
live edge drops the anchor so the view resumes following. While scrolled the
amber live dots vanish and the right edge prints the window-end clock instead
of "now" — the WPF distinction between watching and reviewing.

Four unit tests cover the parts that are easy to get subtly wrong: a spill
round-trip past the ring, scroll-and-snap-back, CLEAR stranding an anchor, and
NaN surviving quantization as a gap rather than becoming a real reading.

Remaining and deliberately NOT done: a tray icon with close-to-tray (residency
belongs to the daemon in this architecture, so the tray has no job — the window
is disposable), and custom borderless chrome (cosmetic).

## Rust port: tray launcher (2026-08-07)

Kuba asked for "a tray purely as a launcher", which is the right shape for this
architecture: the daemon is resident and the UI is disposable, so there is
nothing to minimise INTO the tray — it is a place for the app to live in the
notification area and a way to open the window.

Own process, and NON-ELEVATED deliberately. The daemon holds administrator for
Super I/O access, and any process it spawned would inherit that token — the UI
would silently run as admin, which also defeats the point of the pipe DACL work
that lets a normal-privilege UI talk to the elevated daemon. A separate normal
process launches a normal UI.

Hand-rolled Shell_NotifyIcon over windows-sys instead of a tray crate, keeping
it at 313 KB / ~10 MB: message-only window, WM_APP callback, popup menu,
5 s tooltip refresh reusing the same temps-to-percent wording as the WPF tray.
Double-click opens the UI; the menu offers open, pause/resume straight over
IPC, and close-tray — which explicitly does NOT stop the daemon, so closing it
never touches the fans.

The icon rasteriser moved from fan-ui into fan-core so the window icon and the
tray icon come from one definition rather than two copies of the same geometry.

Verification note: the process runs and Shell_NotifyIcon accepted the icon (it
exits with an error otherwise), but Windows 11 files new tray icons into the
overflow flyout, and a scripted click on the chevron did not land — so the icon
was not visually confirmed in the notification area. Drag it out of the
overflow to pin it.

## Rust port: daemon-owned strip history — the UI stops starting from scratch (2026-08-07)

Kuba: "the graph history should not start from scratch when you launch the
UI." The strip's samples were collected by the UI process itself (one per
status poll), and the UI fully exits on close — so every launch began with an
empty strip. The fix follows the architecture instead of fighting it: the
daemon is the resident part, so the daemon owns the history.

- `ChannelHistory`/`Viewport` moved from fan-ui into `fan-core/src/history.rs`
  and both processes keep one. The daemon records a sample per channel per
  tick around the clock, retaining ~24 h: `KEEP = 86 400` samples, and the
  spill file compacts to the newest day once it holds two (one ~0.9 MB rewrite
  a day per channel, absolute indices preserved), so a daemon that runs for
  weeks never grows the file unbounded.
- IPC: `status` gained per-channel `{first, total}` retention bounds;
  `history` pages samples by absolute index (≤4096 per reply, compact
  `[wall, avg, raw, out]` rows with nulls for missing readings, ranges inside
  the ring served exact with no disk I/O); `clear_history` wipes every
  channel. The daemon-side `respond()` grew a unit test covering bounds,
  paging, the chunk cap, null round-trips and clear.
- The UI is now a MIRROR: on every (re)connect it wipes its local store and
  backfills everything the daemon retains (chunked oldest→newest; a full-day
  backfill is ~21 round-trips, under a second), then follows along one sample
  per poll. Samples therefore come from daemon TICKS, not UI polls — two
  windows, or the same window closed and reopened, see the same series.
  CLEAR goes through the daemon (a mirror-only clear would refill on next
  launch). A daemon too old to serve history is detected per status reply and
  the UI falls back to the old poll-synthesized samples.
- `HistorySample` lost its UI-relative `t` (seconds since connect); the
  "ago" and stopped-span math now uses wall-clock differences, which is what
  makes backfilled timestamps read correctly in the hover chip and spans.
- The socket name was consolidated into `fan_core::ipc_socket_name()` — the
  daemon, UI and tray each had their own copy of the constant — with a
  `FAN_CURVES_SOCKET` env override so a development daemon+UI pair can run
  beside the live stack. That override is also how this change was verified
  end-to-end on a machine whose real daemon was busy driving the actual fans:
  an isolated `--sim` daemon + UI on a test socket, launched twice, with the
  second launch showing the full timeline recorded while no window existed.

Deployment note: the live stack runs from `rust/target/release`. The UI and
tray are non-elevated and were swapped in place (rename the locked exe aside,
rebuild, restart), but the daemon runs elevated and a non-elevated session
cannot restart it — registering the autostart task just to trampoline
elevation was deliberately not done (autostart stays an explicit act). The
old daemon keeps running from `fan-daemon-old.exe` until an elevated shell
swaps it; history accumulation starts at that moment.

## Chassis-group kill events — investigation journal (2026-07-30 → 2026-08-03)

Moved here verbatim from CLAUDE.md on 2026-11-13. CLAUDE.md keeps only the
enduring rules; this is the full journal. The Arctic P14 Pro case fans were
replaced with Noctua NF-A14 PWM on 2026-08-03, which removed the low-duty
break-away trap; whether the EC override itself still occurs was not re-tested
after that.

- **OPEN (2026-07-30 afternoon): chassis-group kill events + the low-duty
  break-away trap.** Distinct from the resolved sustain fault. With a test
  curve holding the case fans at 5–10% duty, every ~30–45 min ALL FOUR chassis
  headers cut out within one tick (~475 rpm → 0 with no coast-down; garbage
  tach reads — 907, 10 810 — exactly at the transition) at CONSTANT commanded
  duty. Kills observed 12:47:42, 13:19:42, 13:47:39, 14:31:05, 15:04:34. The
  CPU headers on the same NCT6686D, written identically every tick, show zero
  anomalies in 96k samples over the same hours; behavior.txt and the Windows
  System log are silent at those instants; no other monitoring software
  running. The same signature exists in the 2026-07-29 telemetry (pre-PWM-fix),
  including one kill at 53% duty that self-healed within seconds — so the kill
  pulses likely fire at every duty and only become visible outages below
  break-away (~27%), where a stalled P14 needs stochastic minutes to restart
  (measured at 10%: 2–7.5 min; at 5%: never). Emergent limit cycle follows:
  kill → stall → case temp climbs → curve steps 5→10% → break-away minutes
  later → cools → back to 5% → next kill ("once working, once not"). Prime
  suspect: the ASRock EC periodically re-asserting its own chassis-group fan
  config — a re-assert on the CPU group would command ≈ the app's own duty and
  stay invisible, which explains the group asymmetry. Diagnostic + likely fix:
  set the BIOS chassis fan curve to a constant moderate duty (~50–60%), so a
  re-assert pulse spins the fans UP for a second (visible spike, self-rescuing)
  instead of down to 0 — if the outages become 1 s rpm spikes, the theory is
  proven. App-side hardening either way: keep case bands out of the 1–27% trap
  zone (zero snap ~28–30; OFF in the current test profile) — 0% or ≥28% means
  a kill either costs nothing or self-heals in seconds.
  **Update 2026-08-02 (three more days of telemetry, 07-30→08-02):** the kills
  persist every ~5–15 min whenever the case band sits at 10–20% (42 group stops
  on 07-31, 24 on 08-01; at 20% duty the fans stood still for 53–90% of all
  samples), CPU headers still spotless across all four days — and the
  "≥28% self-heals in seconds" rule is now DISPROVEN: on 08-02 15:55–16:25+,
  headers control/3 + control/4 sat at 0 rpm at a commanded 37% for 30+ minutes
  while `FanEngine` rewrote duty to all four headers every tick (unconditional
  `SetControl` loop) and control/2 + control/5 ran ~985 rpm alongside. So the
  override can LATCH individual chassis channels for tens of minutes, not just
  pulse the group; which pair is affected varies between events. The tach-freeze
  alternative was ELIMINATED by eye 2026-08-02 ~16:30: during the latched
  episode Kuba saw two chassis fans spinning, one fully still and one
  repeatedly twitching — jerking slightly and falling back — i.e. the fans are
  physically stalled and the twitcher is getting brief drive pulses that are
  immediately cut, consistent with the app's 1 Hz duty write landing for a
  fraction of a second before the EC re-zeros the channel (a write-fight the
  app loses). Note this also caps what the stall-rescue feature can promise:
  a 100% rescue pulse fights the same fight. SCEWIN nvram dumps CANNOT audit any of this — ASRock's H/W
  Monitor per-header config is not in the AMI setup NVRAM (the whole 391 KB
  export contains only 3 AMD-CBS fan items). Next steps unchanged (BIOS
  chassis curve at constant 50–60% as the EC-re-assert litmus test) plus a
  candidate app feature: per-header stall rescue — commanded >0 with tach 0
  for N s → pulse that one header high for a few seconds, then restore.
  **Tach floor (2026-08-03, verified by eye):** the NCT6686D reads 0 rpm below
  roughly ~300 rpm — at 10% duty both NH-D15 fans visibly spin (~250–280 rpm)
  while the app and `rpm_per_header` show 0. A zero read is only proof of a
  stopped fan when the expected speed is comfortably above ~300 rpm; below
  that, telemetry cannot distinguish slow-spinning from stopped (matters for
  any stall-rescue feature and for kill-event analysis at very low duties).
  Case fans replaced 2026-08-03 with 4× used Noctua NF-A14 PWM (OLX, 270 zł
  set) — min ~300 rpm, documented start at any duty >0%, no fan-stop trap;
  the Arctic P14 Pros (27% break-away) are retired from the chassis headers.
  **Update 2026-08-02 evening (after Kuba's new BIOS settings, reboot 21:27):
  the override is active FROM BOOT and its release correlates with the case
  temp crossing 50 °C.** From 21:31:33 the app commanded a constant 27% and all
  four chassis fans sat at 0 rpm for a full 30 min — the same 27% that
  breaks these fans away from a dead stop in ~15 s when the headers are free.
  At 22:01:22 the raw case temp touched 50.0° (curve dipped the duty
  27→10→27 over the next 40 s) and at 22:02:04 THREE of the four headers
  released simultaneously (0 → ~630 rpm within 2 s at the same 27%);
  control/4 stayed in the fight — for the rest of the 22h hour it read 0 in
  37% of samples and only ~390 rpm (vs siblings' ~630) when turning, i.e. the
  visible "twitcher": drive pulses landing between EC re-zeros. Same-day
  earlier sessions fit the same picture: h16–h17 had control/4+3 pinned at 0
  through TWO reboots (17:27, 17:41) and every duty change, while case temps
  stayed below ~50°. Working hypothesis sharpened: the EC enforces the BIOS
  chassis-fan state — including its own fan-stop/zero region below a ~50 °C
  board temp — against the app's writes; the group releases when the EC's own
  temp source crosses its threshold and the EC starts commanding nonzero
  itself. Duty-change dislodging is the weaker alternative (contradicted by
  h17: reboots + ramps didn't free control/4+3). Consequence: BIOS chassis
  settings must have NO fan-stop / 0% / "silent" low-temp region — a constant
  50–60% chassis curve (the standing litmus test) makes an EC win spin fans
  UP instead of down, and per-header "Allow Fan Stop"-style toggles must be
  off. CPU channel remains spotless all day, incl. the Pump header at 20%
  (~370 rpm steady — the 07-29 fault stays fixed).
  **Continuation 22:30–22:35 (this session's telemetry check):** Kuba's curve
  edit landed 22:30:48–55 (dropped the 50:10 and 58:20 points, bumped
  37:27 → 37:28); within seconds ALL FOUR headers jumped ~640 → ~725 rpm
  (+~90 rpm for a 1-point duty change — more than PWM scaling explains,
  consistent with an EC state flip at the same moment) and control/4's
  0↔~300 rpm cycling STOPPED: continuous clean spin from 22:31:00 (last
  stall 22:30:44), still ~715 rpm at 22:35 with the case temp back at 43° —
  well BELOW the ~50° release point, and the EC zero-enforcement did not
  re-engage. So either the EC's own curve has wide hysteresis / releases
  latch-like once tripped, or the 50° correlation was coincidental with the
  duty wiggle. Watch item: if control/4 resumes cycling at 28% duty while
  the case temp stays in the 40s, the temp-threshold theory is out and
  per-header hardware (fan or header on control/4 — also half of the
  afternoon latched pair) moves up; distinguishing test remains the July
  method: physically swap the fans on control/4 and control/2 and see
  whether the cycling follows the header or the fan. Not DC mode: only 9
  garbage tach reads (>2500 rpm) in 13 199 Case rows all day — rule (c)'s
  DC signature is absent.

## 2026-11-13 — repository cleanup: the WPF app is gone, Rust is the app

Kuba: "This is your repository. Clean it up. Don't keep backward compatibility."

- **Removed the WPF/.NET implementation** (`src/`, `FanCurves.sln`,
  `dev-watch.ps1`) and the C# `parity-harness`. The last tree with the WPF app
  is tag `v0.3.1`; its CLAUDE.md there documents the WPF layout, design
  language, three window sizes, tray behaviour and release procedure.
  Everything in this file above the Rust port sections describes that app.
- **The Rust workspace moved from `rust/` to the repository root**; the
  Windows install scripts moved to `windows/`. Workspace version 0.1.0 → 0.4.0
  (the repo's tags were already at v0.3.1).
- **Golden traces are frozen.** They were generated by the C# core; with it
  gone they are plain reference traces replayed by `tests/golden.rs`.
- **Compatibility code removed**: the `--save-profile` flag (a real daemon
  always saves; only a simulation is read-only), the `set_profile` IPC command
  and `FanEngine::replace_profile`, the WPF-task conflict detection and its
  `autostart_conflict` IPC field, the UI's fallback for daemons without
  history, `Backend::Nct` (the Windows backend wraps the NCT6686D), and the
  profile fields only the WPF app read (`AutostartEnabled`,
  `MinimizeToTrayOnClose`, `HighPriorityEnabled`, `SensorHistoryHours`) with
  the two dev-panel controls that edited them and did nothing in the daemon
  (HIGH PROCESS PRIORITY, SENSOR HISTORY).
- **A simulation no longer loads the real profile.** Since auto-assign started
  preserving unknown ids, `fan-ui --sim` on a configured machine showed
  channels with no readings. It now runs the built-in defaults, unsaved.
- **One installer**: `windows/install.ps1` handles both the first elevated
  install and an unelevated update (the tasks already point at the install
  directory). `deploy-daemon.ps1`, `start-daemon.ps1`, the per-install profile
  backup and the WPF handover steps are gone. `fan-daemon --send <word>`
  accepts a bare command word so scripts need no JSON quoting.
- **Found during the work: the live daemon had crashed.** At 09:42 the
  installed daemon died with an access violation inside `nvml.dll`, minutes
  after an NVIDIA driver blue screen (bugcheck 0x116). An access violation
  does not unwind, so the headers stayed at the last written duty (CPU 40 %,
  case 20 %) with nothing managing them for 12 minutes until it was restarted
  by hand. `start-daemon.vbs` now restarts the daemon after a crash; see
  `docs/lessons/daemon-crash-restart.md`.

## 2026-12-07 — the full-speed button became a fixed-speed slider

Kuba asked to replace "Run all fans at full speed" with a "Run all fans at
N% speed" slider. The IPC commands `set_full_speed` and `toggle_full_speed`
and the status field `full_speed` were replaced by `set_fixed_speed` and
`fixed_speed`; the telemetry reason `FullSpeed` became `FixedSpeed`. At
100 % the behavior is the old full speed. Below 100 % the override takes the
fan stop's scope and guard (`docs/lessons/fixed-speed-override.md`).

## 2026-12-22 — the third generation (1.0.0)

Kuba: "You are responsible for creating third generation of the project. The first one is just do it. The second one is supposed to
be kind of good. And the third one is supposed to be great."

The control behaviour stayed: the reference traces pass unchanged, and an old profile runs as before, because every new switch is off
in it. What changed is everything around it.

**It started with the logs of a week** (2026-12-14 to 22, 316,152 ticks) and with what went wrong in them:

- The CPU cooler and the case fans follow a sensor that does not see the CPU; half of the cooler's curve has never come
  (`docs/this-pc.md`). Nobody could see that in the old window. This is why the curve is now drawn over the recorded temperatures, and why
  there is a checkup.
- The GPU fans started from a standstill 91 times a day. Moving the first step does not end that; calm stops do.
- A tick took 1.6 s, and gaps of ten seconds came under load. All headers now share one write phase, unchanged duties are not written,
  and the daemon has a high priority class.
- Two crashes had left the fans at their last duty. Hence the guardian, the separate process for the GPU library, and `firmware.json`
  (`docs/lessons/daemon-crash-restart.md`).
- System Fan #1 read 0 rpm for 17 hours. The first conclusion, a fan that fails to start, was wrong, and a detector built on it raised
  false alarms until the recordings were read once more (`docs/lessons/zero-rpm-is-not-a-standstill.md`).

**Decisions**

- *The engine evolved in place, the window was written anew.* The engine had months of measured behaviour in it. The window was egui on
  OpenGL: 115 MB, a GPU context on a PC whose graphics driver crashes. It is Direct2D in software now, 45 to 57 MB (the same after 75
  minutes as after ten), open after 0.12 s, and the workspace needs 59 crates instead of 348.
- *One controller, two users.* `controller.rs` is one channel's decision chain without hardware and clock. The engine runs it live, the
  preview runs it over the recorded week.
- *A preview must carry the heat.* A plain replay of recorded temperatures would promise silence for free, because the record contains the
  cooling of the fans as they ran (`whatif.rs`). How strongly the fans cool is measured from the record, against a control group
  (`cooling.rs`, `docs/lessons/control-group.md`).
- *History moved from CSV files and a ring in memory to one compact file a day* that the window reads by itself. The logs of 0.4 are
  imported once and stay where they are.
- *An update proves itself.* The code for the chip was rewritten and cannot be tested without the chip; so `install.ps1` lets the hardware
  decide and goes back to the old version when it says no.
- *Left out on purpose*: a small panel at the tray icon (the whole window is as fast), and changes that the checkup makes by itself (it
  proposes, the person decides).

**Four reviews before the release** (the engine, the chip driver, the safety of the daemon, the window with tray and installer) read the
whole code against its own promises. What they found and what changed:

- *Safety that was not there*: with a sensor that does not see the CPU, "Stop all fans", a slow fixed speed and the trial stops had no
  protection for a hot CPU. All of them watch the dies now.
- *Things that were said and not known*: the journal wrote that the BIOS had the fans back when a hand-back had failed; a write counted
  as proved when the command register held it, although the output did not follow; the tray and the window said "the BIOS has the fans"
  when nobody had them. Now every one of these is read back or asked, and what is owed is tried again.
- *A single failure that took more than its share*: one fan that refused a speed stopped its whole channel, a profile that another
  program held open for a moment counted as damaged, a full disk ended the journal, a day with a wrong clock deleted the history.
- *Ends that did not come back*: a shutdown that the user cancelled left the PC without fan control, and an installer without
  administrator rights could not end an engine that crashes at every start. Hence the guardian's wait, and `fan-daemon.stop`.
- *A preview that promised too much* (`docs/lessons/control-group.md`).
- One claim was wrong: a client that keeps the old pipe open does not stop the engine from coming back. Four kills with one to three
  such clients showed it.

**The first run on the real PC** (2026-12-22, 09:54). Until then the rewritten code for the chip had met only simulated headers. The
installer replaced 0.4.1 in 16 s, with three seconds between the last tick of the old daemon and the first of the new one, and `--check`
passed at the first try. The logs of 0.4 (330,169 ticks) were taken over in three seconds. The first ten minutes had heavy load from other
work: 600 ticks in 602 s, no gap above two seconds. A pause gave the headers back: the BIOS had the cooler at 1,540 rpm within six
seconds, and `--check` passed again after it. System Fan #1 read 0 rpm at 20 % for 49 s, and nothing raised an alarm. Not seen on the
real PC by then: a crash, a cancelled shutdown, sleep and wake-up, a start at logon, and a GPU fan that starts from a standstill (the
driver kept both turning).

The README pictures were made with

```
fan-ui --sim --picture docs/screenshot.png channel 0 range 3600 tab journal scale 1.5 wait 5
fan-ui --sim --picture docs/preview.png channel 2 range 86400 tab checkup scale 1.5 wait 8 drag 573,373,648,373
```

**The hidden start of the window was not taken over** (2026-12-22). The branch `slow-first-open` was written for the egui window of 0.4:
the tray started `fan-ui --prelaunch` while the pointer rested on its icon, and the click only had to show the window. Kuba asked to
measure whether 1.0.0 still needs it. Time from the start of the process to a visible window, 15 starts each, on a PC that other work kept
at about 80 % CPU:

| | median | fastest to slowest |
| --- | --- | --- |
| window of 1.0.0 | 81 ms | 65 to 268 ms |
| window of 0.4.1 | 605 ms | 379 to 935 ms |
| the branch, plain start | 493 ms | 375 to 913 ms |
| the branch, started 0.7 s before the click | 47 ms | 31 to 285 ms |
| 1.0.0 from a file that was never in memory | 218 ms | 146 to 431 ms |
| 0.4.1 from a file that was never in memory | 701 ms | 611 to 3,659 ms |

What was slow is gone with OpenGL. The window of 1.0.0 loads no graphics driver, and every library that it uses is in memory already,
because other programs use it too; only its own file of 1.7 MB can come from the disk. A hidden start would win about 35 ms for a
second way to start, a wait of 15 s and a race between the two. The branch also had a log of start times, which is not needed at this
speed, and `install.ps1 -UiOnly`, which left the daemon alone. That one does not fit any more: the check after an update vouches for three
programs of one version, and an update leaves the fans without a daemon for three seconds only.

(The windows were started on a desktop of their own, `CreateDesktop` and `STARTUPINFO.lpDesktop`, so that nothing appeared on the screen. A relay
between the window and the running daemon let only questions through; so the window had the real history and could not change
anything.)

**1.0.1, the first release of the Rust programs** (2026-12-22). 1.0.0 was only installed from source. A zip needed three things: programs
that have the C runtime inside, an installer that takes the programs beside it, and the licenses (`windows/package.ps1`). One fault was
repaired on the way: a window that was opened while a fixed speed ran showed "until I say so", whatever really ended that speed, and the
next move of the slider made it true.

## 2026-12-22 — the speed of the CPU and the GPU under the curve (1.1.0)

Kuba: "I like the average, I think, temperature and speed graph and its bars that I see on the main chart with fan curve adjustments. Add
the CPU speed and GPU speed to it."

The gray bars, the time that the average spent at each degree, got two lanes under them on the same axis: how fast the CPU and the GPU
ran at that degree, and at the right how fast they run now.

- *Clocks, and both in every channel.* On 2026-12-16 "CPU speed" had been taken for a load in percent, and Kuba corrected it: "the run speed
  the ghz". In the history a channel shows only the clock of what its fans cool. Under the curve it shows both, because the temperature
  is there to be explained: the CPU cooler of this PC follows a sensor on the board, and in the first hour of record the CPU ran at
  4.8 to 4.9 GHz at every degree from 43 to 53, while the GPU went from 1.7 to 2.8 GHz.
- *The mean, over the same moments as the gray bar.* Both come from the replay with the settings in force, so the three bars of a degree
  belong together. The mean of a GPU is often a speed that it hardly ever runs at (it idles or works), but how it rises with the
  temperature is what one looks for.
- *One scale for both lanes*, five pixels for a GHz. With a scale for each, the two needed numbers, and those had no place: after a cold
  start there are bars from 22° on, under any label at the left. Seen on a copy of the recorded week with invented clocks, through the
  relay described above.
- *Ten seconds make a mean.* With a minute the lanes had holes at rare temperatures, and a hole looks like a fault.
- *The window grew* by 32 pixels, the simple one by 60. The plot of the curve went from 318 to 285.
- *The window says its own version.* Kuba started the new window beside the installed 1.0.0 and took it for the old one, because its
  foot said "Version 1.0.0": that was the version of the daemon. While the two programs differ, the foot now names both.

The clocks of a week cost the window 2.4 MB at most: whole MHz in 16 bits. They are recorded since 1.0.0, so on this PC the lanes know
nothing from before 2026-12-22, 09:54; the logs of 0.4 have no clocks.

**Only what the fans cool (1.1.1).** Kuba, on the same day, about both lanes in every channel: "The CPU speed should be only on CPU graph
and GPU should be only on GPU. You can put both in case". So the lanes follow `heat_sources`, the rule that the history has had all the
time. A channel with one lane gives the room to the plot of the curve: 311 pixels for the CPU cooler, 324 for the GPU fans.

## 2026-12-22 — the run time (branch `run-time-10x`)

Kuba: "my really cracked engineering friend had a look at what we're doing here and told me there was like a 10x improvement in run time and
I just can't find it." It is in two places, and neither is the program that runs all day.

Medians of 14 starts of each version in turns, in two series of seven, on Kuba's record of that evening (323,559 ticks in the week) and on
a PC that other work kept busy. Where the two series differ, both numbers stand here.

| | before | after | |
| --- | --- | --- | --- |
| the simulated day at the start of `fan-daemon --sim` | 4,877 and 3,163 ms | 413 and 366 ms | 12 and 9 times |
| the checkup, after every edit and every quarter of an hour | 725 and 652 ms | 75 and 70 ms | 10 and 9 times |
| what the worker does when a window opens (not the time until it appears) | 903 and 793 ms | 128 and 126 ms | 7 and 6 times |
| `fan-ui --sim --picture` | 6.6 and 4.2 s, often an empty window | 1.2 and 1.1 s | 5 and 4 times |
| the preview, one step of a drag | 28 to 55 ms | 14 to 17 ms | 2 to 3 times |
| the installed programs, all four together | 2.6 ms of CPU a second | not touched | |

- *The simulated day* opened and closed a file 720 times. That alone was four fifths of it, and it is why `--picture` with its fixed three
  seconds drew a window without a daemon. The rest was text: about 70 numbers printed on every tick to see whether a setting had changed, two
  temperatures for a note of the heat guard that was not written, the names of the channels in small letters.
- *The checkup* read the week five times and worked out for each channel what the fans of all channels had done. It needs 2.5 times less CPU
  now; the rest of the gain is that channels and versions of a curve run beside each other, on about ten threads here (up to eight for the
  channels and up to eight more for each channel that starts often). For that tenth of a
  second it takes more memory: 76 instead of 66 MB of its own at the peak, and 74 instead of 47 MB of it in the RAM.
- *A running sum for the average failed a reference trace at first.* The sum had been kept in whole steps, with every sample rounded to them.
  In the trace an average meets `threshold - hysteresis` exactly, and the rounding put it a hair below, so the fan stepped down a tick early.
  Now the sum is used only for samples that are whole steps by themselves, as those of all sensors of this PC are; there it cannot round. Anything else
  is added up as before. The traces pass as they are.
- *Proof.* The old and the new code in one program: 1.2 billion values read from the record and from 900 folders with damaged files, 518,400
  ticks of the engine with edits in between (with three different sequences of chance), and the findings of the checkup are the same to the
  bit. In the preview, 8 of 100,000 values differ in their last digit (0.000008° at most), because the replay rounds the temperature that it
  makes up; all statistics are the same.
- *Not done.* The chip is asked byte by byte, with about 220 calls into PawnIO on every tick; that is nearly all of the 1.9 ms of the engine.
  Asking for a whole page at once may halve it. Only the real chip can prove that, and 1 ms a second is nothing that anybody would notice.

## 2026-12-26 — a drag over the history zooms into it (1.2.0)

Kuba: "I should be [able] to zoom in on the history graph [...] by pressing one time and dragging to the left or right and then this area
should zoom in for me."

- *A plain drag moved the time until now.* It marks a part instead; moving is on the wheel, which it was on as well, and on Shift and drag.
- *The way back is by steps.* After a mark in the 30 days and another one in it, "Zoom out" shows the first part again, and then the
  30 days as they were, live if they were live. It takes the place of "Back to now", so the header needs no more room.
- *A close look at an old day was made of dots.* Older than 26 hours there was one value a minute, and at less than 11 hours for the
  width of the graph that leaves empty columns between two of them. By the wheel one hardly came there; by a drag in the 30 days one does
  every time. Now the worker reads the ticks of that stretch from the files.
- *A view of one old day did not say which day it is*: the axis had only hours. Its first hour has the name of the day now, and so has the
  time under the pointer.
- The big fan speed in the sidebar was cut to "10…" at 100%.

## 2026-12-26 — a download button and a setup in one file

Kuba: "Add a download button on github that would just download the exe file to install."

- *There was no exe to give.* A release had a zip, and the way to install was a line in an elevated PowerShell. The new `fan-setup` carries
  that zip's folder and runs the same `install.ps1`, so the proof on the hardware and the way back are the same for both.
- *The button always gives the newest release*: the file has no version in its name, and GitHub has a fixed address for a file of the
  latest release.
- *Own program instead of an installer kit* (Inno Setup, NSIS): no tool to install before a release, and the work was in the script already.
- *Tested in a sandbox with a simulated daemon*: a first install, a missing PawnIO that appears while the setup waits, an update that
  does not pass its check and is taken back, administrator rights from another account. The question of Windows for the
  rights was not tested, because it opens over the work of whoever uses the PC.
- The license texts are installed beside the programs now.
