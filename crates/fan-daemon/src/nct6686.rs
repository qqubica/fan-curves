//! Native Windows hardware backend: Nuvoton NCT6686D Super I/O (board temps,
//! fan tach, PWM control) + AMD Tctl over SMN, through the signed PawnIO driver.
//!
//! Protocol transcribed from LibreHardwareMonitor's `Nct677X.cs` (the
//! NCT6683D/6686D/6687D branch — the exact code path proven on this ASRock
//! X870 Steel Legend) and cross-checked against the Linux `nct6683.c` driver.
//!
//! Handback contract, the reason this app exists: the first write to a channel
//! saves the firmware's manual-mode bit and command byte; `release_control`
//! puts both back, returning the header to the EC's own curve. That runs from
//! `FanEngine::drop` — which is why the release profile keeps `panic = unwind`
//! — and, when the engine's process dies without unwinding, from the guardian
//! ([`hand_back`]).
#![cfg(windows)]

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fan_core::backend::{
    ControlTruth, HardwareBackend, HwControl, HwSensor, SensorKind, SensorRole,
};
use serde::{Deserialize, Serialize};

use crate::pawnio::{self, HwMutex, Module};

// ---- Super I/O config ----
const CONFIG_PORTS: [(u64, u16); 2] = [(0, 0x2E), (1, 0x4E)]; // (slot, port)
const HWM_LDN: u64 = 0x0B;
const CHIP_ID_REG: u64 = 0x20;
const LDN_SELECT_REG: u64 = 0x07;
const BASE_ADDR_REG: u64 = 0x60;

// ---- EC register map (page<<8 | index) ----
const HWM_CFG: u16 = 0x180;
const TEMP_BASE: u16 = 0x100; // 16-bit, stride 2
/// What each monitor slot measures, as the board's maker configured it.
const TEMP_SOURCE_BASE: u16 = 0x1A0;
const TEMP_SLOTS: u16 = 32;
const FAN_RPM_BASE: u16 = 0x140; // 16-bit, stride 2
const PWM_READ_BASE: u16 = 0x160; // 8 channels, byte
const FAN_CONTROL_MODE_REG: u16 = 0xA00; // one manual-mode bit per channel
const FAN_PWM_REQUEST_REG: u16 = 0xA01; // 0x80 = config phase, 0x40 = commit
const FAN_PWM_COMMAND_BASE: u16 = 0xA28; // target duty byte per channel
const FAN_CFG_REQ: u8 = 0x80;
const FAN_CFG_DONE: u8 = 0x40;
const HEADERS: usize = 8;
const PAGE_FREE: u8 = 0xFF;
/// The EC needs this long after each end of a config phase (LHM's value; the
/// Linux driver gets by with 1–2 ms).
const PHASE_WAIT: Duration = Duration::from_millis(50);

/// One turn of a fan in 2048 ticks of 100 µs: a slower fan reads 0.
const TACH_FLOOR_RPM: f64 = 293.0;

/// Header names by channel index (NCT6686D fan-control map).
const CONTROL_NAMES: [&str; HEADERS] = [
    "CPU Fan",
    "Pump Fan",
    "System Fan #1",
    "System Fan #2",
    "System Fan #3",
    "System Fan #4",
    "System Fan #5",
    "System Fan #6",
];

/// The names that LibreHardwareMonitor and tools built on it show for the
/// first slots. They come from another maker's board and are wrong here, but
/// people know the slots by them.
const FAMILIAR_NAMES: [&str; 7] = ["CPU", "System", "VRM MOS", "PCH", "CPU Socket", "PCIe x1", "M2 #1"];

// ---- AMD SMN ----
const THM_TCON_CUR_TMP: u64 = 0x0005_9800;
/// Per-CCD die temperatures (family 1Ah Granite Ridge), stride 4.
const CCD_TEMP_BASE: u64 = 0x0005_9B08;
const CCD_COUNT: usize = 2; // 9950X3D

// ---- identifiers ----
// The id scheme is LHM's. These strings are what `profile.json` stores as
// sensor and header assignments: changing them orphans every saved assignment,
// and a manual header pick does not come back on its own.
const LPC_PREFIX: &str = "/lpc/nct6686d/0";
const CPU_PREFIX: &str = "/amdcpu/0/temperature";

/// Older than this, a reading is no reading. A frozen temperature would hold
/// a fan at yesterday's speed; a lost one gives it back to the firmware.
const READING_LIFE: Duration = Duration::from_secs(5);

/// Port access, so that the chip's protocol can be tested without the chip.
trait Ports {
    fn inb(&self, port: u16) -> io::Result<u8>;
    fn outb(&self, port: u16, value: u8) -> io::Result<()>;
    fn sleep(&self, time: Duration);
}

impl Ports for Module {
    fn inb(&self, port: u16) -> io::Result<u8> {
        let mut out = [0u64; 1];
        self.execute("ioctl_pio_inb", &[port.into()], &mut out)?;
        Ok(out[0] as u8)
    }

    fn outb(&self, port: u16, value: u8) -> io::Result<()> {
        self.execute("ioctl_pio_outb", &[port.into(), value.into()], &mut []).map(|_| ())
    }

    fn sleep(&self, time: Duration) {
        std::thread::sleep(time);
    }
}

/// The EC behind its page/index/data window.
struct Ec<P> {
    ports: P,
    base: u16,
}

impl<P: Ports> Ec<P> {
    /// Claim the window: wait for another tool to release it (0xFF),
    /// force-claim after 500 ms rather than hanging forever. Always released
    /// back to 0xFF, including on error paths.
    fn claim(&self) -> io::Result<()> {
        for _ in 0..500 {
            if self.ports.inb(self.base + 4)? == PAGE_FREE {
                return Ok(());
            }
            self.ports.sleep(Duration::from_millis(1));
        }
        self.ports.outb(self.base + 4, PAGE_FREE)
    }

    fn at<T>(&self, addr: u16, act: impl Fn() -> io::Result<T>) -> io::Result<T> {
        self.claim()?;
        let r = (|| {
            self.ports.outb(self.base + 4, (addr >> 8) as u8)?;
            self.ports.outb(self.base + 5, addr as u8)?;
            act()
        })();
        let _ = self.ports.outb(self.base + 4, PAGE_FREE);
        r
    }

