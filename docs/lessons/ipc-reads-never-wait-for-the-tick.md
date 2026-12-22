Read-only IPC commands must answer from the published view, never from the engine lock — a tick holds that lock for most of a second.

A tick holds `Shared::engine` through every header write, and a write to the
NCT6686D has two 50 ms handshake waits. Until 1.0 each header had its own, so six
of them made about 600 ms per tick (now all headers share one). When `ping`, `status`, `profile` and `inventory` locked
the engine, each one waited for the tick to finish (600–850 ms measured on
2026-10-24). A UI connect issues five of them in sequence, so the window stayed
empty for well over a second.

`inventory` also spawned `schtasks` and `powershell.exe` (~800 ms) while
holding the engine lock, on every one of the UI's once-a-second polls. That
delayed the fan tick loop for as long as the UI was open.

Rules now in `fan-daemon/src/ipc.rs`:

- `Shared::publish(&engine)` refreshes `Shared::view` after every tick and
  after every command that changes the engine. Read-only commands lock only the
  view. Lock order is engine, then view.
- Start-with-Windows state is cached (`AutostartCache`). It is seeded by the
  startup check, re-checked on a background thread when older than 30 s, and
  re-checked immediately after `set_autostart`.
- The window shows status and settings first and reads the recorded history from
  the files by itself, on another thread.

Measuring: time `fan-daemon --send '{"cmd":"status"}'` from Bash. PowerShell
5.1 strips the JSON quotes. About 40–50 ms of that is process start.
