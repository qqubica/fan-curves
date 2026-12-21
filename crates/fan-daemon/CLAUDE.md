# fan-daemon — the resident process and the Windows backends

The control behaviour itself is in `crates/fan-core/CLAUDE.md`. Installation and the logon tasks are in `windows/CLAUDE.md`.

## Daemon

- Flags: `--sim`, `--no-apply`, `--verbose`, `--ticks N`, `--profile <path>`,
  `--probe` (read-only inventory dump), `--selftest-write HEADER [%]`,
  `--selftest-gpu FAN [%]`, `--install-autostart` / `--uninstall-autostart`,
  `--send <command word or JSON>`. Anything else is an error.
- Without `--sim` a daemon that finds no hardware backend exits; it never
  falls back to simulation. On Windows it also refuses to start without the
  motherboard backend (GPU-only is not a supported mode).
- Console output is CHANGES ONLY (fan on/off, target steps, reason
  transitions minus pure None↔Ramp flips); `--verbose` prints every tick. No
  async runtime — one thread and a jittered sleep is the whole scheduler.
- **IPC**: local socket `fan-curves-daemon.sock` (named pipe on Windows),
  line-delimited JSON, one request line → one reply line. Commands: `ping`,
  `status`, `profile`, `inventory`, `history`, `clear_history`,
  `update_profile`, `preset`, `apply`, `pause`, `set_fixed_speed`
  (`"percent"`: 1–100, or null for off), `set_fans_stopped`, `toggle_fans_stopped`,
  `set_autostart`, `shutdown` (list with reply shapes at
  the top of `ipc.rs`).
- **Read-only commands never take the engine lock.** A tick holds it through
  ~600 ms of EC write handshakes, so `ping`/`status`/`profile`/`inventory`
  answer from `Shared::view`, republished after every tick and every mutating
  command; the autostart state is a cached background check. Lock order:
  engine, then view (`docs/lessons/ipc-reads-never-wait-for-the-tick.md`).
- **No file write per tick.** The daemon is resident, so anything it writes
  every second keeps the drive from going idle and puts it at the top of the
  disk-activity list of an idle PC. History and telemetry both batch
  (below); keep it that way when adding a log.
- **Edits go through `update_profile`**, which applies settings in place and
  keeps filter state. Nothing may swap the engine's profile wholesale — that
  turns a slider nudge into an averaging-window reset.
- **The pipe needs an explicit security descriptor**: the daemon is elevated,
  the UI and tray are not, and the default DACL of a high-integrity pipe
  locks them out. `D:(A;;GA;;;IU)` grants Interactive Users (not Everyone, so
  a service or remote session cannot command the fans).
- **History is daemon-owned**: one `HistorySample` per channel per tick into
  the two-tier store (exact 600-sample ring + a spill file of 14-byte
  quantized records, delete-on-close, compacted to the newest ~24 h, silent
  RAM-only degradation on any file error). Records go to the spill file in
  batches of 600 (one 8 KB write per channel every 10–15 minutes); a read
  that needs the waiting batch writes it out first. `status` carries per-channel
  `{first,total}` bounds; `history` pages by absolute index (≤ 4096 per
  reply, compact `[wall,avg,raw,out,cpu,gpu]` rows, nulls for missing
  readings). The UI only mirrors it.
- **CPU and GPU clock** (`HardwareBackend::cpu_clock_ghz` / `gpu_clock_ghz`,
  GHz): every history sample of every channel carries both. The CPU clock is
  the effective speed of all cores, boost included: PDH `Processor
  Frequency × % Processor Performance` of `Processor Information(_Total)`
  (`fan-daemon/src/cpuclock.rs`), the numbers of Task Manager's "Speed".
  The counters are added by their English names (`PdhAddEnglishCounterW`;
  this PC runs pl-PL, so `Get-Counter` with English names fails) and read
  with `PDH_FMT_NOCAP100` (the percentage goes above 100 under boost).
  `Win32_Processor.CurrentClockSpeed` reads a constant 4300 MHz here, so it
  cannot show boost. Linux: mean of `cpufreq/scaling_cur_freq`. The GPU clock
  is NVML `nvmlDeviceGetClockInfo` (graphics clock, the fastest GPU), an
  optional symbol whose failure only leaves a gap. A clock is never a sensor:
  no channel can be driven by it, and it is not in the telemetry CSV. The
  spill file stores clocks as whole MHz.

