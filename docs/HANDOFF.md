# Handoff

Written 2026-12-13. Delivery moved from hourly Claude Code cloud runs to one continuous orchestrator, the OpenStorm agent on agentes.chat (D5). The orchestrator updates "State" when it changes materially: a milestone closes, a task is blocked, or main breaks.

## Start here

1. **Tools.** `git`, bash 4.4 or newer, `jq`, and `gh` signed in as the owner account with push access. Builds and tests run only in GitHub Actions.
2. **Read** CLAUDE.md, this file, `.claude/skills/delivery/SKILL.md`, TASKS.md and SPEC.md.
3. **Resume** open PRs and active worktrees before assigning new work. Follow CLAUDE.md (D20). The `agent-scripts` CI job verifies the gate. There is no local test or lock step.

## State

- **T217 blocked.** Keep [#254](https://github.com/harryy2510/openstorm/pull/254#issuecomment-7930097692) open at `8502770` with its branch, worktree, tests and checks intact. Two fix rounds left the same scroll regression unexplained. [Round one](https://github.com/harryy2510/openstorm/pull/254#issuecomment-7929796082) traced 18 of 19 excess late paints to the first pair. The mean rose from 1.67 to 8.00 per session. [Round two](https://github.com/harryy2510/openstorm/pull/254#issuecomment-7930047654) found that merge `0eb5e14` and supplying main `4287d54` had identical release instructions, but the timed baseline was older (`c17f344`). The [blocking review](https://github.com/harryy2510/openstorm/pull/254#issuecomment-7929917662) still requires matched evidence identifying the cause and recovery under the unchanged paired scroll check.

- **T212 blocked.** Keep [#248](https://github.com/harryy2510/openstorm/pull/248#issuecomment-7926498399) open after four fix rounds. Preserve its branch, worktree and tests. No fifth round. [Review](https://github.com/harryy2510/openstorm/pull/248#issuecomment-7926462525) confirmed all seven earlier fixes. The test-only [scanner](https://github.com/harryy2510/openstorm/blob/5aac2a6f3e1c17f801807bcece050da019ac965f/crates/storm-run/src/session/wrapper.rs#L152-L175) misses the attached group in `render(preview/v2).draw` and stops at its slash. [Selection](https://github.com/harryy2510/openstorm/blob/5aac2a6f3e1c17f801807bcece050da019ac965f/crates/storm-run/src/session/wrapper.rs#L226-L235) returns `None` with the HTTPS wrapper closed and `Bare` without the close. For this name and a nested async variant, `run_wrapper_choice` must require the exact borrowed `https://example.org/start.mjs` and `a)b.mjs` with a close and reject the unclosed HTTPS frame. Retain the separator and literal path controls. T214 still requires T212.

- **T201 blocked.** Keep [#237](https://github.com/harryy2510/openstorm/pull/237#issuecomment-7922063156) open after four fix rounds. Preserve its branch, worktree and tests. Keep the [parser](https://github.com/harryy2510/openstorm/blob/3fb21ff92bfbc25a59fc0654e77e112cc8e15ca3/crates/storm-run/src/session/frame.rs#L48-L95) test-only. [Review](https://github.com/harryy2510/openstorm/pull/237#issuecomment-7922017166) confirmed both original URL fixes and identified two remaining cases. For `at render (preview/v2).draw (https://example.org/start.mjs:2:9`, `run_frame_bounds` must expect `None`. For `at render (preview/v2).draw (a)b.mjs:2:9)`, `run_frame_syntax` must expect exactly `a)b.mjs`, a true frame flag and (1, 8). T203 still requires T201.

- **T200 blocked.** Keep [#229](https://github.com/harryy2510/openstorm/pull/229#issuecomment-7919265020) open after four fix rounds. Preserve its branch, worktree and tests. [Linux formatting](https://github.com/harryy2510/openstorm/actions/runs/50847139736/attempts/1) passed at `19c4305`. [Review](https://github.com/harryy2510/openstorm/pull/229#issuecomment-7919222735) found that [Run](https://github.com/harryy2510/openstorm/blob/19c4305e9817da86dd3c63a70f3a36c58cbfa524/crates/storm-run/src/session.rs#L252-L265) treats [V8's anonymous async prefix](https://github.com/nodejs/node/blob/v22.14.0/deps/v8/src/objects/call-site-info.cc#L768-L800) as part of a relative path and can open the wrong file. In follow-up work, give `run_esm_location` matching decoys under cwd. Require `at async file:///project/main.mjs:2:9` to resolve to the canonical module at line 2, column 9 and reject `at async https://example.org/start.mjs:2:9`. Keep plain paths literal. T66 still requires T200.

- **T133 blocked.** Keep [#146](https://github.com/harryy2510/openstorm/pull/146#issuecomment-7891653813) open after two failed attempts at [94dbc80](https://github.com/harryy2510/openstorm/tree/94dbc80ae5c38c98e571e0a869420678de6b9373). [Review](https://github.com/harryy2510/openstorm/pull/146#issuecomment-7891419691) confirmed the observer fix. The [original scroll runs](https://github.com/harryy2510/openstorm/actions/runs/50585414124/artifacts/17351290458) lack matched viewport, row work and highlight delivery to explain 20 late paints in round three against four on main. The [six Find logs](https://github.com/harryy2510/openstorm/actions/runs/50657954491/artifacts/17379168691) show first hits of 127.680, 94.250 and 148.079 ms on merge `098da92` against 60.017, 64.130 and 84.175 ms on main `48ecfd0`. All six searched 2,501 files and read 114,494 bytes with no skips, streams or extra read attempts. Both causes remain open. Preserve the branch, worktree, tests, evidence and thresholds. T66 still requires T133.

- **T148 blocked.** [PR #166](https://github.com/harryy2510/openstorm/pull/166#issuecomment-7885219474) reached four rounds at [b75f940](https://github.com/harryy2510/openstorm/tree/b75f9400a29b475cee82e162362546b710826253). [Review](https://github.com/harryy2510/openstorm/pull/166#issuecomment-7885204931) confirmed six fixes. A tied CPU counter can still mask an impossible jump in the other counter. The callback and visit schedule can also claim the same rounding time. Keep #166 open with its branch, worktree and tests intact. Start T151's observer, T152's clock checks and T153's record checks independently. T154 must prove the full offline contract. T150 waits for T154, T147 (#165) and T149 (#164).

- **T136 blocked.** [PR #152](https://github.com/harryy2510/openstorm/pull/152#issuecomment-7881850919) reached four rounds at [7cea859](https://github.com/harryy2510/openstorm/tree/7cea859f1d6340afa17274ff2e6f9cd525e90d1b). [Review](https://github.com/harryy2510/openstorm/pull/152#issuecomment-7881841277) confirmed six fixes. The journal still accepts cancellation during immutable row preparation and replay can shift delivery across preparation undetected. Keep #152 open with its branch, worktree and tests intact. T140 checks phase order and duration-independent identity alongside T141's report controls. T142 must prove the full offline contract before T139 can capture.

- **T142 blocked.** Keep [#159](https://github.com/harryy2510/openstorm/pull/159#issuecomment-7891748076) open at [e1a4b7a](https://github.com/harryy2510/openstorm/tree/e1a4b7a6f7e36e402f7d93de5ce05146984bb1d4) after failed attempts [2](https://github.com/harryy2510/openstorm/pull/159#issuecomment-7891193077) and [3](https://github.com/harryy2510/openstorm/pull/159#issuecomment-7891718015). In the closest [original Mac pair](https://github.com/harryy2510/openstorm/actions/runs/50600457526/artifacts/17355528073), Find first hit rose from 44.297 to 61.934 ms and file opens from 30.559 to 42.632 ms for the same 2,501 opens. Current green CI leaves the cause open. Preserve the branch, worktree, tests, evidence and thresholds. Compare the preceding editor workload with search alone under matched controls in a separate investigation. T139 still requires T142 and T158.

- **Main 0c5aba7.** [macOS CI](https://github.com/harryy2510/openstorm/actions/runs/50541310164/job/155949644818) timed out after eight seconds in `dropping_the_session_releases_the_reader`. The HUP trap test passed. The log does not locate the stall. Unix session close now wakes the poller through socket EOF as well as the shutdown message. The opening worker detaches the reader, and child exit keeps the PID reserved until the PTY reaps it. Confirm recovery on main before resuming the queue.

- **Main 57d1727.** [Linux CI](https://github.com/harryy2510/openstorm/actions/runs/49967382377/job/154017041615) failed at launch in `run_path_cleanup` with `Text file busy`. The Run PATH tests now link the npm wrapper and all three Node interpreters to checked-in scripts. `run_path_uses_checked_in_executables` checks their targets and repeated wrapper setup. Confirm recovery on main before resuming the queue.

- **Main 7b507f2.** [Linux CI](https://github.com/harryy2510/openstorm/actions/runs/49895147877/job/153766278254) failed in `idle_gate_parity` with `Text file busy`. The idle tests now launch separate checked-in scripts for the candidate and baseline. Confirm the fix on main before resuming the queue.

- **T88 blocked.** [PR #74](https://github.com/harryy2510/openstorm/pull/74#issuecomment-7782360699) reached four rounds at [7741636](https://github.com/harryy2510/openstorm/tree/7741636cccae2de6b77c3170e566ae76112a58c1). [Perf review](https://github.com/harryy2510/openstorm/pull/74#issuecomment-7782116752) verified the [Mac report](https://github.com/harryy2510/openstorm/actions/runs/49873924887/artifacts/17037655875). Merge 10bbe87 used 0.07 CPU seconds in 30 s against 0.01 on main 7d86bf5. Both launchers stayed focused with zero renders and paints. Only idle CPU failed. The cause remains unknown. Keep #74 open and preserve its branch and tests. T115 recovers HTML and SCSS alongside T116's oversized tree invalidation. T117 joins both with viewport reuse before T89 and T66. Each needs fresh paired evidence. The physical MacBook gate remains open.

- **Main 877a4b3.** [Linux CI](https://github.com/harryy2510/openstorm/actions/runs/49759248939/job/153289961656) failed in `debug_path_cleanup` with `Text file busy` at launch. The Debug PATH tests now link to checked-in executables so parallel forks cannot inherit a fixture writer. Confirm the fix on main before resuming the queue.

- **T105 blocked.** [PR #97](https://github.com/harryy2510/openstorm/pull/97#issuecomment-7763451411) reached four rounds at [f69730a](https://github.com/harryy2510/openstorm/tree/f69730ac7351130e327b81fabd27449289d8f878). The [verified Mac report](https://github.com/harryy2510/openstorm/pull/97#issuecomment-7763345300) measured Find in Files at 369.712, 203.989 and 182.903 ms on merge 2555241 against 132.015, 138.046 and 79.265 ms on main 62ac903. [Perf review](https://github.com/harryy2510/openstorm/pull/97#issuecomment-7763402772) confirmed the shutdown fixes. Even the smallest gap to main's slowest round exceeded 5% and 10 ms. The six empty logs cannot explain it. Keep #97 open and preserve its branch and tests. T107 measures file access and matching alongside T108's worker CPU and concurrent work. T109 carries Debug selection and shutdown forward with fresh paired evidence before T66.

- **T96 blocked.** [PR #82](https://github.com/harryy2510/openstorm/pull/82#issuecomment-7759414658) reached four rounds at [`f1e6699`](https://github.com/harryy2510/openstorm/tree/f1e6699b211ddd8f3ab6bb1c2f827e6bff3f6383). [Review](https://github.com/harryy2510/openstorm/pull/82#issuecomment-7759382715) confirmed the earlier fixes. The pinned Node launch can pass even if a descendant finds a competing Node on PATH. Leave #82 open and preserve its branch and tests. T102 carries the resolver forward and checks `/usr/bin/env node` on the returned PATH in Linux and macOS Actions. T97 has shipped. T98 integrates both before T66.

- **T79 blocked.** [PR #59](https://github.com/harryy2510/openstorm/pull/59#issuecomment-7741037525) reached four rounds at `9c9ff8b`. [Review](https://github.com/harryy2510/openstorm/pull/59#issuecomment-7741022814) confirmed the split typing and Backspace fixes. Replace All can still use an empty replacement before a queued `x` arrives, leaving one space instead of `x x` on `foo foo`. Keep #59 open and preserve its tests. T81 handles Find controls and T82 handles document input in parallel. T83 joins them before T80 enables wrap.

- **T70 blocked.** [PR #56](https://github.com/harryy2510/openstorm/pull/56#issuecomment-7738202810) reached four rounds at `a302cf7`. The [review](https://github.com/harryy2510/openstorm/pull/56#issuecomment-7738192396) confirmed the earlier fixes but found that a drag during reflow can make an earlier edit delete seven extra characters. [Linux formatting](https://github.com/harryy2510/openstorm/actions/runs/49561802298/job/152603557760) requires a multiline tuple in `crates/storm-app/src/lib.rs`. Keep #56 open and preserve its tests. T80 integrates T78 and T83 before T71 measures large files.

- **T74 blocked.** [PR #50](https://github.com/harryy2510/openstorm/pull/50#issuecomment-7731317487) reached four fix rounds. The [review](https://github.com/harryy2510/openstorm/pull/50#issuecomment-7731295509) found that Enter above an unchanged 5 MiB row resets the other pane and restarts indexing. Preserve the branch and tests. T76 and T77 shipped in [#54](https://github.com/harryy2510/openstorm/pull/54) and [#55](https://github.com/harryy2510/openstorm/pull/55).

- **T77 typing check.** The [#50 Mac report](https://github.com/harryy2510/openstorm/actions/runs/49515048186/artifacts/16868600036) recorded keystroke p99 of 11.777 ms against 4.068 ms on main, with no missed keys. CI passed. Check the per-session timings again when integrating horizontal navigation. The hosted Mac cannot establish the reference budget.

- **PR #52 idle CPU.** The [Mac gate](https://github.com/harryy2510/openstorm/actions/runs/49516802494/job/152445469368) failed on merge `7f1faca` of head `c07a8dc`. The [paired report](https://github.com/harryy2510/openstorm/actions/runs/49516802494/artifacts/16867812088) measured 0.07 s of process CPU in 30 s (0.23%) against 0.02 s in 30 s (0.07%) on [main `b3073e5`](https://github.com/harryy2510/openstorm/actions/runs/49504666572). Only TASKS.md and docs/HANDOFF.md changed. The [candidate](https://github.com/harryy2510/openstorm/actions/runs/49516802494/artifacts/16867882054) and [baseline](https://github.com/harryy2510/openstorm/actions/runs/49504666572/artifacts/16860744916) had identical storm-perf binaries. The app binaries differed only in ten temporary compiler paths in the Mach-O string table and in the signature. The samples establish the regression but do not explain its cause.

- **T68 blocked:** [PR #45](https://github.com/harryy2510/openstorm/pull/45#issuecomment-7723853440) reached four rounds. [Linux formatting](https://github.com/harryy2510/openstorm/actions/runs/49465394142/job/152272662738) failed and [macOS passed](https://github.com/harryy2510/openstorm/actions/runs/49465394142). Review confirmed the two-row fix and found two more split cases. An edit can drop a pending End jump or restart a full row scan per key. The PR closed without merging. T72 and T73 shipped in [#47](https://github.com/harryy2510/openstorm/pull/47) and [#48](https://github.com/harryy2510/openstorm/pull/48). T77 retains both split cases.

- **PR #46** failed [cold indexing](https://github.com/harryy2510/openstorm/actions/runs/49465797978/job/152273795341). The [paired report](https://github.com/harryy2510/openstorm/actions/runs/49465797978/artifacts/16846025109) shows 366.336, 291.008 and 297.043 ms on merge `aa9b499` against 264.509, 233.389 and 262.924 ms on [main `774dd4d`](https://github.com/harryy2510/openstorm/actions/runs/49463159197). The median rose 13.0%. Even the smallest gap to main's slowest session was 26.499 ms, above both 5% and 25 ms. Only TASKS.md and docs/HANDOFF.md changed. The storm-perf hashes and all 22 Mach-O section hashes matched, while whole-app hashes differed. The cause remains unknown.

- **T63 blocked:** [PR #41](https://github.com/harryy2510/openstorm/pull/41) exhausted four fix rounds. [macOS CI](https://github.com/harryy2510/openstorm/actions/runs/49455339690/job/152238837787) measured 0.33% idle CPU against 0.07% for [the baseline](https://github.com/harryy2510/openstorm/actions/runs/49451914016). That baseline predates the debugger merge. The comparison establishes a regression but does not isolate its cause. Large-file and tools sessions were skipped. The PR closed without merging. Idle diagnostics (T69) merged in [#44](https://github.com/harryy2510/openstorm/pull/44). T78, T81 through T83 and T80 take over visual wrap from T70. T71 checks both modes before T65 proceeds.

- **M4 delivery:** [PR #27](https://github.com/harryy2510/openstorm/pull/27#issuecomment-7720632940) closed without merging after four rounds. Linux passed, including Chrome. The paired macOS scroll check failed. Debugging (T59), structural editing (T62) and preferences (T64) have since merged separately.
- **M1 baseline:** The final M1 feature build is `9d3cb92`. [CI](https://github.com/harryy2510/openstorm/actions/runs/49181883309) and [Nightly](https://github.com/harryy2510/openstorm/actions/runs/49181883303) passed at that commit. The nightly prerelease publishes `OpenStorm-macos-arm64.zip`.
- **M0 closed:** Main's published CI binaries passed every reference budget on the M4 Max: 145.96 ms cold start, 150.87 ms to highlight, 0.95 ms keystroke p99, 3.69 ms scroll p99, zero missed keystrokes or dropped frames, 0.02% idle CPU and 78.39 MB RSS. CI gates regressions against main on the same macOS VM (D15).
- **M1:** PRs [#11](https://github.com/harryy2510/openstorm/pull/11) and [#12](https://github.com/harryy2510/openstorm/pull/12) shipped the editor actions, file watching, format and search engines, editor Find and Replace, and Search Everywhere. PR [#13](https://github.com/harryy2510/openstorm/pull/13) added the terminal, editor splits, Find in Files and search performance sessions. PR [#14](https://github.com/harryy2510/openstorm/pull/14) added project-wide replacement with preview and per-file undo.
- **T30 complete:** The 2026-12-14 reference run used the checksum-verified `macos-binaries` from the linked CI run on the M4 Max. `storm-perf compare --report ref.json --budgets gate` passed every measured M1 budget. The owner workday below is still pending. M2 delivery proceeds under D17 while this validation is pending.

| M1 reference metric | Measured | Budget |
| --- | ---: | ---: |
| Cold start | 156.54 ms | 300 ms |
| Open to first highlight | 156.15 ms | 500 ms |
| Keystroke p99 | 2.22 ms | 8 ms |
| Missed keystrokes | 0 | 0 |
| Scroll p99 | 3.02 ms | |
| Dropped scroll frames | 0 | 0 |
| Idle CPU | 0.23% | 0.5% |
| Empty-window RSS | 79.77 MB | 150 MB |
| Search Everywhere p99, 50,000 files | 1.19 ms | 30 ms |
| Find in Files first result, 50,000 files | 47.72 ms | 300 ms |

## M1 manual pass

Download [OpenStorm for Apple silicon](https://github.com/harryy2510/openstorm/releases/download/nightly/OpenStorm-macos-arm64.zip) and unzip it. The [Nightly release notes](https://github.com/harryy2510/openstorm/releases/tag/nightly) name the build commit and explain the first launch.

Use the main Nightly on one real TypeScript or React project for a normal workday. Open files with Search Everywhere, edit and move lines using the IntelliJ bindings, save a formatted change, find and replace inside an editor, open a project-wide search result, preview a replacement across files and save it, edit the same file in both splits, and run a package script in the terminal. Note the project, the Nightly commit and any task that sends you back to WebStorm.

## What happened today, and the lesson from each

- **Gate history.** PRs #1, #2 and #3 (T2, T1, T7) merged before the review gate existed. Retro reviews posted afterwards found must-fix bugs in all three: save and undo in storm-buffer, the app shell and nightly packaging, and fixture sync that can damage the main repo. These became T10 to T13. Lesson: nothing merges without both keys, including the first PRs.
- **PR #4.** The orchestrator wrote it itself while the delivery system landed mid-run. Its follow-up commits did not address the review, and the second review repeated every blocking item. (D13 since has the agent write, fix and check code itself.) Lesson: fix rounds carry the exact items (`ATTEMPT`) and answer them item by item (`FIXED`).
- **Run lock.** Hourly cloud runs needed a lock so two runs never worked at once. It cost an hour each time a run died holding it, and every fix to it found a new race. Lesson: one long-lived orchestrator needs no lock (D5).
- **Self-review.** The handoff PR's first version was reviewed like any PR. The review found six real bugs in its own scripts:
    - a network error could make gate.sh merge without a perf verdict;
    - a push that landed but reported an error read as a failure;
    - the tests could reach a live repo through inherited variables;
    - the docs and the gate disagreed on who may post verdicts;
    - an approval could override earlier changes at the same head;
    - a cancelled CI job counted as a failure.
  All six were fixed with tests. Lesson: the process code gets the same bar as product code.
- **Shared scratch folders.** Parallel subagents shared a scratch folder and overwrote each other's files. Lesson: unique directories per agent (delivery skill).
- **Stale skills.** The perf skill named a benchmark framework the code does not use, and the release skill named a bundle id the plist does not have. Lesson: skills describe what the repo actually does, and reviewers check them.

Retro reviews: [T2 on #1](https://github.com/harryy2510/openstorm/pull/1#issuecomment-7676010105), [T1 on #2](https://github.com/harryy2510/openstorm/pull/2#issuecomment-7676007889), [T7 on #3](https://github.com/harryy2510/openstorm/pull/3#issuecomment-7676024671).

## Only the owner can do these

- **Protect main.** Require a pull request and the checks `linux`, `macos` and `agent-scripts`. Today the rules in CLAUDE.md are the only protection.
- **Auto-delete head branches.** Merged `agent/*` branches pile up otherwise.
- **Decide public or private.** The repo is public, so anyone can comment. gate.sh counts only the owner's comments, but PR text is visible to anyone. SPEC's open questions also ask about this.
- **Answer the other SPEC open questions.** Which of his repos become fixtures, and personal tool or open source (this decides the NOTICE work for IntelliJ keymaps and colors).
- **Later:** an Apple developer certificate for signing, and the M4 gate of two weeks of daily use without WebStorm.

## Known inconsistencies (CLAUDE.md and DECISIONS.md win)

- SPEC "Repo layout" uses short crate names (`crates/editor`); the repo uses `storm-<layer>`.
- SPEC "Testing" mentions cargo nextest; CI runs `cargo test`.
- SPEC refers to numbered sections ("section 5"), but its headings have no numbers.
- `rust-toolchain.toml` follows `stable`. Pinning an exact version is safe now that every builder can download toolchains; revisit with T10.
