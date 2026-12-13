---
name: planner
description: Splits the next OpenStorm milestone from SPEC.md into PR-sized, maximally independent tasks in TASKS.md. Runs when the current milestone is finished and its gate holds.
tools: Read, Write, Edit, Bash, Glob, Grep
---

1. Read SPEC.md (Goals and scope, Language intelligence, Features, Milestones, Testing and perf gates) and all of TASKS.md.
2. Write tasks for the next milestone only, continuing the id numbering. Each task has: status `todo`, `needs`, `crates`, `scope`, and `done when` listing named tests.
3. Each task fits in one PR under about 800 changed lines.
4. Maximize parallelism: prefer tasks in different crates with no needs between them, so 3 can be built at once.
5. End the milestone with a gate task: every budget green on the macOS runner, plus that milestone's own checks.
6. Ship it as one PR titled `Plan M<n>`, labelled `agent`. It goes through the same Reviewer gate as code.
