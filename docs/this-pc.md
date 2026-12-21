# Kuba's PC: headers, BIOS, open faults

Hardware facts and observations of the PC that this program was built for. The rules that follow from them are in the root
`CLAUDE.md`, section "This machine".

- CPU cooler channel: headers `control/0` and `control/1` — the second
  NH-D15 fan sits on the board's "Pump Fan" header, a manual assignment.
  Its sensor is the board's CPU temperature (`/lpc/nct6686d/0/temperature/0`,
  the same as the case fans; found in the profile on 2026-12-16), not the
  hotter Tctl, so a 0 % command with Tctl in the 60s is consistent with the
  profile (`docs/lessons/cpu-temperature-selection.md`; that lesson was
  written when the channel read the CCD temperatures). Preserve the user's
  curves and assignments in every deployment.
- **BIOS: every fan header explicitly on PWM, never Auto** (the water-pump
  header has its own menu entry). Auto re-probes at boot and can pick DC,
  where low duties sit below stall voltage. If a low-duty fault reappears,
  suspect a header reverted to Auto/DC first.
- **Open, not re-tested since the case fans became NF-A14s (2026-08-03)**:
  the ASRock EC appears to enforce its own chassis-fan state against the
  daemon's writes at low board temperatures, stalling or latching chassis
  headers at 0 rpm. BIOS chassis settings must have no fan-stop / 0 % /
  "silent" region. Full journal in `docs/history.md`.
- **Observed 2026-11-19 to 2026-11-24, not yet explained**: `System Fan #1`
  (`control/2`) often reads 0 rpm at 20 % after the case channel starts
  from 0 %, while the other three case fans read about 330 rpm. It usually
  recovers when the duty rises to 32–40 %. When it does spin at 20 % it reads
  about 335 rpm, but on 2026-11-19 it also flickered between 0 and about
  295 rpm. So the logs cannot separate a fan that did not start, a fan just
  under the tach floor, and the EC issue above. Look at that fan the next
  time its reading is 0. Do not add a start boost before that is known.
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
