/// Whether a fan does what it is told, judged from its own past.
///
/// A reading of 0 rpm has two meanings. The tachometer of the NCT6686D reads 0
/// below 293 rpm (one turn in 204.8 ms, 2048 ticks of its timer), so a slow
/// fan and a stopped one look the same. What tells them apart is time: a slow
/// fan near the limit shows a real number every few seconds, a stopped one
/// never does. So a fan counts as not turning when it has read 0 for a full
/// minute at a duty at which it has been seen turning before.
#[derive(Debug, Clone, Default)]
pub struct FanHealth {
    /// The lowest duty at which this fan has been seen turning.
    turns_at: Option<f64>,
    duty: f64,
    steady_since: Option<f64>,
    zero_since: Option<f64>,
    stuck: bool,
}

/// Zero for this long at a duty where the fan is known to turn.
pub const STUCK_SECONDS: f64 = 60.0;
/// A fan that slows down still reports a speed for a while. Only a duty that
/// has been steady this long says something about that duty.
const SETTLED_SECONDS: f64 = 20.0;

impl FanHealth {
    /// One reading: the duty we drive now (None = we do not drive the fan) and
    /// its speed. Returns true while the fan is judged not to turn.
    pub fn step(&mut self, now: f64, duty: Option<f64>, rpm: Option<f64>) -> bool {
        let (Some(duty), Some(rpm)) = (duty, rpm) else {
            self.steady_since = None;
            self.zero_since = None;
            self.stuck = false;
            return false;
        };
        if (duty - self.duty).abs() >= 0.5 {
            self.steady_since = None;
        }
        let steady_since = *self.steady_since.get_or_insert(now);
        if rpm > 0.0 {
            if duty > 0.01 && now - steady_since >= SETTLED_SECONDS {
                self.turns_at = Some(self.turns_at.map_or(duty, |d| d.min(duty)));
            }
            self.zero_since = None;
            self.stuck = false;
        } else if duty > 0.01 && self.turns_at.is_some_and(|d| duty >= d - 0.5) {
            let since = *self.zero_since.get_or_insert(now);
            self.stuck = now - since >= STUCK_SECONDS;
        } else {
            self.zero_since = None;
            self.stuck = false;
        }
        self.duty = duty;
        self.stuck
    }

    pub fn stuck(&self) -> bool {
        self.stuck
    }

    /// Start the minute again (after a push).
    pub fn give_time(&mut self) {
        self.zero_since = None;
        self.stuck = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Steady 1 Hz readings; returns the first time it was judged stuck.
    fn run(h: &mut FanHealth, from: u32, duty: f64, rpms: impl IntoIterator<Item = f64>) -> Option<u32> {
        let mut first = None;
        for (i, rpm) in rpms.into_iter().enumerate() {
            let t = from + i as u32;
            if h.step(t.into(), Some(duty), Some(rpm)) && first.is_none() {
                first = Some(t);
            }
        }
        first
    }

    #[test]
    fn flicker_at_the_tach_limit_is_not_a_fault() {
        // Recorded pattern of "System Fan #1" at 20 %.
        let mut h = FanHealth::default();
        let pattern = [296.0, 0.0, 0.0, 295.0, 293.0, 0.0, 0.0, 0.0, 0.0, 294.0];
        assert_eq!(run(&mut h, 0, 20.0, pattern.into_iter().cycle().take(900)), None);
    }

    #[test]
    fn a_fan_that_does_not_start_is_found_after_a_minute() {
        let mut h = FanHealth::default();
        run(&mut h, 0, 20.0, vec![305.0; 30]);
        run(&mut h, 30, 0.0, vec![0.0; 100]); // stopped on purpose
        assert_eq!(run(&mut h, 130, 20.0, vec![0.0; 120]), Some(190));
    }

    #[test]
    fn a_duty_at_which_it_never_turned_proves_nothing() {
        let mut h = FanHealth::default();
        run(&mut h, 0, 20.0, vec![305.0; 30]);
        // 7 % may be below the tach limit: silence is not a fault.
        assert_eq!(run(&mut h, 30, 7.0, vec![0.0; 600]), None);
    }

    #[test]
    fn an_empty_header_is_never_a_fault() {
        let mut h = FanHealth::default();
        assert_eq!(run(&mut h, 0, 60.0, vec![0.0; 600]), None);
    }

    #[test]
    fn coasting_down_teaches_nothing() {
        let mut h = FanHealth::default();
        run(&mut h, 0, 40.0, vec![700.0; 30]);
        // The duty falls to 10 % and the fan still reports while it slows.
        run(&mut h, 30, 10.0, [500.0, 440.0, 390.0, 340.0, 300.0]);
        assert_eq!(run(&mut h, 35, 10.0, vec![0.0; 300]), None);
    }
}
