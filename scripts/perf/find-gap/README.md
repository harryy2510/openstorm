# Original Find gap on #146

[Attempt 1](https://github.com/harryy2510/openstorm/actions/runs/50657954491/attempts/1)
supplied [one archive](https://github.com/harryy2510/openstorm/actions/runs/50657954491/artifacts/17379168691)
from the [Mac job](https://github.com/harryy2510/openstorm/actions/runs/50657954491/job/156314195178).
Its SHA-256 is `b26957de70765fd4ca8e6775f7b534586cbf5bb177594de968724d0261592284`.
The [artifact record](https://api.github.com/repos/harryy2510/openstorm/actions/artifacts/17379168691)
names head 94dbc80. The [tested merge](https://github.com/harryy2510/openstorm/commit/098da920abe247273a93496f36364711f60331ac)
has that head and [supplying main](https://github.com/harryy2510/openstorm/actions/runs/50656795175)
48ecfd0 as parents.

`original.txt` retains two report lines followed by their respective three
ordinary logs verbatim with member names. Each report line gives the name,
idle.role, idle.revision, idle.run_id, then the metric and three samples of
`find_in_files_first_ms` in original order. The [workflow](https://github.com/harryy2510/openstorm/blob/098da920abe247273a93496f36364711f60331ac/.github/workflows/ci.yml#L217-L232)
pairs perf-report.json (candidate, pr) with perf-main.json (baseline, main).
The [driver](https://github.com/harryy2510/openstorm/blob/098da920abe247273a93496f36364711f60331ac/crates/storm-perf/src/main.rs#L259-L269)
appends each round's sample. The suffix is its zero-based index. The file's
Git blob ID pins every field independently of the arithmetic checks.

## Accounting

The [candidate](https://github.com/harryy2510/openstorm/blob/098da920abe247273a93496f36364711f60331ac/crates/storm-search/src/find.rs#L296-L367)
and [baseline](https://github.com/harryy2510/openstorm/blob/48ecfd02a4c2f60f9d48399cd83dc5aeb702db2d/crates/storm-search/src/find.rs#L307-L350)
add each operation's duration to its own total and the joint open/read total.
[Logging](https://github.com/harryy2510/openstorm/blob/098da920abe247273a93496f36364711f60331ac/crates/storm-app/src/perf/search.rs#L125-L198)
takes [whole microseconds](https://doc.rust-lang.org/std/time/struct.Duration.html#method.as_micros)
once per total. Each omitted fraction is 0 through 999 ns. For displayed
joint minus open minus initial minus EOF equal to k µs, the three operation
fractions sum to 1000k plus the joint fraction in ns. This bounds the two
read fractions together after allowing 0 through 999 ns for open.

Both [candidate](https://github.com/harryy2510/openstorm/blob/098da920abe247273a93496f36364711f60331ac/crates/storm-search/src/find.rs#L637-L672)
and [baseline](https://github.com/harryy2510/openstorm/blob/48ecfd02a4c2f60f9d48399cd83dc5aeb702db2d/crates/storm-search/src/find.rs#L620-L659)
finish slice collection before the first file callback timestamps the hit.
With zero streams, the uninstrumented remainder is first hit less metadata,
joint open/read and slice. Outside reads is first hit less initial and EOF.
Each difference uses the candidate lower bound minus the baseline upper
bound and vice versa. Worker elapsed includes return after the callback.
CPU, overlap and operation peaks supply context only.

The agent-scripts summary prints all nine contrasts. Every outside interval
is positive. EOF and remainder change sign across pairs. No timing identifies
a file, scheduling decision or cause. Both #146 failures remain open.
