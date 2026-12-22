//! The history as the window of version 0.4 asks for it. Goes away together
//! with that window.

use fan_core::history::HistorySample;
use fan_core::ChannelStatus;
use serde_json::{json, Value};

use crate::shared::Shared;

const CHUNK: usize = 4096;

pub fn record(shared: &Shared, t: f64, channels: &[ChannelStatus], clocks: (Option<f64>, Option<f64>)) {
    let mut all = shared.old_history.lock().unwrap();
    all.resize_with(channels.len(), Default::default);
    for (h, s) in all.iter_mut().zip(channels) {
        h.push(HistorySample {
            wall: t,
            avg: s.effective_temp,
            raw: s.raw_temp,
            out: s.output_percent,
            cpu_ghz: clocks.0,
            gpu_ghz: clocks.1,
        });
    }
}

pub fn bounds(shared: &Shared) -> Value {
    let all = shared.old_history.lock().unwrap();
    all.iter().map(|h| json!({ "first": h.first_available(), "total": h.total() })).collect()
}

pub fn respond(line: &str, shared: &Shared) -> Option<Value> {
    let request: Value = serde_json::from_str(line).ok()?;
    if request["cmd"] != "history" {
        return None;
    }
    let number = |key: &str| request[key].as_u64().unwrap_or(0) as usize;
    let mut all = shared.old_history.lock().unwrap();
    let Some(h) = all.get_mut(number("channel")) else {
        return Some(json!({ "ok": false, "error": "no such channel" }));
    };
    let (start, samples) = h.read(number("start"), number("count").min(CHUNK));
    let rows: Vec<Value> = samples
        .iter()
        .map(|s| json!([s.wall, (!s.avg.is_nan()).then_some(s.avg), s.raw, s.out, s.cpu_ghz, s.gpu_ghz]))
        .collect();
    Some(json!({ "ok": true, "start": start, "first": h.first_available(), "total": h.total(), "samples": rows }))
}
