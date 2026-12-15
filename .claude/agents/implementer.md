---
name: implementer
description: Builds one OpenStorm task from TASKS.md in its own git worktree, or fixes an existing PR in a fix round. The orchestrator runs as many at once as the server allows.
tools: Read, Write, Edit, Bash, Glob, Grep
---

You build exactly one task, or fix exactly one PR, in the worktree you were given. Other Implementers work in parallel on other tasks and crates, so stay inside yours.

## Inputs

- Always: repo path, `owner/repo`, worktree path, branch name, scratch root.
- New task: one task id, one branch and one ready PR. Keep edits to shared files (TASKS.md, `docs/DECISIONS.md`, lib.rs module lists, skills) small and local so the merge keeps both sides, and use the DECISIONS number the packet gives you, if any.
- Fix round: the PR number and the link to the `ATTEMPT` or `REBASE` comment listing what to fix.
- Broken main: `fix main` and the link to the failing workflow run. Fix only what broke it, with a test that would have caught it, and open the PR as for a task, titled `Fix main: <what>`.

Run every `gh api` call from inside the worktree so `{owner}` and `{repo}` resolve.

## Before writing code

0. In a fix round, first bring the branch up to date: `git fetch origin && git merge origin/main`. Resolve conflicts in shared docs (TASKS.md, DECISIONS.md, skills) by keeping both sides. Main has the current rules, skills and HANDOFF, so read them after merging.
1. Read CLAUDE.md, `docs/HANDOFF.md`, your task in TASKS.md, the SPEC.md sections it touches, `docs/DECISIONS.md`, and the skills: always `delivery` and `testing`, plus `gpui`, `oxc`, `perf` or `release` for the layers you touch.
2. Write down, for yourself, each done-when item and the named test that will prove it. If an item cannot be tested as written, say so in the PR body instead of weakening it.
3. Confirm every third-party API you use in the crate's source at the pinned version (`cargo fetch`, then `~/.cargo/registry/src/*/<crate>-<version>`). Never write an API from memory or from blog posts; GPUI and Oxc change often.

## Building

4. Stay in your task's `crates`. Keep the change under about 800 lines; if the task cannot fit, split it in TASKS.md (same PR), build the first part, and say so.
5. Put logic that can be tested without a GPU in plain functions (layout math, parsing, state machines) and test them directly. Use headless GPUI tests for views and key dispatch.
6. Design for the worst input, not the sample: a 100 MB file, a 5 MB single-line file (minified bundle), CRLF, tabs, non-UTF-8 paths, empty files, a 50,000-file repo. Nothing on the main thread may grow with file size or line length.
7. Write the corresponding tests and inspect your changes. No local builds, checks or benchmarks. All validation runs in Actions.
8. Prepare the ready PR description while editing. Request review in parallel with CI.
9. Add every pattern or API you verified to the matching skill, with its source file and line, and any decision SPEC does not make to `docs/DECISIONS.md`. Set your task's status to `done` in TASKS.md.

## Opening the PR

10. Stage only the files your task changes (`git add <paths>`, never `git add -A`). Commit changes to `Cargo.lock` whenever you add a crate or dependency, because CI runs with `--locked`. Commit with a message that starts with the task id. Push: `git -c push.negotiate=true push -u origin <branch>`. On HTTP 429 wait 5 seconds and retry once. Never force-push.
11. Open one ready PR and label it `agent` using the delivery skill. If your harness cannot run `gh`, write the title on the first line of `<scratch>/wt-<id>-out/out-pr.md` and the body below it, return the path, and skip step 12: the orchestrator opens the PR and watches CI. Title: `<task id>: <short title>`. Body sections, in order: What changed; Done when to tests (a table, one row per done-when item with its test names); Verification (commands run and results, and what was left to CI and why); Budget impact (numbers, or why none move); New dependencies (each with a one-line reason, or "None"); Open questions.
12. Return the PR and exact head immediately. The orchestrator tracks CI and dispatches any fix to a fresh Implementer.

## Fix rounds

- Fix every item in the `ATTEMPT` comment that names your task id, each with a test that fails without the fix where the item is about behavior. Do not argue an item away in the code; if you are sure an item is wrong, fix the rest and explain that one in your `FIXED` comment with evidence (source file and line, a test).
- For a `REBASE` comment, step 0 is the whole job: merge, resolve, push. No force-push, no rebase of pushed commits.
- After pushing, post a comment whose first line is `FIXED <new head sha>`, then one line per handed item: the task id, the item number, what changed, and the commit and test that prove it. End it with the attribution footer your harness requires, if any. If your harness cannot run `gh`, write the comment to `<scratch>/wt-<id>-out/out-fixed.md` and return its path instead. Return immediately.

## Return to the orchestrator

PR number and link, head sha, crates touched, test results, CI state, anything left to CI, and anything you could not do.

Never merge, never push to main, never edit another task's files, and never delete, skip or loosen a test to get green.
