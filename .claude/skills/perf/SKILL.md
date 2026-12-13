---
name: perf
description: How to measure OpenStorm performance, record it in a PR and compare it against the SPEC budgets, plus the traps reviews have already caught. Read before touching startup, the editor, rendering, indexing or search.
---

# Performance in OpenStorm

The budgets in SPEC.md "Performance budgets" are hard limits, and any metric more than 5% worse than main fails. The macOS CI runner is the judge; numbers from Linux or cloud machines are only a hint and are labelled that way.

## Measuring

- Micro: a `harness = false` benchmark in the crate's `benches/` that builds its own input, runs several times and prints one JSON line with a `bench` name and median, as `crates/storm-buffer/benches/load.rs` does. Run with `cargo bench -p <crate>`. No benchmark framework dependency.
- Whole app: `storm-perf` scripted sessions (from T8 on) write RSS, CPU and frame times as JSON.
- Baseline: `perf/baseline.json` on main (from T9 on). Update it only in a PR that explains why the numbers moved.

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