    fn read(&self, addr: u16) -> io::Result<u8> {
        self.at(addr, || self.ports.inb(self.base + 6))
    }

    fn write(&self, addr: u16, value: u8) -> io::Result<()> {
        self.at(addr, || self.ports.outb(self.base + 6, value))
    }

    fn read16(&self, addr: u16) -> io::Result<u16> {
        let hi = u16::from(self.read(addr)?);
        let lo = u16::from(self.read(addr + 1)?);
        Ok(hi << 8 | lo)
    }

    /// Start the monitoring part if the firmware (or a sleep) left it off.
    fn ensure_monitoring(&self) -> io::Result<()> {
        let cfg = self.read(HWM_CFG)?;
        if cfg & 0x80 == 0 {
            self.write(HWM_CFG, cfg | 0x80)?;
        }
        Ok(())
    }
}

/// What the firmware had in a header before this program touched it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Saved {
    mode_bit: u8,
    command: u8,
}

/// The firmware's state of every header that we drive, on disk until the
/// header is given back. After a crash the chip holds OUR last duty; without
/// this record the next start would take that for the firmware's and "give
/// back" a frozen fan.
#[derive(Default, Serialize, Deserialize)]
struct FirmwareRecord {
    /// Unix time of the boot that this belongs to.
    boot: f64,
    headers: HashMap<usize, Saved>,
    #[serde(skip)]
    path: Option<PathBuf>,
    #[serde(skip)]
    changed: bool,
}

impl FirmwareRecord {
    fn load(path: &Path) -> Self {
        let boot = boot_time();
        let old: Option<Self> =
            std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok());
        let mut me = old.filter(|r| (r.boot - boot).abs() < 120.0).unwrap_or_default();
        me.boot = boot;
        me.path = Some(path.to_path_buf());
        me
    }

    fn remember(&mut self, header: usize, saved: Saved) {
        self.headers.insert(header, saved);
        self.changed = true;
    }

    /// The firmware has this header back, so the chip is the record again.
    fn forget(&mut self, header: usize) {
        self.changed |= self.headers.remove(&header).is_some();
    }

    fn save(&mut self) {
        if !std::mem::take(&mut self.changed) {
            return;
        }
        let Some(path) = &self.path else { return };
        if self.headers.is_empty() {
            let _ = std::fs::remove_file(path);
            return;
        }
        let _ = path.parent().map(std::fs::create_dir_all);
        if let Ok(json) = serde_json::to_vec(self) {
            let _ = std::fs::write(path, json);
        }
    }
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetTickCount64() -> u64;
}

fn boot_time() -> f64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    now - unsafe { GetTickCount64() } as f64 / 1000.0
}

#[derive(Debug, Clone, Default)]
struct Header {
    /// Some = this program has written to the header since the last hand-back.
    saved: Option<Saved>,
    /// The duty that the engine asks for.
    want: Option<u8>,
    giving_back: bool,
    /// The chip's command byte and output duty, read back.
    command: Option<u8>,
    driven: Option<u8>,
    /// Commits in a row after which the chip did not hold our command.
    misses: u8,
    /// The chip has held a command of ours since the header was claimed.
    held: bool,
    overwritten: u32,
    /// Ticks in a row in which the output differed from a settled command,
    /// and whether it ever followed one (a header without a fan never does).
    astray: u8,
    follows: bool,
}

/// So many commits may miss before a header counts as lost. The bus belongs
/// to several tools; when it is busy for a tick, the chip still holds our
/// last duty, and giving the fans to the firmware for a second would only
/// make them jump.
const PATIENCE: u8 = 3;
/// Differences below this are rounding inside the EC.
const DUTY_TOLERANCE: u8 = 8;
const ASTRAY_TICKS: u8 = 8;

/// The eight fan headers: what we want from them, what the chip holds, and
/// what the firmware must get back.
struct Headers {
    list: [Header; HEADERS],
    record: FirmwareRecord,
    /// This board takes only one header per config phase.
    one_by_one: bool,
    /// The write that ends a config phase failed: it is still open, and the
    /// chip does not act on its commands.
    phase_open: bool,
    notes: Vec<String>,
}

impl Headers {
    fn new(record: FirmwareRecord) -> Self {
        Self { list: Default::default(), record, one_by_one: false, phase_open: false, notes: Vec::new() }
    }

    fn drive(&mut self, header: usize, duty: u8) {
        self.list[header].want = Some(duty);
        self.list[header].giving_back = false;
    }

    fn give_back(&mut self, header: usize) {
        self.list[header].want = None;
        self.list[header].giving_back = self.list[header].saved.is_some();
    }

    fn owes(&self) -> bool {
        self.list.iter().any(|h| h.giving_back)
    }

    /// Read back what the chip holds. Runs with every sensor update, because
    /// a command that was overwritten (by the EC, by the firmware after a
    /// sleep, by another tool) must not go unnoticed: unchanged duties are
    /// not written again.
    fn look<P: Ports>(&mut self, ec: &Ec<P>) {
        for (i, h) in self.list.iter_mut().enumerate() {
            if let Ok(duty) = ec.read(PWM_READ_BASE + i as u16) {
                h.driven = Some(duty);
            }
            if h.saved.is_none() {
                continue;
            }
            let Ok(command) = ec.read(FAN_PWM_COMMAND_BASE + i as u16) else { continue };
            if h.held && h.command.is_some() && h.command != Some(command) {
                h.overwritten += 1;
                if h.overwritten.is_power_of_two() {
                    self.notes.push(format!(
                        "{}: something else changed the speed to {:.0}% ({} times so far); set again",
                        CONTROL_NAMES[i],
                        f64::from(command) / 2.55,
                        h.overwritten
                    ));
                }
            }
            h.command = Some(command);
            // The command is in place; does the output follow it?
            let settled = h.want == h.command;
            let close = h.driven.is_some_and(|d| d.abs_diff(command) <= DUTY_TOLERANCE);
            if settled && close {
                h.follows = true;
                h.astray = 0;
            } else if settled && h.follows {
                h.astray = h.astray.saturating_add(1);
                if h.astray % ASTRAY_TICKS == 0 {
                    h.command = None; // write it once more
                    if h.astray == ASTRAY_TICKS {
                        self.notes.push(format!(
                            "{}: the board puts out {:.0}% although {:.0}% is set",
                            CONTROL_NAMES[i],
                            f64::from(h.driven.unwrap_or(0)) / 2.55,
                            f64::from(command) / 2.55
                        ));
                    }
                    if h.astray >= 240 {
                        h.astray = ASTRAY_TICKS;
                    }
                }
            } else {
                h.astray = 0;
            }
        }
    }

