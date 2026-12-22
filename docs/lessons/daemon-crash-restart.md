A fault inside a driver library kills a process without unwinding, so the fans must be given back by another process — nothing else will notice.

On 2026-11-13 at 09:42 the installed daemon died with an access violation (0xC0000005) inside `nvml.dll`, six minutes after the machine
came back from an NVIDIA driver blue screen (bugcheck 0x116, `nvlddmkm.sys`). The Rust panic handler never ran: an access violation in
foreign code is not a panic, so `FanEngine::drop` did not hand the headers back. The Super I/O kept the last written duties (CPU 40 %,
case 20 %) and no process managed the fans for twelve minutes, until the crash was noticed by chance.

The first answer (0.4.1) was a loop in `windows/start-daemon.vbs` that started the daemon again. It left two holes: the fans stayed at the
last duty for the seconds in between, and the new daemon took that duty for the BIOS's own setting and "gave it back" later. A daemon
that hung instead of crashing was not noticed at all.

What exists since 1.0:

- **The library that crashes has a process of its own** (`--gpu-host`). When it dies, the motherboard fans do not notice.
- **A guardian** (`guardian.rs`) starts the engine and listens to its heartbeat. When the engine crashes or stops beating, the guardian
  gives the headers back and starts it again. Tried out with a killed engine (back after 3.8 s), a frozen one (ended after 24 s, back
  after 28 s) and a killed guardian (the engine gave everything back within 1.1 s).
- **What the BIOS had is on disk** (`firmware.json`) from before the first write until the headers are given back, so a restart after a
  crash knows it.
- `start-daemon.vbs` still restarts the daemon, for a crash of the guardian itself.

When you diagnose "the fans stopped reacting": `fan-daemon --check` says whether the running daemon really drives the fans,
`fan-daemon --journal` what it did, and the Application event log (Application Error 1000) names a faulting module.
