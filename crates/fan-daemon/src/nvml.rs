//! NVIDIA GPU monitoring and fan control through NVML, the documented driver
//! API. It runs in a process of its own (see [`crate::gpu`]), because a fault
//! inside nvml.dll once took the whole daemon down.
//!
//! A fan is offered as a control only when the driver reports its writable
//! range. Writes can still fail; then the fan goes back to the driver at once
//! and gets another try a minute later.
#![cfg(windows)]

use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr};
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use fan_core::backend::{SensorKind, SensorRole};
use fan_core::proto::{ControlInfo, SensorInfo};
use libloading::Library;

use crate::gpu::FanState;

type Device = *mut c_void;
type Init = unsafe extern "C" fn() -> i32;
type Shutdown = unsafe extern "C" fn() -> i32;
type Count = unsafe extern "C" fn(*mut u32) -> i32;
type Handle = unsafe extern "C" fn(u32, *mut Device) -> i32;
type Name = unsafe extern "C" fn(Device, *mut c_char, u32) -> i32;
type Read = unsafe extern "C" fn(Device, *mut u32) -> i32;
type ReadFan = unsafe extern "C" fn(Device, u32, *mut u32) -> i32;
type Limits = unsafe extern "C" fn(Device, *mut u32, *mut u32) -> i32;
type Write = unsafe extern "C" fn(Device, u32, u32) -> i32;
type Reset = unsafe extern "C" fn(Device, u32) -> i32;
type Temperature = unsafe extern "C" fn(Device, u32, *mut u32) -> i32;
type FanRpm = unsafe extern "C" fn(Device, *mut FanSpeedInfo) -> i32;
type GetFieldValues = unsafe extern "C" fn(Device, u32, *mut FieldValue) -> i32;
/// `nvmlDeviceGetClockInfo(device, clock type, MHz)`.
type ClockInfo = unsafe extern "C" fn(Device, u32, *mut u32) -> i32;
/// `NVML_CLOCK_GRAPHICS`.
const CLOCK_GRAPHICS: u32 = 0;
/// `NVML_FAN_POLICY_MANUAL`; 0 is the driver's own temperature policy.
const POLICY_MANUAL: u32 = 1;

