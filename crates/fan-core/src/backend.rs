//! Abstraction over the machine, so the engine runs identically on real
//! hardware and in simulation.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::journal::Kind;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensorKind {
    Temp,
    Rpm,
}

/// What a sensor measures, as far as the backend KNOWS it (from the register
/// it reads, never from a name). The heat guard and the checkup need the real
/// die temperatures; a board slot that somebody labelled "CPU" is not one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensorRole {
    /// The CPU's own thermal control value (AMD Tctl).
    CpuDie,
    /// The GPU core.
    GpuDie,
    #[default]
    Other,
}

#[derive(Debug, Clone)]
pub struct HwSensor {
    pub id: String,
    pub name: String,
    pub kind: SensorKind,
    pub role: SensorRole,
}

impl HwSensor {
    pub fn new(id: impl Into<String>, name: impl Into<String>, kind: SensorKind) -> Self {
        Self { id: id.into(), name: name.into(), kind, role: SensorRole::Other }
    }

    pub fn with_role(mut self, role: SensorRole) -> Self {
        self.role = role;
        self
    }
}

#[derive(Debug, Clone, Default)]
pub struct HwControl {
    pub id: String,
    pub name: String,
    /// The slowest speed the device can hold, in percent: any request between
    /// 0 and this runs at this speed. None when it follows every percent.
    pub min_percent: Option<f64>,
    /// The tachometer reads 0 below this speed, so 0 is no proof of a stopped
    /// fan there.
    pub tach_floor_rpm: Option<f64>,
    /// 0 % hands the fan to the device's own policy, which stops it when it
    /// sees fit (a GPU). Then the write does not count as ours, but nothing
    /// is wrong either.
    pub zero_is_automatic: bool,
}

impl HwControl {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self { id: id.into(), name: name.into(), ..Self::default() }
    }
}

/// What the device itself says about a control, read back and not assumed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ControlTruth {
    /// This program drives the control now (false = firmware or driver).
    pub ours: bool,
    /// The command the device holds, in percent.
    pub command: Option<f64>,
    /// The duty the device puts out, in percent; None where it never put out
    /// anything (a header without a fan).
    pub driven: Option<f64>,
    /// The output has not followed the command for a while: the device took
    /// the command and does something else.
    pub astray: bool,
    /// How often something else overwrote our command since the start.
    pub overwritten: u32,
}

pub trait HardwareBackend {
    fn description(&self) -> &str;
    fn is_simulated(&self) -> bool;

    fn sensors(&self) -> &[HwSensor];
    fn controls(&self) -> &[HwControl];

    /// Refresh hardware readings; call once per engine tick.
    fn update(&mut self);

    /// The reading of the last update; None when it failed or is too old to
    /// be trusted.
    fn read_value(&self, sensor_id: &str) -> Option<f64>;

    /// Request a PWM duty cycle 0–100 on a control. A backend may collect
    /// requests until [`commit`](Self::commit).
    fn set_control(&mut self, control_id: &str, percent: f64);

    /// Give control back to the BIOS/firmware curve. Like `set_control`, it
    /// may wait for `commit`.
    fn release_control(&mut self, control_id: &str);

    /// Carry out the collected requests in one device transaction. The engine
    /// calls it after every group of `set_control` and `release_control`.
    fn commit(&mut self) {}

    /// Whether the device holds the last committed request. Backends without
    /// an acknowledgement mechanism report success.
    fn control_write_succeeded(&self, _control_id: &str) -> bool {
        true
    }

    /// Fan RPM sensor associated with a control, if the backend knows it.
    fn read_control_rpm(&self, control_id: &str) -> Option<f64>;

    /// The device's own view of a control, when it can be read back.
    fn control_truth(&self, _control_id: &str) -> Option<ControlTruth> {
        None
    }

    /// The machine woke from sleep: the device may have lost its set-up.
    fn after_resume(&mut self) {}

    /// What is worth a line in the journal since the last call.
    fn take_notes(&mut self) -> Vec<(Kind, String)> {
        Vec::new()
    }

    /// The program ends. Called after the last release: wait until the device
    /// has everything back, for this long at most. Returns the names of what
    /// is still at our last speed then.
    fn end(&mut self, _patience: Duration) -> Vec<String> {
        Vec::new()
    }

    /// Effective CPU clock in GHz at the last update: the average over all
    /// cores of the speed they really run at, boost included (what Task
    /// Manager shows as "Speed"). Shown in the history strip only: a clock is
    /// never a sensor, so no channel can be driven by it.
    fn cpu_clock_ghz(&self) -> Option<f64> {
        None
    }

    /// GPU graphics clock in GHz at the last update (the fastest GPU when
    /// there are several). History strip only.
    fn gpu_clock_ghz(&self) -> Option<f64> {
        None
    }
}
