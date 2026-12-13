---
name: delivery
description: How OpenStorm work moves from task to merged PR - the gate script, GitHub REST recipes, the comment protocol, CI facts and environment limits. Read before orchestrating, implementing, reviewing or planning.
---

# Delivering OpenStorm

CLAUDE.md says what the loop does. This skill says how, with commands verified against the live repo on 2026-12-13. Run every command from inside the repo: `gh api` fills `{owner}` and `{repo}` from the git remote.

## Scripts

| Command | Does | Exit codes |
| --- | --- | --- |
| `scripts/agent/gate.sh <pr>` | prints the gate state as `key=value` lines | 0, 1 a GitHub call failed, 2 usage or environment |
| `scripts/agent/gate.sh <pr> --json` | the same as one JSON object | as above |
| `scripts/agent/gate.sh <pr> --merge` | squash-merges pinned to the head, only on `MERGE` | 0 merged, 5 refused, 1 call failed |
| `scripts/agent/gate.sh <pr> --dump` | the filtered API input gate.jq reads, for new test cases | 0, 1 |
| `bash scripts/agent/test.sh` | offline tests for the gate (CI job `agent-scripts`) | 0 pass |

gate.sh needs bash 4.4 or newer (macOS ships 3.2: `brew install bash`), `git`, `jq` and `gh`. gate.sh reads the repo from the origin remote (https, ssh or scp style) or `AGENT_REPO`, and keeps only the fields it needs, so huge diffs and threads are fine.

`gate.sh` output keys: `decision`, `reasons`, `todo` (what is still missing even when the decision is FIX), `crates` (what the PR edits, without shared docs; use it for the parallel-safety check), `ci`, `failing`, `rerun_job_ids`, `review`, `perf_required`, `perf`, `mergeable`, `attempts` (distinct heads handed back with `ATTEMPT`), `handed_off` (an `ATTEMPT` or `REBASE` exists for the current head).

Decisions: `MERGE` (all keys present, mergeable), `FIX` (red checks by name, review changes, perf fail, merge conflict), `WAIT` (start reviewer, start perf guard, rerun ci for cancelled jobs, wait for ci, wait for mergeable), `SKIP` (no `agent` label, a fork, a draft, a base other than main, or a `BLOCKED` comment), `CLOSED`. Only OWNER comments count by default, because the repo is public and anyone can comment. Any `CHANGES` or `FAIL` verdict for the head blocks, even if an approval follows. The latest run of each check name counts, so a re-run replaces an older failure; `cancelled` and `stale` runs ask for a re-run, and `timed_out` is red.

## GitHub REST recipes

Use `gh api` REST calls. They work in every harness, while `gh pr create`, `gh pr view` and `gh repo view` need GraphQL, which some proxies refuse. Body files live in the poster's own scratch dir.

```sh
# Open agent PRs
gh api "repos/{owner}/{repo}/issues?labels=agent&state=open&per_page=100" \
  --jq '.[] | select(.pull_request) | "\(.number) \(.title)"'

# Open a PR, then label it (the body comes from a file)
n=$(gh api repos/{owner}/{repo}/pulls -f title="T4: actions and core keymap" \
  -f head=agent/T4-actions -f base=main -F body=@<scratch>/out-T4-pr.md --jq .number)
gh api repos/{owner}/{repo}/issues/$n/labels -f 'labels[]=agent'

# Comment (a protocol comment's first line must be exact)
gh api repos/{owner}/{repo}/issues/$n/comments -F body=@<scratch>/out-<role>-<pr>-<sha7>.md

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

# Re-run a cancelled job (orchestrator only; never for a failed one)
gh api -X POST repos/{owner}/{repo}/actions/jobs/$job_id/rerun

# Workflow runs for a commit or for main (CI, Nightly), and artifacts
gh api "repos/{owner}/{repo}/actions/runs?head_sha=$sha" \
  --jq '.workflow_runs[] | "\(.id) \(.name) \(.status) \(.conclusion)"'
gh api "repos/{owner}/{repo}/actions/runs?branch=main&per_page=10" \
  --jq '.workflow_runs[] | "\(.created_at) \(.name) \(.head_sha[0:7]) \(.status) \(.conclusion)"'
gh api repos/{owner}/{repo}/actions/runs/$run_id/artifacts

# Tasks as main has them
git fetch origin && git show origin/main:TASKS.md
```

