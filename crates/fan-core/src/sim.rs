use std::collections::HashMap;

use crate::backend::{ControlTruth, HardwareBackend, HwControl, HwSensor, SensorKind, SensorRole};
use crate::rng::Rng;

/// Repeatable fake PC with real thermodynamics: the CPU heatsink integrates
/// package watts through a fan-dependent cooling resistance (so written PWM
/// actually changes the temperature), the die rides a power-proportional delta
/// above the sink, the GPU loses heat at the rates measured on a real card,
/// and every fan follows its duty with lag.
///
/// It also has the quirks of the machine this project was built on, so that
/// the parts of the program that look for them can be tried without it: one
/// case fan that does not start at a low duty, GPU fans that cannot turn
/// slower than 30 %, and a board sensor that is named after the CPU but
/// follows the air beside it.
pub struct SimulatedBackend {
    rng: Rng,
    t: f64,
    sink: f64,
    cpu: f64,
    gpu: f64,
    board: f64,
    vrm: f64,
    p_cpu: f64,
    /// 0 to 1.
    gpu_load: f64,
    spike_until: f64,
    load_until: f64,
    game_until: f64,
    duty: HashMap<String, f64>, // control id -> commanded %
    fans: Vec<Fan>,
    sensors: Vec<HwSensor>,
    controls: Vec<HwControl>,
}

#[derive(Clone, Copy, PartialEq)]
enum Place {
    Cpu,
    Case,
    Gpu,
}

struct Fan {
    id: &'static str,
    name: &'static str,
    place: Place,
    max_rpm: f64,
    /// A standing fan does not break away below this duty.
    start_percent: f64,
    rpm: f64,
}

/// Same limit as the real chip: slower than this reads as 0.
const TACH_FLOOR: f64 = 293.0;
const GPU_MIN_PERCENT: f64 = 30.0;

const fn fan(id: &'static str, name: &'static str, place: Place, max_rpm: f64, start_percent: f64) -> Fan {
    // The PC has been on for a while, with the firmware's curve.
    let rpm = match place {
        Place::Gpu => 0.0,
        _ => max_rpm * 0.35,
    };
    Fan { id, name, place, max_rpm, start_percent, rpm }
}

impl Default for SimulatedBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl SimulatedBackend {
    pub fn new() -> Self {
        let temp = |id: &str, name: &str| HwSensor::new(id, name, SensorKind::Temp);
        let fans = vec![
            fan("sim/fan/cpu", "CPU Fan", Place::Cpu, 1568.0, 5.0),
            fan("sim/fan/cpu2", "CPU Fan 2", Place::Cpu, 1536.0, 5.0),
            // A fast one that needs a push, as some do (Arctic P14 Pro).
            fan("sim/fan/case", "System Fan 1", Place::Case, 2500.0, 27.0),
            fan("sim/fan/case2", "System Fan 2", Place::Case, 1511.0, 5.0),
            fan("sim/fan/case3", "System Fan 3", Place::Case, 1413.0, 5.0),
            fan("sim/fan/case4", "System Fan 4", Place::Case, 1420.0, 5.0),
            fan("sim/nvidiagpu/0/control/0", "GPU Fan 1", Place::Gpu, 2498.0, 5.0),
            fan("sim/nvidiagpu/0/control/1", "GPU Fan 2", Place::Gpu, 2499.0, 5.0),
        ];
        let controls = fans
            .iter()
            .map(|f| HwControl {
                min_percent: (f.place == Place::Gpu).then_some(GPU_MIN_PERCENT),
                tach_floor_rpm: (f.place != Place::Gpu).then_some(TACH_FLOOR),
                zero_is_automatic: f.place == Place::Gpu,
                ..HwControl::new(f.id, f.name)
            })
            .collect();
        Self {
            rng: Rng::new(7),
            t: 0.0,
            sink: 48.0,
            cpu: 50.0,
            gpu: 38.0,
            board: 38.0,
            vrm: 46.0,
            p_cpu: 38.0,
            gpu_load: 0.0,
            spike_until: -1.0,
            load_until: -1.0,
            game_until: -1.0,
            duty: HashMap::new(),
            fans,
            sensors: vec![
                temp("sim/cpu", "CPU die (Tctl)").with_role(SensorRole::CpuDie),
                temp("sim/gpu", "GPU core").with_role(SensorRole::GpuDie),
                temp("sim/mb", "Board, beside the CPU socket"),
                temp("sim/vrm", "Board, power stages"),
            ],
            controls,
        }
    }

    fn mean_duty(&self, place: Place) -> f64 {
        let (mut sum, mut n) = (0.0, 0.0);
        for f in self.fans.iter().filter(|f| f.place == place) {
            sum += f.rpm / f.max_rpm;
            n += 1.0;
        }
        sum / n
    }
}

