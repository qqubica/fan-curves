A CPU fan curve follows its assigned temperature sensor, which can differ substantially from the CPU's own temperature.

On 2026-09-23 the CPU cooler channel used CPU CCD1 at about 48 °C while Tctl/Tdie was about 63 °C. Its first nonzero curve step was 50 °C,
so the 0 % command was consistent with the selected sensor. Compare the assigned sensor, rolling average, curve step, and all fan speeds
before diagnosing an unchanging fan as a failed hardware backend.

In December 2026 the same channel followed the slot that other tools call "CPU". It read 37 to 56° for a week, 49° while Tctl was at
96°: the name comes from another maker's board, and here the slot is a cool sensor. Half of the steps of the curve have never come. **A
sensor's name is a claim; its values beside those of the CPU are the evidence.** The daemon now names the slots by the chip's own table,
and the checkup compares the channel's temperature with the CPU's.

Preserve an intentional sensor selection unless the user requests a different cooling policy: say it, offer the change, and leave the
choice to them.
