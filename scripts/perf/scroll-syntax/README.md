# Syntax scroll isolation

The opening job compares [the original merge](https://github.com/harryy2510/openstorm/commit/34f33c3cb494039d8cb5540dfd20314e9075aac1)
with its first parent P and the pre-T112/T113 baseline H. Read the job summary
for the reviewed head, run and artifact. The original [#115 reversal](https://github.com/harryy2510/openstorm/pull/115#issuecomment-7798878347)
and [#126 geometry mismatch](https://github.com/harryy2510/openstorm/pull/126#issuecomment-7798878775)
remain open. The latter had 576 and 579 pixel heights.

Join context.json, pins.json, the source and GPUI patches, builds.txt and
fixture.sha256 to order.json by revision and slot. Slots name the block, mode,
pair and launch position. Each frames file binds the first highlight, ordered
D14 samples in ms, explicit miss count and trace digest to that process.
Use the ordinal's null elapsed time for a miss. Bounds list x, y, width, height
and scale. Raw native fields follow the T126 README. Details add triples of
count, elapsed ns and thread CPU ns for row CTLine, extraction, conversion
and attribution, then hashes for ordered row inputs, resolved runs, emitted glyphs, attributed runs and tab settings.
GPUI 0.3.16 Apple src/text_system.rs:567-710 applies a separate space width,
sets effective font sizes and restarts conversion on descending indices.
core-text 21.0.0 src/font.rs:345,405 supplies the PostScript name and point size.

Each comparison shows pair matches, then common equal work across all slots
in the block and mode. An ordinal may have several exclusions. Metrics use
M minus P, M minus H or second minus first. CPU and wall phases are exclusive.
Off compares only elapsed. summary.json requires both orders in both blocks
to beat the larger absolute same-build median delta for that contrast.
Empty common sets are inconclusive. Keep observer costs in the results.
These CPU observations cannot measure GPU time, infer cause or close a gate.
