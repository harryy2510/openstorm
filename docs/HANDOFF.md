# Handoff

Written 2026-12-13 at about 16:45 UTC, when delivery moved from hourly Claude Code cloud runs to a continuous harness. The orchestrator updates "State" when it changes materially: a milestone closes, a task is blocked, or main breaks.

## Start here

1. **Tools.** `git`, `bash`, `jq`, and `gh` signed in as the owner account (harryy2510) with push access to harryy2510/openstorm. To build GPUI crates locally you also need current stable Rust and the Linux packages listed in the gpui skill; without them, GPUI crates are checked by CI only.
2. **Read.** CLAUDE.md (the loop, the rules, the comment protocol), this file, `.claude/skills/delivery/SKILL.md`, TASKS.md and SPEC.md.
3. **Check the tools.** `bash scripts/agent/test.sh` should print `36 passed, 0 failed`. `scripts/agent/gate.sh 4` should print `decision=FIX`.
4. **Take the lock.** `scripts/agent/lock.sh take`. If it says busy with a note about the handoff, the handoff session is still finishing; it releases the lock within minutes.
5. **Run the loop** in CLAUDE.md. Role prompts are in `.claude/agents/`; if your harness has no named agents, give a fresh agent the file's body plus its Inputs.

## State

- **Main:** T0, T1, T2 and T7 are done. The nightly prerelease `OpenStorm-macos-arm64.zip` is published from main.
- **No orchestrator is scheduled.** The hourly "OpenStorm agent" scheduled task was turned off at 16:35 UTC. Your harness is the only orchestrator.
- **Open PR #4, T3 editor view** (branch `agent/T3-editor-view`, head `37c961cef8fbae7846f3b2f63062dc3e6de347fc`). CI is green. `REVIEW CHANGES` and `PERF FAIL` are posted at the head. gate.sh reports `attempts=0`: the commits after the first review did not address it and were never a handed-off fix round. Next action: post `ATTEMPT 1 T3 37c961cef8fbae7846f3b2f63062dc3e6de347fc` with these items, then start an Implementer on the branch:
    1. Clip each visible line to the visible display columns plus one before `to_string` and `shape_line`, with a layout test (also the PERF FAIL).
    2. Map char columns to display columns with 4-cell tab stops in `layout.rs`, and use the map for caret x, selection rects, hit-testing and the clip. Test with a tab-indented line and update D4.
    3. Move the selection rect math into `layout.rs` as a pure function, tested with a multi-line selection, an empty selection, a selection ending at a line start, and a CRLF line.
    4. Parse arguments with `args_os`, skip arguments starting with `-`, and put the parsing in a tested `storm_app` function.
    Also in that round: add the wide-glyph and combining-mark task that D4 defers to, and record T3's verified GPUI patterns in the gpui skill (the review lists them). Merge main into the branch first. TASKS.md and DECISIONS.md may conflict; keep both sides. The gpui skill on main already matches the branch's copy.
- **Ready now** (needs done, crates disjoint from PR #4 and from each other): T10 Reproducible builds, T12 Buffer save and undo hardening, T13 Fixtures hardening. With 3 slots, run the T3 fix round, T10 and T12 first, then T13.
- **After T3 merges:** T4 and T5 in parallel. T11 follows T10. T14 follows T4 and T5.
- **Critical path:** T3, T4, T6, T8, T9, with T5 and T14 feeding T8. M0 closes when T9's gate is green on macOS.

## What happened today, and the lesson from each

- **PRs #1, #2 and #3 (T2, T1, T7) merged before the review gate existed.** Retro reviews posted afterwards found must-fix bugs in all three: save and undo in storm-buffer, the app shell and nightly packaging, and fixture sync that can damage the main repo. These became T10 to T13. Lesson: nothing merges without both keys, including the first PRs.
- **PR #4 was written by the orchestrator itself** while the delivery system landed mid-run. Its follow-up commits did not address the review, and its second review repeated every blocking item. Lesson: the orchestrator never writes product code, and fix rounds carry the exact items to fix (`ATTEMPT`) and answer them item by item (`FIXED`).
- **The 14:14 run died holding the lock.** The 15:14 run skipped, and releasing the lock failed because the cloud proxy refuses branch deletion. Lesson: the heartbeat lock in `scripts/agent/lock.sh`, released by a backdated `unlock` commit.
- **Parallel subagents shared a scratch folder and overwrote each other's files.** Lesson: unique directories per agent (delivery skill).
- **The perf skill named a benchmark framework the code does not use.** Lesson: skills describe what the repo actually does, and reviewers check them.

Retro reviews: [T2 on #1](https://github.com/harryy2510/openstorm/pull/1#issuecomment-7676010105), [T1 on #2](https://github.com/harryy2510/openstorm/pull/2#issuecomment-7676007889), [T7 on #3](https://github.com/harryy2510/openstorm/pull/3#issuecomment-7676024671).

## Only the owner can do these

- **Protect main.** Require a pull request and the checks `linux`, `macos` and `agent-scripts`. Today the rules in CLAUDE.md are the only protection.
- **Auto-delete head branches.** Merged `agent/*` branches pile up otherwise.
- **Decide public or private.** The repo is public, so anyone can comment. gate.sh ignores comments from outside accounts, but PR text is still visible to anyone. SPEC's open questions also ask about this.
- **Answer the other SPEC open questions.** Which of his repos become fixtures, and personal tool or open source (this decides the NOTICE work for IntelliJ keymaps and colors).
- **Later:** an Apple developer certificate for signing, and the M4 gate of two weeks of daily use without WebStorm.

## Known inconsistencies (CLAUDE.md and DECISIONS.md win)

- SPEC "Repo layout" uses short crate names (`crates/editor`); the repo uses `storm-<layer>`.
- SPEC "Delivery system" and "Risks" describe hourly runs with one task per run; D2 and its amendment replace that.
- SPEC "Testing" mentions cargo nextest; CI runs `cargo test`.
- `rust-toolchain.toml` follows `stable`. Pinning an exact version would stop builds on machines that cannot download toolchains, such as the cloud image; revisit with T10.
