//! Wires a profile to the machine that it finds itself on.
//!
//! Only what is empty gets filled. An identifier that the hardware does not
//! show now stays in the profile (a driver that is late must not erase it),
//! and a pump is never taken: a case curve once slewed a running pump towards
//! 0 %.

use std::collections::HashSet;

use fan_core::backend::{HardwareBackend, HwControl, HwSensor, SensorKind, SensorRole};
use fan_core::{ChannelConfig, CurvePoint, Profile};

fn contains(hay: &str, needle: &str) -> bool {
    hay.to_lowercase().contains(&needle.to_lowercase())
}

fn is_gpu_fan(c: &HwControl) -> bool {
    c.id.contains("nvidiagpu/") && c.id.contains("/control/")
}

/// Boards have dead inputs that read 0 or 127 °C, under names like "CPU".
fn plausible(v: Option<f64>) -> bool {
    matches!(v, Some(t) if t > 5.0 && t < 115.0)
}

/// The sensor that is known to be the die, or else the best by name. What
/// other tools call a sensor is no name of it: on this project's PC they call a
/// thermistor on the board "CPU".
fn find_sensor<B: HardwareBackend>(hw: &B, role: SensorRole, names: &[&str]) -> Option<String> {
    let live = || hw.sensors().iter().filter(|s| s.kind == SensorKind::Temp && plausible(hw.read_value(&s.id)));
    let own = |s: &HwSensor| s.name.split(" (“").next().unwrap_or_default().to_string();
    let by_name = || names.iter().find_map(|n| live().find(|s| contains(&own(s), n)));
    live().find(|s| s.role == role).or_else(by_name).map(|s| s.id.clone())
}

/// The first readings. A channel without a sensor gets one now and keeps it
/// for good, so this waits a little until the CPU has said something: its bus
/// can be busy for a moment.
pub fn wait_for_readings<B: HardwareBackend>(hw: &mut B, profile: &Profile) {
    hw.update();
    if profile.channels.iter().all(|c| !c.sensor_ids.is_empty()) {
        return;
    }
    let sees = |hw: &B| hw.sensors().iter().any(|s| s.role == SensorRole::CpuDie && plausible(hw.read_value(&s.id)));
    for _ in 0..20 {
        if sees(hw) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
        hw.update();
    }
}

