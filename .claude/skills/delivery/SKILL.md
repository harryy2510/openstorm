---
name: delivery
description: How OpenStorm work moves from task to merged PR in any harness - the lock, the gate script, GitHub REST recipes, the comment protocol, CI facts and environment limits. Read before orchestrating, implementing, reviewing or planning.
---

# Delivering OpenStorm

CLAUDE.md says what the loop does. This skill says how, with commands verified against the live repo on 2026-12-13. Run every command from inside the repo: `gh api` fills `{owner}` and `{repo}` from the git remote.

## Scripts

| Command | Does | Exit codes |
| --- | --- | --- |
| `scripts/agent/lock.sh take [note]` | takes the run lock if free | 0 taken, 3 busy, 1 error |
| `scripts/agent/lock.sh beat` | refreshes it (every pass, at most 5 min apart) | 0, 4 lost: stop now, 1 network: retry |
| `scripts/agent/lock.sh release` | frees it with a backdated `unlock` commit | 0 |
| `scripts/agent/lock.sh status` | prints `free` or `busy`, age and holder | 0 |
| `scripts/agent/gate.sh <pr>` | prints the gate state and `decision` | 0 |
| `scripts/agent/gate.sh <pr> --merge` | squash-merges pinned to the head, only on `MERGE` | 0 merged, 5 not mergeable |
| `scripts/agent/gate.sh <pr> --dump` | raw API input, for new test cases | 0 |
| `bash scripts/agent/test.sh` | offline tests for both scripts (CI job `agent-scripts`) | 0 pass |

The lock is the branch `agent-lock`. Its tip commit's date is the heartbeat; it is stale after 10 minutes (`AGENT_LOCK_STALE`), and a tip whose message starts with `unlock` is free. Every write uses `--force-with-lease`, so two runs cannot both win. Locks written by older runs (message `lock`, no nonce) are read the same way.

`gate.sh` decisions: `MERGE` (all keys present, mergeable), `FIX` (reasons: red checks by name, review changes, perf fail, merge conflict), `WAIT` (reasons: start reviewer, start perf guard, wait for ci, wait for mergeable, mark ready for review), `SKIP` (no `agent` label, or a fork), `CLOSED`. It counts only comments whose author is OWNER, MEMBER or COLLABORATOR, because the repo is public and anyone can comment. It keeps the latest run of each check name, so a re-run replaces an older failure.

## GitHub REST recipes

GraphQL is not available in every harness (`gh pr create`, `gh pr view` and `gh repo view` use it), so use only `gh api` REST calls:

```sh
# Open agent PRs
gh api "repos/{owner}/{repo}/issues?labels=agent&state=open&per_page=100" \
  --jq '.[] | select(.pull_request) | "\(.number) \(.title)"'

# Open a PR, then label it (the body comes from a file)
n=$(gh api repos/{owner}/{repo}/pulls -f title="T4: actions and core keymap" \
  -f head=agent/T4-actions -f base=main -F body=@/tmp/wt-T4-body.md --jq .number)
gh api repos/{owner}/{repo}/issues/$n/labels -f 'labels[]=agent'

# Comment (a protocol comment's first line must be exact)
gh api repos/{owner}/{repo}/issues/$n/comments -F body=@/tmp/comment.md

# Read comments, with the first line and author role
gh api "repos/{owner}/{repo}/issues/$n/comments?per_page=100" \
  --jq '.[] | "\(.author_association) \(.created_at) \(.body | split("\n")[0])"'

# Head sha, changed files
gh api repos/{owner}/{repo}/pulls/$n --jq .head.sha
gh api "repos/{owner}/{repo}/pulls/$n/files?per_page=100" --jq '.[].filename'

# Checks on a commit; a check run id is also its Actions job id
gh api repos/{owner}/{repo}/commits/$sha/check-runs \
  --jq '.check_runs[] | "\(.id) \(.name) \(.status) \(.conclusion)"'
gh api repos/{owner}/{repo}/actions/jobs/$job_id/logs | tail -200

# Workflow runs for a commit (CI, Nightly) and their artifacts
gh api "repos/{owner}/{repo}/actions/runs?head_sha=$sha" \
  --jq '.workflow_runs[] | "\(.id) \(.name) \(.status) \(.conclusion)"'
gh api repos/{owner}/{repo}/actions/runs/$run_id/artifacts
```

## Git

- Branches: `agent/<task id>-<slug>`, one per task. Worktrees: `/tmp/wt-<task id>`. A fix round reuses the branch: `git fetch origin <branch> && git worktree add /tmp/wt-<id> -B <branch> origin/<branch>`.
- Push: `git -c push.negotiate=true push -u origin <branch>`. On HTTP 429 wait 5 seconds and retry once. A warning like `expected 'acknowledgments', received 'packfile'` is harmless when the push exits 0.
- Never force-push a shared branch. Bring main in with `git merge origin/main`; PRs are squash-merged, so merge commits on a branch do not reach main.
- Branches are not deleted after merge (the repo has auto-delete off, and some proxies refuse deletion). That is fine.

## CI facts

- Workflow `CI` (`.github/workflows/ci.yml`) has jobs `linux` (fmt, clippy, test, fixtures), `macos` (test, release build) and `agent-scripts`. A change that rebuilds GPUI takes about 13 to 19 minutes; other changes take 1 to 2 minutes with a warm cache.
- `concurrency: cancel-in-progress` cancels the older run when a branch gets a new push. A cancelled run on an old head is not a failure; the gate only reads the head.
- Workflow `Nightly` runs on every push to main and replaces the `nightly` prerelease. Check it after each merge.
- `main` has no branch protection. The rules in CLAUDE.md are the only protection, so follow them exactly.

## Agents working side by side

- Every agent uses its own directories, named by role and target: `/tmp/wt-<task>`, `/tmp/rv-<pr>-<sha7>`, `/tmp/pg-<pr>-<sha7>`, `/tmp/rv-<pr>-scratch`. Never write into a shared scratch folder; parallel agents have overwritten each other's files there.
- `CARGO_TARGET_DIR=/tmp/storm-target` is shared so dependencies build once. Cargo holds a lock on it, so parallel builds queue; that is expected.
- Two Implementers never touch the same crate at the same time (the `crates` field in TASKS.md). Docs files that every task edits (TASKS.md, a skill, DECISIONS.md) may conflict; merge main and keep both sides.

## Harness limits

| Limit | Seen in | What to do |
| --- | --- | --- |
| No GraphQL: `gh pr create`, `gh pr view`, `gh repo view` fail | Claude Code cloud | REST recipes above |
| Branch deletion refused (403 on `git push :ref` and on `DELETE git/refs`) | Claude Code cloud | release the lock with `lock.sh release`, never by deleting it |
| Background processes die when a tool call ends or the session idles | Claude Code cloud | beat the lock inline in each pass, not from a background loop |
| Rust 1.97 with no access to static.rust-lang.org; gpui-pre 0.3.16 needs a newer Rust (`str::trim_prefix`, `DropGuard`) | Claude Code cloud | build and test GPUI crates in CI only; non-GPUI crates build locally |
| Scheduled tasks fire at most hourly | Claude Code scheduled tasks | run the orchestrator in a harness that can loop |
| Network allowlist: package registries and GitHub only | Claude Code cloud | fixtures and crates download; other sites do not |

On a machine with current stable Rust and the Linux packages from the gpui skill, everything builds locally and only macOS rendering and perf need CI.
