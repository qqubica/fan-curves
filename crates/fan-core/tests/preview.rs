//! The preview and the checkup against the truth: a day of the simulated PC, a
//! changed curve run over the record of it, and the same day lived again with
//! that curve.

use fan_core::insight::{checkup, Facts, Finding};
use fan_core::store::{col, Series};
use fan_core::whatif::{first_step_at, replay, Recorded, Stats};
use fan_core::{ChannelConfig, ControlInfo, CurvePoint, DieTemps, FanEngine, HardwareBackend, Profile, SimulatedBackend};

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

fn controls() -> Vec<ControlInfo> {
    let info = |c: &fan_core::HwControl| ControlInfo {
        id: c.id.clone(),
        name: c.name.clone(),
        rpm: None,
        min_percent: c.min_percent,
        tach_floor_rpm: c.tach_floor_rpm,
        zero_is_automatic: c.zero_is_automatic,
        truth: None,
    };
    SimulatedBackend::new().controls().iter().map(info).collect()
}

/// A day with these settings, as the recorder keeps it.
fn live(p: &Profile) -> Series {
    let mut engine = FanEngine::new(SimulatedBackend::new(), p.clone());
    engine.apply();
    let mut names = Vec::new();
    for (i, ch) in p.channels.iter().enumerate() {
        names.extend(["raw", "avg", "out", "on"].map(|what| col::channel(i, what)));
        names.extend(ch.control_ids.iter().map(|id| col::rpm(id)));
    }
    let mut day = Series::default();
    for second in 0..SECONDS {
        let mut values = Vec::with_capacity(names.len());
        let number = |v: Option<f64>| v.map_or(f32::NAN, |v| v as f32);
        for ch in engine.tick(second as f64) {
            values.extend([number(ch.raw_temp), ch.effective_temp as f32, ch.output_percent as f32]);
            values.push(f32::from(u8::from(ch.in_charge)));
            values.extend(ch.rpms.iter().map(|rpm| number(*rpm)));
        }
        let row: Vec<(&str, f32)> = names.iter().map(String::as_str).zip(values).collect();
        day.push(second as f64, &row);
    }
    day
}

#[test]
fn the_preview_says_what_the_changed_curve_really_does() {
    let settled = profile();
    // The channel, where its first running step goes, and by how much the
    // number of starts may be wrong. Close to the temperature at which the part
    // settles without fans a single degree decides, and 58° is that for the
    // graphics card.
    let cases =
        [(CPU, 62.0, 1.4), (CPU, 48.0, 1.4), (CASE, 70.0, 1.4), (CASE, 50.0, 1.4), (GPU, 44.0, 1.4), (GPU, 58.0, 2.2)];
    let changed = cases.map(|(channel, to, _)| {
        let mut p = settled.clone();
        let points = &mut p.channels[channel].points;
        let from = points.iter().find(|p| p.percent >= 20.0).unwrap().temp_c;
        if to < from {
            points.iter_mut().find(|p| p.percent >= 20.0).unwrap().temp_c = to;
            points.retain(|p| p.percent >= 20.0 || p.temp_c < to);
        } else {
            *points = first_step_at(points, &settled, to);
        }
        p
    });
    let (record, real) = std::thread::scope(|s| {
        let days: Vec<_> = changed.iter().map(|p| s.spawn(|| live(p))).collect();
        (live(&settled), days.into_iter().map(|d| d.join().unwrap()).collect::<Vec<_>>())
    });
    let controls = controls();
    for (((channel, to, wrong), changed), real) in cases.into_iter().zip(&changed).zip(&real) {
        let (was, cooling) = Recorded::read(&record, &settled, channel, &controls).unwrap();
        let (is, _) = Recorded::read(real, changed, channel, &controls).unwrap();
        let run = |r: &Recorded| -> Stats { replay(r, &cooling, &changed.channels[channel], changed).stats };
        let (said, is) = (run(&was), run(&is));
        let what = format!("channel {channel}, first step at {to}°: said {said:?}, is {is:?}, {cooling:?}");
        assert!((said.silent - is.silent).abs() < 0.07, "{what}");
        let ratio = (said.starts_per_day() + 10.0) / (is.starts_per_day() + 10.0);
        assert!((1.0 / wrong..wrong).contains(&ratio), "{what}");
    }
}

#[test]
fn advice_about_starts_is_one_change_and_needs_a_measurement() {
    let settled = profile();
    let (day, controls) = (live(&settled), controls());
    let facts = Facts { profile: &settled, sensors: &[], controls: &controls, dies: DieTemps::default() };
    let all = checkup(&facts, &|_| day.clone());
    let about =
        |channel: usize| all.iter().find(|f: &&Finding| f.channel == Some(channel) && f.title.ends_with("start too often"));
    let fix = about(GPU).and_then(|f| f.fix.clone()).expect("three hundred starts a day");

    // Accepted after another edit of the same curve, it keeps that one.
    let mut p = settled.clone();
    p.channels[GPU].points[3].percent = 55.0;
    (fix.change)(&mut p);
    assert!(p.calm_stops_enabled);
    assert!(p.channels[GPU].points.contains(&CurvePoint::new(70.0, 55.0)), "{:?}", p.channels[GPU].points);

    // The case fans change with the cooler of the CPU. What they do alone is
    // not known, so there is no advice with numbers.
    let (rec, cooling) = Recorded::read(&day, &settled, CASE, &controls).unwrap();
    assert!(!cooling.measured && replay(&rec, &cooling, &settled.channels[CASE], &settled).stats.starts_per_day() > 40.0);
    assert!(about(CASE).is_none(), "{all:?}");
}