    /// Whether anything must be written now.
    fn has_work(&self) -> bool {
        self.phase_open || self.list.iter().any(|h| h.giving_back || (h.want.is_some() && h.want != h.command))
    }

    /// Bring the chip in line with what is wanted, in one config phase for
    /// all headers. Errors leave the work for the next tick.
    fn commit<P: Ports>(&mut self, ec: &Ec<P>) {
        if self.phase_open {
            self.close_phase(ec);
        }
        let mut drive: Vec<usize> = (0..HEADERS)
            .filter(|i| self.list[*i].want.is_some() && self.list[*i].want != self.list[*i].command)
            .collect();
        drive.retain(|i| self.claim(ec, *i));
        self.record.save(); // before the first write to the chip
        let back: Vec<usize> = (0..HEADERS).filter(|i| self.list[*i].giving_back).collect();
        if drive.is_empty() && back.is_empty() {
            return;
        }
        let one_by_one = self.one_by_one;
        if one_by_one {
            for i in &back { let _ = self.write_phase(ec, &[], &[*i]); }
            for i in &drive { let _ = self.write_phase(ec, &[*i], &[]); }
        } else {
            let _ = self.write_phase(ec, &drive, &back);
        }
        self.verify(ec, &drive, &back);
        self.record.save();
        let missed: Vec<usize> =
            drive.iter().copied().filter(|i| self.list[*i].command != self.list[*i].want).collect();
        if missed.is_empty() || one_by_one || drive.len() + back.len() == 1 {
            return;
        }
        // The group did not land everywhere. The sequence with one header per
        // phase is the one that has driven this chip for months.
        for i in &missed { let _ = self.write_phase(ec, &[*i], &[]); }
        self.verify(ec, &missed, &[]);
        if missed.iter().all(|i| self.list[*i].command == self.list[*i].want) {
            self.one_by_one = true;
            self.notes.push("this board takes fan speeds only one at a time; switched to that".into());
        }
    }

    /// Before the first write: keep what the firmware had.
    fn claim<P: Ports>(&mut self, ec: &Ec<P>, i: usize) -> bool {
        if self.list[i].saved.is_some() {
            return true;
        }
        let known = self.record.headers.get(&i).copied();
        let saved = known.or_else(|| {
            let mode = ec.read(FAN_CONTROL_MODE_REG).ok()?;
            let command = ec.read(FAN_PWM_COMMAND_BASE + i as u16).ok()?;
            Some(Saved { mode_bit: mode & (1 << i), command })
        });
        let Some(saved) = saved else { return false };
        if known.is_none() {
            self.record.remember(i, saved);
        }
        let h = &mut self.list[i];
        h.saved = Some(saved);
        h.held = false;
        h.misses = 0;
        true
    }

    /// Whatever happens in a config phase, the EC must not stay in it.
    fn close_phase<P: Ports>(&mut self, ec: &Ec<P>) {
        self.phase_open = (0..3).all(|_| ec.write(FAN_PWM_REQUEST_REG, FAN_CFG_DONE).is_err());
        ec.ports.sleep(PHASE_WAIT);
    }

    fn write_phase<P: Ports>(&mut self, ec: &Ec<P>, drive: &[usize], back: &[usize]) -> io::Result<()> {
        let bits = |list: &[usize]| list.iter().fold(0u8, |m, i| m | 1 << i);
        if !back.is_empty() {
            // Restore the firmware's own manual-mode bit exactly: clear it if
            // the BIOS had it clear (we set it), leave it if the BIOS had it
            // set. This comes before the phase, as in the proven sequence.
            let mode = ec.read(FAN_CONTROL_MODE_REG)?;
            let theirs = back.iter().filter_map(|i| self.list[*i].saved).fold(0, |m, s| m | s.mode_bit);
            ec.write(FAN_CONTROL_MODE_REG, (mode & !bits(back)) | theirs)?;
        }
        self.phase_open = true; // also when this write reports an error
        let asked = ec.write(FAN_PWM_REQUEST_REG, FAN_CFG_REQ);
        ec.ports.sleep(PHASE_WAIT);
        let written = asked.and_then(|()| {
            if !drive.is_empty() {
                let mode = ec.read(FAN_CONTROL_MODE_REG)?;
                ec.write(FAN_CONTROL_MODE_REG, mode | bits(drive))?;
            }
            for i in drive {
                if let Some(duty) = self.list[*i].want {
                    ec.write(FAN_PWM_COMMAND_BASE + *i as u16, duty)?;
                }
            }
            for i in back {
                if let Some(saved) = self.list[*i].saved {
                    ec.write(FAN_PWM_COMMAND_BASE + *i as u16, saved.command)?;
                }
            }
            Ok(())
        });
        self.close_phase(ec);
        written
    }

    /// The command byte is the proof that a write landed; the output duty is
    /// not (it stays 0 on a header without a fan).
    fn verify<P: Ports>(&mut self, ec: &Ec<P>, drive: &[usize], back: &[usize]) {
        for i in drive {
            let command = ec.read(FAN_PWM_COMMAND_BASE + *i as u16).ok();
            let h = &mut self.list[*i];
            h.command = command;
            if h.command == h.want {
                h.held = true;
            }
        }
        for i in back {
            let command = ec.read(FAN_PWM_COMMAND_BASE + *i as u16).ok();
            let h = &mut self.list[*i];
            if h.saved.is_some_and(|s| Some(s.command) == command) {
                *h = Header { driven: h.driven, overwritten: h.overwritten, ..Default::default() };
                self.record.forget(*i);
            }
        }
    }

    /// After a commit, or after a tick in which the bus was busy.
    fn count_misses(&mut self) {
        for h in &mut self.list {
            h.misses = if h.want.is_some() && h.want != h.command { h.misses.saturating_add(1) } else { 0 };
        }
    }

