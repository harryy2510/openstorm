---
name: perf
description: How to measure OpenStorm performance, record it in a PR and compare it against the SPEC budgets. Read before touching startup, the editor, rendering, indexing or search.
---

# Performance in OpenStorm

The budgets in SPEC.md are hard limits. The macOS CI runner is the judge; numbers from Linux cloud runs are only a hint.

## Measuring

- Micro: divan benchmarks in each crate's `benches/`, run with `cargo bench -p <crate>`.
- Whole app: `storm-perf` scripted sessions (from T8 on) write RSS, CPU and frame times as JSON.
- Baseline: `perf/baseline.json` on main. Update it only in a PR that explains why the numbers moved.

## Recording in a PR

Add a table: metric, budget, before, after, where measured. Say "Linux, indicative" or "macOS CI".

## Common traps

- Work on the main thread that grows with file or project size.
- Allocating per keystroke or per frame in hot paths.
- Caches without a bound or eviction.
- Background work that is not cancelled when the user moves on.
