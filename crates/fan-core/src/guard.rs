/// Heat guard: the fans of a part never idle while that part cooks.
///
/// A curve is only as good as the sensor it follows. On this project's own PC
/// the CPU cooler followed a board sensor named "CPU" that read 43 °C, and
/// fell, while the CPU itself stood at its 95 °C limit. The guard watches the
/// die, whatever the curve watches: when the die stays hot, the fans that cool
/// it run at least at a set speed until it has clearly cooled.
///
/// It is a floor, not a mode. It never slows a fan, and with the die below
/// the limit it does nothing at all.
#[derive(Debug, Clone, Default)]
pub struct HeatGuard {
    recent: Vec<(f64, f64)>, // (time, temp)
    hot_since: Option<f64>,
    cool_since: Option<f64>,
    on: bool,
}

/// The die jumps by 15 °C in half a second, so the guard judges a short mean.
const MEAN_SECONDS: f64 = 8.0;
/// It lets go this far below the limit, and only after this time.
const RELEASE_BELOW_C: f64 = 10.0;
const RELEASE_SECONDS: f64 = 45.0;

impl HeatGuard {
    pub fn active(&self) -> bool {
        self.on
    }

    /// `die` is the part's own temperature, None when it cannot be read.
    pub fn step(&mut self, now: f64, die: Option<f64>, limit_c: f64, seconds: f64) -> bool {
        self.recent.retain(|(t, _)| *t >= now - MEAN_SECONDS);
        if let Some(t) = die {
            self.recent.push((now, t));
        }
        // No reading for a while: nothing left to judge by. Counts as cool, so
        // that a vanished sensor cannot hold the fans up for ever.
        let mean = if self.recent.is_empty() {
            f64::NEG_INFINITY
        } else {
            self.recent.iter().map(|(_, t)| t).sum::<f64>() / self.recent.len() as f64
        };
        if mean >= limit_c {
            let since = *self.hot_since.get_or_insert(now);
            if now - since >= seconds {
                self.on = true;
            }
        } else {
            self.hot_since = None;
        }
        if mean < limit_c - RELEASE_BELOW_C {
            let since = *self.cool_since.get_or_insert(now);
            if now - since >= RELEASE_SECONDS {
                self.on = false;
            }
        } else {
            self.cool_since = None;
        }
        self.on
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(g: &mut HeatGuard, from: u32, secs: u32, temp: f64) -> Option<u32> {
        let mut first = None;
        for t in from..from + secs {
            if g.step(t.into(), Some(temp), 90.0, 15.0) && first.is_none() {
                first = Some(t);
            }
        }
        first
    }

    #[test]
    fn a_short_burst_does_nothing() {
        let mut g = HeatGuard::default();
        run(&mut g, 0, 30, 60.0);
        assert_eq!(run(&mut g, 30, 10, 96.0), None);
        assert_eq!(run(&mut g, 40, 60, 60.0), None);
    }

    #[test]
    fn a_die_that_stays_hot_trips_it_and_it_lets_go_only_when_clearly_cool() {
        let mut g = HeatGuard::default();
        run(&mut g, 0, 30, 60.0);
        let on = run(&mut g, 30, 60, 96.0).expect("trips");
        assert!((45..60).contains(&on), "on at {on}");
        // 84° is below the limit but not clearly: it stays.
        run(&mut g, 90, 300, 84.0);
        assert!(g.active());
        run(&mut g, 390, 40, 70.0);
        assert!(g.active(), "the release time is not over yet");
        run(&mut g, 430, 30, 70.0);
        assert!(!g.active());
    }

    #[test]
    fn a_vanished_sensor_does_not_hold_the_fans_for_ever() {
        let mut g = HeatGuard::default();
        run(&mut g, 0, 60, 96.0);
        assert!(g.active());
        for t in 60..130 {
            g.step(t.into(), None, 90.0, 15.0);
        }
        assert!(!g.active());
    }
}