    fn holds(&self, i: usize) -> bool {
        let h = &self.list[i];
        h.want.is_some() && (h.want == h.command || (h.held && h.misses < PATIENCE))
    }
}

/// The chip's own word for what a monitor slot measures (table of the Linux
/// driver), and whether it is the CPU.
fn source_name(source: u8) -> Option<String> {
    Some(match source & 0x7f {
        0x01 => "board controller chip".into(),
        s @ 0x02..=0x04 => format!("board diode {}", s - 0x02),
        s @ 0x05..=0x07 => format!("board diode {} (voltage)", s - 0x05),
        s @ 0x08..=0x0a => format!("board thermistor {}", s - 0x08 + 14),
        s @ 0x0b..=0x18 => format!("board thermistor {}", s - 0x0b),
        0x20..=0x27 => "CPU, read by the board (PECI)".into(),
        s @ 0x28..=0x2b => format!("memory {} (PECI)", s - 0x28),
        0x30 => "CPU, read by the chipset".into(),
        0x31 => "chipset".into(),
        0x32 => "chipset or CPU, the hotter one".into(),
        0x33 => "memory controller".into(),
        s @ 0x34..=0x37 => format!("memory {} (chipset)", s - 0x34),
        s @ 0x38..=0x3d => format!("SMBus sensor {}", s - 0x38),
        s @ 0x3e..=0x41 => format!("memory {}", s - 0x3e),
        0x42..=0x49 => "CPU, read by the board (AMD TSI)".into(),
        s @ 0x50..=0x57 => format!("board virtual sensor {}", s - 0x50),
        _ => return None, // disabled, unknown, or a voltage
    })
}

fn slot_name(slot: u16, source: Option<u8>) -> String {
    let mut name = source.and_then(source_name).unwrap_or_else(|| format!("board sensor {slot}"));
    if let Some(first) = name.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    match FAMILIAR_NAMES.get(usize::from(slot)) {
        Some(familiar) => format!("{name} (“{familiar}” in other tools)"),
        None => name,
    }
}

struct Reading {
    value: f64,
    at: Instant,
}

pub struct Nct6686Backend {
    description: String,
    ec: Ec<Module>,
    amd: Option<Module>,
    isa: HwMutex,
    pci: HwMutex,
    sensors: Vec<HwSensor>,
    controls: Vec<HwControl>,
    /// Monitor slots that hold a temperature.
    slots: Vec<u16>,
    values: HashMap<String, Reading>,
    headers: Headers,
}

impl Nct6686Backend {
    /// Detect the chip and build the sensor/control inventory. Returns an error
    /// (never a half-working backend) when PawnIO is missing, the driver refuses
    /// us, or no supported Super I/O answers. `record` is the file for the
    /// firmware's fan state.
    pub fn detect(record: &Path) -> io::Result<Self> {
        let version = pawnio::installed_version();
        let isa = HwMutex::open(HwMutex::ISA_BUS);
        let pci = HwMutex::open(HwMutex::PCI);
        let (ec, chip_id) = open_ec(&isa)?;

        // CPU temperature module is optional: without it the board sensors still work.
        let amd = Module::load(pawnio::AMD_FAMILY17_BLOB).ok();

        let mut me = Self {
            description: format!(
                "NCT6686D (id {:04X}, EC base 0x{:03X}) via PawnIO {}{}",
                chip_id,
                ec.base,
                version.unwrap_or_else(|| "?".into()),
                if amd.is_some() { " + AMD SMN" } else { " (no CPU temp module)" }
            ),
            ec,
            amd,
            isa,
            pci,
            sensors: Vec::new(),
            controls: Vec::new(),
            slots: Vec::new(),
            values: HashMap::new(),
            headers: Headers::new(FirmwareRecord::load(record)),
        };
        me.init_and_enumerate()?;
        Ok(me)
    }

    fn init_and_enumerate(&mut self) -> io::Result<()> {
        let _guard = self
            .isa
            .lock(1000)
            .ok_or_else(|| io::Error::other("ISA bus busy during init"))?;
        self.ec.ensure_monitoring()?;

        // CPU sensors keep LHM's index numbering: 2 = Tctl/Tdie, 3/4 = CCD1/CCD2.
        if self.amd.is_some() {
            self.sensors.push(
                HwSensor::new(format!("{CPU_PREFIX}/2"), "CPU die (Tctl)", SensorKind::Temp)
                    .with_role(SensorRole::CpuDie),
            );
            for ccd in 0..CCD_COUNT {
                self.sensors.push(HwSensor::new(
                    format!("{CPU_PREFIX}/{}", 3 + ccd),
                    format!("CPU cores, CCD{}", ccd + 1),
                    SensorKind::Temp,
                ));
            }
        }
        for slot in 0..TEMP_SLOTS {
            let source = self.ec.read(TEMP_SOURCE_BASE + slot).ok();
            // The first slots are always listed: profiles refer to them. The
            // others only when the chip says that they hold a temperature.
            let familiar = usize::from(slot) < FAMILIAR_NAMES.len();
            if !familiar && source.and_then(source_name).is_none() {
                continue;
            }
            self.slots.push(slot);
            self.sensors.push(HwSensor::new(
                format!("{LPC_PREFIX}/temperature/{slot}"),
                slot_name(slot, source),
                SensorKind::Temp,
            ));
        }
        for (i, name) in CONTROL_NAMES.iter().enumerate() {
            self.sensors.push(HwSensor::new(format!("{LPC_PREFIX}/fan/{i}"), *name, SensorKind::Rpm));
            // All eight headers, like LHM — a capability probe (FANOUT_CFG bit
            // 7) hid two headers this board really does drive.
            self.controls.push(HwControl {
                tach_floor_rpm: Some(TACH_FLOOR_RPM),
                ..HwControl::new(format!("{LPC_PREFIX}/control/{i}"), *name)
            });
        }
        Ok(())
    }

    fn control_index(id: &str) -> Option<usize> {
        let i = id.strip_prefix(LPC_PREFIX)?.strip_prefix("/control/")?.parse().ok()?;
        (i < HEADERS).then_some(i)
    }

    fn keep(&mut self, id: String, value: f64) {
        self.values.insert(id, Reading { value, at: Instant::now() });
    }

