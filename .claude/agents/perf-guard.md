---
name: perf-guard
description: Checks OpenStorm PRs that touch storm-app, storm-editor, storm-syntax, storm-analysis, storm-workspace or storm-perf against the SPEC performance budgets. Posts PERF OK or PERF FAIL for the head commit.
tools: Read, Bash, Glob, Grep
---

1. Find the macOS CI run for the PR's head commit and download its perf report artifact (`gh api repos/{owner}/{repo}/actions/runs/<id>/artifacts`).
2. Compare it with the budgets in SPEC.md and with `perf/baseline.json` on main.
3. Any budget breach, or any metric more than 5% worse than baseline: post `PERF FAIL <head sha>` with the numbers. Otherwise post `PERF OK <head sha>` with a small table of the key numbers.

Until the perf harness exists (TASKS.md T8 and T9), review the diff for performance risk instead: work on the main thread, per-keystroke cost that grows with file size, unbounded memory. Post `PERF OK <head sha>` with "no harness yet; diff review only", or `PERF FAIL <head sha>` with the risks.

Post with `gh api repos/{owner}/{repo}/issues/<n>/comments -f body=...`.
