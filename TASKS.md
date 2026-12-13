# Tasks

Statuses: `todo`, `done`, `blocked`. Each task lists `needs` (tasks that must be `done` on main first) and `crates` (every crate, workflow or top-level directory it edits).

The orchestrator bundles 5 or 6 ready tasks into one batch branch `agent/batch-<name>` and one PR (D7), and runs their Implementers in parallel; there is no fixed cap, it sizes the number to the server. It picks `todo` tasks whose `needs` are all `done`, that have no open agent PR, no needs between them, and `crates` that overlap neither each other nor any running task or open agent PR. For a task that already has an open PR, the PR's `crates` come from `scripts/agent/gate.sh`. Needs and statuses are read from main (`git show origin/main:TASKS.md`). It prefers the task with the most tasks downstream of it. A batch PR sets every bundled task to `done`, and it merges only through the gate in CLAUDE.md. A task becomes `blocked` after 2 failed fix attempts or 4 in all (CLAUDE.md "Fix rounds and blocked tasks"), with the reason written under it. The Planner adds M1 to M4 here as each milestone finishes.

## M0 Foundations

M0 ends when every task below is done and every budget is green on the macOS runner.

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
- status: done
- needs: T1, T2
- scope: `storm-editor`: paint a buffer in JetBrains Mono (bundled, OFL licence) with caret, selection, vertical scrolling and a line-number gutter. `openstorm <file>` opens the file.
- done when: headless tests cover layout math (line to y, hit-testing a click to an offset).

