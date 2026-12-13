---
name: testing
description: OpenStorm test layers, conventions and flaky-test policy. Read before writing or changing any test.
---

# Testing in OpenStorm

| Layer | Tool | Where | Runs on |
| --- | --- | --- | --- |
| Unit | cargo test | `mod tests` next to the code | Linux and macOS CI |
| Property | proptest | buffer, offsets, ranges, edits | Linux and macOS CI |
| Snapshot | insta | highlight spans, analysis output; files in `snapshots/` | Linux and macOS CI |
| Headless UI | GPUI test context | views, actions, keymap dispatch | Linux and macOS CI |
| Golden fixtures | `cargo xtask fixtures` repos | analysis, search, tree loading on real code | Linux CI |
| Type server | pinned TypeScript 7 binary | LSP client and lifecycle | Linux CI |
| Benchmarks | divan in `benches/`, storm-perf | budgets | macOS CI decides |

## Conventions

- Every done-when item maps to a named test, listed in the PR body.
- Test names say the behavior: `rename_updates_imports_in_other_files`, not `test_rename_2`.
- A test must fail if the behavior breaks. No tautologies, no snapshots of empty output, no "doesn't panic" as the only assertion.
- Review snapshot changes with `cargo insta review` before committing them; never accept blindly.
- Fixtures are downloaded at pinned commits, never vendored into the repo.

## Flaky tests

A flaky test is fixed in the same run, or marked `#[ignore = "flaky: <issue link>"]` with an issue opened. Never re-run CI hoping it passes.
