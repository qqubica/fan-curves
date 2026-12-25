# fan-ui — the window

A separate process that opens on demand and ends when it is closed; fan control goes on without it. About 50 MB while open, and
nothing at all happens in it between two ticks.

```text
link.rs  ──news──►  app.rs  ──►  view/*  ──►  ui.rs  ──►  paint.rs (trait)  ◄── win/canvas.rs
work.rs  ──news──►   state       what it      widgets       shapes, texts         Direct2D
         ◄──jobs───              looks like
```

| Module | What it is |
| --- | --- |
| `app` | the state and what the buttons do. Requests go into `outbox`, work for the other thread into `jobs` |
| `link` | two connections: one waits for the next tick, the other carries commands |
| `work`, `history` | reading the recorded files, previews, the checkup; one pixel column of history at a time |
| `view` | `sidebar`, `channel` (fans, numbers), `curve`, `usual` (the bars under it), `past` (history), `panel` (four tabs), `parts` |
| `ui` | immediate-mode widgets, focus, tips, motion. `ui::testing` has a painter for tests |
| `win` | `window` (messages, frame), `canvas` (Direct2D), `picture` (PNG without a window), `sim` |

**Only `win` knows Windows.** The rest is tested without a window. The window exists on Windows only; on Linux the daemon has its
command line.

## Rules

- **A picture is drawn when the daemon ticks (1 Hz), when a hand does something, and while something moves after that.** A view asks
  for more with `ui.soon()` or `ui.again_in(seconds)`. No perpetual animation: a fan symbol has a new angle at each tick, and that
  is all.
- **Direct2D draws in software into a bitmap.** No GPU context: the graphics driver of this PC is what crashes, and the window that
  shows the fans must not need it. A picture takes 5 to 15 ms.
- **Views never talk to the daemon.** They call a method of `App`; that changes the state at once and puts a request into the
  outbox.
- **What was clicked stays clicked until the daemon has answered.** Its reports can be older than the click: `unanswered` (all-fans
  commands) and `unconfirmed` (profile edits) hold them back. A refused edit is taken back.
- **A drag edits a draft; only letting go sends it.** One drag is one request and one step of undo. The slider for all fans works
  the same way. A window that is minimised in the middle of a drag drops the draft.
- **Reports of the profile can arrive out of order**; an older revision is ignored (`ProfileReply::revision`).
- When the daemon is gone, the live numbers go too. `Link::Down` knows whether the BIOS has the fans or nobody (`orphaned`).
- **The selected channel never follows an empty reply** (`docs/lessons/json-nan-is-null.md`).
- **A channel keeps at least one sensor that exists.** Without one it gives its fans away.
- One window per socket: a second start brings the first one to the front and ends. `--sim` starts a simulated daemon of its own
  on a socket of its own.
- Undo covers every edit of the profile: curves, sliders, switches, assignments, names, presets, and the fixes of the checkup. A
  change by another client empties it. Every edit goes through `App::edit`, which also renames a tuned profile to "Custom".

## Design

- **The look is an instrument in the dark**: canvas `#0a0a0d`, cards `#111116`, white in graded opacity, and one accent, amber
  `#ff9e5e`, for live heat only (the operating point, the temperature of the moment, a die above 80°). Never amber for a button, a
  warning or a setting. All tokens are in `theme.rs`; no view has a color or a size of text of its own.
- Two faces: Bahnschrift (`Face::Dial`) for numbers and names, Segoe UI Variable for sentences. No capitals for labels, no title
  above a title.
