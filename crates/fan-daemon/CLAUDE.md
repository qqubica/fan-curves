# fan-daemon — the resident part and the Windows backends

The control behaviour itself is in `crates/fan-core/CLAUDE.md`. Installation and the logon tasks are in `windows/CLAUDE.md`.

## Three processes, one program

```text
fan-daemon             guardian.rs   starts the engine, listens to its heartbeat
  └ --engine           run.rs        ticks, answers clients (ipc.rs, shared.rs), records (record.rs)
      └ --gpu-host     gpu.rs, nvml.rs   the only process that loads nvml.dll
```

- **Why.** The chip keeps the last duty for ever. When a fault inside nvml.dll
  killed the daemon (2026-11-13), idle fans stayed idle on a PC that nobody
  watched. Now the GPU library cannot take the engine down, and when the engine
  crashes or hangs, the guardian gives the headers back and starts it again
  (after 2 s, then 4 s, up to a minute, for ever).
- The engine beats every 5 s on its standard output; three waits of 8 s without
  a beat are a hang (ten before the first beat, because the GPU driver can be
  late). `bye <code>` says that it gave everything back itself. **A
  process that ends without `bye` has crashed, whatever its exit code**: Task
  Manager ends a process with code 1.
- Each child ends in good order when its parent's end of the pipe closes, so
  nothing outlives anything. The GPU host then returns the fans to the driver.
- **What was not given back stays owed.** The guardian tries every 5 s while it
  waits for the next start, and stays up to two minutes at its own end. The
  journal says that the BIOS has the fans only when it has them.
- **`fan-daemon.stop` beside the program asks the guardian to end** (it deletes the
  file). The installer has no administrator rights and cannot end it otherwise
  when the engine crashes at every start and answers nobody.
- A paused engine that crashes comes back paused. An engine that ended because
  the PC shuts down starts again when the shutdown is cancelled.
- `--sim`, `--verbose`, `--ticks` and `--no-apply` run without a guardian;
  `--sim --guard` tries the guardian out. On Linux the service manager is the
  guardian.
- **Exit codes**: 0 it was asked to end, 2 wrong arguments, 4 another daemon runs or
  the hardware is not there. `start-daemon.vbs` takes these three as final. 1 is a
  command that failed, and what Task Manager gives to a process that it ends, so
  the daemon itself never uses it. 3 and 5 are between the engine and the guardian.
- **The socket is bound before anything touches the hardware**, so a second
  daemon can never write to a fan.
- `firmware.json` holds what the BIOS had in each header for as long as this
  program has it. Without it a restart after a crash would take our own last
  duty for the BIOS's and "give back" a frozen fan. It is written before the
  first write to the chip, belongs to one boot, and goes away with the headers
  (`fan_core::firmware`; the window and the tray read it too).
- `os.rs`: the hidden top-level window that hears sleep, wake-up and shutdown
  (a message-only window does not get those). On shutdown the engine gives the
  fans back before Windows ends it. High priority class: the log of 2026-12-21
  has gaps of ten seconds without a tick while builds ran.

## The daemon

- `fan-daemon --help` lists the commands. `--journal [HOURS]` prints what happened, `--export [HOURS]` the
  history as CSV. It reads the files, so the last ten minutes can be missing. The self-tests bind the socket
  first, so they cannot run beside a daemon.
- **`--check`** (`check.rs`) asks a running daemon whether it really drives the fans and believes the chip, not
  the daemon: for twelve ticks in a row every command must be what was read back, and every output must follow it.
  The installer keeps an update only when it passes. A fan that stands still does not fail it; that is a matter
  of the fan.
- Without `--sim` a daemon that finds no hardware ends; it never falls back to
  a simulation. It needs the motherboard; the GPU may come later or not at all.
- **IPC**: local socket `fan-curves-daemon.sock` (named pipe on Windows), one
  JSON line per request and per answer. All types are in `fan_core::proto`.
  `status` with `after` waits for the next state (3 s at most), so a client
  shows each tick the moment it exists and polls nothing. At most 40 clients, and
  1 MB for a request: a client that goes mad must not take the engine along.
- **Read-only commands never take the engine lock.** They answer from
  `Shared::view`, which every tick and every command republishes. Lock order:
  engine, record, view (`docs/lessons/ipc-reads-never-wait-for-the-tick.md`).
- **No file write per tick.** The daemon is resident, so anything it writes
  every second keeps the drive from going idle. History: one chunk every ten
  minutes. Profile: once an edit has settled for a second. Journal: a line when
  something happens.
- **Edits go through `update_profile`**, which applies settings in place and
  keeps filter state. Nothing may swap the engine's profile wholesale — that
  turns a slider nudge into an averaging-window reset.
- **The pipe needs an explicit security descriptor**: the daemon is elevated,
  the UI and tray are not, and the default DACL of a high-integrity pipe
  locks them out. `D:(A;;GA;;;IU)` grants Interactive Users (not Everyone, so
  a service or remote session cannot command the fans).