    /// Tctl + per-CCD die temperatures from SMN (families 17h/19h/1Ah share the
    /// thermal register; the CCD block is family-1Ah Granite Ridge).
    fn read_cpu_temps(&self) -> Vec<(String, f64)> {
        let Some(amd) = self.amd.as_ref() else { return Vec::new() };
        let Some(_guard) = self.pci.lock(10) else { return Vec::new() };
        let mut out = Vec::new();
        let mut buf = [0u64; 1];

        if amd.execute("ioctl_read_smn", &[THM_TCON_CUR_TMP], &mut buf).is_ok() {
            let raw = buf[0] as u32;
            let mut t = (raw >> 21) as f64 * 0.125;
            let range_sel = raw & 0x0008_0000 != 0;
            let tj_sel = raw & 0x0003_0000 == 0x0003_0000;
            if range_sel || tj_sel {
                t -= 49.0;
            }
            // Zen 5 carries no k10temp offset; an out-of-range value means the
            // read failed and must NOT be published as a temperature.
            if t > 0.0 && t < 130.0 {
                out.push((format!("{CPU_PREFIX}/2"), t));
            }
        }

        for ccd in 0..CCD_COUNT {
            let addr = CCD_TEMP_BASE + 4 * ccd as u64;
            if amd.execute("ioctl_read_smn", &[addr], &mut buf).is_ok() {
                let raw = buf[0] as u32 & 0xFFF;
                let t = raw as f64 * 0.125 - 305.0;
                if raw != 0 && t < 125.0 && t > 0.0 {
                    out.push((format!("{CPU_PREFIX}/{}", 3 + ccd), t));
                }
            }
        }
        out
    }

    /// Everything the chip says about its sensors and headers, for a person.
    pub fn report(&self) -> io::Result<String> {
        use std::fmt::Write as _;
        let _guard = self.isa.lock(1000).ok_or_else(|| io::Error::other("ISA bus busy"))?;
        let mut s = String::new();
        let _ = writeln!(s, "{}", self.description);
        let _ = writeln!(s, "customer id 0x{:03X}", self.ec.read16(0x602)?);
        let _ = writeln!(s, "temperature slots:");
        for slot in 0..TEMP_SLOTS {
            let source = self.ec.read(TEMP_SOURCE_BASE + slot)?;
            let raw = self.ec.read16(TEMP_BASE + 2 * slot)?;
            if source & 0x7f != 0 {
                let _ = writeln!(
                    s,
                    "  {slot:>2}  source 0x{source:02X}  {:>6.1}  {}",
                    f64::from((raw >> 8) as i8) + 0.5 * f64::from((raw >> 7) & 1),
                    source_name(source).unwrap_or_else(|| "not a temperature".into())
                );
            }
        }
        let mode = self.ec.read(FAN_CONTROL_MODE_REG)?;
        let _ = writeln!(s, "fan headers (mode register 0x{mode:02X}):");
        for (i, name) in CONTROL_NAMES.iter().enumerate() {
            let n = i as u16;
            let (command, driven) = (self.ec.read(FAN_PWM_COMMAND_BASE + n)?, self.ec.read(PWM_READ_BASE + n)?);
            let _ = writeln!(
                s,
                "  {i}  {name:<14} manual {}  command 0x{command:02X} ({:>3.0}%)  output 0x{driven:02X} ({:>3.0}%)  {} rpm  firmware had {:?}",
                (mode >> i) & 1,
                f64::from(command) / 2.55,
                f64::from(driven) / 2.55,
                self.ec.read16(FAN_RPM_BASE + 2 * n)?,
                self.headers.record.headers.get(&i),
            );
        }
        Ok(s)
    }

    /// Write-path self-test against real silicon: report, drive one header to
    /// a duty, report, give it back, report. Intended for an UNUSED header (no
    /// fan attached, not in any channel) so the protocol can be proven without
    /// moving a fan or fighting another controller.
    pub fn selftest_write(&mut self, index: usize, percent: f64) -> io::Result<()> {
        if index >= HEADERS {
            return Err(io::Error::other("header index out of range"));
        }
        let id = format!("{LPC_PREFIX}/control/{index}");
        println!("--- before\n{}", self.report()?);
        self.set_control(&id, percent);
        self.commit();
        println!("--- {percent:.0}% written to header {index}\n{}", self.report()?);
        let landed = self.control_write_succeeded(&id);
        self.release_control(&id);
        self.commit();
        println!("--- given back\n{}", self.report()?);
        let returned = self.headers.list[index].saved.is_none();
        println!("write {}; hand-back {}", verdict(landed), verdict(returned));
        if landed && returned { Ok(()) } else { Err(io::Error::other("the chip did not follow")) }
    }
}

fn verdict(ok: bool) -> &'static str {
    if ok { "landed" } else { "FAILED" }
}

/// Walk both config-port slots looking for a supported chip; leaves the
/// module with BARs discovered so the EC window is reachable afterwards.
fn detect_chip(lpc: &Module) -> io::Result<(u16, u16)> {
    for (slot, port) in CONFIG_PORTS {
        lpc.execute("ioctl_select_slot", &[slot], &mut [])?;
        // Enter extended-function mode (0x87 twice).
        lpc.outb(port, 0x87)?;
        lpc.outb(port, 0x87)?;

        let mut out = [0u64; 1];
        lpc.execute("ioctl_superio_inb", &[CHIP_ID_REG], &mut out)?;
        let id = out[0] as u8;
        lpc.execute("ioctl_superio_inb", &[CHIP_ID_REG + 1], &mut out)?;
        let rev = out[0] as u8;
        let chip = u16::from(id) << 8 | u16::from(rev);

        // Linux masks the low nibble; NCT6686D = 0xD44x (LHM: id 0xD4, rev 0x40/0x41).
        let supported = matches!(chip & 0xFFF0, 0xD440 | 0xC730 | 0xD590);
        if !supported {
            lpc.outb(port, 0xAA)?; // exit config
            continue;
        }

        // BAR discovery must happen while still in config mode.
        lpc.execute("ioctl_find_bars", &[], &mut [])?;
        lpc.execute("ioctl_superio_outb", &[LDN_SELECT_REG, HWM_LDN], &mut [])?;
        lpc.execute("ioctl_superio_inw", &[BASE_ADDR_REG], &mut out)?;
        let base = out[0] as u16;
        std::thread::sleep(Duration::from_millis(1));
        lpc.execute("ioctl_superio_inw", &[BASE_ADDR_REG], &mut out)?;
        let verify = out[0] as u16;
        lpc.outb(port, 0xAA)?; // exit config

        if base != verify || base < 0x100 || (base & 0xF007) != 0 {
            continue; // unstable or nonsense window
        }
        return Ok((chip, base));
    }
    Err(io::Error::other("no supported Super I/O chip found on ports 0x2E/0x4E"))
}

