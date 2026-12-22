A tachometer that reads 0 may only be too slow to count; how the fan speeds up afterwards tells a standing fan from a slow one.

The NCT6686D counts one turn in at most 204.8 ms, so everything below 293 rpm reads 0. "System Fan #1" of this PC read 0 for 16.8 hours
of one recorded week at 20 %, in 37 stretches of up to 1.7 hours, while its three siblings read 322 to 344 all the time. That looked like
a fan that often fails to start, and a detector ("0 for a minute at a duty at which it has been seen turning") agreed.

The recording said otherwise once the right question was asked. After hours of zeros the duty rose from 20 % to 40 %, and the fan read
330, 384, 558, 627 rpm after 1.5, 3, 4.5 and 6 seconds (median of 51 cases). When it had read 306 before the step, it read 309, 394, 555,
628 (107 cases). A fan that stands still cannot do that: it was turning at about 285 all along.

- It settles at 306 when it comes down to 20 % and at about 285 when it comes up to it, a little under and a little over the limit.
- So a zero proves a standstill only at a duty at which the same fan has been seen turning **well above** the limit
  (`health::is_clear`, 1.3 times).
- The fans of the graphics card are different: their slowest speed is 1,400 rpm and NVML reads it, so a zero there is a standstill. In the
  same week 12 of 415 starts from a standstill at 10 % failed, and the fans stood for 15.9 hours until the curve asked for 21 %. A
  positive target is therefore never sent below the card's own minimum.
- Before you add a cure, look at what comes after the symptom. A start boost for this fan would have cured nothing, once a day, loudly.
