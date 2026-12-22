/// Keeps one impossible reading away from the curves.
///
/// A sensor can return a single wild value: on 2026-12-15 the GPU core of this
/// project's PC read 36, 95, 37 °C in three ticks. The rolling average softens
/// that, but it still lifted the average over the first step of the curve and
/// started the fans. A reading that jumps by more than [`MAX_JUMP_C`] in one
/// tick is therefore held back until the next one confirms it. A real jump
/// passes one tick later, which no curve can feel.
#[derive(Debug, Clone, Default)]
pub struct SpikeGate {
    last: Option<f64>,
    doubt: Option<f64>,
}

/// More than any part of a PC warms or cools in one second. A CPU die moves by
/// 15–20 °C at once when a load lands.
pub const MAX_JUMP_C: f64 = 30.0;

/// Outside this range a value is a dead input or an error code, not a
/// temperature: boards report 0, 127 or -55 °C for a slot with no sensor, a bus
/// that answers nothing reads as -0.5, and a GPU says 0 while it wakes up.
const PLAUSIBLE_C: std::ops::RangeInclusive<f64> = 0.5..=125.0;

impl SpikeGate {
    /// The value to believe after this reading; None when there is none.
    pub fn accept(&mut self, reading: Option<f64>) -> Option<f64> {
        let Some(v) = reading.filter(|v| v.is_finite() && PLAUSIBLE_C.contains(v)) else {
            // A lost sensor is lost at once: the engine must release its fans.
            *self = Self::default();
            return None;
        };
        if let Some(last) = self.last {
            let confirmed = self.doubt.is_some_and(|d| (v - d).abs() <= MAX_JUMP_C);
            if (v - last).abs() > MAX_JUMP_C && !confirmed {
                self.doubt = Some(v);
                return self.last;
            }
        }
        self.doubt = None;
        self.last = Some(v);
        self.last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(values: &[f64]) -> Vec<f64> {
        let mut g = SpikeGate::default();
        values.iter().map(|v| g.accept(Some(*v)).unwrap()).collect()
    }

    #[test]
    fn a_lone_spike_is_dropped() {
        assert_eq!(run(&[36.0, 36.0, 95.0, 37.0, 37.0]), [36.0, 36.0, 36.0, 37.0, 37.0]);
    }

    #[test]
    fn a_real_jump_passes_one_tick_later() {
        assert_eq!(run(&[45.0, 84.0, 86.0, 87.0]), [45.0, 45.0, 86.0, 87.0]);
    }

    #[test]
    fn ordinary_steps_pass_at_once() {
        assert_eq!(run(&[45.0, 62.0, 80.0, 60.0]), [45.0, 62.0, 80.0, 60.0]);
    }

    #[test]
    fn the_first_reading_is_taken_as_it_is() {
        assert_eq!(run(&[90.0, 91.0]), [90.0, 91.0]);
    }

    #[test]
    fn a_lost_or_absurd_reading_is_no_reading() {
        let mut g = SpikeGate::default();
        assert_eq!(g.accept(Some(50.0)), Some(50.0));
        assert_eq!(g.accept(None), None);
        assert_eq!(g.accept(Some(f64::NAN)), None);
        for dead in [127.0, 0.0, -0.5, -55.0] {
            assert_eq!(g.accept(Some(dead)), None, "{dead}");
        }
        // After a gap the old value no longer counts.
        assert_eq!(g.accept(Some(95.0)), Some(95.0));
    }
}
