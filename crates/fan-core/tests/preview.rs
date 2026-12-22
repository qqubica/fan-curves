//! The preview against the truth: a day of the simulated PC, a changed curve
//! run over the record of it, and the same day lived again with that curve.

use fan_core::cooling::Cooling;
use fan_core::whatif::{replay, Recorded, Stats};
use fan_core::{ChannelConfig, CurvePoint, FanEngine, Profile, SimulatedBackend};

const CPU: usize = 0;
const CASE: usize = 1;
const GPU: usize = 2;
const SECONDS: usize = 50_000;

fn profile() -> Profile {
    let mut p = Profile::mac_book_like();
    p.calm_stops_enabled = false;
    p.stop_probe_enabled = false;
    let ids = |ids: &[&str]| ids.iter().map(|id| format!("sim/{id}")).collect::<Vec<_>>();
    p.channels[CPU].sensor_ids = ids(&["cpu"]);
    p.channels[CPU].control_ids = ids(&["fan/cpu", "fan/cpu2"]);
    p.channels[CASE].sensor_ids = ids(&["cpu", "gpu"]);
    p.channels[CASE].control_ids = ids(&["fan/case", "fan/case2", "fan/case3", "fan/case4"]);
    let step = CurvePoint::new;
    p.channels.push(ChannelConfig {
        name: "GPU fans".into(),
        sensor_ids: ids(&["gpu"]),
        control_ids: ids(&["nvidiagpu/0/control/0", "nvidiagpu/0/control/1"]),
        points: vec![step(20.0, 0.0), step(50.0, 30.0), step(62.0, 40.0), step(70.0, 60.0), step(83.0, 100.0)],
        averaging_seconds: 20.0,
        ..Default::default()
    });
    p
}

/// A day with these settings, as the recorder sees it: one record per channel.
fn live(p: &Profile) -> Vec<Recorded> {
    let mut engine = FanEngine::new(SimulatedBackend::new(), p.clone());
    engine.apply();
    let mut columns = vec![(Vec::new(), Vec::new(), Vec::new()); p.channels.len()];
    for second in 0..SECONDS {
        for ((temp, out, rpm), ch) in columns.iter_mut().zip(engine.tick(second as f64)) {
            temp.push(ch.raw_temp.map_or(f32::NAN, |t| t as f32));
            out.push(ch.output_percent as f32);
            rpm.push(ch.rpms.iter().flatten().fold(f32::NAN, |a, v| a.max(*v as f32)));
        }
    }
    let t: Vec<f64> = (0..SECONDS).map(|s| s as f64).collect();
    let min = |i| if i == GPU { 30.0 } else { 0.0 };
    columns.into_iter().enumerate().map(|(i, (temp, out, rpm))| Recorded::new(t.clone(), temp, &out, &rpm, min(i))).collect()
}

#[test]
fn the_preview_says_what_the_changed_curve_really_does() {
    let settled = profile();
    // Per case: the channel, and where its first running step goes.
    let first_step = |channel: usize, to: f64| {
        let mut p = settled.clone();
        let points = &mut p.channels[channel].points;
        let first = points.iter().position(|p| p.percent >= 20.0).unwrap();
        points[first].temp_c = to;
        points.retain(|p| p.percent >= 20.0 && p.temp_c >= to || p.temp_c <= 20.0);
        points.insert(1, CurvePoint::new(to - 1.0, 0.0));
        (channel, to, p)
    };
    let cases = [
        first_step(CPU, 62.0),
        first_step(CPU, 48.0),
        first_step(CASE, 70.0),
        first_step(CASE, 50.0),
        first_step(GPU, 44.0),
    ];
    let (record, real) = std::thread::scope(|s| {
        let days: Vec<_> = cases.iter().map(|(_, _, p)| s.spawn(|| live(p))).collect();
        (live(&settled), days.into_iter().map(|d| d.join().unwrap()).collect::<Vec<_>>())
    });
    for ((channel, to, changed), real) in cases.iter().zip(&real) {
        let others: Vec<Vec<f32>> =
            record.iter().enumerate().filter(|(i, _)| i != channel).map(|(_, r)| r.share.clone()).collect();
        let cooling = Cooling::fit(&record[*channel], &others);
        let run = |r: &Recorded| -> Stats { replay(r, &cooling, &changed.channels[*channel], changed).stats };
        let (said, is) = (run(&record[*channel]), run(&real[*channel]));
        let what = format!("channel {channel}, first step at {to}°: said {said:?}, is {is:?}, {cooling:?}");
        assert!((said.silent - is.silent).abs() < 0.08, "{what}");
        let ratio = (said.starts_per_day() + 10.0) / (is.starts_per_day() + 10.0);
        assert!((0.6..1.7).contains(&ratio), "{what}");
    }
}
