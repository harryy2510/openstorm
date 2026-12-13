---
name: perf
description: How to measure OpenStorm performance, record it in a PR and compare it against the SPEC budgets, plus the traps reviews have already caught. Read before touching startup, the editor, rendering, indexing or search.
---

# Performance in OpenStorm

The budgets in SPEC.md "Performance budgets" are hard limits, and any metric more than 5% worse than main fails. The macOS CI runner is the judge; numbers from Linux or cloud machines are only a hint and are labelled that way.

## Measuring

- Micro: a `harness = false` benchmark in the crate's `benches/` that builds its own input, runs several times and prints one JSON line with a `bench` name and median, as `crates/storm-buffer/benches/load.rs` does. Run with `cargo bench -p <crate>`. No benchmark framework dependency.
- Whole app: `storm-perf` (D14). Build both binaries, then run and compare:
  ```
  cargo build --locked --release --bin openstorm --bin storm-perf
  target/release/storm-perf run --app target/release/openstorm [--runs 3] [--idle-secs 60] [--work target/perf] [--out perf-report.json]
  target/release/storm-perf compare --report perf-report.json [--baseline perf/baseline.json] [--summary summary.md]
  ```
  `compare` exits 1 on a budget breach or a regression, 2 on a usage or file error. The app's stderr for each session is in `<work>/<session>.log`. On a Linux server with no display, wrap `run` in `xvfb-run -a`; the numbers then come from software rendering.
- Metrics, budgets and noise floors live in `METRICS` in `crates/storm-perf/src/lib.rs`, one row per SPEC budget the harness measures. A new SPEC budget gets a row there and a session in `crates/storm-app/src/perf.rs`.
- The app side: `OPENSTORM_PERF=startup|open|type|scroll` runs one session and prints `openstorm-perf {json}` lines on stdout. The editor's paint probe (`Editor::set_paint_probe`) reports every painted frame and whether it had syntax colors; it costs nothing when unset.
- CI: the macOS job runs the gate after the release build and uploads `perf-report` (the JSON and the session logs). The table is in the job summary.
- Baseline: `perf/baseline.json` on main, copied from a macOS CI `perf-report.json`. Update it only in a PR that explains why the numbers moved.

Known numbers (Linux, indicative): loading a 100 MB file takes about 66 to 93 ms (storm-buffer bench, 2026-12-13).

## Recording in a PR

Add a table under "Budget impact": metric, budget, before, after, where measured ("Linux, indicative" or "macOS CI"). Before the harness exists, say which budgets the change could move and why it does not.

## Traps reviews have caught

- **Cost per frame that grows with line length.** GPUI's `shape_line` and layout cache hash, shape and walk the whole string every frame, even the parts off screen. A 5 MB minified line then costs a 5 MB copy, hash and glyph walk per frame and about 120 MB of cached glyphs. Clip every line to the visible columns plus one before shaping (PR #4).
- **Unbounded history.** An undo stack with no cap keeps every keystroke and a full copy of every large delete. Cap by count and bytes (retro review of T2).
- **Main-thread IO.** Blocking save, load or font registration on the main thread. Load and save run on the background executor; anything at startup is measured against the 300 ms cold start.
- **Work repeated every render** that only changes with settings, such as font metrics. Cache it and recompute on change.
- **Allocating per keystroke or per frame** in hot paths, and caches without a bound or eviction.
- **Background work that is not cancelled** when the cursor or file moves on.
- **Timers or polling** that keep an idle window above 0.5% CPU.

## Buffer snapshots and history

- `Buffer::snapshot` (`crates/storm-buffer/src/lib.rs:240`) clones the rope root and captures a version before the background save. Ropey 1.6.1 documents constant-time, thread-safe cloning in `src/rope.rs:67-76`. Mark the captured version saved after the rename succeeds.
- `Buffer::record` (`crates/storm-buffer/src/lib.rs:346`) checks the history cap before copying edit text and uses `Rope::from(slice)` to share retained deleted text. Ropey 1.6.1 implements that conversion in logarithmic time (`src/rope.rs:1849-1889`). Undo rebuilds the seams using logarithmic `split_off` and `append` (`src/rope.rs:551-564`).