- **A simulation leaves nothing behind**: built-in profile, history in a
  temporary folder. It first lives through a simulated day at full speed, so
  the history and the previews have something to show, and nobody is answered
  before that. The files of that day are written once at its end
  (`Record::in_one_go`); one by one, its 720 writes took 4 s. A real record is never
  held back like that: what waits is lost in a crash. The ignored test
  `timing_of_a_simulated_day` in `run.rs` has a clock on it.
- `import.rs` turns the CSV logs of version 0.4 into history on the first start
  and leaves the files alone.
- **CPU clock** (`cpuclock.rs`): `Processor Frequency × % Processor
  Performance` of `Processor Information(_Total)`, the numbers of Task Manager's
  "Speed". The percentage goes above 100 under boost, so never cap it. The
  counters are read with the version 2 functions of advapi32, by GUID and number,
  so the display language does not matter (this PC runs pl-PL). **Not through
  PDH**: it loads the names of all counters of the PC first, and that was 7.6 MB
  in this resident process.
  `Win32_Processor.CurrentClockSpeed` reads a constant 4300 MHz here. Clocks are
  history only: no channel can be driven by one.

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
  temps `0x100+2i`, what each slot measures `0x1A0+i`, tach `0x140+2i`, duty
  `0x160+i`. A PWM write is `0xA01=0x80 → 50 ms → set bit i in 0xA00 →
  0xA28+i=duty → 0xA01=0x40 → 50 ms`.
- **One config phase carries every header that is driven in a tick**, and an
  unchanged duty is not written at all. One phase per header, as before, cost
  600 ms of every second. If a board takes only one header per phase, the
  read-back shows it, and after the third proof the driver does the same.
- **Every hand-back has a phase of its own**, the way that has worked on this board
  since the first generation: it is rare, and nothing after it would notice a
  mistake.
- **Everything is read back, every tick.** `0xA28+i` is the COMMAND byte and the
  proof a write landed; `0x160+i` is the EC's actual output duty and
  legitimately reads 0 on a header with nothing attached. A command that
  something else changed is set again and reported. A command that landed while
  the **output** does not follow for 8 ticks is `astray`: reported once and written
  again alone, less and less often.
- A header counts as lost only after three misses in a row: when the bus is
  busy for a tick, the chip still holds our last duty. A reading older than 5 s
  is no reading.
- `0xA00` reads 0xFF on this board (every channel "manual" from the BIOS), so
  the mode-bit step is a no-op and the restore leaves it. All eight headers are
  exposed; a FANOUT_CFG capability probe hid two real ones.
- **The chip's own table names the temperature slots.** The names of other tools
  come from another maker's board: here "CPU" is a cool sensor on the board, and
  "PCH" is the CPU (`docs/this-pc.md`).
- **CPU temps over SMN**: Tctl `0x59800` (>>21 ×0.125, −49 on range/tj bits),
  CCDs `0x59B08+4n` (&0xFFF ×0.125 −305).
- **Bus mutexes** `Global\Access_ISABUS.HTP.Method` and `Global\Access_PCI`
  are held around every sequence. A busy bus SKIPS the operation (never write
  unlocked), except handback, which waits 1 s and stays owed until it lands. The
  more ticks were skipped, the longer the next one waits (20 to 600 ms).
- Without the module for the AMD registers, the board's own slot for the CPU
  stands in as the CPU's die, so the guards still see it.
- **Tach floor**: the NCT6686D counts one turn in at most 2048 × 100 µs, so it
  reads 0 rpm below 293. A zero proves a stopped fan only when the expected
  speed is well above that (`docs/lessons/zero-rpm-is-not-a-standstill.md`).
- **The protocol is tested against a fake chip** (`nct6686.rs`, `FakeEc`): port
  accesses that fail once, three times or for ever at every place of a sequence,
  a chip that takes or acts on one header per phase, a crash in between.
  Extend that before you change a sequence, and break your change on purpose to
  see that a test notices.
- `fan-daemon --selftest-write 7 40` (elevated, no daemon running; header 7 has
  no fan and is in no channel) drives one header and prints the whole chip
  before, after and after restore. `--probe` prints the same without a write.
- **NVML** (`docs/lessons/gpu-capability-verification.md`): controls come
  from the driver-reported fan endpoints, not the blade count — this
  three-fan RTX 5080 reports two. A reported range does not prove writes
  work; a failed write gives the fan to the driver for a minute, and
  `applied` is reported only after a successful write.
  **A 0 % GPU target means driver automatic control** and is shown as such:
  this card accepts manual 0 % but keeps spinning at ~1,400 rpm, so the
  driver's own policy owns zero-rpm idle. It is not in a hurry: this card's fans
  can keep turning at 29 °C. **A positive target is sent as at least the card's own
  minimum** (30 % here): below it the fans turn no slower, and some starts fail (12 of
  415 from a standstill in the recorded week, with the fans standing for hours).
  When the helper dies with fans at a fixed speed, it is started again within
  15 s, and the journal says that they may stand at that speed. The policy
  (`nvmlDeviceGetFanControlPolicy_v2`) is read back every tick, because a driver
  reset takes the fans without a word.
  `fan-daemon --selftest-gpu 0 50` is the bounded write test.