#[repr(C)]
struct FanSpeedInfo {
    version: u32,
    fan: u32,
    speed: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
union FieldValueData {
    unsigned_int: u32,
    padding: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct FieldValue {
    field_id: u32,
    scope_id: u32,
    timestamp: i64,
    latency_usec: i64,
    value_type: i32,
    nvml_return: i32,
    value: FieldValueData,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
}

/// The library in System32, by its full path: an elevated process must not
/// search the current directory for a DLL.
pub fn library_path() -> io::Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let mut wide = [0u16; 1024];
    let len = unsafe { GetSystemDirectoryW(wide.as_mut_ptr(), wide.len() as u32) } as usize;
    if len == 0 || len >= wide.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(PathBuf::from(std::ffi::OsString::from_wide(&wide[..len])).join("nvml.dll"))
}

struct Api {
    _library: Library,
    shutdown: Shutdown,
    temperature: Temperature,
    field_values: Option<GetFieldValues>,
    fan_rpm: Option<FanRpm>,
    fan_policy: Option<ReadFan>,
    clock: Option<ClockInfo>,
    set_fan: Option<Write>,
    reset_fan: Option<Reset>,
}

#[derive(Clone, Copy)]
enum TemperatureSource {
    Sensor(u32),
    Field(u32),
}

#[derive(Clone, Copy)]
struct TemperatureSensor {
    id: &'static str,
    label: &'static str,
    source: TemperatureSource,
}

// GPU (0) is the core, GPU_MAX (1) the hottest spot of the die. Both are
// readings; thresholds are not sensors and stay out.
const CORE: TemperatureSensor = TemperatureSensor { id: "0", label: "core", source: TemperatureSource::Sensor(0) };
const TEMPERATURE_SENSORS: [TemperatureSensor; 3] = [
    CORE,
    TemperatureSensor { id: "1", label: "hot spot", source: TemperatureSource::Sensor(1) },
    // NVML_FI_DEV_MEMORY_TEMP
    TemperatureSensor { id: "memory", label: "memory", source: TemperatureSource::Field(82) },
];

struct Gpu {
    handle: Device,
    name: String,
    temperatures: Vec<TemperatureSensor>,
    min_percent: u32,
    fans: Vec<Fan>,
    /// Said that its temperature cannot be read.
    told_blind: bool,
}

#[derive(Default)]
struct Fan {
    writable: bool,
    /// What this program set; None = the driver's own policy.
    manual: Option<u32>,
    /// The driver must get it back: a speed was written, or a write failed
    /// half way.
    owed: bool,
    /// Said that the driver does not take it back.
    told_stubborn: bool,
    overwritten: u32,
    /// After a failed write, or while the core cannot be read.
    refused_until: Option<Instant>,
}

const RETRY: Duration = Duration::from_secs(60);

pub struct Nvml {
    api: Api,
    gpus: Vec<Gpu>,
    notes: Vec<String>,
}

#[derive(Default)]
pub struct Reading {
    pub values: HashMap<String, f64>,
    /// The fastest GPU's graphics clock.
    pub ghz: Option<f64>,
    pub fans: HashMap<String, FanState>,
    pub notes: Vec<String>,
}

fn control_id(gpu: usize, fan: usize) -> String {
    format!("/nvidiagpu/{gpu}/control/{fan}")
}

fn parse_control(id: &str) -> Option<(usize, usize)> {
    let (gpu, fan) = id.strip_prefix("/nvidiagpu/")?.split_once("/control/")?;
    Some((gpu.parse().ok()?, fan.parse().ok()?))
}

impl Nvml {
    /// Load the driver library and look at the cards. Changes nothing.
    pub fn open() -> io::Result<Self> {
        unsafe fn required<T: Copy>(lib: &Library, name: &[u8]) -> io::Result<T> {
            unsafe { lib.get::<T>(name) }.map(|s| *s).map_err(io::Error::other)
        }
        unsafe fn optional<T: Copy>(lib: &Library, name: &[u8]) -> Option<T> {
            unsafe { lib.get::<T>(name) }.ok().map(|s| *s)
        }
        unsafe {
            let library = Library::new(library_path()?).map_err(io::Error::other)?;
            let init: Init = required(&library, b"nvmlInit_v2")?;
            let count: Count = required(&library, b"nvmlDeviceGetCount_v2")?;
            let handle: Handle = required(&library, b"nvmlDeviceGetHandleByIndex_v2")?;
            let name: Name = required(&library, b"nvmlDeviceGetName")?;
            let fan_count: Read = required(&library, b"nvmlDeviceGetNumFans")?;
            let limits: Option<Limits> = optional(&library, b"nvmlDeviceGetMinMaxFanSpeed");
            let api = Api {
                shutdown: required(&library, b"nvmlShutdown")?,
                temperature: required(&library, b"nvmlDeviceGetTemperature")?,
                field_values: optional(&library, b"nvmlDeviceGetFieldValues"),
                fan_rpm: optional(&library, b"nvmlDeviceGetFanSpeedRPM"),
                fan_policy: optional(&library, b"nvmlDeviceGetFanControlPolicy_v2"),
                clock: optional(&library, b"nvmlDeviceGetClockInfo"),
                set_fan: optional(&library, b"nvmlDeviceSetFanSpeed_v2"),
                reset_fan: optional(&library, b"nvmlDeviceSetDefaultFanSpeed_v2"),
                _library: library,
            };
            match init() {
                0 => {}
                code => return Err(io::Error::other(format!("NVML does not start (code {code})"))),
            }
            let mut me = Self { api, gpus: Vec::new(), notes: Vec::new() }; // Drop shuts NVML down
            let mut devices = 0;
            if count(&mut devices) != 0 {
                return Err(io::Error::other("NVML cannot list the GPUs"));
            }
            for index in 0..devices {
                let mut device = std::ptr::null_mut();
                if handle(index, &mut device) != 0 || device.is_null() {
                    continue;
                }
                let mut label = [0 as c_char; 96];
                let name = if name(device, label.as_mut_ptr(), label.len() as u32) == 0 {
                    CStr::from_ptr(label.as_ptr()).to_string_lossy().into_owned()
                } else {
                    format!("NVIDIA GPU {index}")
                };
                let mut fans = 0;
                let _ = fan_count(device, &mut fans);
                let (mut min, mut max) = (0, 0);
                let writable = matches!(limits, Some(f) if f(device, &mut min, &mut max) == 0)
                    && min <= max
                    && max <= 100
                    && me.api.set_fan.is_some()
                    && me.api.reset_fan.is_some();
                // The core is always listed: losing it must be noticed.
                let temperatures = TEMPERATURE_SENSORS
                    .into_iter()
                    .filter(|t| t.id == CORE.id || me.temperature(device, t.source).is_some())
                    .collect();
                me.gpus.push(Gpu {
                    handle: device,
                    name,
                    temperatures,
                    min_percent: min,
                    fans: (0..fans.min(16)).map(|_| Fan { writable, ..Default::default() }).collect(),
                    told_blind: false,
                });
            }
            if me.gpus.is_empty() {
                return Err(io::Error::other("NVML found no NVIDIA GPU"));
            }
            Ok(me)
        }
    }