/// Share of the full speed at a duty, from the measured speeds of an NF-A15.
fn speed_share(percent: f64) -> f64 {
    let d = percent / 100.0;
    1.17 * d - 0.17 * d * d
}

impl HardwareBackend for SimulatedBackend {
    fn description(&self) -> &str {
        "Simulation (no hardware control — demo sensors)"
    }

    fn is_simulated(&self) -> bool {
        true
    }

    fn sensors(&self) -> &[HwSensor] {
        &self.sensors
    }

    fn controls(&self) -> &[HwControl] {
        &self.controls
    }

    fn update(&mut self) {
        self.t += 1.0;

        // Eight hours of every day nobody sits at the PC.
        let night = (30_000.0..58_800.0).contains(&(self.t % 86_400.0));
        // Random 2–6 s spikes (browser tab, compile burst) roughly every ~25 s.
        if self.t > self.spike_until && self.rng.next_f64() < if night { 0.004 } else { 0.04 } {
            self.spike_until = self.t + 2.0 + self.rng.next_f64() * 4.0;
        }
        // Occasional 60–150 s sustained load (a build) roughly every ~15 min.
        if self.t > self.load_until && !night && self.rng.next_f64() < 0.0011 {
            self.load_until = self.t + 60.0 + self.rng.next_f64() * 90.0;
        }
        // A game of 30–70 min every few hours.
        if self.t > self.game_until && !night && self.rng.next_f64() < 0.000_09 {
            self.game_until = self.t + 1800.0 + self.rng.next_f64() * 2400.0;
        }

        let spike = self.t <= self.spike_until;
        let load = self.t <= self.load_until;
        let game = self.t <= self.game_until;

        // Package power responds instantly; the temperatures follow the physics below.
        self.p_cpu = 38.0
            + if spike { 62.0 } else { 0.0 }
            + if load { 125.0 } else { 0.0 }
            + if game { 42.0 } else { 0.0 }
            + (self.rng.next_f64() - 0.5) * 6.0;
        let gpu_goal = if game {
            0.9
        } else if spike {
            0.12
        } else {
            0.03
        };
        self.gpu_load += (gpu_goal - self.gpu_load) * 0.25;

        // Fans first: the air is what the duty of the last tick made of them.
        for f in &mut self.fans {
            let duty = match (self.duty.get(f.id).copied(), f.place) {
                (Some(d), Place::Gpu) if d > 0.0 => d.max(GPU_MIN_PERCENT),
                (Some(d), p) if p != Place::Gpu => d,
                // The driver's own policy: off when cool, else a gentle ramp.
                (_, Place::Gpu) if self.gpu < if f.rpm > 0.0 { 45.0 } else { 58.0 } => 0.0,
                (_, Place::Gpu) => (30.0 + (self.gpu - 60.0) * 2.0).clamp(30.0, 100.0),
                (_, Place::Cpu) => 35.0, // the BIOS curve
                (_, Place::Case) => 30.0,
            };
            let starts = f.rpm > 60.0 || duty >= f.start_percent;
            let goal = if duty > 0.0 && starts { speed_share(duty) * f.max_rpm } else { 0.0 };
            f.rpm += (goal - f.rpm) * if goal > f.rpm { 0.45 } else { 0.3 };
            if goal == 0.0 && f.rpm < 40.0 {
                f.rpm = 0.0;
            }
        }
        let (f_cpu, f_case, f_gpu) = (self.mean_duty(Place::Cpu), self.mean_duty(Place::Case), self.mean_duty(Place::Gpu));

        // Plant: sink mass ≈ 420 J/°C behind a fan-dependent resistance; case airflow
        // lowers the intake baseline a little. The die reads ~0.055 °C/W above the sink
        // (AM5 thermal density: Tctl jumps the moment load lands, whatever the fan does).
        let air = 27.0 + 5.0 * (1.0 - f_case) + (self.gpu - 40.0).max(0.0) * 0.05;
        let r = ((0.55 - 0.34 * f_cpu.max(0.0).sqrt()) * (1.0 - 0.10 * f_case)).max(0.16);
        self.sink += (self.p_cpu - (self.sink - air) / r) / 420.0;
        self.cpu = (self.sink + (self.p_cpu - 38.0).max(0.0) * 0.055).min(96.0) + (self.rng.next_f64() - 0.5) * 0.8;

        // Cooling rates fitted to a week of a real RTX 5080: 2.2e-3/s with the
        // fans off, 8.3e-3/s more at their slowest speed (56 % of full).
        let g = 2.2e-3 + 8.3e-3 * (f_gpu / 0.33).powf(0.8);
        let heat = 0.040 + 0.62 * self.gpu_load;
        self.gpu += heat - g * (self.gpu - (air - 2.0)) + (self.rng.next_f64() - 0.5) * 0.2;

        // The board sensors sit in the air stream and hardly see the dies.
        let near = air + 6.0 + (self.sink - air) * 0.22 * (1.0 - 0.55 * f_cpu);
        self.board += (near - self.board) * 0.02;
        self.vrm += (air + 8.0 + self.p_cpu * 0.16 * (1.0 - 0.4 * f_case) - self.vrm) * 0.012;
    }