### T4 Actions and core keymap
- status: done
- needs: T3, T12
- crates: storm-app, storm-editor
- scope: action registry with stable ids. IntelliJ macOS keymap subset: typing, Backspace, Delete, arrows, Opt+arrows by word, Cmd+arrows to line and file ends, Shift to select, Cmd+Z, Shift+Cmd+Z, Cmd+D duplicate line, Cmd+Backspace delete line, Cmd+S save.
- done when: a dispatch test exists for every binding.
- note (from the review of T3, PR #4): drag selection stops when the pointer leaves the editor, because GPUI mouse listeners only fire while hovered (`gpui-pre` elements/div.rs:302-312). Keep extending the selection after the pointer leaves the editor's bounds (`on_mouse_up_out` for the release, or a window-level listener for the moves), and autoscroll while the pointer is above or below the editor.

### T5 Syntax highlighting
- status: done
- needs: T3
- crates: storm-syntax
- scope: `storm-syntax`: tree-sitter grammars for TS, TSX, JS, JSON and CSS, highlight queries, incremental reparse on each edit, light and dark theme tokens.
- done when: snapshot tests cover highlight spans, and a benchmark records reparse time on a 5,000-line file after one keystroke.

### T6 Project tree and tabs
- status: done
- needs: T4
- crates: storm-workspace, storm-app
- scope: `storm-workspace`: `openstorm <dir>` opens a folder; a lazy project tree that respects .gitignore and the SPEC default exclusions; files open in editor tabs; Ctrl+Tab switches and Cmd+W closes a tab.
- done when: headless tests cover tree loading and exclusions.

### T7 Fixtures
- status: done
- needs: T0
- scope: `cargo xtask fixtures` downloads pinned fixture repos (a Vite React app, a pnpm monorepo, a Node API, and a 50,000-file stress repo) at pinned commits into `fixtures/`, which stays gitignored.
- done when: the command is idempotent and CI caches the fixtures.

### T8 Perf harness
- status: done
- needs: T6, T7, T14
- crates: storm-perf, storm-app, storm-editor
- scope: `storm-perf`: scripted sessions from SPEC (cold start, open project, type 1,000 characters, scroll 10,000 lines), writing RSS, CPU and frame times as JSON.
- done when: the headless parts run on Linux and the full run works on macOS.

### T9 macOS perf gate
- status: done
- needs: T8
- crates: .github/workflows, perf
- scope: a CI job on macos-latest runs the harness, compares it with `perf/baseline.json` from main, and fails on a budget breach or a regression over 5%. It uploads the report as an artifact.
- done when: the PR shows the gate failing on a deliberately injected regression and passing without it.

### T10 Reproducible builds
- status: done
- needs: T3
- crates: Cargo.toml, Cargo.lock, .github/workflows
- scope: commit `Cargo.lock` and pass `--locked` to every cargo command in `ci.yml` and `nightly.yml`. Today about 850 crates resolve fresh on every run, so a semver-compatible upstream release can turn main red with no code change, and no nightly can be rebuilt from its sha. Generate the lock with the stable Rust that CI uses, because the resolver is MSRV-aware and an older toolchain picks older versions. If your toolchain is older than CI's, push a temporary commit whose linux job runs `cargo generate-lockfile` and uploads `Cargo.lock` as an artifact, download it, commit it, and drop the temporary step. It needs T3 so the lock includes storm-editor and PR #4 is not caught by `--locked`. Found by the retro review of T1 (PR #2).
- done when: CI is green on Linux and macOS with `--locked`, and a CI step fails if `cargo metadata --locked --format-version 1` would change the lock.

### T11 App shell follow-ups
- status: done
- needs: T3, T10
- crates: storm-app, .github/workflows
- scope: from the retro review of T1 (PR #2). (1) macOS keeps the app running after its last window closes, but clicking the Dock icon does nothing: add a `storm_app` function that opens the main window when none is open and register it with the app's reopen callback. (2) Nightly release notes gain the `xattr -dr com.apple.quarantine /Applications/OpenStorm.app` step. (3) Packaging fails if the version read from `Cargo.toml` is empty, and checks the packaged `CFBundleIdentifier` against the release skill.
- done when: a headless GPUI test opens the main window, closes it with Cmd+W, calls the reopen function and sees exactly one window, then calls it again with a window open and still sees one; nightly.yml checks `plutil -extract CFBundleIdentifier raw` and a non-empty version; the next nightly's release body contains the xattr command.

### T12 Buffer save and undo hardening
- status: done
- needs: T2
- crates: storm-buffer
- scope: from the retro review of T2 (PR #1). Keep `Buffer::load` and the read API unchanged. (1) `Buffer::snapshot() -> Snapshot` holds a rope clone, the BOM flag and a version; `Snapshot` is `Send`; taking one ends the open undo group. The atomic write moves to `Snapshot::save(&self, path)`, and `Buffer::mark_saved(version)` marks only that version, so a save can run off the main thread without losing edits made meanwhile. (2) Each save writes a unique temp file (pid plus counter) opened with `create_new(true)`, retrying on `AlreadyExists`, so a planted symlink or a second save cannot corrupt it. (3) Saving over an existing read-only file returns `PermissionDenied` and writes nothing. (4) Undo history is capped by group count (default 100) and by total bytes, oldest first; deleted text is stored as a `Rope` slice copy, not a `String`; once history has been dropped, an empty undo stack no longer reads as unmodified.
- done when: tests show that snapshot, edit, save the snapshot, `mark_saved(version)` leaves `is_modified()` true with the snapshot text on disk, and undoing the later edit makes it false; a static assertion that `Snapshot: Send`; with a symlink planted at the old fixed temp name, its target is unchanged after a save and the saved file is a regular file; two snapshots saved to one path from two threads leave one complete version on disk; saving over a 0444 file returns `PermissionDenied` and leaves its bytes and mode unchanged; after cap + 10 single-edit groups exactly cap undos succeed; one edit larger than the byte cap drops all older groups; after history is dropped, undoing everything still reports `is_modified()`; the edit proptest checks the text after each single undo against the model.

### T13 Fixtures hardening
- status: done
- needs: T7
- crates: xtask
- scope: from the retro review of T7 (PR #3). (1) If `fixtures/<name>/.git` exists but is not a valid git dir, `git -C` walks up to the OpenStorm repo and its fetch, `checkout --force` and `clean` run there, making the repo shallow, moving HEAD and losing uncommitted edits. Run every fixture git call with explicit `--git-dir=<dest>/.git --work-tree=<dest>`, and treat a `.git` that git rejects as broken: delete the fixture and re-init. (2) "Up to date" only compares HEAD: when HEAD matches, run `git status --porcelain --ignored`, and if it prints anything or fails, `reset --hard` and `clean -fdx`. (3) The workspace root is compiled in with `env!("CARGO_MANIFEST_DIR")`, so with the shared `CARGO_TARGET_DIR` a run in one worktree syncs another worktree's `fixtures/`: read the root at runtime and fail clearly when it cannot be found.
- done when: a test creates an empty `fixtures/app/.git` inside a temp parent repo with a committed file, an uncommitted edit and no `.git/shallow`, and after sync the fixture is at its pin while the parent's HEAD, edit and non-shallow state are unchanged; a test syncs, edits a tracked file, adds an untracked and an ignored file, syncs the same pin, and finds the tracked file restored and both extras gone, then one more sync returns `UpToDate`; an integration test runs the xtask binary with a root whose `fixtures` is a regular file and it exits non-zero naming that path, with no network call.

### T14 Highlighting in the editor
- status: done
- needs: T4, T5, T12
- crates: storm-editor
- scope: wire `storm-syntax` into `storm-editor`. Each edit sends the change and the buffer version (from T12's snapshot API) to an incremental reparse on the background executor; the editor paints the visible lines with the latest highlight spans in theme colors, and drops results for a buffer version that is no longer current. SPEC's "open project to first highlighted file" budget depends on this, so T8 needs it.
- done when: headless tests show that a TS buffer's visible lines get keyword and string colors after the parse settles; that after an edit the colors follow the new text; and that a parse result for an old version is dropped. A benchmark records the time from an edit to new spans on a 5,000-line file.

### T15 Wide glyphs and combining marks
- status: done
- needs: T3
- crates: storm-editor
- scope: from the review of T3 (PR #4); D4 defers it. The editor lays text on a grid of one cell per char (tabs aside), so CJK and emoji, which take two cells, and combining marks, which take none, put the caret, selection and clicks out of line with the shaped text. Map char columns to display cells with char widths (two for wide chars, zero for combining marks) in `layout.rs`, and use the map for the caret, selection, hit-testing and the clip of long lines. Keep the cost bounded by the visible width.
- done when: layout tests cover a line with CJK, an emoji and a combining mark: caret x, selection span, a click on either half of a wide char, and a clip that does not cut a wide char in half; the 5 MB single-line test still passes.
