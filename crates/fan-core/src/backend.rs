//! Abstraction over the machine, so the engine runs identically on real
//! hardware and in simulation.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensorKind {
    Temp,
    Rpm,
}

#[derive(Debug, Clone)]
pub struct HwSensor {
    pub id: String,
    pub name: String,
    pub kind: SensorKind,
}

#[derive(Debug, Clone)]
pub struct HwControl {
    pub id: String,
    pub name: String,
}

pub trait HardwareBackend {
    fn description(&self) -> &str;
    fn is_simulated(&self) -> bool;

    fn sensors(&self) -> &[HwSensor];
    fn controls(&self) -> &[HwControl];

    /// Refresh hardware readings; call once per engine tick.
    fn update(&mut self);

    fn read_value(&self, sensor_id: &str) -> Option<f64>;

    /// Write a PWM duty cycle 0–100 to a control.
    fn set_control(&mut self, control_id: &str, percent: f64);

    /// Whether the most recent control write is known to have reached the
    /// device. Backends without an acknowledgement mechanism report success.
    fn control_write_succeeded(&self, _control_id: &str) -> bool { true }

    /// Give control back to the BIOS/firmware curve.
    fn release_control(&mut self, control_id: &str);

    /// Fan RPM sensor associated with a control, if the backend knows it.
    fn read_control_rpm(&self, control_id: &str) -> Option<f64>;

    /// Busy share of the whole CPU, 0–100 %, over the time between the last
    /// two updates. Shown in the history strip only: a load is never a
    /// sensor, so no channel can be driven by it.
    fn cpu_load(&self) -> Option<f64> { None }

    /// GPU utilization, 0–100 %, as the driver reports it at the last update
    /// (the busiest GPU when there are several). History strip only.
    fn gpu_load(&self) -> Option<f64> { None }
}

/// CPU load from cumulative idle and total CPU time counters (Windows
/// `GetSystemTimes`, Linux `/proc/stat`): the busy share of the time that
/// passed between two readings.
#[derive(Debug, Default, Clone)]
pub struct CpuLoadMeter {
    prev: Option<(u64, u64)>,
    load: Option<f64>,
}

impl CpuLoadMeter {
    /// Feed the counters of one reading. The first reading only sets the
    /// base; a counter that went back (wrap, or a bad read) gives no value.
    pub fn feed(&mut self, idle: u64, total: u64) {
        self.load = match self.prev {
            Some((idle0, total0)) if total > total0 && idle >= idle0 => {
                let busy = (total - total0).saturating_sub(idle - idle0);
                Some((busy as f64 / (total - total0) as f64 * 100.0).clamp(0.0, 100.0))
            }
            _ => None,
        };
        self.prev = Some((idle, total));
    }

    /// A failed reading: no value until two good readings follow.
    pub fn fail(&mut self) {
        self.prev = None;
        self.load = None;
    }

    pub fn load(&self) -> Option<f64> {
        self.load
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_load_is_the_busy_share_between_two_readings() {
        let mut m = CpuLoadMeter::default();
        m.feed(100, 200);
        assert_eq!(m.load(), None, "one reading has no interval");
        m.feed(130, 300); // 100 passed, 30 idle
        assert_eq!(m.load(), Some(70.0));
        m.feed(130, 300); // no time passed
        assert_eq!(m.load(), None);
        m.feed(200, 400);
        assert_eq!(m.load(), Some(30.0));
    }
}
