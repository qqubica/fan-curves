Measure what a fan does against a control group: the temperature bends by itself after every load, and that is just when fans change their speed.

The preview needs to know how fast the fans of a channel cool the part. The obvious way is to compare the slope of the temperature before and after every change of speed: the load is the same as a moment ago, so the bend must be the fan. It was written that way first, and its numbers looked right. Its predictions were not. On the simulated PC, where the same day can be lived again with another curve, the promised share of the time off was wrong by 12 percentage points on average, and in the worst cases it promised 30 and 60 % for curves that never stop the fans.

Two things had been counted as the work of the fan:

- **The end of the load.** A fan starts because a load has warmed the part. Such a rise ends by itself half a minute later, with or without the fan. The stops are biased the same way, so taking the middle of starts and stops does not cancel it, although it seems to.
- **The other fans.** The case fans follow the same temperature as the CPU cooler and change at the same moments. Each channel got the credit for both.

What helped (`crates/fan-core/src/cooling.rs`):

- A **control group**: moments at which no fan changed. They show how much of a slope is left half a minute later without any help. One regression takes the slope before the change as an input beside the change of air.
- **All channels in one regression**, so each gets only its own share. When the fans of a channel hardly ever change alone, the few times that they do are special (nearly always the end of a load) and prove nothing. Then the effect counts as none, and the window marks its numbers as a guess.
- **Judge a fit by what it predicts, never by its numbers.** Several fits had parameters close to the true ones and predicted badly, because what matters is the ratio of cooling with and without the fan. `tests/preview.rs` lives a simulated day again with the changed curve and compares.

How good it is now, over ten changed curves on the simulated PC: the time off is wrong by 1 percentage point on average and by 6 at worst. The number of starts is wrong by 10 % on average, **and by up to 1.8 times in one kind of case**: when the new first step lies close to the temperature at which the part settles without its fans (58° for the simulated graphics card: 145 starts promised, 82 real). There a single degree decides, and no measurement is that good. The direction was right in every case.

Two reservations. The method was chosen with these same ten cases, and the simulated PC follows the model more closely than a real one does. The real PC has no such truth, only a check: a replay with unchanged settings should give what was recorded. For the week in December 2026 it gives 111 starts of the graphics card's fans a day and 31 % of the time off. The record has 91 and 33 %, and 125 orders to start: often the driver had not stopped the fans yet.
