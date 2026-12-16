//! The CPU's effective clock through the Windows performance counters (PDH):
//! base frequency × "% Processor Performance", the same numbers Task
//! Manager's "Speed" comes from. `Win32_Processor.CurrentClockSpeed` and
//! `CallNtPowerInformation` report the base clock only on this CPU (4300 MHz
//! at any load), so they cannot show boost.
//!
//! Counter names are localized (this PC runs pl-PL), so the counters are
//! added by their English names with `PdhAddEnglishCounterW`. Reading them
//! needs no elevation.
#![cfg(windows)]

use std::ffi::c_void;

type Handle = *mut c_void;

#[repr(C)]
struct FmtCounterValue {
    c_status: u32,
    double_value: f64,
}

const PDH_FMT_DOUBLE: u32 = 0x0000_0200;
/// "% Processor Performance" goes above 100 under boost; do not cap it.
const PDH_FMT_NOCAP100: u32 = 0x0000_8000;

#[link(name = "pdh")]
unsafe extern "system" {
    fn PdhOpenQueryW(source: *const u16, user: usize, query: *mut Handle) -> u32;
    fn PdhAddEnglishCounterW(query: Handle, path: *const u16, user: usize, counter: *mut Handle) -> u32;
    fn PdhCollectQueryData(query: Handle) -> u32;
    fn PdhGetFormattedCounterValue(counter: Handle, format: u32, kind: *mut u32, value: *mut FmtCounterValue) -> u32;
    fn PdhCloseQuery(query: Handle) -> u32;
}

pub struct CpuClock {
    query: Handle,
    performance: Handle,
    frequency: Handle,
    ghz: Option<f64>,
}

// The query handle is used only by the daemon's engine thread.
unsafe impl Send for CpuClock {}

impl CpuClock {
    /// None when the counters do not exist (the history then has no CPU line).
    pub fn open() -> Option<Self> {
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let mut query = std::ptr::null_mut();
        if unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut query) } != 0 {
            return None;
        }
        let mut clock = Self { query, performance: std::ptr::null_mut(), frequency: std::ptr::null_mut(), ghz: None };
        let add = |path: &str, counter: &mut Handle| unsafe {
            PdhAddEnglishCounterW(query, wide(path).as_ptr(), 0, counter) == 0
        };
        if !add(r"\Processor Information(_Total)\% Processor Performance", &mut clock.performance)
            || !add(r"\Processor Information(_Total)\Processor Frequency", &mut clock.frequency)
        {
            return None; // Drop closes the query.
        }
        // The performance counter is a rate: this first sample is its base.
        unsafe { PdhCollectQueryData(query) };
        Some(clock)
    }

    /// Take one sample; call once per tick. A failed read leaves a gap.
    pub fn update(&mut self) {
        self.ghz = None;
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return;
        }
        let read = |counter: Handle| {
            let mut value = FmtCounterValue { c_status: u32::MAX, double_value: 0.0 };
            let ok = unsafe {
                PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE | PDH_FMT_NOCAP100, std::ptr::null_mut(), &mut value)
            } == 0;
            // c_status 0 is PDH_CSTATUS_VALID_DATA, 1 PDH_CSTATUS_NEW_DATA.
            (ok && value.c_status <= 1 && value.double_value.is_finite()).then_some(value.double_value)
        };
        if let (Some(percent), Some(mhz)) = (read(self.performance), read(self.frequency)) {
            let ghz = mhz * percent / 100.0 / 1000.0;
            self.ghz = (ghz > 0.0 && ghz < 20.0).then_some(ghz);
        }
    }

    pub fn ghz(&self) -> Option<f64> {
        self.ghz
    }
}

impl Drop for CpuClock {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.query) };
    }
}

#[cfg(test)]
mod tests {
    /// Reads this PC's real counters; run by hand with --ignored.
    #[test]
    #[ignore]
    fn reads_a_plausible_clock() {
        let mut c = super::CpuClock::open().expect("counters");
        for _ in 0..3 {
            std::thread::sleep(std::time::Duration::from_millis(1000));
            c.update();
            eprintln!("cpu clock: {:?} GHz", c.ghz());
        }
        let ghz = c.ghz().expect("a reading");
        assert!((0.4..8.0).contains(&ghz), "{ghz}");
    }
}