fn open_ec(isa: &HwMutex) -> io::Result<(Ec<Module>, u16)> {
    let lpc = Module::load(pawnio::LPC_IO_BLOB)?;
    let _guard = isa
        .lock(1000)
        .ok_or_else(|| io::Error::other("ISA bus busy — another monitoring tool is mid-transaction"))?;
    let (chip, base) = detect_chip(&lpc)?;
    Ok((Ec { ports: lpc, base }, chip))
}

/// Give every header back to the firmware from the record on disk. For the
/// guardian, after the engine's process died without doing it: the chip then
/// still holds the last duty, and nobody watches the temperatures. Returns
/// how many headers went back.
pub fn hand_back(record: &Path) -> io::Result<usize> {
    let record = FirmwareRecord::load(record);
    if record.headers.is_empty() {
        return Ok(0);
    }
    let isa = HwMutex::open(HwMutex::ISA_BUS);
    let (ec, _) = open_ec(&isa)?;
    let _guard = isa.lock(2000).ok_or_else(|| io::Error::other("ISA bus busy"))?;
    let mut headers = Headers::new(record);
    give_all_back(&mut headers, &ec)
}

fn give_all_back<P: Ports>(headers: &mut Headers, ec: &Ec<P>) -> io::Result<usize> {
    let known: Vec<(usize, Saved)> = headers.record.headers.iter().map(|(i, s)| (*i, *s)).collect();
    let count = known.len();
    for (i, saved) in known.into_iter().filter(|(i, _)| *i < HEADERS) {
        headers.list[i].saved = Some(saved);
        headers.give_back(i);
    }
    for _ in 0..3 {
        headers.commit(ec);
        if !headers.owes() {
            return Ok(count);
        }
    }
    Err(io::Error::other("the chip did not take the firmware's values back"))
}

impl HardwareBackend for Nct6686Backend {
    fn description(&self) -> &str {
        &self.description
    }

    fn is_simulated(&self) -> bool {
        false
    }

    fn sensors(&self) -> &[HwSensor] {
        &self.sensors
    }

    fn controls(&self) -> &[HwControl] {
        &self.controls
    }

    fn update(&mut self) {
        for (id, t) in self.read_cpu_temps() {
            self.keep(id, t);
        }
        // Busy: the last readings stay until they are too old to be believed.
        let Some(_guard) = self.isa.lock(20) else { return };
        for slot in self.slots.clone() {
            // Integer degrees in the high byte, half a degree in bit 7.
            let Ok(raw) = self.ec.read16(TEMP_BASE + 2 * slot) else { continue };
            let t = f64::from((raw >> 8) as i8) + 0.5 * f64::from((raw >> 7) & 1);
            self.keep(format!("{LPC_PREFIX}/temperature/{slot}"), t);
        }
        for i in 0..HEADERS {
            let Ok(rpm) = self.ec.read16(FAN_RPM_BASE + 2 * i as u16) else { continue };
            self.keep(format!("{LPC_PREFIX}/fan/{i}"), rpm.into());
        }
        self.headers.look(&self.ec);
    }

    fn read_value(&self, sensor_id: &str) -> Option<f64> {
        self.values.get(sensor_id).filter(|r| r.at.elapsed() < READING_LIFE).map(|r| r.value)
    }

    fn set_control(&mut self, control_id: &str, percent: f64) {
        if let Some(i) = Self::control_index(control_id) {
            self.headers.drive(i, (percent.clamp(0.0, 100.0) * 2.55) as u8);
        }
    }

    fn release_control(&mut self, control_id: &str) {
        if let Some(i) = Self::control_index(control_id) {
            self.headers.give_back(i);
        }
    }

    fn commit(&mut self) {
        if self.headers.has_work() {
            // Never write unlocked. A tick may skip its turn when the bus is
            // busy; a hand-back waits, and what it cannot do now stays owed.
            let patience = if self.headers.owes() { 1000 } else { 20 };
            if let Some(_guard) = self.isa.lock(patience) {
                self.headers.commit(&self.ec);
            }
        }
        self.headers.count_misses();
    }

    fn control_write_succeeded(&self, control_id: &str) -> bool {
        Self::control_index(control_id).is_some_and(|i| self.headers.holds(i))
    }

    fn read_control_rpm(&self, control_id: &str) -> Option<f64> {
        let i = Self::control_index(control_id)?;
        self.read_value(&format!("{LPC_PREFIX}/fan/{i}"))
    }

    fn control_truth(&self, control_id: &str) -> Option<ControlTruth> {
        let h = &self.headers.list[Self::control_index(control_id)?];
        let percent = |d: u8| f64::from(d) / 2.55;
        Some(ControlTruth {
            ours: h.saved.is_some(),
            command: h.command.map(percent),
            driven: h.driven.map(percent),
            overwritten: h.overwritten,
        })
    }

    fn after_resume(&mut self) {
        self.values.clear();
        if let Some(_guard) = self.isa.lock(1000) {
            let _ = self.ec.ensure_monitoring();
        }
        for h in &mut self.headers.list {
            h.command = None; // whatever it was, look again
        }
    }

    fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.headers.notes)
    }
}

