The stop-the-fans developer override writes 0 % only to fans that a channel owns and that have a temperature, a guard ends it, and every override reply carries both override states.

It reuses the fixed-speed machinery (`fixed-speed-override.md`), with the differences that make a stop safe. An unassigned header can be a pump, so it stays with the firmware. A channel without a temperature reading has no guard, so its fans stay with the firmware too. A guard on every channel's raw temperature (`StopProbeMaxTempC`, capped at 80 °C) ends the stop by itself, and refuses a stop that would start above the limit. The trip is a behavior-log line; the UI only sees the button flip back.

Report `FansStopped` only for a channel whose 0 % writes landed. On the NVML backend a 0 % target means driver automatic control and never counts as a landed write, so the GPU channel shows as automatic, not stopped.

A fixed speed below 100 % uses the same scope and guard, but the guard ends it only when the curve asks for more than the fixed percent (`fixed-speed-override.md`); the trip line names which override ended.

The two overrides replace each other, and the guard can refuse a stop or a slow fixed speed. So every override reply carries the actual `fixed_speed` (null when off) and `fans_stopped` state, and the UI sets both from each reply instead of predicting one from the click.
