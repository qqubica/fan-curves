/// Calm stops: a fan that had to start again soon after a stop keeps running
/// for a while before it may stop again.
///
/// Near the lowest step of a curve a fan can end up in a slow on/off cycle:
/// it cools the part below the step, stops, and the part warms up again. The
/// GPU fans of this project's PC did that about a hundred times a day. No
/// curve avoids it, because the fan IS needed then; it only has no reason to
/// stop. So a stop that did not last is taken as proof of that, and the next
/// one has to wait. If the rests stay short, the wait doubles; one long rest
/// clears it.
///
/// While it waits, the fan runs at the lowest speed that the curve has.
#[derive(Debug, Clone)]
pub struct CalmStops {
    /// A rest shorter than this counts as failed, and the first wait is this
    /// long.
    pub seconds: f64,

    running_since: Option<f64>,
    stopped_at: Option<f64>,
    /// How long it must run before the next stop; 0 = as the curve likes.
    wait: f64,
}

/// The longest wait: a fan that is needed for hours may try once an hour.
const LONGEST_SECONDS: f64 = 3600.0;

impl Default for CalmStops {
    fn default() -> Self {
        Self { seconds: 600.0, running_since: None, stopped_at: None, wait: 0.0 }
    }
}

impl CalmStops {
    /// `output` is what the curve wants to write now, `target` the level it
    /// glides to, and `lowest` the curve's lowest running speed. Returns the
    /// output, and how long a held stop still waits.
    pub fn step(&mut self, now: f64, output: f64, target: f64, lowest: f64) -> (f64, Option<f64>) {
        if output <= 0.01 && self.running_since.is_none() {
            return (output, None);
        }
        let since = match self.running_since {
            Some(t) => t,
            None => {
                self.running_since = Some(now);
                if let Some(stopped) = self.stopped_at {
                    self.wait = if now - stopped >= self.seconds {
                        0.0
                    } else {
                        (self.wait * 2.0).clamp(self.seconds, LONGEST_SECONDS.max(self.seconds))
                    };
                }
                now
            }
        };
        if target > 0.01 {
            return (output, None);
        }
        // The curve wants to stop.
        let left = self.wait - (now - since);
        if left > 0.0 && lowest > 0.01 {
            return (output.max(lowest), Some(left));
        }
        if output <= 0.01 {
            self.running_since = None;
            self.stopped_at = Some(now);
        }
        (output, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `secs` ticks on a curve whose lowest speed is 20 % and returns the
    /// last answer.
    fn run(c: &mut CalmStops, t: &mut f64, secs: u32, level: f64) -> (f64, Option<f64>) {
        let mut last = (0.0, None);
        for _ in 0..secs {
            last = c.step(*t, level, level, 20.0);
            *t += 1.0;
        }
        last
    }

    #[test]
    fn the_first_stop_is_free_and_a_long_rest_keeps_it_so() {
        let (mut c, mut t) = (CalmStops::default(), 0.0);
        run(&mut c, &mut t, 60, 20.0);
        assert_eq!(run(&mut c, &mut t, 5, 0.0), (0.0, None));
        run(&mut c, &mut t, 700, 0.0); // a rest that lasted
        run(&mut c, &mut t, 60, 20.0);
        assert_eq!(run(&mut c, &mut t, 1, 0.0), (0.0, None));
    }

    #[test]
    fn a_short_rest_makes_the_next_stop_wait_and_the_wait_grows() {
        let (mut c, mut t) = (CalmStops::default(), 0.0);
        run(&mut c, &mut t, 60, 20.0);
        run(&mut c, &mut t, 100, 0.0); // rested for 100 s only
        run(&mut c, &mut t, 60, 20.0);
        let (out, left) = c.step(t, 0.0, 0.0, 20.0);
        assert_eq!(out, 20.0, "it runs on at the lowest speed");
        assert_eq!(left, Some(540.0));
        t += 1.0;
        run(&mut c, &mut t, 538, 0.0);
        assert_eq!(c.step(t, 0.0, 0.0, 20.0).0, 20.0);
        t += 1.0;
        assert_eq!(run(&mut c, &mut t, 1, 0.0), (0.0, None), "the wait is over");
        run(&mut c, &mut t, 100, 0.0);
        run(&mut c, &mut t, 60, 20.0);
        assert_eq!(c.step(t, 0.0, 0.0, 20.0).1, Some(1140.0), "twenty minutes the second time");
    }

    #[test]
    fn a_loud_fan_still_glides_down_while_its_stop_waits() {
        let (mut c, mut t) = (CalmStops::default(), 0.0);
        run(&mut c, &mut t, 30, 20.0);
        run(&mut c, &mut t, 30, 0.0);
        assert_eq!(run(&mut c, &mut t, 30, 65.0), (65.0, None));
        // From 65 % straight to a stop: it slows as always, and waits at 20 %.
        assert_eq!(c.step(t, 57.0, 0.0, 20.0).0, 57.0);
        assert_eq!(c.step(t + 5.0, 17.0, 0.0, 20.0).0, 20.0);
    }
}