    fn read_value(&self, sensor_id: &str) -> Option<f64> {
        match sensor_id {
            "sim/cpu" => Some(self.cpu),
            "sim/gpu" => Some(self.gpu.round()),
            "sim/mb" => Some((self.board * 2.0).round() / 2.0),
            "sim/vrm" => Some((self.vrm * 2.0).round() / 2.0),
            _ => None,
        }
    }

    fn set_control(&mut self, control_id: &str, percent: f64) {
        if self.fans.iter().any(|f| f.id == control_id) {
            self.duty.insert(control_id.to_string(), percent);
        }
    }

    /// Like the real card, a GPU fan at 0 % is the driver's own policy, and
    /// that is not a write of ours.
    fn control_write_succeeded(&self, control_id: &str) -> bool {
        let gpu = self.fans.iter().any(|f| f.id == control_id && f.place == Place::Gpu);
        !(gpu && self.duty.get(control_id).is_some_and(|d| *d <= 0.0))
    }

    fn release_control(&mut self, control_id: &str) {
        self.duty.remove(control_id);
    }

    fn read_control_rpm(&self, control_id: &str) -> Option<f64> {
        let f = self.fans.iter().find(|f| f.id == control_id)?;
        let floor = if f.place == Place::Gpu { 0.0 } else { TACH_FLOOR };
        Some(if f.rpm < floor { 0.0 } else { f.rpm.round() })
    }

    fn control_truth(&self, control_id: &str) -> Option<ControlTruth> {
        let f = self.fans.iter().find(|f| f.id == control_id)?;
        let command = self.duty.get(control_id).copied();
        Some(ControlTruth {
            ours: command.is_some_and(|c| f.place != Place::Gpu || c > 0.0),
            command,
            driven: command,
            ..Default::default()
        })
    }

    // Both follow the simulated power, with no draw from the random sequence,
    // so they do not change the thermal run.
    // A 9950X3D-like CPU: about 4.4 GHz near idle, 5.2–5.6 GHz under load.
    fn cpu_clock_ghz(&self) -> Option<f64> {
        let busy = ((self.p_cpu - 38.0) / 150.0).clamp(0.0, 1.0);
        Some(4.4 + 1.0 * busy + 0.05 * (self.t * 0.9).sin())
    }

    // An RTX 5080-like GPU: about 0.6 GHz at idle, 2.8 GHz under load.
    fn gpu_clock_ghz(&self) -> Option<f64> {
        Some(0.6 + 2.2 * (self.gpu_load / 0.9).clamp(0.0, 1.0) + 0.05 * (self.t * 0.7).sin())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(duty: f64, ticks: u32) -> SimulatedBackend {
        let mut hw = SimulatedBackend::new();
        let ids: Vec<String> = hw.controls().iter().map(|c| c.id.clone()).collect();
        for id in &ids {
            hw.set_control(id, duty);
        }
        for _ in 0..ticks {
            hw.update();
        }
        hw
    }

    #[test]
    fn pwm_actually_cools_the_dies() {
        // Two identical sims, one with fans pinned at 100%, one at 0%; under the
        // same random sequence the ventilated dies must end up cooler.
        let (hot, cool) = (run(0.0, 600), run(100.0, 600));
        for (part, margin) in [("sim/cpu", 5.0), ("sim/gpu", 5.0)] {
            let (h, c) = (hot.read_value(part).unwrap(), cool.read_value(part).unwrap());
            assert!(c + margin < h, "{part}: {c}° at full speed should sit well under {h}°");
        }
    }

    #[test]
    fn it_has_the_quirks_it_promises() {
        let mut slow = run(0.0, 60);
        for id in slow.controls().iter().map(|c| c.id.clone()).collect::<Vec<_>>() {
            slow.set_control(&id, 20.0);
        }
        for _ in 0..120 {
            slow.update();
        }
        // The weak case fan stands still at 20 %; its sibling turns.
        assert_eq!(slow.read_control_rpm("sim/fan/case"), Some(0.0));
        assert!(slow.read_control_rpm("sim/fan/case2").unwrap() > TACH_FLOOR);
        // The GPU fans cannot turn slower than their minimum.
        let gpu = slow.read_control_rpm("sim/nvidiagpu/0/control/0").unwrap();
        assert!((gpu - speed_share(GPU_MIN_PERCENT) * 2498.0).abs() < 5.0, "{gpu}");
        // A slow fan below the tach limit reads 0.
        assert_eq!(run(10.0, 120).read_control_rpm("sim/fan/cpu"), Some(0.0));
    }
}