- **The curve is drawn over what happened**: the gray bars are where the average was in the last week, and the lanes of bars under
  them are how fast the part that the fans cool ran then: the CPU, the GPU, or both. The steps above the peak are dim ("not reached in 6 days, highest 54°"), the dotted line is a
  setting that the fans do not follow (zero snap, floor, a card's minimum).
- **One scale per picture.** What has another unit gets a lane of its own on the same axis, never a second scale in one plot: temperature,
  speed and clocks over time in the history, the clocks over temperature under the curve. Lines differ by width and dash, not by color.
- **Dragging shows the consequences**: the old curve as a ghost, the four numbers as "before → after", and the changed run over the
  recorded one in the history. It stays for 45 s after the hand has let go. "~" before a number means that the record does not tell
  how well these fans cool (`Answer::measured`).
- Sentences explain, in tooltips; the panel itself has names and numbers only. A group that is off is dim and can still be set.
- Text says what is, in the words of the person: "a fan stands still", "the curves drive the fans". `journal::why` has the reasons.
- **One size per mode** (`view::size`: 1336 × 900, simple 1024 × 784), no resizing. Developer mode is the default, and the window
  remembers its mode and place in `window.json`.

## The parts

- **Curve**: drag (starts after 3 px, moves from where the point was), double-click adds, right-click removes; arrows and Delete on a
  focused point (Shift = 5). Whole degrees and percent, points at least 1° apart, 2 to 12 of them. The crosshair follows the pointer
  on both axes (`docs/lessons/free-curve-hover.md`).
- **What is usual** (`usual`): for each whole degree of the average its share of the time and the mean clock of the CPU and the GPU,
  `work::by_degree`, from the same replay as the four numbers. "Speed" of a CPU or GPU is its clock in GHz: Kuba's word, never a load in
  percent. Both lanes have the same pixels for a GHz, so they need no scale; the number at the right is the speed now. A channel
  has the lanes of what its fans cool (`heat_sources`, as in the history): the CPU cooler the CPU, the GPU fans the GPU, the case fans
  both. The plot of the curve takes the room that a missing lane leaves. A PC without an NVIDIA card has no lane for the GPU. A degree without a known clock is a hole. The pointer, or the point in the
  hand, lights up all bars of its degree.
- **The four numbers** under it come from `whatif::replay` on the last seven days, in the worker. A new question replaces a waiting
  one, so a drag never queues up work.
- **History**: 10 minutes to 30 days, and by zooming down to 30 seconds. The last 26 hours are in memory tick by tick; the month in
  cells of one minute, read when it is first needed. An older view of up to 12 hours is drawn from its ticks (`history::Piece`), which the
  worker reads for it; until they come, the minutes stand in.
  **Drag marks a part and zooms into it** (Kuba, 2026-12-26), Shift and drag moves, Escape lets go of the mark. The wheel moves by a
  tenth, with Shift by a whole view, with Ctrl it zooms around the pointer. "Zoom out" or a double-click goes back one marked zoom at a
  time (`App::wider`), and without one to now, when the button is called "Back to now". A new range or a click in the journal forgets
  the steps. A part that reaches to now goes on following the clock. The pointer shows the values and what the journal says about that moment. Holes are holes: a gap longer than
  ten seconds is never drawn as a line or as a stop, and a time in which the BIOS had the fans is a hole in the speed. The time axis
  follows the clock of the wall over a change between summer and winter time.
- **Reaction** (tab): the knobs of the channel, then the groups with a switch. The ranges are in `panel.rs`; a test holds them
  against `Profile::sanitize`.
- **Fans** (tab): sensors and fans with live values, who drives what, names (double-click), and "identify": five seconds at full
  speed. The second line under a sensor is what other tools call it.
- **Journal** (tab) and "Lately" in the sidebar: a click goes to that moment.
- **Checkup** (tab): `fan_core::insight`, every quarter of an hour and after each edit. A fix is an ordinary edit.

## Looking at a change

```
fan-ui --sim --picture out.png channel 2 range 21600 tab checkup drag 573,373,615,373
```

draws the real window into a file, without a window, and works while the screen is off. A debug build simulates 20 minutes of past, a
release build a whole day; without `--sim` it is the picture of the running daemon, and nothing is changed as long as nothing is clicked. The picture
is taken as soon as the history, the preview and the checkup are there, about a second after the start; `wait SECONDS` waits for that time
instead, for more ticks. The options are at the top of
`win/picture.rs` (also `mouse`, `click`, `swipe` = a drag that lets go, `double`, `type` with `<` for Backspace, `tabs`, `scale`, `simple`). The tests in `view/mod.rs` use the window like
a person: they look for a word on the screen and click it. Add to them when you add something that can be clicked.

## Traps

- A frameless window: `WM_NCCALCSIZE` comes for the first time inside `CreateWindowExW`, before any state exists. Answer it without
  state, and ask for the frame once more afterwards (`SWP_FRAMECHANGED`).
- Nothing may call into Windows while the window's state is borrowed, if that call can send a message back (`SetWindowPos`,
  `DestroyWindow`). `After` carries such things out of `step`.
- While the window is moved, Windows runs a loop of its own and the timer of ours stands still; `WM_NEWS` draws then.
- `WM_MOUSELEAVE` arrives in the middle of a drag. What is held follows the hand outside too.
- A NaN must never reach a line or a shape: Direct2D draws nothing at all then. The test painter fails on one.
- Colors are straight alpha here; only `canvas.rs` knows about premultiplied pixels.
- There is no support for screen readers (UI Automation). The keyboard reaches everything.
