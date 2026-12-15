---
name: perf
description: How to measure OpenStorm performance, record it in a PR and compare it against the SPEC budgets, plus the traps reviews have already caught. Read before touching startup, the editor, rendering, indexing or search.
---

# Performance in OpenStorm

The budgets in SPEC.md "Performance budgets" are hard limits, and any metric more than 5% worse than main fails. The macOS CI runner is the judge; numbers from Linux or cloud machines are only a hint and are labelled that way.

## Measuring

- `storm-perf large --app target/release/openstorm --out perf-large.json --budgets show` measures eight sessions on macOS CI. Inspect each `session.samples_us`, `missed`, `p99_ms` and `frames_over_budget`. The reference run uses `--budgets gate` (D23). GPUI 0.3.16 `src/window.rs:3302,6503` schedules frame callbacks and dispatches keys. A handled key alone cannot prove an insertion. Capture the probe and view in the editor frame (`crates/storm-editor/src/editor.rs:2402`), then check the attempt and movement in `crates/storm-app/src/perf/large.rs:80`. Use `Run::wait_for_with` through `end` and strict deserialization (`crates/storm-perf/src/large.rs:100`). Require `result.is_object()` before decoding a named result. Serde JSON 1.0.157 accepts positional arrays for structs (`src/value/mod.rs:375`, `src/value/de.rs:482-496`). The ordinary `samples_ms` helper skips malformed values.

- For idle CPU, inspect `idle` in `perf-report.json` (candidate) and `perf-main.json` (baseline). Each carries the built revision and the workflow run that supplied its binary. On a PR the candidate revision is the checked-out merge commit. The baseline revision and run ID come from the same API response in `.github/workflows/ci.yml:150`. A self-comparison uses the same revision and run ID on both sides. `crates/storm-perf/src/idle.rs:28` checks the role, source and raw measurements. Divide `process_cpu_seconds` by `sample_seconds` and multiply by 100 for the gated percent. `elapsed_seconds` includes the final process query and is diagnostic only. The existing `always()` upload keeps both reports on a failed comparison.

- `storm-perf tools --app target/release/openstorm --out perf-tools.json --budgets show` runs the Git and Run workload on the macOS CI VM. Git and Node must be on PATH. The reference run defaults to `gate`. The paired comparison stays separate. `crates/storm-perf/src/tool_workload.rs:65` waits for the first highlighted frame before writing 128 files and changing the tracked diff. The Node fixture respects stdout backpressure. `crates/storm-app/src/perf/tool_workload.rs:53` prepares the two views and `:111` checks the refreshed text and process shutdown outside the frame samples. Inspect typing and scroll p99, missed frames and late scroll frames in the report. The headless test in `crates/storm-app/src/run_panel.rs:464` covers the second window and watcher release.

- Micro: a `harness = false` benchmark in the crate's `benches/` that builds its own input, runs several times and prints one JSON line with a `bench` name and median, as `crates/storm-buffer/benches/load.rs` does. Run with `cargo bench -p <crate>`. No benchmark framework dependency.
- Whole app: `storm-perf` (D14, D15). Build both binaries, then run and compare:
  ```
  cargo build --locked --release --bin openstorm --bin storm-perf
  target/release/storm-perf run --app target/release/openstorm [--base <main's openstorm> --base-out perf-main.json] [--app-env KEY=VALUE] [--runs 3] [--launches 3] [--idle-secs 60] [--work target/perf] [--out perf-report.json]
  target/release/storm-perf compare --report perf-report.json [--baseline perf-main.json] [--budgets gate|show] [--summary summary.md]
  ```
  With `--base`, both apps are measured in the same run, in rounds that alternate which goes first, after one warm-up launch each that is thrown away (the first launch on a fresh VM pays for a cold disk cache, about 2 s). Each round has `--launches` cold starts and opens, one typing and one scroll session. Startup and open samples alternate binary order for each adjacent pair. The idle CPU and memory measurements run after the timed rounds. For startup and open, an increase past 5% and the metric floor also has to repeat across enough pairs to pass a one-sided sign test (12 of 15 pairs in CI); frame samples are pooled over the rounds and counts are the mean per session. `--budgets show` (the CI VM) shows budget breaches without failing on them; `gate` (the default, for the reference MacBook) fails on them. `compare` exits 1 on a failure, 2 on a usage or file error.
