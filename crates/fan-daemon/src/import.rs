//! Takes over the text logs that version 0.4 wrote
//! (`logs/telemetry-YYYY-MM-DD.csv`), so that the history and the previews
//! know the last week from the first minute. The old files stay as they are.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::Path;

use fan_core::clock;
use fan_core::store::{col, Recorder};
use fan_core::{OutputReason, Profile};

/// Reads every old log into `into`, which must not exist yet. Returns the
/// number of ticks.
pub fn telemetry(logs: &Path, profile: &Profile, utc_offset_seconds: i64, into: &Path) -> io::Result<usize> {
    let mut files: Vec<_> = fs::read_dir(logs)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            name.starts_with("telemetry-20") && name.ends_with(".csv")
        })
        .collect();
    files.sort();
    let mut store = Recorder::open(into.to_path_buf());
    let mut ticks = 0;
    let mut last = 0.0f64;
    let mut tick: Vec<Row> = Vec::new();
    let mut write = |tick: &mut Vec<Row>| {
        if let Some(first) = tick.first() {
            // Two ticks can share a second.
            let t = (first.t - utc_offset_seconds as f64).max(last + 0.4);
            last = t;
            store.push(t, &cells(tick, profile).iter().map(|(n, s, v)| (n.as_str(), *s, *v)).collect::<Vec<_>>());
            ticks += 1;
        }
        tick.clear();
    };
    for file in files {
        for line in fs::read_to_string(file)?.lines() {
            let Some(row) = Row::parse(line, profile) else { continue };
            if tick.first().is_some_and(|r| r.t != row.t) || tick.iter().any(|r| r.channel == row.channel) {
                write(&mut tick);
            }
            tick.push(row);
        }
    }
    write(&mut tick);
    Ok(ticks)
}

/// One line of an old log: a channel at a moment.
struct Row {
    /// Local time as if it were UTC.
    t: f64,
    channel: usize,
    applied: bool,
    out: f64,
    target: f64,
    why: OutputReason,
    raw: Option<f64>,
    average: Option<f64>,
    rpms: Vec<Option<f64>>,
}

impl Row {
    /// time,channel,applied,out,target,reason,level,seconds,raw,avg,rpm,rpms
    fn parse(line: &str, profile: &Profile) -> Option<Self> {
        let f: Vec<&str> = line.trim_start_matches('\u{feff}').split(',').collect();
        let number = |r: std::ops::Range<usize>| f[0].get(r)?.parse::<u16>().ok();
        let small = |r| number(r).and_then(|v| u8::try_from(v).ok());
        if f.len() < 12 {
            return None;
        }
        let t =
            clock::unix(number(0..4)?.into(), small(5..7)?, small(8..10)?, small(11..13)?, small(14..16)?, small(17..19)?);
        Some(Self {
            t: t as f64,
            channel: profile.channels.iter().position(|c| c.name.replace(',', " ") == f[1])?,
            applied: f[2] == "1",
            out: f[3].parse().ok()?,
            target: f[4].parse().ok()?,
            why: OutputReason::ALL.into_iter().find(|r| r.to_string() == f[5]).unwrap_or(OutputReason::None),
            raw: f[8].parse().ok(),
            average: f[9].parse().ok(),
            rpms: f[11].split('|').map(|r| r.parse().ok()).collect(),
        })
    }
}

type OwnedCell = (String, i32, Option<f64>);

