# Handoff

Written 2026-12-13 around 17:00 UTC, when delivery moved from hourly Claude Code cloud runs to a continuous harness. The orchestrator updates "State" when it changes materially: a milestone closes, a task is blocked, or main breaks.

## Start here

0. **Is PR #5 merged?** It brings this file, the scripts, the delivery skill and tasks T10 to T14. If it is still open, finishing it is the first job. Gate it like any PR with the docs from its branch `agent/handoff-runbook`, and start no new task until it is on main.
1. **Tools.** `git`, bash 4.4 or newer, `jq`, and `gh` signed in as the owner account (harryy2510) with push access to harryy2510/openstorm: `gh api repos/harryy2510/openstorm --jq .permissions.push` prints `true`. To build GPUI crates locally you also need current stable Rust and the Linux packages listed in the gpui skill. Without them, GPUI crates are checked by CI only.
2. **Read** CLAUDE.md (the loop, the rules, the comment protocol), this file, `.claude/skills/delivery/SKILL.md`, TASKS.md and SPEC.md.
3. **Check the tools.** `bash scripts/agent/test.sh` should end with `0 failed`. `scripts/agent/gate.sh 4` should print `decision=FIX`.
4. **Take the lock** from your own fresh clone: `scripts/agent/lock.sh take "<your harness name>"`. Run one orchestrator per clone. The handoff session releases the lock when it finishes. If it says busy, wait and retry every 5 minutes; a lock nobody refreshes is free after 10 minutes.
5. **Run the loop** in CLAUDE.md. Role prompts are in `.claude/agents/`, and the packet each role needs is in CLAUDE.md "Roles".

## State

- **Main:** T0, T1, T2 and T7 are done, plus this handoff (PR #5). The nightly prerelease `OpenStorm-macos-arm64.zip` is published from main.
- **No other orchestrator.** The hourly "OpenStorm agent" scheduled task was turned off at 16:35 UTC. Your harness is the only orchestrator.
- **Open PR #4, T3 editor view.**
    - Branch `agent/T3-editor-view`, head `37c961cef8fbae7846f3b2f63062dc3e6de347fc`. CI is green on its old checks.
    - `REVIEW CHANGES` and `PERF FAIL` are posted at the head; gate.sh reports `attempts=0, handed_off=false`. The commits after the first review did not address it, and were never a handed-off round.
    - Next action: post this comment, then start an Implementer on the branch with its link. The Implementer merges main first, which brings the `agent-scripts` CI job the gate now requires.
    ```
    ATTEMPT 1 T3 37c961cef8fbae7846f3b2f63062dc3e6de347fc

    From REVIEW CHANGES and PERF FAIL at 37c961c. Merge origin/main into the branch first; keep both sides of any TASKS.md or DECISIONS.md conflict.

    1. Clip each visible line to the visible display columns plus one before `to_string` and `shape_line` in `Editor::frame`, with a layout test for the clip (also the PERF FAIL).
    2. Map char columns to display columns with 4-cell tab stops in `layout.rs`, and use the map for caret x, selection rects, `hit_test` and the clip. Test a tab-indented line: a click on the left edge of `f` in "\tfoo" returns offset 1. Update D4.
    3. Move the selection rect math from `Editor::frame` into `layout.rs` as a pure function, tested with a multi-line selection, an empty selection, a selection ending at a line start, and a CRLF line.
    4. Parse arguments with `args_os` (both `--version` and the path), skip arguments starting with `-`, and put the parsing in a tested `storm_app` function.
    5. Add to TASKS.md the wide-glyph and combining-mark task that D4 defers to.
    6. Record T3's verified GPUI patterns in the gpui skill with source file and line: `canvas` prepaint and paint, `shape_line` with `ShapedLine::paint`, `add_fonts`, `text_system().advance`, `on_scroll`/`ScrollEvent`, and the hover-only mouse listeners.
    ```
- **Ready now:** T12 Buffer save and undo hardening (storm-buffer) and T13 Fixtures hardening (xtask). Their needs are done and their crates are disjoint from PR #4 and from each other. With the T3 fix round, that fills the 3 slots. T12 is on the critical path, because T4 and T14 need its snapshot API.
- **After T3 merges:** T5 and T10 can start. T4 starts once T3 and T12 are both done. T11 follows T10, and T14 follows T4, T5 and T12.
- **Critical path:** T3 and T12, then T4, T6, T8 and T9, with T5 and T14 feeding T8. M0 closes when T9's gate is green on macOS.

## What happened today, and the lesson from each

- **Gate history.** PRs #1, #2 and #3 (T2, T1, T7) merged before the review gate existed. Retro reviews posted afterwards found must-fix bugs in all three: save and undo in storm-buffer, the app shell and nightly packaging, and fixture sync that can damage the main repo. These became T10 to T13. Lesson: nothing merges without both keys, including the first PRs.
- **PR #4.** The orchestrator wrote it itself while the delivery system landed mid-run. Its follow-up commits did not address the review, and the second review repeated every blocking item. Lesson: the orchestrator never writes product code, and fix rounds carry the exact items (`ATTEMPT`) and answer them item by item (`FIXED`).
- **Lock.** The 14:14 run died holding the lock, and the 15:14 run skipped. Releasing failed because the cloud proxy refuses branch deletion. Lesson: the heartbeat lock in `scripts/agent/lock.sh`, released by a backdated `unlock` commit.
- **Self-review.** The handoff PR's first version was reviewed like any PR. The review found six real bugs in its own scripts:
    - a network error could make gate.sh merge without a perf verdict;
    - a lock push that landed but reported an error read as a lost lock;
    - the tests could touch a live lock through inherited variables;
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
- `rust-toolchain.toml` follows `stable`. Pinning an exact version would stop builds on machines that cannot download toolchains, such as the cloud image; revisit with T10.