- **Telemetry** (`<config>/logs/`, switch `TelemetryLoggingEnabled`):
  `telemetry-YYYY-MM-DD.csv`, one row per channel per tick with every
  controller input and output, daily rotation, 7 days kept — the trailing
  `rpm_per_header` column carries every assigned header's rpm (`rpm` alone is
  only the first and hides a single stalled fan); `behavior.txt` (4 MB cap)
  with changes only plus a full settings line whenever a knob moves. A
  behavior line is written to disk at once and takes the CSV rows up to that
  moment with it; without one the CSV rows wait in memory for up to 60 s
  (a fault that kills the daemon loses that much of the CSV). UTF-8
  WITH BOM (PowerShell 5.1 mangles °/· otherwise). The first failed write
  disables logging for the session; it must never take the engine down. The
  UTC offset is captured once at startup, so a DST flip shifts timestamps
  until restart. The CSV header is written when the day's file is created — a
  schema change needs that file deleted.

## Hardware backends

- **PawnIO** is reached by `DeviceIoControl` on
  `\\?\GLOBALROOT\Device\PawnIO` (IOCTLs 0xA1B22084 load / 0xA1B22104
  execute), with the official signed 0.2.10 `LpcIO.bin` and
  `AMDFamily17.bin` embedded via `include_bytes!` (LGPL-2.1,
  namazso/PawnIO.Modules). The driver rejects unsigned modules, so they cannot
  be self-compiled. Needs administrator.
- **NCT6686D** (protocol from LibreHardwareMonitor's `Nct677X.cs`, checked
  against Linux `nct6683.c`): Super I/O detect on 0x2E/0x4E (id 0xD4 rev
  0x4x); **`ioctl_find_bars` must run while still in config mode** or every
  later port read is ACCESS_DENIED; EC window at `base+4/5/6` with the
  wait-for-0xFF / force-after-500 ms / always-release-to-0xFF page handshake;
  temps `0x100+2i`, tach `0x140+2i`, duty `0x160+i`. A PWM write is
  `0xA01=0x80 → 50 ms → set bit i in 0xA00 → 0xA28+i=duty → 0xA01=0x40 →
  50 ms`; the firmware's mode bit and command byte are saved on first write
  and restored on release.
- `0xA28+i` is the COMMAND byte and the proof a write landed; `0x160+i` is
  the EC's actual output duty and legitimately reads 0 on a header with
  nothing attached. `0xA00` reads 0xFF on this board (every channel "manual"
  from the BIOS), so the mode-bit step is a no-op and the restore leaves it.
  All eight headers are exposed; a FANOUT_CFG capability probe hid two real
  ones.
- **CPU temps over SMN**: Tctl `0x59800` (>>21 ×0.125, −49 on range/tj bits),
  CCDs `0x59B08+4n` (&0xFFF ×0.125 −305).
- **Bus mutexes** `Global\Access_ISABUS.HTP.Method` and `Global\Access_PCI`
  are held around every sequence. A busy bus SKIPS the operation (never write
  unlocked), except handback, which waits 1 s.
- **Tach floor**: the NCT6686D reads 0 rpm below roughly 300 rpm. A zero read
  proves a stopped fan only when the expected speed is well above that.
- `fan-daemon --selftest-write 7 40` (elevated; header 7 has no fan and is in
  no channel) drives one header and dumps all eight channels before, after
  and after restore.
- **NVML** (`docs/lessons/gpu-capability-verification.md`): controls come
  from the driver-reported fan endpoints, not the blade count — this
  three-fan RTX 5080 reports two. A reported range does not prove writes
  work; a failed write restores automatic control and disables that fan for
  the session, and `applied` is reported only after a successful write.
  **A 0 % GPU target means driver automatic control** and is shown as such:
  this card accepts manual 0 % but keeps spinning at ~1,400 rpm, so the
  firmware's own policy owns zero-rpm idle. Positive targets go out unchanged.
  Only current temperatures the driver actually supports are exposed
  (thresholds are not sensors); here that is the GPU core only.
  `fan-daemon --selftest-gpu 0 50` is the bounded write test — never run it
  beside a daemon that owns the fans.
