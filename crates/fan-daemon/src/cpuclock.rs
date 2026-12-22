//! The effective CPU clock, boost included, from Windows' own performance
//! counters: the numbers behind Task Manager's "Speed".
//!
//! Clock = "Processor Frequency" (the nominal one) × "% Processor Performance"
//! of `Processor Information(_Total)`. `Win32_Processor.CurrentClockSpeed` and
//! `CallNtPowerInformation` report the nominal clock only on this CPU (4300 MHz
//! at any load), so they cannot show boost.
//!
//! The counters are read with the version 2 functions of advapi32. PDH is the
//! usual way to a counter, but it first loads the names of every counter on the
//! PC. The daemon is resident, and that was 7.6 MB for two numbers and 0.7 s at
//! every start.
#![cfg(windows)]

use std::ffi::c_void;

/// The counter set "Processor Information". Windows registers it under this
/// GUID in every language, so no counter name is needed.
const PROCESSOR_INFORMATION: [u8; 16] =
    [0x1a, 0x72, 0xfc, 0xb4, 0x78, 0x03, 0x6f, 0x47, 0x89, 0xba, 0xa5, 0xa7, 0x9f, 0x81, 0x0b, 0x36];
/// Counters of that set. The performance counter adds up percent × time and
/// its base adds up the time, so the percentage between two samples is the
/// growth of the one over the growth of the other.
const FREQUENCY: u32 = 17;
const PERFORMANCE: u32 = 24;
const PERFORMANCE_BASE: u32 = 25;

/// `PERF_COUNTER_IDENTIFIER` with the instance name that follows it.
#[repr(C)]
struct Identifier {
    counter_set: [u8; 16],
    status: u32,
    size: u32,
    counter: u32,
    instance: u32,
    index: u32,
    reserved: u32,
    name: [u16; 8],
}

/// `PERF_WILDCARD_COUNTER`: every counter of the set, from one moment.
const EVERY_COUNTER: u32 = u32::MAX;
/// The instance is chosen by its name.
const BY_NAME: u32 = u32::MAX;
/// `PERF_MULTIPLE_COUNTERS`: the kind of answer that the wildcard gets.
const MULTIPLE_COUNTERS: u32 = 2;

#[link(name = "advapi32")]
unsafe extern "system" {
    fn PerfOpenQueryHandle(machine: *const u16, query: *mut isize) -> u32;
    fn PerfAddCounters(query: isize, counters: *mut Identifier, size: u32) -> u32;
    fn PerfQueryCounterData(query: isize, data: *mut c_void, size: u32, actual: *mut u32) -> u32;
    fn PerfCloseQueryHandle(query: isize) -> u32;
}

#[derive(Clone, Copy)]
struct Sample {
    mhz: u32,
    performance: u64,
    base: u32,
}

pub struct CpuClock {
    query: isize,
    last: Option<Sample>,
    ghz: Option<f64>,
}

impl CpuClock {
    /// None when the counters do not exist (the history then has no CPU line).
    pub fn open() -> Option<Self> {
        let mut query = 0;
        if unsafe { PerfOpenQueryHandle(std::ptr::null(), &mut query) } != 0 {
            return None;
        }
        // From here on, Drop closes the query.
        let mut clock = Self { query, last: None, ghz: None };
        let mut name = [0; 8];
        name.iter_mut().zip("_Total".encode_utf16()).for_each(|(to, from)| *to = from);
        let size = std::mem::size_of::<Identifier>() as u32;
        let mut wanted = Identifier {
            counter_set: PROCESSOR_INFORMATION,
            status: 0,
            size,
            counter: EVERY_COUNTER,
            instance: BY_NAME,
            index: 0,
            reserved: 0,
            name,
        };
        if unsafe { PerfAddCounters(query, &mut wanted, size) } != 0 || wanted.status != 0 {
            return None;
        }
        clock.last = Some(clock.sample()?);
        Some(clock)
    }

    /// Take one sample; call once per tick. A failed read leaves a gap.
    pub fn update(&mut self) {
        let now = self.sample();
        self.ghz = self.last.zip(now).and_then(|(before, now)| effective_ghz(before, now));
        self.last = now;
    }

    pub fn ghz(&self) -> Option<f64> {
        self.ghz
    }

