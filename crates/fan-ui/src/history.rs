//! The past, as the window shows it: every tick of the last day in memory, and
//! a month in steps of a minute.

use std::path::Path;

use fan_core::proto::{Recent, Status};
use fan_core::store::{self, col, Series};

/// The last day is kept tick by tick.
pub const FINE_SECONDS: f64 = 26.0 * 3600.0;
const COARSE_STEP: f64 = 60.0;

/// One column of pixels, or one minute: the lowest and the highest value in
/// it. NaN = nothing was recorded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cell {
    pub average: (f32, f32),
    pub raw: (f32, f32),
    pub out: (f32, f32),
    /// Clocks in GHz, the highest.
    pub cpu: f32,
    pub gpu: f32,
}

impl Cell {
    pub const EMPTY: Cell = Cell {
        average: (f32::NAN, f32::NAN),
        raw: (f32::NAN, f32::NAN),
        out: (f32::NAN, f32::NAN),
        cpu: f32::NAN,
        gpu: f32::NAN,
    };

    /// Nothing was recorded.
    pub fn is_empty(&self) -> bool {
        self.out.1.is_nan() && self.average.1.is_nan() && self.raw.1.is_nan()
    }

    /// Recorded, but the BIOS had the fans, so their speed is not known.
    pub fn is_not_driven(&self) -> bool {
        self.out.1.is_nan() && !self.is_empty()
    }

    fn join(&mut self, o: &Cell) {
        // min and max of f32 pass over a NaN.
        let wide = |a: &mut (f32, f32), b: (f32, f32)| *a = (a.0.min(b.0), a.1.max(b.1));
        wide(&mut self.average, o.average);
        wide(&mut self.raw, o.raw);
        wide(&mut self.out, o.out);
        self.cpu = self.cpu.max(o.cpu);
        self.gpu = self.gpu.max(o.gpu);
    }
}

/// The columns of one channel in a stretch of history.
struct Columns<'a> {
    t: &'a [f64],
    average: Option<&'a [f32]>,
    raw: Option<&'a [f32]>,
    out: Option<&'a [f32]>,
    on: Option<&'a [f32]>,
    cpu: Option<&'a [f32]>,
    gpu: Option<&'a [f32]>,
}

impl<'a> Columns<'a> {
    fn of(s: &'a Series, channel: usize) -> Self {
        let c = |what| s.column(&col::channel(channel, what));
        Self {
            t: &s.t,
            average: c("avg"),
            raw: c("raw"),
            out: c("out"),
            on: c("on"),
            cpu: s.column(col::CPU_CLOCK),
            gpu: s.column(col::GPU_CLOCK),
        }
    }

    fn cell(&self, i: usize) -> Cell {
        let v = |c: Option<&[f32]>| c.map_or(f32::NAN, |c| c[i]);
        let both = |c| (v(c), v(c));
        // The recorded speed is what the curve would have done then.
        let out = if v(self.on) == 0.0 { (f32::NAN, f32::NAN) } else { both(self.out) };
        Cell { average: both(self.average), raw: both(self.raw), out, cpu: v(self.cpu), gpu: v(self.gpu) }
    }

    /// Sort the ticks between two moments into `n` cells.
    fn cells(&self, from: f64, to: f64, n: usize) -> Vec<Cell> {
        let mut out = vec![Cell::EMPTY; n];
        let step = (to - from) / n as f64;
        for i in self.t.partition_point(|t| *t < from)..self.t.partition_point(|t| *t < to) {
            let at = (((self.t[i] - from) / step) as usize).min(n - 1);
            out[at].join(&self.cell(i));
        }
        out
    }
}

/// A month in minutes, for one channel.
#[derive(Debug, Clone, Default)]
pub struct Coarse {
    pub channel: usize,
    pub start: f64,
    pub cells: Vec<Cell>,
}