/// Returns whether the profile changed. The backend must have readings.
pub fn auto_assign<B: HardwareBackend>(profile: &mut Profile, hw: &B) -> bool {
    let before = profile.clone();
    let gpu_fans: Vec<String> = hw.controls().iter().filter(|c| is_gpu_fan(c)).map(|c| c.id.clone()).collect();

    // A header obeys one PWM value, so the first channel that lists it keeps
    // it.
    let mut taken = HashSet::new();
    for ch in &mut profile.channels {
        ch.control_ids.retain(|id| taken.insert(id.clone()));
    }

    let free_gpu_fans = || gpu_fans.iter().filter(|id| !before.channels.iter().any(|c| c.control_ids.contains(id)));
    if free_gpu_fans().next().is_some() && !profile.channels.iter().any(|c| contains(&c.name, "GPU")) {
        let p = CurvePoint::new;
        profile.channels.push(ChannelConfig {
            name: "GPU fans".into(),
            // 0 % is the driver's own policy, which stops the fans of a cool
            // card. From 50° on they never stop.
            points: vec![p(20.0, 0.0), p(50.0, 30.0), p(62.0, 40.0), p(70.0, 60.0), p(77.0, 80.0), p(83.0, 100.0)],
            averaging_seconds: 20.0,
            ..Default::default()
        });
    }

    for ch in profile.channels.iter_mut().filter(|c| c.control_ids.is_empty()) {
        let free = |c: &&HwControl| !taken.contains(&c.id) && !is_gpu_fan(c) && !contains(&c.name, "Pump");
        let found: Vec<String> = if contains(&ch.name, "GPU") {
            free_gpu_fans().cloned().collect()
        } else if contains(&ch.name, "CPU") {
            hw.controls().iter().filter(free).find(|c| contains(&c.name, "CPU")).map(|c| c.id.clone()).into_iter().collect()
        } else {
            let chassis = || {
                hw.controls()
                    .iter()
                    .filter(free)
                    .filter(|c| ["System", "Case", "Chassis", "CHA"].iter().any(|n| contains(&c.name, n)))
            };
            // Every case fan that turns now; an empty header stays with the
            // firmware.
            let turning: Vec<String> =
                chassis().filter(|c| hw.read_control_rpm(&c.id).is_some_and(|r| r > 0.0)).map(|c| c.id.clone()).collect();
            if turning.is_empty() {
                chassis().next().map(|c| c.id.clone()).into_iter().collect()
            } else {
                turning
            }
        };
        taken.extend(found.iter().cloned());
        ch.control_ids = found;
    }

    let cpu = find_sensor(hw, SensorRole::CpuDie, &["Tctl", "CPU Package", "CPU"]);
    let gpu = find_sensor(hw, SensorRole::GpuDie, &["GPU Core", "GPU Hot Spot", "GPU"]);
    for ch in profile.channels.iter_mut().filter(|c| c.sensor_ids.is_empty()) {
        let cools = ch.heat_sources();
        for id in
            [(cools.cpu, &cpu), (cools.gpu, &gpu)].into_iter().filter(|(wanted, _)| *wanted).filter_map(|(_, id)| id.clone())
        {
            if !ch.sensor_ids.contains(&id) {
                ch.sensor_ids.push(id);
            }
        }
    }
    profile.channels.len() != before.channels.len() || !profile.changes_from(&before).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fan_core::SimulatedBackend;

    struct GpuOnly {
        sensors: Vec<HwSensor>,
        controls: Vec<HwControl>,
    }

    impl GpuOnly {
        fn new() -> Self {
            Self {
                sensors: vec![HwSensor::new("/nvidiagpu/0/temperature/0", "RTX 5080 core", SensorKind::Temp)
                    .with_role(SensorRole::GpuDie)],
                controls: (0..2)
                    .map(|i| HwControl::new(format!("/nvidiagpu/0/control/{i}"), format!("GPU Fan #{i}")))
                    .collect(),
            }
        }
    }

    impl HardwareBackend for GpuOnly {
        fn description(&self) -> &str {
            "test"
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
        fn update(&mut self) {}
        fn read_value(&self, _: &str) -> Option<f64> {
            Some(42.0)
        }
        fn set_control(&mut self, _: &str, _: f64) {}
        fn release_control(&mut self, _: &str) {}
        fn read_control_rpm(&self, _: &str) -> Option<f64> {
            None
        }
    }

    #[test]
    fn a_new_machine_gets_every_turning_case_fan_and_no_pump() {
        let mut hw = SimulatedBackend::new();
        for _ in 0..20 {
            hw.update();
        }
        let mut p = Profile::mac_book_like();
        assert!(auto_assign(&mut p, &hw));
        assert_eq!(p.channels[0].control_ids, ["sim/fan/cpu"]);
        assert_eq!(p.channels[0].sensor_ids, ["sim/cpu"]);
        assert_eq!(p.channels[1].control_ids, ["sim/fan/case", "sim/fan/case2", "sim/fan/case3", "sim/fan/case4"]);
        assert_eq!(p.channels[1].sensor_ids, ["sim/cpu", "sim/gpu"]);
        assert_eq!(p.channels[2].name, "GPU fans");
        assert_eq!(p.channels[2].control_ids.len(), 2);
        assert_eq!(p.channels[2].sensor_ids, ["sim/gpu"]);
        // A second look finds nothing to do.
        assert!(!auto_assign(&mut p, &hw));
    }

    #[test]
    fn gpu_channel_uses_gpu_temperature_and_only_unclaimed_fans() {
        let mut p = Profile::mac_book_like();
        let by_hand = "/nvidiagpu/0/control/0".to_string();
        p.channels[1].control_ids.push(by_hand.clone());
        assert!(auto_assign(&mut p, &GpuOnly::new()));
        assert_eq!(p.channels[1].control_ids, [by_hand]);
        assert_eq!(p.channels[2].control_ids, ["/nvidiagpu/0/control/1"]);
        assert_eq!(p.channels[2].sensor_ids, ["/nvidiagpu/0/temperature/0"]);
    }

    #[test]
    fn a_sensor_that_others_call_cpu_is_not_the_cpu() {
        let mut hw = GpuOnly::new();
        let board = |i: u32, name: &str| HwSensor::new(format!("/lpc/nct6686d/0/temperature/{i}"), name, SensorKind::Temp);
        hw.sensors.push(board(0, "Board thermistor 14 (“CPU” in other tools)"));
        assert_eq!(find_sensor(&hw, SensorRole::CpuDie, &["Tctl", "CPU"]), None);
        hw.sensors.push(board(3, "CPU, read by the board (AMD TSI) (“PCH” in other tools)"));
        assert_eq!(find_sensor(&hw, SensorRole::CpuDie, &["Tctl", "CPU"]).unwrap(), "/lpc/nct6686d/0/temperature/3");
    }

    #[test]
    fn what_the_hardware_does_not_show_now_stays_in_the_profile() {
        let mut p = Profile::mac_book_like();
        p.channels[0].control_ids = vec!["/lpc/nct6686d/0/control/1".into()];
        p.channels[0].sensor_ids = vec!["/amdcpu/0/temperature/2".into()];
        auto_assign(&mut p, &GpuOnly::new());
        assert_eq!(p.channels[0].control_ids, ["/lpc/nct6686d/0/control/1"]);
        assert_eq!(p.channels[0].sensor_ids, ["/amdcpu/0/temperature/2"]);
    }

    #[test]
    fn a_header_on_two_channels_stays_with_the_first() {
        let mut p = Profile::mac_book_like();
        p.channels[0].control_ids = vec!["sim/fan/cpu".into(), "sim/fan/cpu2".into()];
        p.channels[1].control_ids = vec!["sim/fan/cpu2".into(), "sim/fan/case".into()];
        auto_assign(&mut p, &SimulatedBackend::new());
        assert_eq!(p.channels[1].control_ids, ["sim/fan/case"]);
    }

    #[test]
    fn a_preset_leaves_the_gpu_channel_alone() {
        let mut p = Profile::mac_book_like();
        auto_assign(&mut p, &GpuOnly::new());
        let gpu = p.channels[2].points.clone();
        p.adopt_tuning(&Profile::performance());
        assert_eq!(p.channels[2].points, gpu);
        assert_eq!(p.channels[2].sensor_ids, ["/nvidiagpu/0/temperature/0"]);
    }
}
