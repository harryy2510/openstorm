# T128 paired Find opens

Open only the independently reviewed task branch as a PR. Its first opening
starts one hosted Mac job. The ordinary CI workflows, binaries and D15 are
independent. Missing commits, anchors, checksums or observations stop the job.
The first pair has different stage clocks. Only the second pair has matching
search source. Neither pair reproduces an old run or clears #115.

Read source.txt, pins.txt, the recorded patches, lock and executable digests,
then order.json and the numbered slot JSON files. All slots use the original
dc07029 harness and a shared generated fixture. The app supplies its own
worker, cancellation and stage clocks. Identification uses Component numbers
from the serial unmasked snapshot. With probes on, require them again at each
actual open. Off keeps the conditional branch but skips per-open recording
and clocks. The controls retain worker and first-hit times in both modes.

[File::open](https://doc.rust-lang.org/std/fs/struct.File.html#method.open)
returns the same result to the original closure, including errors. In
storm-search/src/find.rs the calls are at dc07029:533 and 34f33c3:568.
The T113 observer at 295 keeps the original unrounded outer cost. In the
raw rows -1 means no T113 reading or an invalid clock, as indicated by the
column. CPU reads surround the inner elapsed endpoints and include their
overhead. The outer cost includes both CPU reads and buffering. Never add
these nested intervals or subtract overhead from a report.

XNU [flavor 15](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/sys/proc_info.h#L766)
uses the worker's 64-bit thread ID. The [kernel conversion](https://github.com/apple-oss-distributions/xnu/blob/main/osfmk/kern/bsd_kern.c#L1155-L1156)
expresses whole microseconds in ns. Preserve zero deltas. The reported
uptime resolution is nominal. It does not bound read latency or error.
A nonzero clock or open error invalidates comparison but remains in the
slot record. Only numeric observations leave the runner, alongside source
provenance and patches.

In each matched JSON, compare B minus A at the same ordinal and file in
AB and BA against the larger absolute AA or BB difference. A recurring
excess is a descriptive observation across those two orders only. Neither
CPU nor elapsed time identifies a syscall cause.
