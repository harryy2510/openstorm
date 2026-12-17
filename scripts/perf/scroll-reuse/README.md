# Reading the viewport isolation artifact

The opening run compares [A](https://github.com/harryy2510/openstorm/commit/0955c401ab4ff67cc9bfe87458005a4f03621763)
with [B](https://github.com/harryy2510/openstorm/commit/294326bbce595180d01e0ad97c4cfcf3101b7e6d).
R and U launch the same B executable. U bypasses borrowing at the compatible
viewport filter. Both paths still refresh the viewport. The mounted test compares
row text, colors, line numbers and breakpoint quads after each action. Only
snapshot digests leave the runner.

Start with source.txt, builds.txt, pins.json and the source and GPUI patches.
Files 00 through 55 contain block, pair, trace mode, position and side in order.
Selection counts compatible overlapping rows bypassed and retained. The trace
has initial prepaints, then actual prepaints through each sample, then terminal
observations. Each records x, y, width, height, scale, first row and exclusive end.
A missed paint has no sample. Check failures.json for rejected slots.

In traced records, events lists launches (false) and accepted deliveries (true)
in order, separately in the gap and step. Palettes fingerprint the corresponding
paints by display row and ordered byte lengths and color bits. See the
[native lane indices](../native-scroll/README.md) for body and gutter. Requests
(0) partition into current hits (21), previous hits (22) and platform misses (3)
at gpui-pre 0.3.16 src/text_system/line_layout.rs:895-914. Hits can differ even
when platform work matches. Scale comes from src/window.rs:3751.

Read R-minus-U and R-minus-A separately, overall and at ordinals 0–499 and
500–999. Each block gives pairwise matches, first exclusions and the shared
intersection with both same-mode controls. States are control/candidate.
Same-mode deltas are second minus first. P99 uses nearest rank in D14 µs.
Median paired deltas use raw ns. Preparation excludes platform, paint excludes
raster. Off compares only elapsed. A repeated excess must exceed both absolute
same-mode median deltas in each block and order. Check reversals and empty
intersections before interpreting it. No observer correction, GPU inference,
product attribution or resolution of [#126](https://github.com/harryy2510/openstorm/pull/126#issuecomment-7798878775)
or [#115](https://github.com/harryy2510/openstorm/pull/115#issuecomment-7798878347) follows.
