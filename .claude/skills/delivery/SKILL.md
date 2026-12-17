---
name: delivery
description: How OpenStorm work moves from task to merged PR - the gate script, GitHub REST recipes, the comment protocol, CI facts and environment limits. Read before orchestrating, implementing, reviewing or planning.
---

# Delivering OpenStorm

CLAUDE.md says what the loop does. This skill says how, with commands verified against the live repo on 2026-12-13. Run every command from inside the repo: `gh api` fills `{owner}` and `{repo}` from the git remote.

## Continuous dispatch

Use one orchestrator. Before dispatch, reconcile main, open PRs and active worktrees. Give each independent task a separate Implementer, worktree and ready PR. No batch barrier or fixed worker limit. Push immediately, then review and dispatch more work while CI runs. Read the first failed job as soon as it finishes and send a fresh Implementer the exact head and findings. Keep a single fix owner per head. Use the gate again after every result. Plan ahead before ready work runs out.

All validation runs in GitHub Actions. Read logs and artifacts remotely. The test command below documents the CI job only. Never run local builds, tests, fixtures, lint or benchmarks.

## Scripts

| Command | Does | Exit codes |
| --- | --- | --- |
| `scripts/agent/gate.sh <pr>` | prints the gate state as `key=value` lines | 0, 1 a GitHub call failed, 2 usage or environment |
| `scripts/agent/gate.sh <pr> --json` | the same as one JSON object | as above |
| `scripts/agent/gate.sh <pr> --merge` | squash-merges pinned to the head, only on `MERGE` | 0 merged, 5 refused, 1 call failed |
| `scripts/agent/gate.sh <pr> --dump` | the filtered API input gate.jq reads, for new test cases | 0, 1 |
| `bash scripts/agent/test.sh` | gate tests in Actions (CI job `agent-scripts`) | 0 pass |

gate.sh needs bash 4.4 or newer (macOS ships 3.2: `brew install bash`), `git`, `jq` and `gh`. gate.sh reads the repo from the origin remote (https, ssh or scp style) or `AGENT_REPO`, and keeps only the fields it needs, so huge diffs and threads are fine.

`gate.sh` output keys: `decision`, `reasons`, `todo` (what is still missing even when the decision is FIX), `crates` (what the PR edits, without shared docs; use it for the parallel-safety check), `ci`, `failing`, `rerun_job_ids`, `review`, `perf_required`, `perf`, `mergeable`, `attempts` (distinct heads handed back with `ATTEMPT`), `handed_off` (an `ATTEMPT` or `REBASE` exists for the current head).

Decisions: `MERGE` (all keys present, mergeable), `FIX` (red checks by name, review changes, perf fail, merge conflict), `WAIT` (start reviewer, start perf guard, rerun ci for cancelled jobs, wait for ci, wait for mergeable), `SKIP` (no `agent` label, a fork, a draft, a base other than main, or a `BLOCKED` comment), `CLOSED`. Only OWNER comments count by default, because the repo is public and anyone can comment. Any `CHANGES` or `FAIL` verdict for the head blocks, even if an approval follows. The latest run of each check name counts, so a re-run replaces an older failure; `cancelled` and `stale` runs ask for a re-run, and `timed_out` is red.

## GitHub REST recipes

For [Actions artifact ZIPs](https://docs.github.com/en/rest/actions/artifacts#download-an-artifact), use the default `gh api` headers and follow the redirect. Asking for `application/octet-stream` here produced HTTP 415. Only the [release asset download](https://docs.github.com/en/rest/releases/assets#get-a-release-asset) needs `-H 'Accept: application/octet-stream'` to request bytes instead of metadata. See `scripts/reference/inputs/resolve.py:125-135` and `test_download_media_types`.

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

- Linux CI uses the runner’s [Ubuntu sources](https://ubuntu.com/server/docs/how-to/software/package-management/) for both package update and install. APT reads `Dir::Etc::sourcelist` and scans `Dir::Etc::sourceparts` separately ([apt-pkg/sourcelist.cc:289-313](https://github.com/Debian/apt/blob/main/apt-pkg/sourcelist.cc#L289-L313)). Set the latter to `/dev/null` for both commands so failures on unrelated feeds cannot block the job. Keep Ubuntu’s configured signature checks.
- Workflow `CI` (`.github/workflows/ci.yml`) has jobs `linux` (fmt, clippy, test, fixtures), `macos` (test, release build) and `agent-scripts`; all three are required by the gate. Keep full workspace coverage on every head (SPEC, Testing and perf gates). Cargo reuses fresh dependency artifacts. Both PR jobs restore registry and target caches but only main saves them. PR merge refs cannot seed sibling PRs. Linux omits dev debug symbols to reduce cache size. Release and macOS profiles stay unchanged.
- `concurrency: cancel-in-progress` cancels the older run when a branch gets a new push. A cancelled run on an old head is not a failure; the gate only reads the head. A job cancelled at the head itself (by hand, or by a runner problem) shows up as `rerun ci`.
- PR CI tests the head merged with main as it was when CI ran. If main has moved since, a green PR can still break main after merging; the check of main after each merge catches it.
- Workflow `Nightly` runs on every push to main and replaces the `nightly` prerelease. Check it after each merge.
- `Swatinem/rust-cache` keys its cache by job id, not workflow, so jobs with the same id in different workflows (`macos` in CI and in Nightly) need distinct `key:` values (`ci-test`, `nightly-release`), or one workflow's cache hides the other's artifacts.
- `main` has no branch protection. The rules in CLAUDE.md are the only protection, so follow them exactly.

## Agents working side by side

- `<scratch>` is the agent's scratch root. On the OpenStorm agentes server it is `/home/ag-7aef86f6/openstorm-7aef86f6/scratch`, because `/tmp` there holds only about 19 GB; elsewhere `/tmp` is fine.
- Directories under it are named by target: `wt-<task>` for worktrees, `rv-<pr>-<sha7>` for checking a head. Comment bodies go in files next to them and are posted with `-F body=@<file>`.
- Prefer separate crates. For independent changes in a shared crate, assign separate modules and coordinate common registration points. Serialize edits that depend on each other. Merge main for conflicts, preserve both changes and review the new head. Stage files by path.

## Harness limits

The orchestrator is the OpenStorm agent on agentes.chat (D5), on the "Harryy.Co Server" Linux machine (28 cores, about 94 GB RAM), with `gh` signed in as the owner.

Keep worktrees and downloads under scratch because `/tmp` is small. Check free capacity before heavy work. For CI waits, prefer a completion event. Otherwise schedule a return within three minutes. The watchdog is for recovery only.

## Public candidate logs

Run `python3 -B scripts/reference/inputs/candidate.py "$SHA"` for the published main commit. Compare the SHA, CI run ID and attempt with the measured manifest. The [attempt jobs endpoint](https://docs.github.com/en/rest/actions/workflow-jobs#list-jobs-for-a-workflow-run-attempt) accepts up to 100 jobs per page. Follow every page and use the returned step numbers, which can have gaps (`scripts/reference/inputs/candidate.py:26-53`). GitHub names the unnamed workspace steps `Run cargo test --locked --workspace` ([Linux](https://github.com/harryy2510/openstorm/actions/runs/49947158605/job/153949628763#step:9:1), [macOS](https://github.com/harryy2510/openstorm/actions/runs/49947158605/job/153949628451#step:6:1)). Inspect the individual results in those logs and the separate launches before T66 acceptance.
