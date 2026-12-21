# fan-ui — the on-demand egui UI

- A separate process that exits fully on close. ~115 MB working set while
  open (egui + GPU context), which is why it is on-demand.
- **Repaint only when the 1 Hz poll delivers** (`request_repaint()` once per
  engine tick) or on input. No perpetual animation. The first `status` is
  fetched immediately on (re)connect, and status + inventory are painted
  before a large history backfill.
- **One window**: the first instance holds the `<socket>.ui` lock; a later
  launch tells it to unminimize + focus and exits.
- **History mirror**: on every (re)connect the UI wipes its local store and
  backfills from the daemon, then follows one sample per poll. CLEAR sends
  `clear_history` (a mirror-only clear would refill on the next launch).
- **Design language, "precision instrument"**: layered near-black surfaces
  (canvas `#0a0a0d`, cards `#111116`), monochrome white at graded opacities,
  and ONE accent — warm amber `#FF9E5E` — reserved strictly for live thermal
  state (operating dot, raw-temp dashed line, status-chip dot, live history
  dots). The edge glow on cards is white, never amber.
- **Layout `252 | * | 300`**: sidebar (hero label, hero numeral of the
  selected channel's rolling average, status chip, PROFILE, preset cards,
  Pause, Developer Mode, the fixed-speed slider and the stop-the-fans button
  (developer mode only), "Start with Windows", footer);
  middle = ONE card holding the segmented channel header, detail line, curve,
  hint and history strip; developer panel on the RIGHT as ONE card. No
  per-group boxes, no in-app title row (the OS caption carries icon and
  name).
- **Exactly one window size per mode** (`SIMPLE_SIZE` 1010×660, `DEV_SIZE`
  1336×830), switched by the Developer Mode button; no drag-resize, no
  maximize. Developer mode is the launch default.
- **Developer panel**: every toggleable feature is a titled group whose
  master checkbox IS the header; explanations live in tooltips; a group whose
  switch is off dims to 45 % but stays editable. Groups: CHANNEL RESPONSE (no
  switch), SAFETY FLOOR, STOPPED-FAN KICK, STOP INSTEAD OF SLOW, TRIAL STOPS,
  INSTANT APPLY, SOURCES (live temp/rpm per row, header exclusivity), REVIEW
  LOGGING, BACKEND. The averaging slider is a notch index (5 s steps to
  2 min, 30 s steps to 5 min). CHANNEL RESPONSE holds averaging, hysteresis,
  hold, "Step down after" (`StepDownSteps`, 1–5 steps) and the two ramps.
- **A channel keeps at least one temperature sensor.** The UI refuses to
  untick the last sensor that the backend lists (a stale id does not count)
  and shows why in a hint pill at the bottom of the window for 7 s: an
  overlay, not a layout row, cleared by one scheduled repaint. Without a
  sensor the channel releases its fans to automatic control. The daemon still
  accepts an empty list (an old profile can have one) and auto-assign fills
  it at the next start.
- **The selection never follows an empty channel list** (`Snapshot::from`
  keeps the index; every use goes through `.get`). A `status` reply that
  does not parse gives no channels; resetting the selection to 0 then sent a
  GPU-channel sensor click to the CPU cooler (2026-11-25). The status
  `f64` fields read `null` back as NaN for the same reason
  (`docs/lessons/json-nan-is-null.md`).
- **Curve editing**: drag, double-click adds, right-click removes; whole °C
  and whole %, bands ≥ 1 °C, 2–12 points; commits on RELEASE so one drag is
  one undo entry. The hover crosshair follows the pointer freely on both axes
  with full-plot white guides and no dot (`docs/lessons/free-curve-hover.md`).
- **Undo/redo** (Ctrl+Z / Ctrl+Y / Ctrl+Shift+Z) covers curve edits AND
  preset switches. A preset entry holds whole-profile `TuningSnapshot`s;
  `adopt_tuning` is built on the same snapshot so what a preset overwrites
  and what undo restores cannot drift. Snapshots compare by value, so
  re-clicking the current preset pushes nothing.
- **Detail line** (top right of the channel card): every assigned header's
  rpm in `ControlIds` order, never only the first one and never a max or
  mean. While the daemon applies a speed above 0 %, a 0 reading shows as
  `<300` (the tach floor). The label truncates to the space beside the
  channel tabs; hover shows the whole line.
- **Why-chip**: explains, in the chart corner, why the commanded % differs
  from the curve's level (ramp, step-down hold with countdown, hysteresis,
  step-down depth, zero snap, safety floor, idle kick, stop probe, fixed speed, fans stopped).
- **Fixed-speed slider** ("Run all fans at N% speed"): the left end is off.
  It sends an explicit `set_fixed_speed` on RELEASE, never per drag frame
  (each command holds the engine lock through the EC writes). Until the
  daemon answers, it shows the value sent, so a status poll cannot pull it
  back. **Stop button**: shows each click immediately from the parity of
  unacknowledged toggles, then reconciles with the daemon's reply; the daemon
  toggle stays atomic. Never run a status/inventory poll between queued
  override commands.
- **History strip**: 10-minute window of average (bright), raw (faint
  dashed) and commanded % (dim + under-fill), plus the clock of what the
  channel cools on a fixed 0–6 GHz scale (labelled inside the left edge at
  3 and 6 GHz): CPU clock dashed, GPU clock dotted, thin white (no amber; a
  clock is not thermal state). `ChannelConfig::heat_sources`
  decides which: a channel with only GPU fans (or "GPU" in its name) shows
  the GPU, one with "CPU" in its name the CPU, every other channel (the case
  fans) both. Kuba's request of 2026-12-16 was "add CPU speed, GPU speed and
  for case fans add both"; the first build drew the load in %, and Kuba then
  asked for the speed in GHz instead. The legend draws a short
  sample of each clock line (the font has no dashed-line glyph); wheel ≈ 1 min/notch (Shift
  10×), drag pans, double-click or LIVE returns to now. The viewport anchors
  on ABSOLUTE sample indices so incoming ticks never move a scrolled window.
  The under-fill is a hand-built triangle-strip mesh (the staircase outline
  is concave; `convex_polygon` fills it with criss-crossing triangles), and
  every trace that can contain NaN must break into runs — one NaN vertex
  smears the whole strip.
- **egui gotchas that cost time**:
  - `Color32` is PREMULTIPLIED: white-at-alpha needs equal components
    (`from_rgba_premultiplied(a,a,a,a)`); components above alpha render as
    solid white.
  - A `Frame` in a horizontal row does not constrain its width, and a
    right-to-left layout inside it claims the whole row. Allocate the exact
    region with `allocate_ui_with_layout` first, then draw the card inside.
  - A `Frame` GROWS to its child; `set_width` is a floor, not a cap, and a
    vertical `ScrollArea` does not clip the cross axis. Inner content must
    size from `available_width()`, never a constant.
  - A child `Ui` in a horizontal parent inherits horizontal flow, and
    `with_layout(right_to_left)` inside a vertical `Ui` claims all remaining
    height — put value labels in a `horizontal` row.
  - The default font has no U+2713; the preset tick is two line segments.
