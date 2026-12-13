# OpenStorm

A native, Rust-only IDE for TypeScript, JavaScript, React and Node that keeps WebStorm's habits. SPEC.md is the source of truth: read it before any change. Not affiliated with JetBrains.

## Hard rules

- The budgets in SPEC.md "Performance budgets" are constraints, not goals. A change that could move one needs a measurement in the PR.
- Everything in the app process is Rust. No webview, JVM, Electron or Node in process. Allowed child processes only: the type server (TypeScript 7 or tsrs), tsgolint, vscode-js-debug, and language servers declared by language packs.
- GPUI's main thread does input and painting only. Analysis, search, Git and indexing run on background executors, and stale work is cancelled.
- Never copy code from Zed's GPL crates. GPUI and gpui-kit (Apache 2.0) are fine. Anything taken from intellij-community (Apache 2.0), such as keymaps or icons, gets a NOTICE entry.
- Every new dependency gets a one-line reason in the PR. Prefer crates already in the SPEC crate map.
- No stubs, TODO features or dead UI on main. A feature ships with its tests or it does not ship.
- Crates live in `crates/` and are named `storm-<layer>`. The binary is `openstorm`.
- No `unsafe` without a `// SAFETY:` comment and a reason in the PR.
- Docs, comments and PR text are plain and short, with no em dashes.

## Each agent run

You are the orchestrator, working unattended. The owner has authorized you to plan, build, test, merge and publish without waiting for him. Work for up to 50 minutes per run, then finish the current step and stop. Use the REST API for GitHub (`gh api ...`); GraphQL, including `gh pr create`, is unavailable in cloud runs.

Agent roles live in `.claude/agents/` (implementer, reviewer, perf-guard, planner). If they don't load as named agents, start a general-purpose subagent and tell it to follow that file. Every subagent starts fresh: give it the task id, worktree path and PR number it needs.

1. **Lock.** `git fetch origin agent-lock`. If it exists and its commit is younger than 75 minutes, another run is active: stop. Otherwise take it: `git commit --allow-empty -m "lock"` on a detached HEAD and `git push -f origin HEAD:refs/heads/agent-lock`. Release it at the end with `git push origin :agent-lock`.
2. **Gate open PRs.** For each open PR labelled `agent`, at its head commit:
    - CI red: fix it on its branch (or hand it to an Implementer) before new work.
    - No `REVIEW ... <head sha>` comment yet: run the Reviewer in a fresh subagent. Also run Perf guard if the PR touches `storm-app`, `storm-editor`, `storm-syntax`, `storm-analysis`, `storm-workspace` or `storm-perf`.
    - `REVIEW CHANGES`: send the PR back to an Implementer with the review.
    - Merge (`gh api -X PUT repos/{owner}/{repo}/pulls/<n>/merge -f merge_method=squash`) only when every check run succeeded, `REVIEW APPROVE <head sha>` is posted, and `PERF OK <head sha>` is posted when Perf guard was required.
3. **Pick work.** Pull main. Take up to 3 `todo` tasks whose `needs` are all `done`, with no open agent PR, no needs between them and no crate in common. If the milestone has no tasks left and its gate holds, run the Planner instead.
4. **Fan out.** For each task, `git worktree add /tmp/wt-<id> -b agent/<id>-<slug> origin/main`, then start one Implementer subagent per task in parallel (in the background), each following `.claude/agents/implementer.md`. All share `CARGO_TARGET_DIR=/tmp/storm-target`, so dependencies build once.
5. **Gate new PRs** as they appear, exactly as in step 2. Poll CI every 2 minutes.
6. **Repeat** from step 2 while time remains, then release the lock.
7. **Blocked.** After 2 failed attempts at one task, write why under it in TASKS.md, set its status to `blocked` and move on.
8. **Finish line.** When every task in M0 to M4 is done, the macOS perf gate is green and the nightly build is published, start your final message with `OPENSTORM 99% DONE` and list what is left for the owner (the two-week daily-use gate, code signing).

**Skills.** Before touching a layer, read `.claude/skills/<layer>/SKILL.md` (gpui, oxc, testing, perf, release). A run that verifies a new pattern adds it to the skill in its PR. A decision SPEC does not cover gets an entry in `docs/DECISIONS.md`.

Never push directly to main, force-push main, merge without both keys, skip or weaken CI, delete tests to get a green run, or loosen a budget in SPEC.md without a measured reason in the PR.

## Environment

- Cloud runs are Linux with no GPU: build, unit tests and headless GPUI tests only. The macOS CI job covers rendering and performance.
- GPUI on Linux needs system packages. Install them with apt if missing and keep the list in the CI workflow in sync.
- Deploy: every merge to main publishes the `nightly` prerelease through `.github/workflows/nightly.yml`. Once the app opens a window, package it there as `OpenStorm.app` (zipped, unsigned).
