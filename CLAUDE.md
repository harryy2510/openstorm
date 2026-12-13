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

1. Pull main. Read CLAUDE.md, SPEC.md and TASKS.md.
2. If 3 or more open PRs carry the `agent` label, stop and wait for review. Check with `gh api 'repos/{owner}/{repo}/issues?state=open&labels=agent' --jq length`.
3. Take the first task in TASKS.md with status `todo` whose `needs` are all `done` and that has no open PR from a branch named `agent/<task-id>-*`. If there is none, stop.
4. Create branch `agent/<task-id>-<slug>`. Implement only that task. If it would exceed about 800 changed lines, split it in TASKS.md first and do the first part.
5. Run `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace`. Everything must pass before pushing.
6. In the same branch, set the task's status to `done` in TASKS.md. It reaches main only when the PR is merged.
7. Open a PR with: what changed, how it was tested, budget impact (or "not measurable on Linux; macOS CI checks it"), and open questions. Use the REST API, since GraphQL (`gh pr create`) is unavailable in cloud runs: `gh api repos/{owner}/{repo}/pulls -f title=... -f head=<branch> -f base=main -f body=...`, then `gh api repos/{owner}/{repo}/issues/<number>/labels -f 'labels[]=agent'`.
8. Stop. Never merge and never push to main.

## Environment

- Cloud runs are Linux with no GPU: build, unit tests and headless GPUI tests only. The macOS CI job covers rendering and performance.
- GPUI on Linux needs system packages. Install them with apt if missing and keep the list in the CI workflow in sync.