impl Coarse {
    /// Reads day after day, so that a month never lies in memory as a whole.
    pub fn load(dir: &Path, channel: usize, from: f64, to: f64) -> Self {
        let start = (from / COARSE_STEP).floor() * COARSE_STEP;
        let n = ((to - start) / COARSE_STEP).ceil().max(1.0) as usize;
        let mut cells = Vec::with_capacity(n);
        let prefix = format!("ch|{channel}|");
        let mut at = 0;
        while at < n {
            let part = (n - at).min(1440);
            let (a, b) = (start + at as f64 * COARSE_STEP, start + (at + part) as f64 * COARSE_STEP);
            let day = store::read(dir, a, b, |c| c.starts_with(&prefix) || c.starts_with("c|"));
            cells.extend(Columns::of(&day, channel).cells(a, b, part));
            at += part;
        }
        Self { channel, start, cells }
    }

    fn cells(&self, from: f64, to: f64, n: usize) -> Vec<Cell> {
        let mut out = vec![Cell::EMPTY; n];
        let step = (to - from) / n as f64;
        let first = (((from - self.start) / COARSE_STEP).floor().max(0.0)) as usize;
        for (i, cell) in self.cells.iter().enumerate().skip(first) {
            let t = self.start + (i as f64 + 0.5) * COARSE_STEP;
            if t >= to {
                break;
            }
            if t >= from {
                out[(((t - from) / step) as usize).min(n - 1)].join(cell);
            }
        }
        out
    }
}

#[derive(Default)]
pub struct History {
    /// The last day, every channel.
    pub fine: Series,
    pub coarse: Option<Coarse>,
}

impl History {
    /// What the files and the daemon's memory have of the last day.
    pub fn load(dir: &Path, recent: &Recent, now: f64) -> Series {
        let mut s = store::read(dir, now - FINE_SECONDS, now + 60.0, |c| c.starts_with("ch|") || c.starts_with("c|"));
        let mut rest = Series::default();
        for (i, t) in recent.times.iter().enumerate() {
            let row: Vec<(&str, f32)> = recent
                .columns
                .iter()
                .zip(&recent.values)
                .filter(|(c, _)| c.starts_with("ch|") || c.starts_with("c|"))
                .filter_map(|(c, v)| Some((c.as_str(), v.get(i)?.unwrap_or(f32::NAN))))
                .collect();
            rest.push(*t, &row);
        }
        s.extend(&rest);
        s
    }

    /// Add the tick that a status describes.
    pub fn push(&mut self, status: &Status) {
        if self.fine.t.last().is_some_and(|t| status.time <= *t) || status.time <= 0.0 {
            return;
        }
        let mut row: Vec<(String, f32)> = Vec::with_capacity(status.channels.len() * 5 + 2);
        for (i, c) in status.channels.iter().enumerate() {
            let mut add = |what, v: f64| row.push((col::channel(i, what), v as f32));
            add("raw", c.raw_temp.unwrap_or(f64::NAN));
            add("avg", c.effective_temp);
            add("out", c.output_percent);
            add("on", f64::from(u8::from(c.in_charge)));
        }
        let clock = |v: Option<f64>| v.map_or(f32::NAN, |v| v as f32);
        row.push((col::CPU_CLOCK.into(), clock(status.cpu_ghz)));
        row.push((col::GPU_CLOCK.into(), clock(status.gpu_ghz)));
        self.fine.push(status.time, &row.iter().map(|(n, v)| (n.as_str(), *v)).collect::<Vec<_>>());
        // Not on every tick: the front of a long list is dear to cut.
        if self.fine.t[0] < status.time - FINE_SECONDS - 3600.0 {
            self.fine.trim_before(status.time - FINE_SECONDS);
        }
    }

    /// Whether a stretch needs the month.
    pub fn is_long(from: f64, to: f64, now: f64) -> bool {
        to - from > FINE_SECONDS || from < now - FINE_SECONDS
    }

