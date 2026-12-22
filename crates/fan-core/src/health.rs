/// Whether a fan does what it is told, judged from its own past.
///
/// A reading of 0 rpm has two meanings. The tachometer of the NCT6686D reads 0
/// below 293 rpm (one turn in 204.8 ms, 2048 ticks of its timer), so a slow
/// fan and a stopped one look the same, and time does not tell them apart:
/// "System Fan #1" of the PC that this was written on turns at 306 rpm when it
/// comes down to 20 %, and at about 285 when it comes up to it. It then reads 0
/// for hours and is perfectly well (docs/this-pc.md). So a zero proves
/// something only at a duty at which the fan has been seen turning well above
/// that limit.
#[derive(Debug, Clone, Default)]
pub struct FanHealth {
    /// The lowest duty at which this fan has been seen turning clearly.
    turns_at: Option<f64>,
    duty: f64,
    steady_since: Option<f64>,
    zero_since: Option<f64>,
    stuck: bool,
    /// Said once, until it has been seen turning again.
    told: bool,
}

/// Whether a speed is so far above the slowest one that the tachometer can
/// count (None = it reads any) that a 0 at the same duty means a standstill.
pub fn is_clear(rpm: f64, countable: Option<f64>) -> bool {
    rpm > countable.map_or(0.0, |c| c * 1.3)
}

/// Zero for this long at a duty where the fan is known to turn clearly.
pub const STUCK_SECONDS: f64 = 60.0;
/// A fan that slows down still reports a speed for a while. Only a duty that
/// has been steady this long says something about that duty.
const SETTLED_SECONDS: f64 = 20.0;

impl FanHealth {
    /// One reading: the duty we drive now (None = we do not drive the fan), its
    /// speed, and the slowest speed that the tachometer can count. Returns true
    /// while the fan is judged not to turn.
    pub fn step(&mut self, now: f64, duty: Option<f64>, rpm: Option<f64>, countable: Option<f64>) -> bool {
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
            if duty > 0.01 && is_clear(rpm, countable) && now - steady_since >= SETTLED_SECONDS {
                self.turns_at = Some(self.turns_at.map_or(duty, |d| d.min(duty)));
                self.told = false;
            }
            self.zero_since = None;
            self.stuck = false;
        } else if duty > 0.01 && self.turns_at.is_some_and(|d| duty >= d - 0.5) {
            let since = *self.zero_since.get_or_insert(now);
            self.stuck |= now - since >= STUCK_SECONDS;
        } else {
            self.zero_since = None;
            self.stuck = false;
        }
        self.duty = duty;
        self.stuck
    }

    /// Whether this standstill is news: true once, and again only after the
    /// fan has turned in between.
    pub fn is_news(&mut self) -> bool {
        self.stuck && !std::mem::replace(&mut self.told, true)
    }

    /// Whether it has stood still for a whole minute since the last push.
    pub fn wants_push(&self, now: f64) -> bool {
        self.stuck && self.zero_since.is_some_and(|t| now - t >= STUCK_SECONDS)
    }

    /// It got a push: start the minute again. It counts as standing still
    /// until it turns.
    pub fn pushed(&mut self) {
        self.zero_since = None;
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
            if h.step(t.into(), Some(duty), Some(rpm), Some(293.0)) && first.is_none() {
                first = Some(t);
            }
        }
        first
    }

    #[test]
    fn a_fan_near_the_tach_limit_is_not_a_fault() {
        // Recorded from "System Fan #1" at 20 %: flicker, and hours of zeros
        // after it came up from a lower duty.
        let mut h = FanHealth::default();
        let pattern = [296.0, 0.0, 0.0, 295.0, 293.0, 0.0, 0.0, 0.0, 0.0, 294.0];
        assert_eq!(run(&mut h, 0, 20.0, pattern.into_iter().cycle().take(900)), None);
        assert_eq!(run(&mut h, 900, 20.0, vec![306.0; 600]), None);
        assert_eq!(run(&mut h, 1500, 10.0, vec![0.0; 600]), None);
        assert_eq!(run(&mut h, 2100, 20.0, vec![0.0; 6000]), None);
        // At 40 % it does 640, and there a zero counts.
        assert_eq!(run(&mut h, 8100, 40.0, vec![640.0; 60]), None);
        assert_eq!(run(&mut h, 8160, 40.0, vec![0.0; 120]), Some(8220));
    }

    #[test]
    fn a_fan_that_does_not_start_is_found_after_a_minute() {
        let mut h = FanHealth::default();
        run(&mut h, 0, 20.0, vec![560.0; 30]);
        run(&mut h, 30, 0.0, vec![0.0; 100]); // stopped on purpose
        assert_eq!(run(&mut h, 130, 20.0, vec![0.0; 120]), Some(190));
    }

    #[test]
    fn a_duty_at_which_it_never_turned_proves_nothing() {
        let mut h = FanHealth::default();
        run(&mut h, 0, 20.0, vec![560.0; 30]);
        // 7 % may be below the tach limit: silence is not a fault.
        assert_eq!(run(&mut h, 30, 7.0, vec![0.0; 600]), None);
    }

    #[test]
    fn an_empty_header_is_never_a_fault() {
        let mut h = FanHealth::default();
        assert_eq!(run(&mut h, 0, 60.0, vec![0.0; 600]), None);
    }

    #[test]
    fn a_dead_fan_is_news_once_and_gets_a_push_every_minute() {
        let mut h = FanHealth::default();
        run(&mut h, 0, 20.0, vec![560.0; 30]);
        let (mut news, mut pushes, mut stuck) = (0, 0, 0);
        for t in 30..930 {
            stuck += u32::from(h.step(t.into(), Some(20.0), Some(0.0), Some(293.0)));
            news += u32::from(h.is_news());
            if h.wants_push(t.into()) {
                pushes += 1;
                h.pushed();
            }
        }
        assert_eq!((news, stuck), (1, 840), "it shows all the time and is said once");
        assert!((13..=15).contains(&pushes), "{pushes}");
        // The curve stops it and asks again: still the same dead fan.
        run(&mut h, 930, 0.0, vec![0.0; 100]);
        assert!(run(&mut h, 1030, 20.0, vec![0.0; 100]).is_some() && !h.is_news());
        // It turned in between: the next standstill is news.
        run(&mut h, 1130, 20.0, vec![560.0; 30]);
        assert!(run(&mut h, 1160, 20.0, vec![0.0; 100]).is_some() && h.is_news());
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