- Injected slowdown: `--app-env OPENSTORM_PERF_DELAY_US=3000` adds 3 ms of main-thread work to every timed frame of `--app` only. CI's self-check uses it to prove the gate fails a slowdown when there is no main to compare against.
- Reference run on the MacBook (milestones, and PRs that could move a budget): download the head's `macos-binaries` artifact, `chmod +x` both, then `storm-perf run --app ./openstorm --out ref.json` and `storm-perf compare --report ref.json` (budgets gated). M4 Max numbers, 5751a9a, 2026-12-14: cold start 177 ms, open 173 ms, keystroke p99 5.2 ms, no dropped scroll frames, 78 MB. The app's stderr for each session is in `<work>/<session>.log`. On a Linux server with no display, wrap `run` in `xvfb-run -a`; the numbers then come from software rendering.
- M1 search sessions run 100 Search Everywhere queries and one Find in Files query per round against the same 50,000-file project. `--search-cache <dir>` shares the generated fixture and `--search-only` skips editor sessions. The runner alternates app order and reports search p50, search p99, and first text match. A rise must exceed 5%, the metric floor and the main app's slowest session in every PR session. A baseline binary predating T29 has no search rows; the new binary still must produce them. CI validates this gate with `--app-env OPENSTORM_PERF_SEARCH_DELAY_US=50000` and a second run of the same binary as its control.
- Metrics, budgets and noise floors live in `METRICS` in `crates/storm-perf/src/lib.rs`, one row per SPEC budget the harness measures. A new SPEC budget gets a row there and a session in `crates/storm-app/src/perf.rs`.
- M2 analysis sessions use a generated 5,000-file TypeScript project. They time the cold Oxc index and the incremental pass over one changed file after the save. `--analysis-only` runs without a display and uses the same side-by-side comparison as the full run. CI uses `OPENSTORM_PERF_ANALYSIS_DELAY_US=50000` to verify that the save metric catches a planted regression.
- The app side: `OPENSTORM_PERF=startup|open|type|scroll` runs one session and prints `openstorm-perf {json}` lines on stdout. The editor's paint probe (`Editor::set_paint_probe`) reports every painted frame and whether it had syntax colors; it costs nothing when unset.
- CI (D15): on a PR, the macOS job downloads `macos-binaries` from main's last successful CI push run (kept 30 days), runs both side by side (`--runs 3 --launches 5 --idle-secs 30`, about 5 minutes) and gates with `--budgets show`. With no such artifact it compares the PR with itself and runs the injected-slowdown self-check, which must fail. It uploads `perf-report` (`perf-*.json` and the session logs) and `macos-binaries`. The table is in the job summary. The free runner is an M1 VM with no GPU acceleration, about 3.5 times slower to start than an M4 Max, and run-to-run spread is large (cold start 199 to 653 ms between runs on the same commit), so a stored baseline from another run is not comparable; there is no `perf/baseline.json`. A/A on the VM (the same binary twice, 3 rounds): dropped scroll frames 13 vs 16.33 per session, keystroke p50 1.95 vs 2.18 ms, idle CPU 0.30 vs 0.37%; a second A/A moved scroll p50 4.98 to 5.34 ms (+7.2%) and keystroke p50 -14.2% in one job. The noise floors, the count test and the per-session frame test (every PR session worse than main's worst by the 5% and the floor) are set from those.

