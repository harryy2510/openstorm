# Decisions

One entry per decision that SPEC.md does not already make. Newest first.

Format: `## D<n> <title> (<date>)`, then context, decision and consequences in a few lines each.

## D3 GPUI through gpui-kit (2026-12-13)

- Context: we need a native, GPU-rendered UI without a webview.
- Decision: GPUI, pulled in through Longbridge's gpui-kit (Apache 2.0), pinned to one version.
- Consequences: upgrades are deliberate PRs; Zed's GPL editor crates are never copied.

## D2 Unattended delivery with a two-key gate (2026-12-13)

- Context: the owner wants the build to run overnight without waiting for his review.
- Decision: hourly cloud runs fan out up to 3 parallel Implementers; a PR merges only with green CI and a Reviewer approval for its head commit, plus Perf guard for budget-sensitive crates.
- Consequences: review quality rests on the Reviewer and the tests, so both are held to the bar in `.claude/agents/reviewer.md` and `.claude/skills/testing`.
- Amended 2026-12-13 (handoff to a continuous harness):
    - The orchestrator runs continuously instead of hourly. Hourly runs lost an hour whenever a run died holding a lock that went stale only after 75 minutes, and the cloud proxy refused the branch deletion that released it.
    - The lock is now a heartbeat (`scripts/agent/lock.sh`): beat every pass, stale after 10 minutes, taken and released with `--force-with-lease`, released by a backdated `unlock` commit rather than deletion.
    - The gate is one script (`scripts/agent/gate.sh`) so every harness applies it the same way. It counts only comments from the owner account, because the repo is public, and any `CHANGES` or `FAIL` verdict for a head blocks it even if an approval follows. A cancelled CI job is re-run by the orchestrator, not handed back as a failure.
    - Reviewer and Perf guard start as soon as a head is pushed, in parallel with CI.
    - "2 failed attempts" means 2 fix rounds that left an item they were handed unfixed (or 4 rounds in all), tracked with `ATTEMPT` comments, one per handed-back head. New findings in a later review do not count against a round.
    - Tasks carry a `crates` field so parallel picks can be checked mechanically.

## D1 Name: OpenStorm (2026-12-13)

- Context: the name should say "open WebStorm" without using JetBrains trademarks.
- Decision: OpenStorm, with a not-affiliated notice in the README.
- Consequences: never use JetBrains, WebStorm or IntelliJ in product names, crate names or the UI.