    pub fn cells(&self, channel: usize, from: f64, to: f64, n: usize, now: f64) -> Vec<Cell> {
        let mut out = if Self::is_long(from, to, now) {
            match &self.coarse {
                Some(c) if c.channel == channel => c.cells(from, to, n),
                _ => vec![Cell::EMPTY; n],
            }
        } else {
            vec![Cell::EMPTY; n]
        };
        for (a, b) in out.iter_mut().zip(Columns::of(&self.fine, channel).cells(from, to, n)) {
            a.join(&b);
        }
        // A tick is a second and more: at a close look there are columns
        // without one. They continue the one before.
        // The chip holds its duty while a tick is late.
        let ticks = 10.0 / ((to - from) / n as f64);
        let mut last: Option<(usize, Cell)> = None;
        for (i, cell) in out.iter_mut().enumerate() {
            if !cell.is_empty() {
                last = Some((i, *cell));
            } else if let Some((_, before)) = last.filter(|(at, _)| ((i - at) as f64) < ticks) {
                *cell = before;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn history() -> History {
        let mut h = History::default();
        for i in 0..1000 {
            let out = if i % 100 < 50 { 0.0 } else { 20.0 };
            h.fine.push(1e6 + f64::from(i), &[("ch|1|avg", 40.0 + (i % 10) as f32), ("ch|1|out", out)]);
        }
        h
    }

    #[test]
    fn a_column_of_pixels_keeps_the_extremes() {
        let h = history();
        let c = h.cells(1, 1e6, 1e6 + 1000.0, 10, 1e6 + 1000.0);
        assert_eq!(c.len(), 10);
        assert_eq!((c[3].average, c[3].out), ((40.0, 49.0), (0.0, 20.0)), "a short stop never disappears");
        assert!(c[0].raw.0.is_nan() && c[0].cpu.is_nan());
        assert!(h.cells(0, 1e6, 1e6 + 1000.0, 10, 1e6 + 1000.0).iter().all(Cell::is_empty));
    }

    #[test]
    fn a_pause_is_a_hole_in_the_speed_and_not_in_the_record() {
        let mut h = History::default();
        for i in 0..100 {
            let on = if (40..60).contains(&i) { 0.0 } else { 1.0 };
            h.fine.push(1e6 + f64::from(i), &[("ch|0|avg", 45.0), ("ch|0|out", 20.0), ("ch|0|on", on)]);
        }
        let c = h.cells(0, 1e6, 1e6 + 100.0, 100, 1e6 + 100.0);
        assert!(c.iter().all(|c| !c.is_empty() && c.average.1 == 45.0));
        assert_eq!(c.iter().filter(|c| c.is_not_driven()).count(), 20);
        assert!(c[50].is_not_driven() && c[39].out.1 == 20.0);
    }

    #[test]
    fn a_close_look_has_no_holes_between_ticks_and_keeps_real_ones() {
        let mut h = history();
        h.fine.push(1e6 + 1100.0, &[("ch|1|out", 20.0)]); // the PC slept
        let c = h.cells(1, 1e6 + 900.0, 1e6 + 1110.0, 420, 1e6 + 1110.0);
        assert!(c[..198].iter().all(|c| !c.is_empty()));
        assert!(c[220..390].iter().all(Cell::is_empty));
    }

    #[test]
    fn a_month_comes_from_the_files() {
        let dir = std::env::temp_dir().join(format!("fan-curves-ui-history-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let now = 1_797_900_000.0;
        let mut r = store::Recorder::open(dir.clone());
        for day in [20.0, 3.0] {
            for i in 0..1200 {
                let t = now - day * 86_400.0 + f64::from(i);
                r.push(t, &[("ch|0|avg", col::TENTHS, Some(day)), ("ch|0|out", col::TENTHS, Some(20.0))]);
            }
        }
        r.flush();
        let h = History { coarse: Some(Coarse::load(&dir, 0, now - 30.0 * 86_400.0, now)), ..Default::default() };
        let c = h.cells(0, now - 30.0 * 86_400.0, now, 300, now);
        let seen: Vec<f32> = c.iter().filter(|c| !c.is_empty()).map(|c| c.average.0).collect();
        assert_eq!(seen, [20.0, 3.0]);
        assert_eq!(c[100].average.0, 20.0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