Known numbers (Linux, indicative): loading a 100 MB file takes about 66 to 93 ms (storm-buffer bench, 2026-12-13).

## Five-project session (T45, T65)

When a PR changes project activation, analysis indexing, the language server lifecycle or the project fixture, the Mac CI job runs `storm-perf projects --app <bundle>/Contents/MacOS/openstorm --out perf-projects.json --budgets show` after the paired measurements. The app resolves the packaged TypeScript server in `crates/storm-app/src/language.rs:28`. For an unpackaged app, provide `--typescript <native-tsc>`.

The fixture opens five 5,000-file projects and measures app RSS after each open. After the five-minute grace period it expects one server. It samples focused CPU, switches focus, sends a simulated memory warning, reopens the first project and samples inactive CPU. Each CPU sample lasts 60 seconds by default. A focus change invalidates the sample. The harness requires distinct replacement servers after pressure and reopening, and no tracked servers after the last window closes while the app stays alive. Counts, focus and timeouts are enforced in both modes.

`crates/storm-app/src/perf/projects.rs:56` reports the PID from the project’s own LSP session. `crates/storm-perf/src/projects.rs:41` checks the process table for direct children and all previously reported PIDs, including reparented servers. The app acknowledges the final cleanup measurement before it exits. `gpui-pre` 0.3.16 exposes live window handles in `src/app.rs:1714`, typed handles in `src/window.rs:8505` and activation subscriptions in `src/app/context.rs:410`. Only the fixture requests explicit quit (`src/app.rs:2358`).

Read `perf-projects.json` and `projects.log` in the `perf-report` artifact alongside the same revision’s paired startup, typing, scroll, index and search report. The reference Mac uses `--budgets gate` for focused idle CPU below 0.5%, empty window RSS below 150 MiB and each project increment below 60 MiB. Inspect inactive CPU against SPEC’s approximate zero target. The Linux pinned-adapter step must run `js_debug_ui_closing_a_project_reaps_its_tools` twice within the test, with a live terminal shell, Run session, Node target and adapter.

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

## Active window scroll and search

- Ropey 1.6.1 `src/rope.rs:731-746,1064` permits a one-past-end line for byte offsets. Bound the visible byte range before using `lines_at`. Its iterator walks the entire line (`src/iter.rs:1219-1233`), so keep indexed access for very long lines.
- grep-searcher 0.1.18 `src/searcher/mod.rs:819-846` can search a short byte slice directly. Restrict this to complete inputs within the file size limit and the binary scan prefix (`src/searcher/glue.rs:117-127`, `src/line_buffer.rs:6`). Stream a short read together with the unread tail.
- For syntax margins, use Ropey 1.6.1 indexed line boundaries (`src/rope.rs:638-655,731-746`). At a byte ceiling use the start of its row. At a positive floor use the row after the byte just before it. This keeps complete rows even inside UTF-8 and CRLF (`str_indices` 0.4.4 `src/lines_crlf.rs:33-41`). `byte_to_char` alone rounds down inside a scalar (`src/rope.rs:619-636`).
- To reveal a distant caret, seek with `RopeSlice::chars_at` and walk backwards with `reversed()` (Ropey 1.6.1 `src/slice.rs:781-792`, `src/iter.rs:425-442`). Track the earliest fitting suffix for each possible tab stop. If all allow the requested scroll, skip the prefix index (`crates/storm-editor/src/editor/horizontal.rs:397-445`).
- For disjoint same-row keystrokes, keep the worker's prefix checkpoints immutable. Track unchanged ranges and edited blocks in an AVL tree. Each range adds its width modulo the tab stop or resets the phase after a tab. Apply deltas in delivery order and measure dirty blocks only on the final rope (`crates/storm-editor/src/editor/horizontal.rs:17-252,294-331`). Map intact rows first. A complete row deletion can move an intact suffix onto the old first key (`crates/storm-editor/src/editor/rows.rs:42-61`).
