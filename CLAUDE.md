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

You work unattended. The owner has authorized you to plan, build, test, merge your own PRs once CI is green, and publish builds, without waiting for review. Work for up to 50 minutes per run, then finish the current step and stop. Use the REST API for GitHub (`gh api ...`); GraphQL, including `gh pr create`, is unavailable in cloud runs.

1. **Lock.** `git fetch origin agent-lock`. If it exists and its commit is younger than 75 minutes, another run is active: stop. Otherwise take it: `git commit --allow-empty -m "lock"` on a detached HEAD and `git push -f origin HEAD:refs/heads/agent-lock`. Release it at the end with `git push origin :agent-lock`.
2. **Merge what is ready.** For each open PR labelled `agent`: if every check run on its head commit succeeded, squash-merge it (`gh api -X PUT repos/{owner}/{repo}/pulls/<n>/merge -f merge_method=squash`). If a check failed, fix it on that branch before starting anything new.
3. **Pick work.** Pull main. Take the first task in TASKS.md with status `todo` whose `needs` are all `done` and that has no open agent PR. If the current milestone has no tasks left and its gate is met, plan the next milestone: split it from SPEC.md into PR-sized tasks in TASKS.md, in one PR of its own.
4. **Build.** Create branch `agent/<task-id>-<slug>` and implement only that task. If it would exceed about 800 changed lines, split it in TASKS.md first and do the first part.
5. **Verify locally.** `cargo fmt --all`, then `cargo clippy -p <crate> --all-targets -- -D warnings` and `cargo test -p <crate>` for each crate you touched. If a GPUI crate takes more than 10 minutes to build here, leave it to CI. CI runs the whole workspace on Linux and macOS.
6. **Ship.** Set the task's status to `done` in TASKS.md, push, open the PR (`gh api repos/{owner}/{repo}/pulls -f title=... -f head=<branch> -f base=main -f body=...`) with what changed, how it was tested and budget impact, then label it (`gh api repos/{owner}/{repo}/issues/<n>/labels -f 'labels[]=agent'`). Poll its check runs every 2 minutes; merge when green, fix and push when red. If time runs out first, leave it for the next run.
7. **Repeat** from step 2 while time remains.
8. **Finish line.** When every task in M0 to M4 is done, the macOS perf gate is green and the nightly build is published, start your final message with `OPENSTORM 99% DONE` and list what is left for the owner (the two-week daily-use gate, code signing).

Never push directly to main, force-push main, skip or weaken CI, delete tests to get a green run, or loosen a budget in SPEC.md without a measured reason in the PR.

## Environment

- Cloud runs are Linux with no GPU: build, unit tests and headless GPUI tests only. The macOS CI job covers rendering and performance.
- GPUI on Linux needs system packages. Install them with apt if missing and keep the list in the CI workflow in sync.
- Deploy: every merge to main publishes the `nightly` prerelease through `.github/workflows/nightly.yml`. Once the app opens a window, package it there as `OpenStorm.app` (zipped, unsigned).
