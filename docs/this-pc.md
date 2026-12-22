# Kuba's PC: headers, BIOS, open faults

Hardware facts and observations of the PC that this program was built for. The rules that follow from them are in the root
`CLAUDE.md`, section "This machine". The numbers of December 2026 come from the recorded week of 2026-12-14 to 2026-12-22.

- CPU cooler channel: headers `control/0` and `control/1` — the second NH-D15 fan sits on the board's "Pump Fan" header, a manual
  assignment. Preserve the user's curves and assignments in every deployment.
- **The sensor of the CPU cooler and the case fans does not see the CPU.** Both follow `/lpc/nct6686d/0/temperature/0`, which other
  tools call "CPU". It read 37 to 56° in the whole week, 49° while the CPU's own Tctl was at 96°. It behaves like a thermistor on the
  board. So the average of the CPU cooler never went above 54°, and the steps of its curve at 70, 85, 88 and 92° have never come: under
  full load the cooler runs at 40 %. The choice is Kuba's (found in the profile on 2026-12-16); the checkup of the window says it and
  offers to add the CPU itself. Until version 1.0 "Stop all fans" and a slow fixed speed had no protection for a hot CPU because of this;
  now they watch the CPU's own temperature. The BIOS does see the CPU: in a pause with the CPU at 90° (2026-12-22) it ran the cooler at
  1,540 rpm, where the curve of the profile asked for 40 %, 705 rpm. A minute later a new load had the CPU at 95 to 96° while the average
  of the board sensor was still 41°: the cooler stayed at 7 % for 25 s of that and reached 40 % after 1 min 38 s.
- **Kuba does not want the heat guard** (2026-12-22: even 100 % fan speed would not cool this CPU much, and quietness matters more).
  95 to 96° under full load is known and accepted. Do not turn it on and do not suggest it again.
- The slot that other tools call "PCH" (`temperature/3`) equals Tctl: it is the CPU, read by the board. The names come from another
  maker's board. The chip has a table of what each slot measures, and the daemon reads it since version 1.0.
- **System Fan #1 (`control/2`) is well.** At 20 % it turns at 285 to 306 rpm, and the board reads 0 below 293. It read 0 for 16.8 hours
  of the week and was turning all the time (`docs/lessons/zero-rpm-is-not-a-standstill.md`). Its siblings do 344, 322 and 327. This
  answers the observation of 2026-11-19 to 2026-11-24.
- **The fans of the RTX 5080** turn at 1,400 rpm or not at all; 30 % is their minimum. At 10 %, 12 of 415 starts from a standstill
  failed (2026-12-19 and 20), and the fans stood for 15.9 hours at 35 to 61° until the curve asked for 21 %. At 0 % the driver decides,
  and it kept them turning for 57 % of that time, at 29° as well. In 145 recorded hours the curve told them to start 754 times (125 a
  day), and they started from a standstill 549 times (91 a day).
- The old daemon ticked every 1.6 s instead of every second (100 ms of waiting for each header), and under load there were gaps of 9 to
  10 s without a tick. Version 1.0 runs here since 2026-12-22 and keeps one tick a second under heavy load.
- **BIOS: every fan header explicitly on PWM, never Auto** (the water-pump
  header has its own menu entry). Auto re-probes at boot and can pick DC,
  where low duties sit below stall voltage. If a low-duty fault reappears,
  suspect a header reverted to Auto/DC first.
- **Open, not re-tested since the case fans became NF-A14s (2026-08-03)**:
  the ASRock EC appears to enforce its own chassis-fan state against the
  daemon's writes at low board temperatures, stalling or latching chassis
  headers at 0 rpm. BIOS chassis settings must have no fan-stop / 0 % /
  "silent" region. Full journal in `docs/history.md`.
- LibreHardwareMonitor-style `System Fan #N` names do not map onto ASRock's
  CHA_FAN labels, and the per-header rpm column order follows `ControlIds`.
- **The GPU's LED has no software switch** (checked 2026-11-15; the card is an
  Inno3D RTX 5080, subsystem `1771:2096`). NVAPI reports zero illumination
  devices and zero illumination zones, and the legacy logo/SLI brightness
  attributes are unsupported. Inno3D's own TuneIT V5.02 contains no LED
  control, and OpenRGB has no Inno3D support. The I2C bus was checked the same
  day with a read-only scan through NVAPI (unelevated and elevated, same
  result; ports 0–7, addresses
  0x08–0x77): the official `NvAPI_I2CRead` reads a monitor's EDID correctly
  but the driver refuses every non-DDC port (-104, not supported), and the
  undocumented `NvAPI_I2CReadEx` that OpenRGB uses gets no answer from any
  address on any port. No LED controller is reachable, so the LED is most
  likely wired straight to power. There is no "GPU LED" toggle in the app for
  this reason — do not add one that cannot do anything here, and never write
  to the card's I2C bus on a guess (VRM controllers sit on it).
- The GPU driver is unstable on this build (bugcheck 0x116 TDR, 2026-11-13);
  an NVML fault took the daemon down the same morning.