    pub fn name(&self) -> String {
        self.gpus.iter().map(|g| g.name.as_str()).collect::<Vec<_>>().join(" + ")
    }

    pub fn sensors(&self) -> Vec<SensorInfo> {
        let mut out = Vec::new();
        for (i, gpu) in self.gpus.iter().enumerate() {
            let info = |id: String, name: String, kind, role| SensorInfo { id, name, kind, role, value: None };
            out.extend(gpu.temperatures.iter().map(|t| {
                let role = if t.id == CORE.id { SensorRole::GpuDie } else { SensorRole::Other };
                info(
                    format!("/nvidiagpu/{i}/temperature/{}", t.id),
                    format!("{} {}", gpu.name, t.label),
                    SensorKind::Temp,
                    role,
                )
            }));
            out.extend((0..gpu.fans.len()).map(|f| {
                info(
                    format!("/nvidiagpu/{i}/fan/{f}"),
                    format!("{} fan {}", gpu.name, f + 1),
                    SensorKind::Rpm,
                    SensorRole::Other,
                )
            }));
        }
        out
    }

    pub fn controls(&self) -> Vec<ControlInfo> {
        let mut out = Vec::new();
        for (i, gpu) in self.gpus.iter().enumerate() {
            for (f, _) in gpu.fans.iter().enumerate().filter(|(_, f)| f.writable) {
                out.push(ControlInfo {
                    id: control_id(i, f),
                    name: format!("GPU Fan #{}", f + 1),
                    rpm: None,
                    min_percent: (gpu.min_percent > 0).then_some(gpu.min_percent.into()),
                    tach_floor_rpm: None,
                    zero_is_automatic: true,
                    truth: None,
                });
            }
        }
        out
    }

    fn temperature(&self, device: Device, source: TemperatureSource) -> Option<f64> {
        match source {
            TemperatureSource::Sensor(kind) => {
                let mut value = 0;
                (unsafe { (self.api.temperature)(device, kind, &mut value) } == 0).then_some(value.into())
            }
            TemperatureSource::Field(field_id) => {
                let get = self.api.field_values?;
                let mut field = FieldValue {
                    field_id,
                    scope_id: 0,
                    timestamp: 0,
                    latency_usec: 0,
                    value_type: 0,
                    nvml_return: -1,
                    value: FieldValueData { padding: 0 },
                };
                let status = unsafe { get(device, 1, &mut field) };
                const UNSIGNED_INT: i32 = 1;
                let valid = status == 0 && field.nvml_return == 0 && field.value_type == UNSIGNED_INT;
                valid.then(|| unsafe { field.value.unsigned_int }.into())
            }
        }
    }

    /// Whether the driver says that a fan has a fixed speed; None when it
    /// does not tell.
    fn is_manual(&self, device: Device, fan: usize) -> Option<bool> {
        let mut policy = 0;
        let status = unsafe { (self.api.fan_policy?)(device, fan as u32, &mut policy) };
        (status == 0).then_some(policy == POLICY_MANUAL)
    }

    fn reset(&mut self, gpu: usize, fan: usize) {
        let Some(reset) = self.api.reset_fan else { return };
        let code = unsafe { reset(self.gpus[gpu].handle, fan as u32) };
        let f = &mut self.gpus[gpu].fans[fan];
        f.owed = code != 0;
        if code == 0 {
            f.manual = None;
            f.told_stubborn = false;
        } else if !std::mem::replace(&mut f.told_stubborn, true) {
            self.notes.push(format!("GPU fan {}: the driver does not take it back (NVML code {code})", fan + 1));
        }
    }

    /// Give every fan to the driver, also those that an earlier process left
    /// at a fixed speed.
    pub fn reset_all(&mut self) {
        for gpu in 0..self.gpus.len() {
            for fan in 0..self.gpus[gpu].fans.len() {
                if self.gpus[gpu].fans[fan].writable {
                    self.reset(gpu, fan);
                }
            }
        }
    }

