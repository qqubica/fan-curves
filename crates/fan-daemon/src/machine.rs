//! The machine that the engine drives, behind one type.

use std::time::Duration;

use fan_core::backend::{ControlTruth, HardwareBackend, HwControl, HwSensor};
use fan_core::journal::Kind;
use fan_core::SimulatedBackend;

/// Enum dispatch keeps `FanEngine<B>` static while the platform and the
/// command line choose at run time.
pub enum Backend {
    Sim(Box<SimulatedBackend>),
    #[cfg(target_os = "linux")]
    Hwmon(fan_core::hwmon::HwmonBackend),
    #[cfg(windows)]
    Windows(Box<windows::WindowsBackend>),
}

macro_rules! dispatch {
    ($self:expr, $b:ident => $call:expr) => {
        match $self {
            Backend::Sim($b) => $call,
            #[cfg(target_os = "linux")]
            Backend::Hwmon($b) => $call,
            #[cfg(windows)]
            Backend::Windows($b) => $call,
        }
    };
}

#[rustfmt::skip]
impl HardwareBackend for Backend {
    fn description(&self) -> &str { dispatch!(self, b => b.description()) }
    fn is_simulated(&self) -> bool { dispatch!(self, b => b.is_simulated()) }
    fn sensors(&self) -> &[HwSensor] { dispatch!(self, b => b.sensors()) }
    fn controls(&self) -> &[HwControl] { dispatch!(self, b => b.controls()) }
    fn update(&mut self) { dispatch!(self, b => b.update()) }
    fn read_value(&self, id: &str) -> Option<f64> { dispatch!(self, b => b.read_value(id)) }
    fn set_control(&mut self, id: &str, percent: f64) { dispatch!(self, b => b.set_control(id, percent)) }
    fn release_control(&mut self, id: &str) { dispatch!(self, b => b.release_control(id)) }
    fn commit(&mut self) { dispatch!(self, b => b.commit()) }
    fn control_write_succeeded(&self, id: &str) -> bool { dispatch!(self, b => b.control_write_succeeded(id)) }
    fn read_control_rpm(&self, id: &str) -> Option<f64> { dispatch!(self, b => b.read_control_rpm(id)) }
    fn control_truth(&self, id: &str) -> Option<ControlTruth> { dispatch!(self, b => b.control_truth(id)) }
    fn after_resume(&mut self) { dispatch!(self, b => b.after_resume()) }
    fn take_notes(&mut self) -> Vec<(Kind, String)> { dispatch!(self, b => b.take_notes()) }
    fn end(&mut self, patience: Duration) -> Vec<String> { dispatch!(self, b => b.end(patience)) }
    fn cpu_clock_ghz(&self) -> Option<f64> { dispatch!(self, b => b.cpu_clock_ghz()) }
    fn gpu_clock_ghz(&self) -> Option<f64> { dispatch!(self, b => b.gpu_clock_ghz()) }
}

#[cfg(windows)]
pub mod windows {
    use std::path::Path;
    use std::time::Instant;

    use super::*;
    use crate::cpuclock::CpuClock;
    use crate::gpu::GpuLink;
    use crate::nct6686::Nct6686Backend;

    /// Motherboard headers (NCT6686D) and NVIDIA GPU fans behind one
    /// inventory. The motherboard half is required, the GPU may come later or
    /// not at all.
    pub struct WindowsBackend {
        board: Nct6686Backend,
        gpu: GpuLink,
        cpu_clock: Option<CpuClock>,
        sensors: Vec<HwSensor>,
        controls: Vec<HwControl>,
        description: String,
    }

    fn is_gpu(id: &str) -> bool {
        id.starts_with("/nvidiagpu/")
    }

    impl WindowsBackend {
        /// For the one process that drives the fans.
        pub fn detect(firmware_record: &Path) -> std::io::Result<Self> {
            let mut board = Nct6686Backend::detect(firmware_record)?;
            board.take_charge();
            let mut gpu = GpuLink::start();
            // The first assignment wants to see the GPU's fans.
            gpu.wait_until_up(Duration::from_secs(5));
            let mut me = Self {
                board,
                gpu,
                cpu_clock: CpuClock::open(),
                sensors: Vec::new(),
                controls: Vec::new(),
                description: String::new(),
            };
            me.merge();
            Ok(me)
        }

        fn merge(&mut self) {
            self.sensors = [self.board.sensors(), self.gpu.sensors()].concat();
            self.controls = [self.board.controls(), self.gpu.controls()].concat();
            self.description = match self.gpu.name() {
                Some(gpu) => format!("{} + {gpu}", self.board.description()),
                None => self.board.description().to_string(),
            };
        }
    }

    impl HardwareBackend for WindowsBackend {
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
            // The GPU answers while the board is being read.
            self.gpu.ask();
            self.board.update();
            if let Some(c) = &mut self.cpu_clock {
                c.update();
            }
            self.gpu.collect();
            if self.gpu.take_new_inventory() {
                self.merge();
            }
        }

        fn read_value(&self, id: &str) -> Option<f64> {
            if is_gpu(id) {
                self.gpu.read_value(id)
            } else {
                self.board.read_value(id)
            }
        }

        fn set_control(&mut self, id: &str, percent: f64) {
            if is_gpu(id) {
                self.gpu.set(id, percent)
            } else {
                self.board.set_control(id, percent)
            }
        }

        fn release_control(&mut self, id: &str) {
            if is_gpu(id) {
                self.gpu.release(id)
            } else {
                self.board.release_control(id)
            }
        }

        fn commit(&mut self) {
            self.board.commit();
            self.gpu.commit();
        }

        fn control_write_succeeded(&self, id: &str) -> bool {
            if is_gpu(id) {
                self.gpu.holds(id)
            } else {
                self.board.control_write_succeeded(id)
            }
        }

        fn read_control_rpm(&self, id: &str) -> Option<f64> {
            if is_gpu(id) {
                self.gpu.rpm(id)
            } else {
                self.board.read_control_rpm(id)
            }
        }

        fn control_truth(&self, id: &str) -> Option<ControlTruth> {
            if is_gpu(id) {
                self.gpu.truth(id)
            } else {
                self.board.control_truth(id)
            }
        }

        fn after_resume(&mut self) {
            self.board.after_resume();
            self.gpu.after_resume();
        }

        fn take_notes(&mut self) -> Vec<(Kind, String)> {
            let mut notes = self.board.take_notes();
            notes.extend(self.gpu.take_notes());
            notes
        }

        fn end(&mut self, patience: Duration) -> Vec<String> {
            let start = Instant::now();
            let mut left = self.board.end(patience);
            let rest = patience.saturating_sub(start.elapsed()).max(Duration::from_secs(1));
            if !self.gpu.end(rest) {
                left.push("the GPU's fans".into());
            }
            left
        }

        fn cpu_clock_ghz(&self) -> Option<f64> {
            self.cpu_clock.as_ref().and_then(|c| c.ghz())
        }

        fn gpu_clock_ghz(&self) -> Option<f64> {
            self.gpu.clock_ghz()
        }
    }
}
