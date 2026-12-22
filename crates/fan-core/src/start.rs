/// Start help: a stopped fan that is asked for a low speed first gets a higher
/// one for a moment, so that it surely breaks away.
///
/// A fan needs more torque to start than to keep turning. On this project's
/// own PC one of four identical case fans failed to start at 20 % in 59 of 201
/// attempts in a week (its siblings: none), and then stood still until the
/// curve asked for 40 %. Nothing in a curve can fix that: the fan is fine at
/// 20 % once it turns.
#[derive(Debug, Clone)]
pub struct StartHelp {
    pub percent: f64,
    pub seconds: f64,

    /// None until the channel is first driven: whether the fan already turns
    /// is not known then, and a fan that turns needs no help.
    stopped: Option<bool>,
    until: Option<f64>,
}

impl Default for StartHelp {
    fn default() -> Self {
        Self { percent: 40.0, seconds: 3.0, stopped: None, until: None }
    }
}

impl StartHelp {
    pub fn helping(&self) -> bool {
        self.until.is_some()
    }

    /// `now` is monotonic time in seconds; `output` is what the rest of the
    /// chain wants to write.
    pub fn step(&mut self, now: f64, output: f64) -> f64 {
        if output <= 0.01 {
            self.stopped = Some(true);
            self.until = None;
            return output;
        }
        if self.stopped == Some(true) {
            self.until = Some(now + self.seconds);
        }
        self.stopped = Some(false);
        match self.until {
            Some(until) if now < until && output < self.percent => self.percent,
            _ => {
                self.until = None;
                output
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifts_a_start_and_then_lets_go() {
        let mut s = StartHelp::default();
        assert_eq!(s.step(0.0, 0.0), 0.0);
        assert_eq!(s.step(1.0, 7.0), 40.0);
        assert!(s.helping());
        assert_eq!(s.step(3.9, 20.0), 40.0);
        assert_eq!(s.step(4.0, 20.0), 20.0);
        assert!(!s.helping());
        assert_eq!(s.step(5.0, 20.0), 20.0, "no second help while it runs");
    }

    #[test]
    fn a_fan_that_may_already_turn_gets_no_help() {
        let mut s = StartHelp::default();
        assert_eq!(s.step(0.0, 20.0), 20.0);
    }

    #[test]
    fn a_start_above_the_help_level_is_left_alone() {
        let mut s = StartHelp::default();
        s.step(0.0, 0.0);
        assert_eq!(s.step(1.0, 65.0), 65.0);
        assert!(!s.helping());
    }

    #[test]
    fn a_stop_during_the_help_ends_it_and_arms_the_next() {
        let mut s = StartHelp::default();
        s.step(0.0, 0.0);
        s.step(1.0, 10.0);
        assert_eq!(s.step(2.0, 0.0), 0.0);
        assert_eq!(s.step(3.0, 10.0), 40.0);
    }
}