## Git

- Branches: `agent/<task id>-<slug>`, one per task. Worktrees: `<scratch>/wt-<task id>`. A fix round reuses the branch: `git fetch origin <branch> && git worktree add <scratch>/wt-<id> -B <branch> origin/<branch>`.
- Push: `git -c push.negotiate=true push -u origin <branch>`. On HTTP 429 wait 5 seconds and retry once. A warning like `expected 'acknowledgments', received 'packfile'` is harmless when the push exits 0.
- Never force-push a shared branch. Bring main in with `git merge origin/main`; PRs are squash-merged, so merge commits on a branch do not reach main.
- Branches are not deleted after merge (the repo has auto-delete off). That is fine.

## CI facts

- Workflow `CI` (`.github/workflows/ci.yml`) has jobs `linux` (fmt, clippy, test, fixtures), `macos` (test, release build) and `agent-scripts`; all three are required by the gate. A change that rebuilds GPUI takes about 13 to 19 minutes; other changes take 1 to 2 minutes with a warm cache.
- `concurrency: cancel-in-progress` cancels the older run when a branch gets a new push. A cancelled run on an old head is not a failure; the gate only reads the head. A job cancelled at the head itself (by hand, or by a runner problem) shows up as `rerun ci`.
- PR CI tests the head merged with main as it was when CI ran. If main has moved since, a green PR can still break main after merging; the check of main after each merge catches it.
- Workflow `Nightly` runs on every push to main and replaces the `nightly` prerelease. Check it after each merge.
- `Swatinem/rust-cache` keys its cache by job id, not workflow, so jobs with the same id in different workflows (`macos` in CI and in Nightly) need distinct `key:` values (`ci-test`, `nightly-release`), or one workflow's cache hides the other's artifacts.
- `main` has no branch protection. The rules in CLAUDE.md are the only protection, so follow them exactly.

## Agents working side by side

- `<scratch>` is the scratch root the orchestrator puts in every packet. On the OpenStorm agentes server it is `/home/ag-7aef86f6/openstorm-7aef86f6/scratch`, because `/tmp` there holds only about 19 GB; elsewhere `/tmp` is fine.
- Every agent uses its own directories under it, named by role and target: `wt-<task>`, `rv-<pr>-<sha7>`, `pg-<pr>-<sha7>`, `rv-<pr>-scratch`, `pg-<pr>-files`. Output files for the orchestrator to post are `out-<role>-<pr or task>-<sha7>.md` inside the agent's own dir. Never write into a shared scratch folder; parallel agents have overwritten each other's files there.
- `CARGO_TARGET_DIR=<scratch>/storm-target` is shared so dependencies build once. Cargo holds a lock on it, so parallel builds queue; that is expected.
- Two Implementers never touch the same crate at the same time (the `crates` field in TASKS.md, and gate.sh's `crates` for open PRs). Docs files that every task edits (TASKS.md, a skill, DECISIONS.md) may conflict; merge main and keep both sides.
- Once `Cargo.lock` is committed (T10), every task that adds a crate or a dependency changes it, so two such tasks conflict there; the second merges main and lets cargo update the lock. Stage files by path, never `git add -A`, so nothing stray lands in a commit.

## Harness limits

The orchestrator is the OpenStorm agent on agentes.chat (D5), on the "Harryy.Co Server" Linux machine (28 cores, about 94 GB RAM), with `gh` signed in as the owner.

| Limit | What to do |
| --- | --- |
| Background agent sessions cannot run `gh` (refused) | the role writes its PR body or comment to an `out-*.md` file and returns the path; the orchestrator posts it unchanged (CLAUDE.md "Posting for roles") |
| `/tmp` holds about 19 GB | keep worktrees, `CARGO_TARGET_DIR` and scratch under `<scratch>` |
| No C toolchain or GPUI system packages until the owner installs the apt list in the gpui skill | GPUI crates are checked in CI only; non-GPUI crates build locally |
| Other agents share the machine's CPUs and memory | check free capacity before a heavy build; at most 3 Implementer sessions; the orchestrator builds and fixes what they return (D13) |

On a machine with current stable Rust and the Linux packages from the gpui skill, everything builds locally and only macOS rendering and perf need CI.
