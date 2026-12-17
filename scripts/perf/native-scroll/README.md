# Native scroll evidence

This one-shot Mac PR job uses pinned worktrees A (0955c40), B (#126 tested merge
294326b) and C (#115 3e2cd92). Compare AB and AC independently. The same
release binary runs trace on and off at the normal canvas height. Off keeps
movement records and the original paint endpoint. It includes the cost of the
compiled hooks and does not replace the ordinary gate.

Read source.txt, pins.json, builds.txt and order.json first. Each slot has a
D14 .frames file and a reconciled .json with the terminal clamp. The per-step
native arrays are body then gutter. Each starts with seven inclusive triples
(count, elapsed ns, main thread CPU ns):

1. Layout request
2. Platform miss including lock
3. Inner layout holding the lock
4. Auxiliary tab-space line and width
5. Row CTLine creation through glyph run conversion
6. Paint batch including iteration and masking
7. Raster callback inside the atlas

The remaining counters are current hits, previous hits, glyph and emoji requests,
zero bounds, accepted sprites, clipped sprites, errors, platform bytes, shaped
runs and shaped glyphs. Raster misses stay inside paint. Overlap gives identical
and changed colors between consecutive paints, in the gap then during dispatch.
Check accepted deliveries in gap_jobs[1] and jobs[1]. The CPU envelope starts
at trace.begin inside dispatch and ends at trace.finish, including missed steps
through the next driver callback. residual_cpu excludes sync, rows and paint.
Wall time uses the unchanged D14 boundaries.

Each .comparison uses candidate minus A or second minus first. Indices within
each state pair match ordinal, geometry, overlap, observed color changes and
job counts. Unmatched indices are grouped by first mismatch. Off has no traced
geometry or cost inference. Median deltas give elapsed, CPU, residual CPU, then
body and gutter, each wall then CPU, each in the seven categories above with
direct child costs removed. No observer correction, GPU measurement, historical
reconstruction or gate verdict follows.

Pinned GPUI 0.3.16 sources are text_system/line_layout.rs:895-914,
window.rs:5639-5679,5731-5760 and scene.rs:220-252. Apple text_system.rs:567-710
builds a separate space on a paragraph style miss before the row
[CTLine](https://developer.apple.com/documentation/coretext/ctline) and runs.