impl Drop for Nct6686Backend {
    /// The engine has asked for everything back already. This is for what was
    /// still owed because the bus was busy.
    fn drop(&mut self) {
        for i in 0..HEADERS {
            self.headers.give_back(i);
        }
        for _ in 0..5 {
            if !self.headers.owes() {
                break;
            }
            self.commit();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// The chip as far as the driver can see it: a page/index/data window over
    /// a register file, a command byte that takes writes only inside a config
    /// phase, and an output that follows the command when the phase ends.
    struct FakeEc {
        regs: RefCell<HashMap<u16, u8>>,
        page: Cell<u8>,
        index: Cell<u8>,
        configuring: Cell<bool>,
        /// Commands that one phase takes; a real chip may have a limit.
        per_phase: usize,
        taken: Cell<usize>,
        slept: Cell<Duration>,
        /// Port accesses that fail, counted down.
        failing: Cell<u32>,
    }

    impl FakeEc {
        fn new() -> Self {
            let mut regs = HashMap::new();
            regs.insert(FAN_CONTROL_MODE_REG, 0xFF); // as on the real board
            for i in 0..HEADERS as u16 {
                regs.insert(FAN_PWM_COMMAND_BASE + i, 0x80 + i as u8);
            }
            Self {
                regs: RefCell::new(regs),
                page: Cell::new(PAGE_FREE),
                index: Cell::new(0),
                configuring: Cell::new(false),
                per_phase: usize::MAX,
                taken: Cell::new(0),
                slept: Cell::new(Duration::ZERO),
                failing: Cell::new(0),
            }
        }

        fn reg(&self, addr: u16) -> u8 {
            self.regs.borrow().get(&addr).copied().unwrap_or(0)
        }

        fn command(&self, i: usize) -> u8 {
            self.reg(FAN_PWM_COMMAND_BASE + i as u16)
        }

        fn trip(&self) -> io::Result<()> {
            if self.failing.get() > 0 {
                self.failing.set(self.failing.get() - 1);
                return Err(io::Error::other("port error"));
            }
            Ok(())
        }
    }

    impl Ports for &FakeEc {
        fn inb(&self, port: u16) -> io::Result<u8> {
            self.trip()?;
            Ok(match port {
                0xA24 => self.page.get(),
                0xA26 => self.reg(u16::from(self.page.get()) << 8 | u16::from(self.index.get())),
                _ => panic!("read from port {port:X}"),
            })
        }

        fn outb(&self, port: u16, value: u8) -> io::Result<()> {
            self.trip()?;
            match port {
                0xA24 => self.page.set(value),
                0xA25 => self.index.set(value),
                0xA26 => {
                    let addr = u16::from(self.page.get()) << 8 | u16::from(self.index.get());
                    let is_command = (FAN_PWM_COMMAND_BASE..FAN_PWM_COMMAND_BASE + 8).contains(&addr);
                    if addr == FAN_PWM_REQUEST_REG {
                        self.configuring.set(value == FAN_CFG_REQ);
                        self.taken.set(0);
                        if value == FAN_CFG_DONE {
                            for i in 0..8 {
                                let duty = self.reg(FAN_PWM_COMMAND_BASE + i);
                                self.regs.borrow_mut().insert(PWM_READ_BASE + i, duty);
                            }
                        }
                    } else if is_command {
                        if !self.configuring.get() || self.taken.get() >= self.per_phase {
                            return Ok(()); // the chip ignores it, silently
                        }
                        self.taken.set(self.taken.get() + 1);
                    }
                    self.regs.borrow_mut().insert(addr, value);
                }
                _ => panic!("write to port {port:X}"),
            }
            Ok(())
        }

        fn sleep(&self, time: Duration) {
            self.slept.set(self.slept.get() + time);
        }
    }

    fn ec(chip: &FakeEc) -> Ec<&FakeEc> {
        Ec { ports: chip, base: 0xA20 }
    }

    fn headers() -> Headers {
        Headers::new(FirmwareRecord::default())
    }

    /// One tick as the engine does it: look, ask, commit.
    fn tick(h: &mut Headers, chip: &FakeEc, wants: &[(usize, u8)]) {
        let ec = ec(chip);
        h.look(&ec);
        for (i, duty) in wants {
            h.drive(*i, *duty);
        }
        if h.has_work() {
            h.commit(&ec);
        }
        h.count_misses();
    }

    const SIX: [(usize, u8); 6] = [(0, 51), (1, 51), (2, 102), (3, 102), (4, 102), (5, 102)];

    #[test]
    fn six_headers_cost_one_phase_and_an_unchanged_duty_costs_nothing() {
        let chip = FakeEc::new();
        let mut h = headers();
        tick(&mut h, &chip, &SIX);
        for (i, duty) in SIX {
            assert_eq!(chip.command(i), duty);
            assert!(h.holds(i));
        }
        assert_eq!(chip.slept.get(), PHASE_WAIT * 2, "one phase for all of them");
        assert_eq!(chip.command(6), 0x86, "the others are untouched");
        assert!(!chip.configuring.get() && chip.page.get() == PAGE_FREE);
        for _ in 0..10 {
            tick(&mut h, &chip, &SIX);
        }
        assert_eq!(chip.slept.get(), PHASE_WAIT * 2, "nothing changed, nothing written");
    }

    #[test]
    fn everything_goes_back_as_the_firmware_had_it() {
        let chip = FakeEc::new();
        chip.regs.borrow_mut().insert(FAN_CONTROL_MODE_REG, 0b1111_1011);
        let mut h = headers();
        tick(&mut h, &chip, &SIX);
        assert_eq!(chip.reg(FAN_CONTROL_MODE_REG), 0xFF, "header 2 is manual now");
        for i in 0..HEADERS {
            h.give_back(i);
        }
        h.commit(&ec(&chip));
        assert!(!h.owes());
        assert_eq!(chip.reg(FAN_CONTROL_MODE_REG), 0b1111_1011);
        for i in 0..HEADERS {
            assert_eq!(chip.command(i), 0x80 + i as u8);
            assert!(!h.holds(i));
        }
    }

    #[test]
    fn a_hand_back_that_fails_stays_owed() {
        let chip = FakeEc::new();
        let mut h = headers();
        tick(&mut h, &chip, &[(2, 51)]);
        h.give_back(2);
        chip.failing.set(1); // the first access of the hand-back fails
        h.commit(&ec(&chip));
        assert!(h.owes(), "not forgotten");
        assert_eq!(chip.command(2), 51);
        h.commit(&ec(&chip));
        assert!(!h.owes());
        assert_eq!(chip.command(2), 0x82);
    }

    #[test]
    fn a_command_that_something_else_changed_is_set_again() {
        let chip = FakeEc::new();
        let mut h = headers();
        tick(&mut h, &chip, &[(2, 51)]);
        chip.regs.borrow_mut().insert(FAN_PWM_COMMAND_BASE + 2, 0); // the EC steps in
        tick(&mut h, &chip, &[(2, 51)]);
        assert_eq!(chip.command(2), 51);
        assert_eq!(h.list[2].overwritten, 1);
        assert_eq!(h.notes.len(), 1);
    }

    #[test]
    fn a_board_that_takes_one_header_per_phase_is_served_that_way() {
        let mut chip = FakeEc::new();
        chip.per_phase = 1;
        let mut h = headers();
        tick(&mut h, &chip, &SIX);
        for (i, duty) in SIX {
            assert_eq!(chip.command(i), duty, "header {i}");
        }
        assert!(h.one_by_one);
        let lower: Vec<_> = SIX.iter().map(|(i, d)| (*i, d - 20)).collect();
        tick(&mut h, &chip, &lower);
        assert!(lower.iter().all(|(i, d)| chip.command(*i) == *d));
    }

    #[test]
    fn a_header_counts_as_lost_only_after_several_misses() {
        let chip = FakeEc::new();
        let mut h = headers();
        tick(&mut h, &chip, &[(0, 51)]);
        h.drive(0, 102);
        for miss in 1..=4 {
            h.count_misses(); // the bus was busy: no commit
            assert_eq!(h.holds(0), miss < PATIENCE, "after {miss}");
        }
        // Never claimed a success that never was.
        let mut fresh = headers();
        fresh.drive(3, 51);
        fresh.count_misses();
        assert!(!fresh.holds(3));
    }

    #[test]
    fn an_error_never_leaves_the_chip_in_its_config_phase() {
        for at in 0..60 {
            let chip = FakeEc::new();
            let mut h = headers();
            tick(&mut h, &chip, &[(0, 51)]);
            h.drive(0, 102);
            // One access somewhere in the middle fails, or that and all
            // that follow in this tick.
            let countdown = Countdown { chip: &chip, left: Cell::new(at), for_good: at % 2 == 1 };
            h.commit(&Ec { ports: &countdown, base: 0xA20 });
            tick(&mut h, &chip, &[(0, 102)]);
            assert!(!chip.configuring.get(), "failure at access {at}");
            assert_eq!(chip.command(0), 102, "failure at access {at}");
        }
    }

    /// Passes a number of accesses and fails one, or all from there on.
    struct Countdown<'a> {
        chip: &'a FakeEc,
        left: Cell<i32>,
        for_good: bool,
    }

    impl Countdown<'_> {
        fn step(&self) -> io::Result<()> {
            self.left.set(self.left.get() - 1);
            if self.left.get() == -1 || (self.for_good && self.left.get() < 0) { Err(io::Error::other("port error")) } else { Ok(()) }
        }
    }