    fn sample(&self) -> Option<Sample> {
        // The answer is under 1 KB; the u64s align it.
        let mut data = [0u64; 512];
        let size = std::mem::size_of_val(&data);
        let mut length = 0;
        let status = unsafe { PerfQueryCounterData(self.query, data.as_mut_ptr().cast(), size as u32, &mut length) };
        if status != 0 {
            return None;
        }
        parse(unsafe { std::slice::from_raw_parts(data.as_ptr().cast(), size.min(length as usize) / 4) })
    }
}

/// Find the three counters in the answer: a 48-byte `PERF_DATA_HEADER`, one
/// `PERF_COUNTER_HEADER` (status, kind, size, –), `PERF_MULTI_COUNTERS` (size of the
/// list, count, the ids), then for each id its data: length, step to the next
/// one, value.
fn parse(words: &[u32]) -> Option<Sample> {
    let block = words.get(12..)?;
    if *block.first()? != 0 || *block.get(1)? != MULTIPLE_COUNTERS {
        return None;
    }
    let (list_size, count) = (*block.get(4)? as usize / 4, *block.get(5)? as usize);
    let ids = block.get(6..6 + count)?;
    let (mut mhz, mut performance, mut base) = (None, None, None);
    let mut at = 4 + list_size;
    for id in ids {
        let low = *block.get(at + 2)?;
        match *id {
            FREQUENCY => mhz = Some(low),
            PERFORMANCE => performance = Some(u64::from(low) | u64::from(*block.get(at + 3)?) << 32),
            PERFORMANCE_BASE => base = Some(low),
            _ => {}
        }
        at += (*block.get(at + 1)? as usize / 4).max(1);
    }
    Some(Sample { mhz: mhz?, performance: performance?, base: base? })
}

fn effective_ghz(before: Sample, now: Sample) -> Option<f64> {
    let time = now.base.wrapping_sub(before.base);
    if time == 0 {
        return None;
    }
    let percent = now.performance.wrapping_sub(before.performance) as f64 / f64::from(time);
    let ghz = f64::from(now.mhz) * percent / 100.0 / 1000.0;
    (ghz > 0.0 && ghz < 20.0).then_some(ghz)
}

impl Drop for CpuClock {
    fn drop(&mut self) {
        unsafe { PerfCloseQueryHandle(self.query) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An answer with the counters 16, 17, 24 and 25, laid out like the real one.
    fn answer(mhz: u32, performance: u64, base: u32) -> Vec<u32> {
        let mut words = vec![0; 12];
        words.extend([0, MULTIPLE_COUNTERS, 0, 0]);
        words.extend([24, 4, 16, FREQUENCY, PERFORMANCE, PERFORMANCE_BASE]);
        words.extend([4, 16, 7, 0]);
        words.extend([4, 16, mhz, 0]);
        words.extend([8, 16, performance as u32, (performance >> 32) as u32]);
        words.extend([4, 16, base, 0]);
        words
    }

    #[test]
    fn the_clock_is_the_growth_between_two_samples() {
        let before = parse(&answer(4300, (5 << 32) - 1000, u32::MAX - 99)).unwrap();
        // 200 steps of time later, also past the end of 32 bits, at 120 %.
        let now = parse(&answer(4300, (5 << 32) - 1000 + 200 * 120, 100)).unwrap();
        let ghz = effective_ghz(before, now).unwrap();
        assert!((ghz - 5.16).abs() < 1e-9, "{ghz}");
        assert_eq!(effective_ghz(now, now), None, "no time has passed");
    }

    #[test]
    fn a_damaged_answer_is_a_gap() {
        let good = answer(4300, 1, 1);
        assert!(parse(&good).is_some());
        for length in 0..good.len() - 1 {
            assert!(parse(&good[..length]).is_none(), "cut after {length} words");
        }
        let mut refused = good.clone();
        refused[12] = 5;
        assert!(parse(&refused).is_none());
    }

    /// Reads this PC's real counters; run by hand with --ignored.
    #[test]
    #[ignore]
    fn reads_a_plausible_clock() {
        let mut c = CpuClock::open().expect("counters");
        for _ in 0..3 {
            std::thread::sleep(std::time::Duration::from_millis(1000));
            c.update();
            eprintln!("cpu clock: {:?} GHz", c.ghz());
        }
        let ghz = c.ghz().expect("a reading");
        assert!((0.4..8.0).contains(&ghz), "{ghz}");
    }
}