    /// A fixed speed, or None for the driver's own policy. Manual 0 % is not
    /// used: some cards take it and keep turning at their minimum, while the
    /// driver's policy does stop the fans.
    pub fn set(&mut self, id: &str, percent: Option<u32>) {
        let Some((gpu, fan)) = parse_control(id) else { return };
        if self.gpus.get(gpu).and_then(|g| g.fans.get(fan)).is_none_or(|f| !f.writable) {
            return;
        }
        let Some(percent) = percent else { return self.reset(gpu, fan) };
        let now = Instant::now();
        if self.gpus[gpu].fans[fan].refused_until.is_some_and(|t| now < t) {
            return;
        }
        let Some(set) = self.api.set_fan else { return };
        self.gpus[gpu].fans[fan].owed = true;
        let code = unsafe { set(self.gpus[gpu].handle, fan as u32, percent.min(100)) };
        if code == 0 {
            self.gpus[gpu].fans[fan].manual = Some(percent);
            self.gpus[gpu].fans[fan].refused_until = None;
        } else {
            self.notes.push(format!(
                "GPU fan {}: the driver refuses {percent}% (NVML code {code}); it has the fan for a minute",
                fan + 1
            ));
            self.gpus[gpu].fans[fan].refused_until = Some(now + RETRY);
            self.gpus[gpu].fans[fan].manual = None;
            // The driver may have changed the mode before it failed.
            self.reset(gpu, fan);
        }
    }

    pub fn read(&mut self) -> Reading {
        let mut out = Reading::default();
        for i in 0..self.gpus.len() {
            let device = self.gpus[i].handle;
            for t in self.gpus[i].temperatures.clone() {
                if let Some(v) = self.temperature(device, t.source) {
                    out.values.insert(format!("/nvidiagpu/{i}/temperature/{}", t.id), v);
                }
            }
            if let Some(clock) = self.api.clock {
                let mut mhz = 0;
                if unsafe { clock(device, CLOCK_GRAPHICS, &mut mhz) } == 0 && (1..20_000).contains(&mhz) {
                    out.ghz = Some(out.ghz.unwrap_or(0.0).max(f64::from(mhz) / 1000.0));
                }
            }
            let blind = !out.values.contains_key(&format!("/nvidiagpu/{i}/temperature/{}", CORE.id));
            self.gpus[i].told_blind &= blind;
            for f in 0..self.gpus[i].fans.len() {
                if let Some(rpm) = self.api.fan_rpm {
                    const VERSION: u32 = std::mem::size_of::<FanSpeedInfo>() as u32 | (1 << 24);
                    let mut info = FanSpeedInfo { version: VERSION, fan: f as u32, speed: 0 };
                    if unsafe { rpm(device, &mut info) } == 0 {
                        out.values.insert(format!("/nvidiagpu/{i}/fan/{f}"), info.speed.into());
                    }
                }
                if !self.gpus[i].fans[f].writable {
                    continue;
                }
                let policy = self.is_manual(device, f);
                let ours = self.gpus[i].fans[f].manual.is_some();
                if ours && blind {
                    if !std::mem::replace(&mut self.gpus[i].told_blind, true) {
                        self.notes.push("the GPU's temperature cannot be read; its driver has the fans".into());
                    }
                    self.gpus[i].fans[f].refused_until = Some(Instant::now() + Duration::from_secs(5));
                    self.gpus[i].fans[f].manual = None;
                    self.reset(i, f);
                } else if ours && policy == Some(false) {
                    // A driver reset takes the fan back without a word.
                    let fan = &mut self.gpus[i].fans[f];
                    fan.manual = None;
                    fan.owed = false;
                    fan.overwritten += 1;
                } else if !ours && self.gpus[i].fans[f].owed {
                    self.reset(i, f); // it did not work the last time
                }
                let fan = &self.gpus[i].fans[f];
                out.fans.insert(
                    control_id(i, f),
                    FanState {
                        manual: fan.manual.is_some(),
                        percent: fan.manual,
                        driver_says_manual: policy,
                        overwritten: fan.overwritten,
                    },
                );
            }
        }
        out.notes = std::mem::take(&mut self.notes);
        out
    }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        for gpu in 0..self.gpus.len() {
            for fan in 0..self.gpus[gpu].fans.len() {
                if self.gpus[gpu].fans[fan].owed {
                    self.reset(gpu, fan);
                }
            }
        }
        unsafe { (self.api.shutdown)() };
    }
}

#[cfg(test)]
mod tests {
    use super::parse_control;

    #[test]
    fn control_ids_are_strict() {
        assert_eq!(parse_control("/nvidiagpu/2/control/1"), Some((2, 1)));
        assert_eq!(parse_control("/nvidiagpu/2/temperature/1"), None);
        assert_eq!(parse_control("/nvidiagpu/2/control/no"), None);
        assert_eq!(parse_control("/lpc/nct6686d/0/control/1"), None);
    }
}