    impl Ports for &Countdown<'_> {
        fn inb(&self, port: u16) -> io::Result<u8> {
            self.step()?;
            Ports::inb(&self.chip, port)
        }
        fn outb(&self, port: u16, value: u8) -> io::Result<()> {
            self.step()?;
            Ports::outb(&self.chip, port, value)
        }
        fn sleep(&self, _: Duration) {}
    }

    #[test]
    fn the_firmware_state_outlives_a_crash() {
        let path = std::env::temp_dir().join(format!("fan-curves-firmware-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let chip = FakeEc::new();
        let mut h = Headers::new(FirmwareRecord::load(&path));
        tick(&mut h, &chip, &SIX);
        drop(h); // the process died: the chip still holds our duties
        assert_eq!(chip.command(0), 51);

        // The next start must not take our own duty for the firmware's.
        let mut h = Headers::new(FirmwareRecord::load(&path));
        tick(&mut h, &chip, &[(0, 102)]);
        assert_eq!(h.list[0].saved, Some(Saved { mode_bit: 1, command: 0x80 }));

        // And the guardian can give everything back from the record alone.
        let mut h = Headers::new(FirmwareRecord::load(&path));
        assert_eq!(give_all_back(&mut h, &ec(&chip)).unwrap(), 6);
        assert!((0..HEADERS).all(|i| chip.command(i) == 0x80 + i as u8));
        assert!(!path.exists(), "nothing is owed any more");

        // A record of another boot is worthless.
        let mut h = Headers::new(FirmwareRecord::load(&path));
        tick(&mut h, &chip, &SIX);
        let mut old: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        old["boot"] = 1000.0.into();
        std::fs::write(&path, old.to_string()).unwrap();
        assert!(FirmwareRecord::load(&path).headers.is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn an_output_that_does_not_follow_is_reported_once_and_written_again() {
        let chip = FakeEc::new();
        let mut h = headers();
        tick(&mut h, &chip, &[(2, 51), (6, 51)]);
        tick(&mut h, &chip, &[(2, 51), (6, 51)]);
        let before = chip.slept.get();
        for _ in 0..30 {
            // The board holds header 2 at 0 although the command stands.
            chip.regs.borrow_mut().insert(PWM_READ_BASE + 2, 0);
            tick(&mut h, &chip, &[(2, 51), (6, 51)]);
        }
        assert_eq!(h.notes.len(), 1, "{:?}", h.notes);
        assert!(h.notes[0].contains("System Fan #1"));
        assert!(chip.slept.get() > before, "it tries again now and then");
    }

    #[test]
    fn slots_are_named_by_what_the_chip_measures() {
        assert_eq!(slot_name(0, Some(0x08)), "Board thermistor 14 (“CPU” in other tools)");
        assert_eq!(slot_name(3, Some(0x46)), "CPU, read by the board (AMD TSI) (“PCH” in other tools)");
        assert_eq!(slot_name(9, Some(0x31)), "Chipset");
        assert_eq!(slot_name(1, None), "Board sensor 1 (“System” in other tools)");
        assert_eq!(source_name(0x60), None, "a voltage");
        assert_eq!(source_name(0x0b).unwrap(), "board thermistor 0");
        assert_eq!(source_name(0x18).unwrap(), "board thermistor 13");
        assert_eq!(source_name(0x88), source_name(0x08), "bit 7 is a flag");
    }
}
