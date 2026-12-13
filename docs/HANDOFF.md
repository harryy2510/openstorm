# Handoff

Written 2026-12-13. Delivery moved from hourly Claude Code cloud runs to one continuous orchestrator, the OpenStorm agent on agentes.chat (D5). The orchestrator updates "State" when it changes materially: a milestone closes, a task is blocked, or main breaks.

## Start here

1. **Tools.** `git`, bash 4.4 or newer, `jq`, and `gh` signed in as the owner account (harryy2510) with push access. Rust stable, and a C compiler (see the delivery skill for the zig wrappers on the agentes server).
2. **Read** CLAUDE.md, this file, `.claude/skills/delivery/SKILL.md`, TASKS.md and SPEC.md.
3. **Check the tools.** `bash scripts/agent/test.sh` should end with `0 failed`.
4. **Run the loop** in CLAUDE.md. The agent does the work itself (D13).

## State

- **Main:** M0 tasks T0 through T15 are merged (PRs #1 to #10). The nightly prerelease `OpenStorm-macos-arm64.zip` is published from main. [CI](https://github.com/harryy2510/openstorm/actions/runs/49168466665) and [Nightly](https://github.com/harryy2510/openstorm/actions/runs/49168466667) passed at `c75e16f`.
- **M0 closed:** Main's published CI binaries passed every reference budget on the M4 Max: 145.96 ms cold start, 150.87 ms to highlight, 0.95 ms keystroke p99, 3.69 ms scroll p99, zero missed keystrokes or dropped frames, 0.02% idle CPU and 78.39 MB RSS. CI gates regressions against main on the same macOS VM (D15).
- **M1:** PRs [#11](https://github.com/harryy2510/openstorm/pull/11) and [#12](https://github.com/harryy2510/openstorm/pull/12) shipped the editor actions, file watching, format and search engines, editor Find and Replace, and Search Everywhere. PR [#13](https://github.com/harryy2510/openstorm/pull/13) added the terminal, editor splits, Find in Files and search performance sessions. T32 completes project-wide replacement before the T30 gate.
- **T30:** Run the main CI binaries on the reference MacBook after the final M1 batch merges, including the 50,000-file search sessions. Record the results against SPEC before closing M1.

## M1 manual pass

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