/// The old logs name channels, not sensors and headers. Where a channel has
/// one sensor, or as many fans as the row has speeds, the profile tells which
/// they were.
fn cells(tick: &[Row], profile: &Profile) -> Vec<OwnedCell> {
    let mut out: Vec<OwnedCell> = Vec::new();
    let mut seen = HashSet::new();
    for row in tick {
        let ch = &profile.channels[row.channel];
        if let [sensor] = &ch.sensor_ids[..] {
            if seen.insert(sensor) {
                out.push((col::temp(sensor), col::TENTHS, row.raw));
            }
        }
        if ch.control_ids.len() == row.rpms.len() {
            out.extend(ch.control_ids.iter().zip(&row.rpms).map(|(id, rpm)| (col::rpm(id), col::WHOLE, *rpm)));
        }
        let mut add = |what, scale, v| out.push((col::channel(row.channel, what), scale, v));
        add("raw", col::TENTHS, row.raw);
        add("avg", col::TENTHS, row.average);
        add("out", col::TENTHS, Some(row.out));
        add("target", col::TENTHS, Some(row.target));
        add("why", col::WHOLE, Some(row.why.code().into()));
        // A GPU at 0 % was never "applied", because its driver has the fans
        // then. It was a stop all the same while the other channels ran.
        let gpu = !ch.control_ids.is_empty() && ch.control_ids.iter().all(|id| id.contains("/nvidiagpu/"));
        let on = row.applied || (gpu && row.out <= 0.01 && tick.iter().any(|r| r.applied));
        add("on", col::WHOLE, Some(f64::from(u8::from(on))));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use fan_core::store;

    #[test]
    fn old_logs_become_history() {
        let dir = std::env::temp_dir().join(format!("fan-curves-import-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("logs")).unwrap();
        let mut p = Profile::mac_book_like();
        p.channels[0].sensor_ids = vec!["tctl".into()];
        p.channels[1].sensor_ids = vec!["tctl".into(), "gpu".into()];
        p.channels[1].control_ids = vec!["f1".into(), "f2".into()];
        let log =
            "\u{feff}time,channel,applied,out_pct,target_pct,reason,reason_level,reason_s,raw_c,avg_c,rpm,rpm_per_header\n\
            2026-12-15 06:43:47,CPU cooler,1,20,20,None,0,0,51.5,50.2,337,337\n\
            2026-12-15 06:43:47,Case fans,1,0,20,RampUp,0,0,51.5,48.0,0,0|311\n\
            2026-12-15 06:43:48,CPU cooler,1,21.5,40,RampUp,0,0,95.0,55.2,338,338\n\
            2026-12-15 06:43:48,Case fans,0,0,0,None,0,0,,,0,0|0\n\
            2026-12-15 06:43:48,CPU cooler,1,22,40,Brand"; // cut off
        fs::write(dir.join("logs/telemetry-2026-12-15.csv"), log).unwrap();
        fs::write(dir.join("logs/telemetry-sim-2026-12-15.csv"), log).unwrap();
        let into = dir.join("history");
        assert_eq!(telemetry(&dir.join("logs"), &p, 3600, &into).unwrap(), 2);
        let s = store::read(&into, 0.0, 1e11, |_| true);
        assert_eq!(s.t[0], clock::unix(2026, 12, 15, 5, 43, 47) as f64, "in UTC");
        assert_eq!(s.column("t|tctl").unwrap(), [51.5, 95.0]);
        assert_eq!(s.column("ch|0|out").unwrap(), [20.0, 21.5]);
        assert_eq!(s.column("ch|0|why").unwrap()[1], f32::from(OutputReason::RampUp.code()));
        assert_eq!(s.column("r|f2").unwrap(), [311.0, 0.0]);
        assert!(s.column("ch|1|raw").unwrap()[1].is_nan());
        assert_eq!(s.column("ch|1|on").unwrap(), [1.0, 0.0]);
        // The same log of a GPU: at 0 % its driver had the fans, as intended.
        p.channels[1].control_ids = vec!["/nvidiagpu/0/control/0".into(), "/nvidiagpu/0/control/1".into()];
        let into = dir.join("gpu");
        telemetry(&dir.join("logs"), &p, 3600, &into).unwrap();
        assert_eq!(store::read(&into, 0.0, 1e11, |_| true).column("ch|1|on").unwrap(), [1.0, 1.0]);
        let _ = fs::remove_dir_all(&dir);
    }
}
