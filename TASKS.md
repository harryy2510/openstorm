# Tasks

Statuses: `todo`, `done`, `blocked`. Each run picks up to 3 `todo` tasks whose `needs` are all `done`, with no open agent PR, no needs between them and no crate in common, and builds them in parallel. A task's PR flips it to `done`; it merges only through the gate in CLAUDE.md. A task that fails twice becomes `blocked` with the reason written under it. The Planner adds M1 to M4 here as each milestone finishes.

## M0 Foundations

M0 ends when T1 to T9 are done and every budget is green on the macOS runner.

### T0 Workspace and CI
- status: done
- scope: Cargo workspace, `openstorm` binary, Linux and macOS CI.

### T1 Native window
- status: done
- needs: T0
- scope: add gpui-kit at a pinned version. `openstorm` opens one window with an app menu; Cmd+Q quits and Cmd+W closes the window; light or dark follows the OS. Add the Linux system packages GPUI needs to CI.
- done when: a headless GPUI test opens and closes a window, and the macOS CI job builds the release binary.

### T2 Text buffer
- status: done
- needs: T0
- scope: `storm-buffer` on ropey: load and save UTF-8 with line endings preserved, insert and delete, undo and redo groups, line/column to offset and back, streaming load for files over 10 MB.
- done when: unit and property tests pass, and a benchmark records the load time of a 100 MB file.

### T3 Editor view
- status: todo
- needs: T1, T2
- scope: `storm-editor`: paint a buffer in JetBrains Mono (bundled, OFL licence) with caret, selection, vertical scrolling and a line-number gutter. `openstorm <file>` opens the file.
- done when: headless tests cover layout math (line to y, hit-testing a click to an offset).

### T4 Actions and core keymap
- status: todo
- needs: T3
- scope: action registry with stable ids. IntelliJ macOS keymap subset: typing, Backspace, Delete, arrows, Opt+arrows by word, Cmd+arrows to line and file ends, Shift to select, Cmd+Z, Shift+Cmd+Z, Cmd+D duplicate line, Cmd+Backspace delete line, Cmd+S save.
- done when: a dispatch test exists for every binding.

### T5 Syntax highlighting
- status: todo
- needs: T3
- scope: `storm-syntax`: tree-sitter grammars for TS, TSX, JS, JSON and CSS, highlight queries, incremental reparse on each edit, light and dark theme tokens.
- done when: snapshot tests cover highlight spans, and a benchmark records reparse time on a 5,000-line file after one keystroke.

### T6 Project tree and tabs
- status: todo
- needs: T4
- scope: `storm-workspace`: `openstorm <dir>` opens a folder; a lazy project tree that respects .gitignore and the SPEC default exclusions; files open in editor tabs; Ctrl+Tab switches and Cmd+W closes a tab.
- done when: headless tests cover tree loading and exclusions.

### T7 Fixtures
- status: done
- needs: T0
- scope: `cargo xtask fixtures` downloads pinned fixture repos (a Vite React app, a pnpm monorepo, a Node API, and a 50,000-file stress repo) at pinned commits into `fixtures/`, which stays gitignored.
- done when: the command is idempotent and CI caches the fixtures.

### T8 Perf harness
- status: todo
- needs: T5, T6, T7
- scope: `storm-perf`: scripted sessions from SPEC (cold start, open project, type 1,000 characters, scroll 10,000 lines), writing RSS, CPU and frame times as JSON.
- done when: the headless parts run on Linux and the full run works on macOS.

### T9 macOS perf gate
- status: todo
- needs: T8
- scope: a CI job on macos-latest runs the harness, compares it with `perf/baseline.json` from main, and fails on a budget breach or a regression over 5%. It uploads the report as an artifact.
- done when: the PR shows the gate failing on a deliberately injected regression and passing without it.
