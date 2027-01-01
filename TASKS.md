# Tasks

Statuses: `todo`, `done`, `blocked`. Each task lists `needs` (tasks that must be `done` on main first) and `crates` (every crate, workflow or top-level directory it edits).

Use one ready PR per task (D20). Dispatch independent work concurrently once all prerequisites are done on main. Check open PRs and active assignments first. Coordinate file ownership inside shared crates and reconcile shared edits before merge. Each PR marks only its own task done and passes the gate in CLAUDE.md. A task becomes `blocked` after 2 failed fix attempts or 4 in all (CLAUDE.md "Fix rounds and blocked tasks"), with the reason written under it. The Planner adds M1 to M4 here as the ready queue runs low.

## M0 Foundations

M0 ends when every task below is done and every budget is green on the reference MacBook (D15).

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
- scope: a CI job on macos-latest runs the harness on the PR and on main's last binaries side by side, and fails on a regression over 5%; SPEC budgets are shown there and gated on the reference MacBook (D15). It uploads the reports as an artifact.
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

## M1 Daily editor

M1 closes when every task below is done, the reference budgets are green (D15), and the owner confirms the real-project workday listed in HANDOFF. M2 work proceeds while the workday is pending (D17). First batch, no needs between them and no shared crates: T16 (storm-editor), T17 (storm-workspace), T18 (storm-ui), T20 (storm-search), T26 (storm-format). Then T19, T21, T23, T25, T28, then T22, T27, then T24, T29, and T30 last. Critical paths: T20, T22, T24, T30 and T20, T21, T29, T30.

### T16 Editor keymap, IntelliJ editing subset
- status: done
- needs: T4
- crates: storm-editor
- scope: the IntelliJ macOS editing actions the daily loop needs, as new action ids with bindings: Cmd+/ line comment (per-language comment token from storm-syntax's language table, read only), Shift+Cmd+Up/Down move line, Tab/Shift+Tab indent and outdent the selected lines, Enter keeps the line's indent and adds one level after `{`, `(` or `[`, typed `(`, `[`, `{`, quotes and backticks auto-close and skip over their closer, Opt+Up/Down extend and shrink selection by word, line and file, Cmd+L go to line:column.
- done when: a dispatch test per binding; tests for comment toggle on a mixed block (some lines already commented), move line at the first and last line, indent of a selection ending at column 0, auto-close skipping inside a string, and go to a line past the end.

### T17 Dirty tabs, save all and the file watcher
- status: done
- needs: T6
- crates: storm-workspace
- scope: tabs track modified state; closing a modified tab or quitting asks Save, Don't Save or Cancel (the prompt is a GPUI `window.prompt`); Cmd+S saves, Opt+Cmd+S saves all. A shared `notify` watcher (one per app, SPEC "Shared once") reloads unmodified open buffers on an external change and marks modified ones as changed on disk, and refreshes the project tree. Default exclusions apply to watch events.
- done when: headless tests: a modified tab's close shows the prompt and Cancel keeps it open; Don't Save closes without writing; an external write reloads an unmodified buffer within one event batch; an external write to a modified buffer leaves its text and flags the conflict; events under `node_modules` are dropped.

### T18 `storm-ui` components
- status: done
- needs: T6
- crates: storm-ui
- scope: new crate `storm-ui` on gpui-kit: theme tokens shared by the app (light and dark, no hard-coded colors outside it), a popup picker (text input, virtual list, Up/Down/Enter/Esc, match highlight ranges per item) and a dock with left and bottom tool-window slots that remember their size. No app wiring.
- done when: headless tests drive the picker with keys and check the selection and Enter result; the list renders only the visible rows of 50,000 items (counted with a test hook); the dock opens, resizes within limits and closes a panel.

### T19 Find and Replace in the editor
- status: done
- needs: T16
- crates: storm-editor
- scope: Cmd+F find bar and Cmd+R replace inside the editor: plain, match case, whole word and regex (the `regex` crate), every match highlighted in the visible lines, Enter / Cmd+G next, Shift+Cmd+G previous, Replace and Replace All as one undo group. Matching runs on the background executor per buffer version and is cancelled by the next edit or query.
- done when: tests for each mode, an invalid regex showing an error and no matches, wrap-around at the file end, Replace All as one undo, and a stale search result for an old version being dropped. A benchmark records find-all on a 10,000-line file.

### T20 `storm-search` file index and fuzzy match
- status: done
- needs: T6, T7
- crates: storm-search
- scope: new crate `storm-search`: a file list of the project built with `ignore` (gitignore plus SPEC default exclusions) on the background executor, kept current from watch events, and `nucleo-matcher` ranking for Go to File with path-segment and camel-hump matches. Results stream in batches so the first ones show before the whole list is scored.
- done when: tests for exclusions, ranking (`edcomp` finds `editor/component.ts` first, an exact file name beats a path match), and an update after a create and a delete event. A benchmark runs 100 queries on the 50,000-file fixture and records time to first results against the 30 ms budget.

### T21 Find in Files engine
- status: done
- needs: T20
- crates: storm-search
- scope: Find in Files on `grep-searcher` and `grep-regex` over the T20 file list: plain, case, whole word, regex and a file mask; results stream per file with line, column and a preview clipped to the visible width; a new query cancels the old one. Replace in Files returns per-file edits that the app applies as one undo per file.
- done when: tests for each mode, a binary file and a file over 10 MB skipped, cancellation stopping the walk, and replace edits that match a reference result. A benchmark on the 50,000-file fixture records time to first results against the 300 ms budget.

### T22 Search Everywhere, Go to File and Recent Files
- status: done
- needs: T18, T20
- crates: storm-app
- scope: double Shift opens Search Everywhere on the T18 picker with files (T20) and actions (the action registry's names); Shift+Cmd+O Go to File, Shift+Cmd+A Find Action, Cmd+E Recent Files (the last 50 opened files, per project). Enter opens the file in a tab or runs the action.
- done when: headless tests: double Shift opens the popup, a typed query lists the matching file first, Enter opens it in a tab, Esc closes with focus back in the editor, Find Action runs Save, and Recent Files lists the files in reverse open order.

### T23 `storm-terminal`
- status: done
- needs: T18
- crates: storm-terminal
- scope: new crate `storm-terminal` on `alacritty_terminal` 0.26: a PTY running the user's login shell in the project root, its reader on one thread (SPEC "Threads"), and a GPUI view that paints the grid in JetBrains Mono with ANSI colors from the theme, cursor, scrollback, selection and copy, and paste. Keys go to the PTY except the IDE's own bindings.
- done when: tests run `printf` through a real PTY and check the grid cells and colors; resize changes the PTY size; scrollback holds 10,000 lines and no more; the reader thread ends when the view is dropped.

### T24 Terminal tool window
- status: done
- needs: T22, T23
- crates: storm-app
- scope: Opt+F12 toggles a Terminal tool window in the bottom dock with tabs of terminals (Cmd+T new, Cmd+W closes the focused one); focus moves between the editor and the terminal with Esc and Opt+F12.
- done when: headless tests open the terminal with Opt+F12, type `echo hi` and see it in the grid, open a second tab, close it, and return focus to the editor with Esc.

### T25 Editor splits
- status: done
- needs: T17
- crates: storm-workspace
- scope: a pane tree in `storm-workspace`: split right and split down (actions with IntelliJ's ids, no default keys, as IntelliJ), each pane with its own tabs; Ctrl+Tab stays within the pane, and "Goto next splitter" moves focus to the next pane. The same file open in two panes shares one buffer and one undo history. Closing the last tab of a pane removes the pane.
- done when: tests: split right, open a file in both panes, an edit in one shows in the other, undo in either undoes it once; closing the last tab collapses the split; focus moves between panes.

### T26 Format with Oxfmt
- status: done
- needs: T6
- crates: storm-format
- scope: new crate `storm-format`: format TS, TSX, JS and JSON in process with Oxc's formatter. `oxc_formatter` is not on crates.io (only a 2023 placeholder; it is `publish = false` in the oxc repo), so depend on the oxc git repo at a pinned rev for it, and record the rev in DECISIONS so M2 takes every oxc crate from the same rev. Read `.oxfmtrc.json` / `.prettierrc` options the formatter supports. Formatting returns minimal edits, not a whole-text replace, so the caret and undo stay sane.
- done when: snapshot tests format each language; a file with a syntax error returns an error and no edits; config options change the output; edits applied to the input give the formatted text. A benchmark records formatting a 5,000-line file.

### T27 Reformat Code and format on save
- status: done
- needs: T19, T26
- crates: storm-editor, storm-app
- scope: Opt+Cmd+L Reformat Code (the selection or the whole file) and an opt-in format on save, applying T26's edits as one undo group off the main thread, dropped if the buffer changed meanwhile.
- done when: tests: Reformat Code produces the T26 output with one undo restoring the original; the caret stays on the same token; an edit while formatting drops the result; format on save writes the formatted text.

### T28 Highlighting through undo and the autoscroll tick
- status: done
- needs: T14
- crates: storm-editor
- scope: from the M0 review. Undo and redo re-run the incremental parse with the edit they apply, so colors never flash off; the drag autoscroll timer stops as soon as the pointer is back inside the editor or the button is up, so an idle window schedules no frames.
- done when: tests: after undo the spans match a fresh parse with no frame painted without colors in between (paint probe); after a drag ends no frame is requested (frame counter stays still for 1 s of executor time).

### T29 Perf sessions for M1
- status: done
- needs: T21, T22
- crates: storm-perf, storm-app, .github/workflows
- scope: two more harness sessions: 100 Search Everywhere queries on the 50,000-file fixture (time to first results, p50 and p99) and one Find in Files query on it (time to first results), with budget rows in `METRICS` and the fixture cached on the macOS runner. Main's app does not know the new sessions (it ignores an unknown `OPENSTORM_PERF` value), so the side-by-side run (D15) measures them on the PR alone until main has them.
- done when: the macOS CI job reports both metrics in the gate table, and a deliberately slowed matcher fails the gate.

### T30 M1 reference benchmark and manual checklist
- status: done
- needs: T16, T17, T19, T22, T24, T25, T27, T28, T29, T31, T32
- crates: docs
- scope: every budget green on the reference MacBook, the M1 checklist in HANDOFF, and tightened budgets.
- done when: a reference run of main's macOS binaries on the MacBook shows every metric under budget, and HANDOFF lists the manual pass the owner runs there.

### T31 Find in Files panel
- status: done
- needs: T21, T22
- crates: storm-app, storm-ui
- scope: Shift+Cmd+F shows streamed project matches with case, whole word, regex and a file mask. Tab switches fields, Enter opens the selected match at its line and column, and Esc returns focus to the editor.
- done when: the app test searches a project, filters by file mask and opens the match in the editor at the correct Unicode character offset.

### T32 Replace in Files panel
- status: done
- needs: T21, T31
- crates: storm-app, storm-editor, storm-search
- scope: Shift+Cmd+R previews the matching files and stages their replacements in editors. Every changed file gets one undo step. Validate open buffers and the disk snapshot before making any change. Review the edited files before saving as usual.
- done when: app tests stage the changes in two Unicode files and undo one file, files on disk are unchanged until save, and a changed file invalidates the plan before any editor is modified.

## M2 TS smarts

Start with T33 (Oxc file facts) and T34 (TypeScript transport). Build T35 and T36 when their prerequisites land. The analysis path to T47 runs through T33, T35, T37 and T46. The editor intelligence path runs through T34, T36, T41 and T43. T47 records the reference measurements and the manual checklist.

### T33 Oxc file facts
- status: done
- needs: T26, T30
- crates: storm-analysis
- scope: parse TS, TSX, JS and JSX with the workspace Oxc revision. Extract scopes, symbol declarations and references, outline spans, imports and exports in byte offsets.
- done when: fixtures assert scopes for shadowed bindings, import aliases, JSX, syntax recovery and Unicode spans.

### T34 TypeScript 7 LSP transport
- status: done
- needs: T30
- crates: storm-lsp, .github/workflows
- scope: implement bounded LSP stdio framing, typed requests, replies and notifications, cancellation, lifecycle and failure recovery for a configured TypeScript 7 executable.
- done when: fixtures cover parallel out-of-order replies, malformed and oversized frames, cancellation, timeout, exit and restart. A pinned TypeScript 7 smoke suite checks initialize, hover and shutdown.

### T35 Incremental project index
- status: done
- needs: T33, T17
- crates: storm-analysis, storm-workspace
- scope: build a cancellable Salsa project index with Oxc resolver, dependency tracking and file updates through the workspace watcher. Resolve tsconfig paths and imported declarations without indexing dependency trees wholesale.
- done when: golden tests verify symbol queries and resolution across a React project and a pnpm monorepo. A saved file invalidates its dependents and stale snapshots are dropped.

### T36 Live document sync and server ownership
- status: done
- needs: T34, T25
- crates: storm-lsp, storm-app
- scope: share one lazy type server per project across splits, send versioned incremental changes in the negotiated position encoding and cancel stale requests.
- done when: a fake server and the TypeScript 7 smoke suite verify UTF-16 changes after supplementary characters, unsaved diagnostics, shared split state, intentional shutdown and stale-result rejection.

### T37 Outline, breadcrumbs and symbol search
- status: done
- needs: T35, T22
- crates: storm-analysis, storm-search, storm-app, storm-ui
- scope: show file structure and breadcrumbs and add Go to Class and Go to Symbol to Search Everywhere.
- done when: app tests search project symbols, jump to the right span and keep the outline and breadcrumbs in sync after a save or cursor move.

### T38 Definition, usages and navigation history
- status: done
- needs: T35, T36, T37
- crates: storm-analysis, storm-lsp, storm-app
- scope: use the Oxc index for bindings and imports, and TypeScript for member definition and references. Connect result navigation to back and forward history.
- done when: fixture tests cover aliases, shadowing, Unicode selections, member fallback and back/forward after visiting a result in another file.

### T39 Refactor preview and rename
- status: done
- needs: T38, T32
- crates: storm-analysis, storm-lsp, storm-editor, storm-app, storm-ui
- scope: preview a rename using Oxc for bindings and exports and TypeScript for members. Apply edits only to matching file versions, with undo.
- done when: fixtures cover a local rename, an exported alias, a TypeScript member and a stale open buffer that cancels the entire operation.

### T40 Move files and optimize imports
- status: done
- needs: T39
- crates: storm-analysis, storm-workspace, storm-editor, storm-app
- scope: preview file moves with resolved import updates and make file plus text changes undoable as one operation. Optimize imports from Oxc facts while preserving side effects.
- done when: fixtures cover moving across folders with aliases and relative imports, undo, a destination collision, and side-effect and type-only imports.

### T41 Completion and editor type information
- status: done
- needs: T35, T36
- crates: storm-analysis, storm-app, storm-editor, storm-lsp, storm-ui
- scope: merge local symbols and server completions with auto-import edits. Wire quick docs, parameter info and inlay hints to editor state.
- done when: tests cover deduplication, accepting an auto-import, stale results after document edits and rendering hover, signature and inlay results.

### T42 Type diagnostics and Oxlint Problems
- status: done
- needs: T35, T36
- crates: storm-analysis, storm-app, storm-editor, storm-lsp, storm-ui
- scope: combine versioned TypeScript diagnostics and Oxlint findings in editor markers and Problems. Use the pinned Oxc stack in process and the allowed tsgolint child for type-aware lint.
- done when: tests cover navigation to diagnostics from both sources, fix-and-clear on unsaved edits, and stale diagnostics excluded after a file closes or changes.

### T43 Alt+Enter intentions and quick fixes
- status: done
- needs: T39, T42
- crates: storm-analysis, storm-app, storm-editor, storm-lsp, storm-ui
- scope: present Oxc quick fixes and TypeScript code actions, validate workspace edits and apply them with undo.
- done when: tests apply one action from each source, reject stale edits and undo a multi-file action.

### T44 Extract variable and function
- status: done
- needs: T39
- crates: storm-analysis, storm-app, storm-editor
- scope: preview and apply extract variable and function, respecting bindings, scope and control flow.
- done when: golden fixtures cover captured bindings, parameters and unsupported control flow. App tests cover preview and undo.

### T45 Project resource limits
- status: done
- needs: T35, T36
- crates: storm-analysis, storm-app, storm-lsp, storm-perf, storm-workspace
- scope: pause background indexing, queue file events, stop background servers after the configured lifecycle interval, and shed caches on memory pressure.
- done when: fixture sessions open five projects, verify the server and background behavior, and measure per-project memory and inactive CPU.

### T46 Analysis performance probes
- status: done
- needs: T35, T37
- crates: storm-analysis, storm-app, storm-perf, .github/workflows
- scope: measure the 5,000-file Oxc index cold and for a single-file save using deterministic TS fixtures and report the measurements through CI.
- done when: both metrics are in the perf report, a planted slowdown fails the regression check and a run from main is usable as the baseline.

### T47 M2 reference gate
- status: todo
- needs: T38, T40, T41, T43, T44, T45, T46, T87
- crates: docs
- scope: record the reference Mac results for the existing budgets, project resource and analysis budgets, and the manual M2 checklist.
- done when: the exact main binaries pass all applicable SPEC budgets on the reference MacBook and HANDOFF records the results and owner validation status.

## M3 Git and run

Git reads and run configurations can start independently of the M2 language work. T48 and T53 are the first tasks. T57 closes M3 once the preceding milestone and all M3 gate evidence are ready.

### T48 Git worktree status
- status: done
- needs: T17
- crates: storm-git
- scope: use gix to discover the repository and read branch and staged, unstaged, untracked and conflicted status. Support repositories opened from a subdirectory or a linked worktree.
- done when: fixtures exercise all status classes, rename and deletion entries, detached HEAD, non-Unicode paths and cancellation during a large scan.

### T49 Diff models
- status: done
- needs: T48
- crates: storm-git
- scope: compute staged and unstaged hunks from Git blobs and working text off the UI thread, with limits for binary or large inputs.
- done when: fixtures compare index, HEAD and working tree for added, deleted, moved and mixed-line-ending files. The cache drops an obsolete diff after another save.

### T50 Git tool window and gutter diff
- status: done
- needs: T49, T25
- crates: storm-app, storm-editor, storm-ui
- scope: wire status to the project tree and Git tool window, render gutter changes and open a side-by-side hunk view from the selected path.
- done when: app tests change a file externally, paint gutter markers, open the correct two versions and clear a marker when its change is reverted.

### T51 Git commit and branches
- status: done
- needs: T48, T50
- crates: storm-git, storm-app, storm-ui
- scope: run user-invoked stage, unstage, commit, create and switch branch actions through Git with explicit paths and bounded output. Preserve unrelated changes and honor Git hooks.
- done when: tests cover partial selection, names beginning with a dash, a hook failing, a dirty switch conflict and branch refresh after commit.

### T52 Git history and blame
- status: done
- needs: T49, T50
- crates: storm-git, storm-app, storm-editor, storm-ui
- scope: use gix for paged commit history, path history and editor blame. Link history to the side-by-side viewer.
- done when: tests cover merge parents, truncated history, missing commits, unsaved edits and selecting the correct author line through scrolling.

### T53 Run configurations and discovery
- status: done
- needs: T24
- crates: storm-run, storm-workspace
- scope: discover package scripts, supported package managers and Node files, and store explicit cwd and argument selections in project settings.
- done when: fixtures cover npm, pnpm and bun workspaces, nested package scripts, missing executables, quoted arguments and deterministic round trips.

### T54 Run tool window and sessions
- status: done
- needs: T53
- crates: storm-run, storm-app, storm-terminal, storm-ui
- scope: launch one selected configuration from its project in the Run tool window and support stop, restart, exit status, output and navigation to a source location.
- done when: app tests assert argv and cwd, exit status, output ordering, stop of child work and independent sessions in two projects.

### T55 Vitest test discovery and gutter actions
- status: done
- needs: T35, T54
- crates: storm-analysis, storm-run, storm-app, storm-editor
- scope: find supported Vitest test declarations and use the project's installed Vitest to run a selected test or suite from the gutter.
- done when: fixture tests distinguish same-named tests in different files and select the right suite, preserve file and line location, and surface a missing project runner.

### T56 Git and run performance and integration
- status: done
- needs: T50, T51, T52, T54, T55
- crates: storm-git, storm-run, storm-app, storm-perf
- scope: exercise Git refresh, diff and process output on a fixture while typing, scrolling and opening other windows. Bound cached diffs and captured output.
- done when: CI fixtures cover burst file events and verbose output, measure budgets, and confirm closing a project releases its watchers and run sessions.

### T57 M3 reference gate
- status: todo
- needs: T47, T56
- crates: docs
- scope: record reference Mac measurements and the Git and run manual checklist.
- done when: the exact main binaries pass all applicable SPEC budgets and HANDOFF records the Git and run validation status.

## M4 Switch over

Debugger transport, Local History, editor behaviors and settings can progress as their own prerequisites land. T66 closes the engineering gate and publishes the candidate for the two-week owner pass. T67 records the owner follow-through.

### PR27 Legacy M4 bundle
- status: blocked
- reason: [PR #27](https://github.com/harryy2510/openstorm/pull/27#issuecomment-7720640246) reached four fix rounds. Its [paired macOS check](https://github.com/harryy2510/openstorm/actions/runs/49440219166/job/152187505370) averaged 7.67 late scroll frames per session against 1.00 on main. The bundle closed without merging. T59, T62 and T64 shipped separately.

### T58 JavaScript debug transport
- status: done
- needs: T34
- crates: storm-debug, storm-lsp, .github/workflows
- scope: validate a pinned vscode-js-debug build's stdio entry point, share bounded framing with LSP where useful, and implement DAP initialization, request correlation and child-session routing.
- done when: protocol fixtures cover responses, events, adapter requests and multiple session IDs. The pinned real adapter initializes and terminates over stdio.

### T59 Node and Chrome debugging
- status: done
- needs: T58, T54
- crates: storm-debug, storm-app, storm-editor, storm-ui
- scope: wire debug launch for Node and Chrome through js-debug, breakpoint gutters, step controls, variables, watches and console output.
- done when: real fixtures stop at breakpoints in Node and Chrome, step through a source map, inspect a local, evaluate a watch and disconnect without leaving launched work running.

### T60 Local History persistence
- status: done
- needs: T17
- crates: storm-history, storm-workspace, storm-app, storm-buffer, storm-editor
- scope: persist bounded per-project file versions at durable save boundaries, deduplicate identical content, and prune by age and bytes.
- done when: fixtures cover restart, concurrent saves, rename and deletion history, eviction, and partial writes. Unchanged saves produce no version.

### T61 Local History UI
- status: done
- needs: T60, T50
- crates: storm-app, storm-editor, storm-ui
- scope: browse per-file Local History, open a comparison and restore a chosen version into the editor as an undoable edit.
- done when: app tests verify preview and undo, preserve dirty buffers, and refuse a stale restoration after another edit.

### T62 Multi-caret, folding and brackets
- status: done
- needs: T16, T28
- crates: storm-editor, storm-syntax
- scope: complete multi-caret selection and edits, syntax-driven folding and bracket matching with the IntelliJ action bindings.
- done when: tests cover overlapping selections, undo, scoped folds, delimiter pairs that ignore strings and comments, and Unicode cursor positions.

### T63 Soft wrap and large-file behavior
- status: blocked
- reason: [PR #41](https://github.com/harryy2510/openstorm/pull/41) reached four fix rounds. The [paired macOS check](https://github.com/harryy2510/openstorm/actions/runs/49455339690/job/152238837787) measured 0.33% idle CPU against 0.07% for the baseline. The large-file and tools sessions were skipped. The PR closed without merging. T69 covers idle diagnostics. T70 and T71 follow the large-file work tracked under T68.
- needs: T62
- crates: storm-editor, storm-app, storm-perf
- scope: add visual soft wrap and a bounded large-file mode, including reliable movement and scrolling on minified lines.
- done when: editor tests cover hit testing and navigation across wraps, selection and undo, and the 100 MB file and 5 MB line fixtures keep input and paint within SPEC limits.

### T64 Editor preferences and themes
- status: done
- needs: T18, T16
- crates: storm-workspace, storm-ui, storm-app, storm-editor
- scope: expose keymap editing, light and dark themes and font preferences with consistent defaults and durable settings.
- done when: app tests update and reload preferences, confirm shared styling across tool windows, and keep a valid default when a saved keymap or font cannot load.

### T68 Bounded large-file editing
- status: blocked
- reason: [PR #45](https://github.com/harryy2510/openstorm/pull/45#issuecomment-7723853440) exhausted four rounds. Linux formatting failed. Shared edits can cancel a pending End jump or cause a distant tab to trigger reindexing per key. The PR closed without merging. T72 and T73 shipped. T76 and T77 take over horizontal navigation from T74.
- needs: T62
- crates: storm-editor
- scope: keep editing, highlighting and paint bounded for large documents and minified lines with visual wrap off. Clip work to the viewport and preserve logical line positions.
- done when: headless tests exercise scrolling, hit testing, cursor movement, selection, edits and undo on a 100 MiB document and a 5 MiB line. Cover CRLF and combining marks, and assert bounded layout work at both ends of a long line.

### T69 Idle CPU measurement details
- status: done
- needs: T9
- crates: storm-perf, .github/workflows
- scope: include each binary's revision, baseline run ID, process CPU time and sample duration in the macOS performance artifact. Keep the current sample, comparison, thresholds and failure behavior.
- done when: report tests distinguish baseline and candidate samples and catch missing or malformed measurements. CI preserves diagnostic data on a failed comparison and a planted idle CPU regression still fails the gate.

### T72 Bounded syntax windows
- status: done
- needs: T62
- crates: storm-editor
- scope: cap syntax work in highlight.rs for oversized visible lines and margins. Keep the tree, edits and cached spans usable on return. T77 covers horizontal geometry.
- done when: tests cover a 5 MiB row between short rows, repeated viewport changes, UTF-8 boundaries, CRLF and pending edits. Verify no oversized parse starts and returning applies the edits incrementally.

### T73 Shared edit delivery
- status: done
- needs: T62
- crates: storm-editor
- scope: update split views in editor.rs from ordered shared edits. Apply cursor, fold and syntax deltas in order and refresh layout and search once for the current snapshot. Avoid retaining a rope version per edit in large groups.
- done when: headless tests cover two queued edits, grouped replacements, undo and redo across CRLF, reload and independent split carets. Assert one final refresh per group and bounded snapshot retention.

### T74 Horizontal navigation on long lines
- status: blocked
- reason: [PR #50](https://github.com/harryy2510/openstorm/pull/50#issuecomment-7731317487) reached four fix rounds. The [review of 5711b10](https://github.com/harryy2510/openstorm/pull/50#issuecomment-7731295509) found that each Enter above an unchanged 5 MiB row resets the other pane to column zero and starts another scan. T76 and T77 split the remaining work.
- needs: T72, T73
- crates: storm-editor
- scope: clip paint, selection, Find, hit testing and caret reveal to the unwrapped viewport. Use cancellable tab indexing and preserve unaffected checkpoints across shared edits. Retry pending End from the shifted caret and avoid searching the distant suffix when the current scroll already fits.
- done when: retain the [T68 regressions](https://github.com/harryy2510/openstorm/pull/45) for scrolling, clicks, movement, selection, edits and undo on 100 MiB and a 5 MiB line, CRLF, wide and combining characters, and bounded walks at both ends. Test two narrow panes before and after indexing, including [End during an edit](https://github.com/harryy2510/openstorm/pull/45#issuecomment-7723853223) and [typing near the start with a distant tab](https://github.com/harryy2510/openstorm/pull/45#issuecomment-7723853440). Require correct text, caret and hit positions without per-key rescans.

### T76 Map unchanged rows through shared edits and history
- status: done
- needs: T73
- crates: storm-editor
- scope: carry the affected row ranges and actual rope line counts before and after each edit through `DocumentEdit`, including grouped undo and redo. Use the mapping in both panes to keep earlier rows, shift untouched later rows by the signed difference and invalidate changed rows, including CRLF joins and splits.
- done when: row mapping tests compare surviving keys and values with fresh rope positions after insertions, deletions, replacements and CRLF boundary changes, including a zero net change in line count. A headless split test checks the same mapping in delivery order for queued edits, undo and redo, with one final refresh per group and no retained rope per edit.

### T77 Keep horizontal navigation stable when rows move
- status: done
- needs: T72, T76
- crates: storm-editor, .claude/skills
- scope: integrate the [horizontal navigation and tests from #50](https://github.com/harryy2510/openstorm/tree/5711b103ab70c6bca84deb086f64e05e0a9e7899/crates/storm-editor/src) with T76. Rekey unaffected tab checkpoints and viewport origins in both panes, repair bounded inline edits and discard stale work.
- done when: pass every T74 check above and retain #50's tests for Find, highlighting, manual scroll and resize, queued edits, single and multi-caret typing and deletion, narrow and wide replacements, grouped history and reload. Add the [two-pane Enter regression](https://github.com/harryy2510/openstorm/pull/50#issuecomment-7731295509) with `abc\n`, `N + 8` x characters (`N = 5 * 1024 * 1024`), `\tY` and 50 more x characters. With the first caret at offset 1 and the second just after Y at scroll column N, press Enter twice in the first pane and undo each edit. Check both panes immediately and after each executor drain for correct text, caret and click offsets, bounded character visits and no launches beyond the initial index. The second pane must stay at N and show `xxxxxxxx    Y` with the shifted caret and hit after Y.

### T70 Visual soft wrap
- status: blocked
- reason: [PR #56](https://github.com/harryy2510/openstorm/pull/56#issuecomment-7738202810) reached four fix rounds. The [review](https://github.com/harryy2510/openstorm/pull/56#issuecomment-7738192396) confirmed nine earlier fixes but found that a later mouse drag can enlarge an earlier queued replacement. [Linux formatting](https://github.com/harryy2510/openstorm/actions/runs/49561802298/job/152603557760) also failed. Preserve the branch and its tests for T78 through T80.
- needs: T59, T64, T77
- crates: storm-editor
- scope: add a wrap toggle, cancellable layout and visual row navigation without changing file contents. Keep gutter actions, folding and search aligned with the text.
- done when: headless tests cover wrapped clicks, vertical movement, combining marks, selection, editing, undo, resize, split views, gutter actions, folds and find. Verify caret reveal respects manual scrolling and unchanged frames schedule no further reflow.

### T78 Compact visual row geometry
- status: done
- needs: T59, T64, T77
- crates: storm-editor
- scope: extract the [row map from #56](https://github.com/harryy2510/openstorm/blob/a302cf7f9f2efaf7eaa40aff81ab246d19dda825/crates/storm-editor/src/editor/wrap.rs) into a layout module. Share cell measurement with unwrapped layout. Keep wrap-only helpers in the test build until T80 consumes them. Support cancellation, bounded edit patches and compact storage for dense breaks.
- done when: retain the row mapping and storage tests from #56. Check round trips at boundaries, folds, CRLF, tabs, wide glyphs and combining marks, including a narrow view with over 128k breaks. Check constant storage for a uniform 5 MiB line, bounded buffer counts and disposal on dense tabbed rows, cancellation and equivalence of patched and rebuilt maps.

### T79 Keep keyboard and pointer input in order during layout changes
- status: blocked
- reason: [PR #59](https://github.com/harryy2510/openstorm/pull/59#issuecomment-7741037525) exhausted four rounds. The [review](https://github.com/harryy2510/openstorm/pull/59#issuecomment-7741022814) found that Replace All can delete every match before pending replacement text reaches the field. T81 and T82 separate Find controls from document input. T83 joins them before T80.
- needs: T59, T64, T77
- crates: storm-editor, storm-app
- scope: serialize pending actions, text, clicks, drag extensions, release and autoscroll in the editor. Coalesce redundant pointer moves without losing the final endpoint or crossing another action. Protect queued edits across panes, reload, close, save and quit. Exercise the pending path with a controlled layout delay in headless tests, keeping ordinary input immediate. Apply the [multiline tuple fix](https://github.com/harryy2510/openstorm/actions/runs/49561802298/job/152603557760) in storm-app and pass Linux formatting.
- done when: compare queued and immediate input using a ten-cell row step. From offset zero on 4,096 x characters, issue Shift+Down, type `b`, then drag from cell 2 to 7 and release. Replace exactly ten characters and verify undo. Also issue Down, drag, release and type before draining. Replace only the dragged range. Check bounded drag storage, autoscroll and cancellation. Retain the split reload, save, close and last-tab save or discard tests from #56, including two successive layout waits without paint. Check disk contents after save.

### T81 Order Find and Replace controls
- status: done
- needs: T19, T64
- crates: storm-editor, .claude/skills
- scope: route Find bar clicks, commands, shortcuts and text through a single ordered action path in editor/find_bar.rs. Resolve fields, selection, query and replacement when each action runs. Use a controlled delay in mounted tests until T83 connects document input.
- done when: compare immediate and delayed field clicks, Tab, Backspace, Cmd+A, paste and Escape from [#59](https://github.com/harryy2510/openstorm/pull/59#issuecomment-7740786598). With matches ready on `foo foo`, queue `x` in the empty replacement field and click Replace All before replay. Assert `x x`, dirty state and one undo to `foo foo`. Repeat with Replace on the first selected match and assert `x foo`. Test navigation, option changes and stale results after a query or document change.

### T82 Order shared document input and retain edits through save
- status: done
- needs: T59, T64, T77
- crates: storm-editor, storm-app, .claude/skills
- scope: recover the document queue, drag handling, gutter dispatch and save lifecycle from [#59](https://github.com/harryy2510/openstorm/pull/59/files) in editor.rs and storm-app. Keep ordinary input immediate. Use a controlled row delay in tests. T81 owns find_bar.rs.
- done when: meet T79's drag, autoscroll, undo, reload, close, quit and save checks above. Retain the mounted breakpoint and Run Test cases from #59. Check [both pane orders](https://github.com/harryy2510/openstorm/pull/59#issuecomment-7740455563) including switching back, cursor updates, saved bytes and each undo. No document edit may overtake pending input in another view.

### T83 Connect Find controls to shared document input
- status: done
- needs: T81, T82
- crates: storm-editor, storm-app, .claude/skills
- scope: integrate the two paths under one document order, preserving focus across clicks, dismissal and pane changes. Keep live wrap disabled until T80.
- done when: retain every T79 regression from #59. Run the T81 button cases with a delayed Down and no executor drain between movement, field click, typing and button click. Check [the exact replacement results](https://github.com/harryy2510/openstorm/pull/59#issuecomment-7741022814), undo and saved bytes. Check that Backspace in a refocused field leaves selected document text intact, Escape routes the next key to the editor and a later click wins over deferred focus.

### T80 Integrate visual soft wrap with ordered input
- status: done
- needs: T78, T83
- crates: storm-editor, storm-app, docs, .claude/skills
- scope: integrate the [per-pane wrap toggle and tests from #56](https://github.com/harryy2510/openstorm/tree/a302cf7f9f2efaf7eaa40aff81ab246d19dda825) with the compact map and ordered input. Run cancellable reflow off the UI thread, reject stale results and preserve T77 when wrap is off.
- done when: meet every T70 criterion above and retain all #56 regressions. Repeat the T83 field and button tests with real reflow. Repeat both [drag sequences](https://github.com/harryy2510/openstorm/pull/56#issuecomment-7738192396) while narrowing a real wrapped view from 20 to 10 cells before reflow completes. Verify text, selection, undo, reload and close. Check both split anchors and fractional scroll through shared edits, visible carets on resize and exact-fit final rows, Find after unfolding, manual scroll overrides, gutter alignment and idle frames.

### T71 Large-file input and paint evidence
- status: done
- needs: T69, T80
- crates: storm-app, storm-editor (frame probe), storm-perf, .github/workflows
- scope: exercise real typing and scrolling with wrap off and on for a 100 MiB file and a 5 MiB single line. Measure horizontal movement on an unwrapped single line. Preserve the existing paired and Git and Run workloads.
- done when: tests reject missing, malformed or short sessions. Each case records 1,000 typing and 1,000 scrolling attempts with actual movement and paint. The paired gate including idle CPU passes, and the fixtures meet SPEC input and paint limits with reference evidence where D15 requires it.

### T65 Project lifecycle under sustained use
- status: done
- needs: T45, T56, T59, T61, T64, T71
- crates: storm-app, storm-analysis, storm-debug, storm-lsp, storm-run, storm-workspace (watch teardown), storm-perf
- scope: validate five projects, switching focus, memory pressure and repeated open and close, including user run and debug sessions.
- done when: lifecycle tests demonstrate no leaked background servers, watchers, terminal or debug processes. Mac sessions cover active and inactive CPU, startup, typing, scroll, index, search and per-project RSS.

### Reference evidence for T47, T57 and T66

T84 through T86 can start together. T87 joins them. T84 and T86 keep tests beside their scripts and register separate calls at opposite ends of the test cases in `scripts/agent/test.sh`. Only GitHub Actions runs tests and measurements. Hosted CI keeps its paired regression gate and `--budgets show` (D15). Its conditional five-project run skips main.

No reference runner is registered. Before collecting evidence the owner must authorize a separate restricted private Actions context, reviewed workflow and helpers, read-only access to the public build artifacts and an isolated M-series MacBook with a graphical session, Git and Node. Keep the runner inaccessible to this public repo, forks and untrusted workflows. No provisioning or live workflow changes belong to these tasks.

T47 waits for a successful private run and review of inactive CPU against SPEC's approximate zero target. T47, T57 and T66 may cite the same complete evidence only for the same measured revision and package. Record the run links, hashes, Mac model, results and each manual checklist in HANDOFF. Recheck the published candidate at T66 and repeat measurement for a replacement. Owner passes and ordered closure remain separate (D17, T67).

### T84 Verify the two published inputs
- status: done
- needs: T9, T11
- crates: scripts
- scope: Add a read-only resolver under `scripts/reference/inputs` for one full main SHA in `harryy2510/openstorm`. Require successful main push runs of `ci.yml` and `nightly.yml` at that SHA, fetch CI's unexpired `macos-binaries` and the published `nightly` prerelease's `OpenStorm-macos-arm64.zip` by ID, and write a manifest with SHA, run IDs, artifact and asset IDs and verified SHA-256 digests.
- done when: Hosted `agent-scripts` tests use a fake API and archives. `exact_inputs` checks both downloads against GitHub digests and matches main, tag and release notes before and after download. `reject_inputs` fails on a fork, PR, wrong workflow, branch or SHA, failed or skipped publication, missing, expired or duplicate input, absent digest, corrupt bytes, API failure or moving release. Never fall back to latest or run downloaded code here.

### T85 Reject incomplete reference samples
- status: done
- needs: T46, T56, T69
- crates: storm-perf
- scope: In `session.rs`, `main.rs` and `tool_workload.rs`, reject malformed samples and absent frame counts before aggregation. Use the existing metric table in `lib.rs` to enforce SPEC's strict upper bounds in gate mode while keeping zero valid for zero-count budgets and preserving hosted regression rules.
- done when: Hosted workspace tests `complete_sessions` require 1,000 typing attempts including misses, nonempty scrolling through completion on the 10,000-line fixture, 100 Search Everywhere queries and one Find in Files result on 50,000 files and both 5,000-file Oxc timings per round as applicable. Reject short, extra or malformed payloads, negative timings, missing or fractional misses and premature exit in ordinary and Git and Run sessions. `reference_limits` tests below, at and above each limit, zero versus one miss or drop, missing metrics and unchanged D15 comparisons.

### T86 Collect the full MacBook report
- status: done
- needs: T65, T71
- crates: scripts
- scope: Add a driver under `scripts/reference/measure` taking verified `storm-perf`, the extracted Nightly app, revision and Nightly run ID. Probe the actual Mac model, chip, architecture and macOS version, check the owner-approved physical MacBook profile and GUI, then use a fresh directory for full `run --revision … --run-id … --idle-secs 60`, `compare --require-idle --budgets gate`, and unconditional `tools`, `large` and `projects` with `--budgets gate` and bundled TypeScript.
- done when: Hosted `agent-scripts` tests with fake probes and harness check `reference_commands` for exact app paths, arguments and failure propagation. `complete_reports` requires all four fresh JSON reports, matching idle provenance, startup, highlight, typing, scroll, RSS, search and Oxc metrics, Git and Run frames, all eight D23 sessions for 100 MiB and a 5 MiB line in both wrap modes, five RSS increments, server lifecycle through cleanup and both 60 s CPU samples. Reject hosted VMs, unknown hardware, stale, malformed, missing or duplicate data and any failed gate. Retain diagnostics and flag inactive CPU for manual assessment.

### T87 Connect the private reference Actions job
- status: done
- needs: T84, T85, T86
- crates: scripts, docs
- scope: Supply an inert template under `scripts/reference` and an owner runbook in `docs` following GitHub's [runner isolation](https://docs.github.com/en/actions/reference/security/secure-use#hardening-for-self-hosted-runners) and [dispatch rules](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#workflow_dispatch). Allow only owner `workflow_dispatch` on the protected private default branch, restrict runner access to that workflow and ref, pin actions and reviewed helpers, and pass only the candidate SHA to T84 with a scoped read token confined to retrieval.
- done when: Hosted `agent-scripts` tests parse the template and simulate the job offline. `private_only` rejects public, PR, alternate ref and unauthorized dispatch before Mac scheduling, arbitrary checkout or artifact selection and credentials in measurement steps. `verified_bundle` rejects unsafe archive paths, links, non-arm64 executables, invalid plist or bundle ID, failed deep strict signature verification or missing TypeScript or js-debug resources before T86. Only CI's `storm-perf` and Nightly's `OpenStorm.app/Contents/MacOS/openstorm` supply the measured pair. `evidence_upload` ties their hashes, T84 manifest, reference run ID, hardware, reports, summary and logs to one attempt, preserves diagnostics on failure and fails on missing evidence or upload errors. No real Mac result is required to ship the template.

### M4 v1 syntax coverage

T116 and T122 shipped. Start T89, T132, T133 and T134 together. T89 owns storm-syntax registration and separate Markdown editor tests. T132 owns the editor delivery path and TypeScript tests. T133 owns Find reads. T134 works only in disposable copies of pinned sources. Keep each task in one ready PR. No new grammar dependency is needed for T89. T122 already exports [MarkdownDocument](https://github.com/harryy2510/openstorm/blob/7919932fcfa7de6f81207eb0363623bf7c60089b/crates/storm-syntax/src/markdown.rs#L124-L149). Its two layers use the same D11 job interface through T89, independently of row reuse.

Keep [T115 on #115](https://github.com/harryy2510/openstorm/pull/115#issuecomment-7789871921) and [T119 on #126](https://github.com/harryy2510/openstorm/pull/126#issuecomment-7793346618) in their existing rounds. Neither is a free lane. Scroll and Find remain open on #115, scroll and focused idle on #126. Each still needs isolation, a demonstrated fix, a failing regression case and fresh review on its own head. Preserve all four T119 controls. Reconcile language tables, queries and tests with T89 and editor delivery with T132 in landing order. Keep all [#74](https://github.com/harryy2510/openstorm/tree/7741636cccae2de6b77c3170e566ae76112a58c1) fixes, tests and skill notes. T117 joins all three languages with reuse. Keep D8 and D11 without injections.

For each successor, link fresh paired macOS Actions evidence for the exact head, tested merge and main build. Match both idle logs to focus, CPU seconds, duration and launcher activity. Compare all three scroll rounds and late frames. Require the unchanged D15 gate and fresh Perf guard approval. A later pass cannot explain #74. If a regression persists, isolate it and test any behavior fix in Actions. Keep workloads, comparisons and SPEC budgets unchanged.

T115 and T89 run these checks in Actions for each new language with literal expected paths, tokens and byte ranges independent of production tables.

- `syntax_edit_equivalence` in storm-syntax applies ordered insert, replace and delete edits across chunked UTF-8 and CRLF, including an incomplete delimiter and its repair. Prove the edited old tree is reused, changed ranges include an in-token replacement and spans match a fresh parse after each step. Check sorted, disjoint spans clipped to a narrow window beside emoji and combining marks.
- `syntax_editor_paint` mounts storm-editor by path. Check visible token runs in both themes, edit before a delayed job returns, reject stale colors and verify the new runs after undo, redo and scrolling beyond the cached window.
- `syntax_window_limits` checks the shared 256 KiB cap across folded regions, no job for a visible 5 MiB row, incremental recovery on return to a short row with pending edits, and plain text with no retained tree above 8 MiB. Keep parsing and query compilation on the background executor.

### T88 Highlight HTML and SCSS
- status: blocked
- reason: [PR #74](https://github.com/harryy2510/openstorm/pull/74#issuecomment-7782360699) reached four fix rounds. [Focused idle CPU](https://github.com/harryy2510/openstorm/pull/74#issuecomment-7782116752) rose from 0.0333% to 0.2333% with zero launcher renders and paints on both sides. The cause is unknown. Keep #74 open and preserve its branch for T115 through T117.
- needs: T62, T72, T80
- crates: storm-syntax, storm-editor, Cargo.lock
- scope: Register case-insensitive HTML (.html, .htm) and SCSS (.scss), including ALL, names, comment styles and lazy queries. Use [tree-sitter-html](https://docs.rs/tree-sitter-html/0.23.2/tree_sitter_html/) `LANGUAGE` and [tree-sitter-scss](https://docs.rs/tree-sitter-scss/1.0.0/tree_sitter_scss/) `language()` with their respective `HIGHLIGHTS_QUERY` constants.
- done when: Locked CI resolves one tree-sitter 0.27.2 runtime. `html_scss_queries` loads both grammars and compiles both queries, snapshots HTML tags, attributes, values and comments and distinguishes SCSS variables, `@mixin`, `@include` and nested rules from plain CSS. `syntax_paths` checks mixed case, JSX and CSS routing, unknown and non-UTF-8 extensions. All three shared checks pass for HTML and SCSS.

### T115 Register HTML and SCSS and paint their tokens
- status: done
- needs: T62, T72, T80
- crates: storm-syntax, Cargo.lock, storm-editor (syntax_editor_paint, its helpers and syntax_window_limits tests only), .claude/skills/syntax
- scope: Recover T88's complete language support, tests and grammar notes from #74, using [HTML 0.23.2](https://docs.rs/tree-sitter-html/0.23.2/tree_sitter_html/) `LANGUAGE.into()` and [SCSS 1.0.0](https://docs.rs/crate/tree-sitter-scss/1.0.0/source/bindings/rust/lib.rs) `language()`. Keep both SCSS overrides after the bundled query for namespace assignments and complete qualified values.
- done when: Pass every T88 check above, including the three shared checks. Retain the edited tree while comparing unaffected descendant IDs and deliver a completed stale result after editing in the mounted test. In `html_scss_queries` retain the [literal snapshot cases](https://github.com/harryy2510/openstorm/blob/7741636cccae2de6b77c3170e566ae76112a58c1/crates/storm-syntax/tests/snapshots.rs#L197-L245) and mismatch diagnostics. Require `library.$color` as Variable at 16..30 and 50..64, `blue` as String at 32..36 and `color` as Property at 43..48, plus nested selectors and unqualified `$ink`.

### T116 Discard invalidated syntax trees across the buffer limit
- status: done
- needs: T62, T72, T80
- crates: storm-editor (highlight.rs request_regions, finish and invalidation tests)
- scope: Recover #74's 8 MiB eviction before the running-job guard for existing languages. Clear spans, coverage, pending edits and the tree immediately and reject returning trees after invalidation, even if the buffer shrinks first.
- done when: Use TypeScript in `typescript_shrinking_before_delivery_requires_a_fresh_tree` and `oversized_pending_job`. Hold a reparse at exactly 8 MiB, add one byte and require no new job, colors or retained state. Deliver stale success and cancellation before and after shrinking. Require a full parse with no tree or queued edits on recovery and spans equal to a fresh parse. Retain ordinary stale incremental reuse and T72's giant-row checks.

### T119 Reuse overlapping rows on plain vertical scroll
- status: todo
- needs: T116, T95
- crates: storm-editor (editor.rs and TypeScript tests), .claude/skills/perf (viewport notes)
- scope: Recover [#74's single clipped viewport](https://github.com/harryy2510/openstorm/blob/7741636cccae2de6b77c3170e566ae76112a58c1/crates/storm-editor/src/editor.rs#L2290-L2356) without retaining a rope snapshot. Sync highlights before preparing rows, shape only exposed strips on a compatible overlap and recompute gutter markers each frame.
- done when: In Actions, `ten_line_scroll_prepares_only_exposed_typescript_rows` styles exactly ten rows down, down and up, sharing overlapping text and gutter objects. Extend `prepared_rows_follow_edits_highlight_delivery_and_style` to compare fresh frames across edits, reload, accepted colors, theme, font, width and disjoint jumps. In `viewport_reuse_boundaries` reject reuse across windows, folds, wrap, horizontal shifts and tab origins, and change gutter markers without changing the text. Hold a successful TypeScript reparse at 8 MiB in `oversized_typescript_viewport`, cross the cap on another visible row and check the cached row stays plain before and after stale delivery and recolors after shrinking. Retain T72 and T116. Link all six indexed Mac scroll sessions with their frame ranges, p99 and late counts against main.

### T117 Integrate HTML and SCSS with viewport reuse
- status: todo
- needs: T89, T115, T116, T119, T132
- crates: storm-editor (editor.rs and highlight.rs), .claude/skills/syntax
- scope: Restore #74's SCSS invalidation tests, tree retention test helper and eviction notes on the shared T119 viewport. Run the same viewport checks with Markdown and retain TypeScript.
- done when: In `oversized_rows_stay_plain_across_stale_delivery` hold a successful SCSS reparse at 8 MiB and edit another visible row past the cap. Inspect the cached `.box {}` row before clearing it for fresh comparison, before delivery, after delivery and on repaint. Require plain runs, no tree and correct colors after shrinking. Retain SCSS `shrinking_before_delivery_requires_a_fresh_tree` and all T89, T115, T116, T119 and T132 checks. Mounted `markdown_viewport_reuse` compares cached heading and link runs to fresh paint before and after a delayed recolor, a return from a distant viewport and an 8 MiB crossing in both themes. Require actual overlap reuse on compatible scrolls and no stale reused colors.

### T122 Query incremental Markdown highlights in storm-syntax
- status: done
- needs: T62, T72, T80
- crates: storm-syntax (Cargo.toml, markdown.rs, lib.rs export, shared helpers in tree.rs and highlight.rs, tests), Cargo.lock
- scope: Export a documented Markdown document API (Send) for background callers using [tree-sitter-md 0.5.4](https://docs.rs/tree-sitter-md/0.5.4/tree_sitter_md/) with the parser feature for both grammars. Parse chunked TextSource, apply ordered TextEdits to both layers, report changed ranges on cancellable reparse and return HighlightSpans for the requested window of the parsed revision using existing SyntaxError, TokenKind, edit conversion, capture collection and D8 flattening.
- done when: Locked Actions builds use one tree-sitter 0.27.2 runtime. Public API test `markdown_layers` requires Send and checks results from separate HIGHLIGHT_QUERY_BLOCK and HIGHLIGHT_QUERY_INLINE queries with literal kinds and half-open document byte ranges on chunked CRLF input with emoji and combining marks. Map title to Type, emphasis to Variable, strong to Keyword, reference to Property, URI to StringSpecial and literal to String. Check delimiters, escapes, nested emphasis, links and code inside a heading, a table cell and plain fenced content without injections. In `markdown_queries` check lazy compilation once per grammar across documents. Resolve before clipping, with later patterns winning ties and inline after block.
  - `markdown_edits` inserts and deletes a paragraph before a link, edits its destination while shifted, splits and rejoins a block and breaks and repairs inline markup. Compare both layers and spans to fresh parses after each step and after grouped edits. Require new-byte ranges covering inline syntax changes and shifted in-token replacements using the shared range helpers. The [parser](https://docs.rs/crate/tree-sitter-md/0.5.4/source/bindings/rust/parser.rs#427-429) selects old inline trees by ordinal. Prove real reuse on stable edits by comparing unaffected descendant IDs with both edited trees held alive.
  - `markdown_cancel` interrupts each pass separately through its progress callback on long input. Require Cancelled, no partial or stale spans, successful retry with pending edits and a clean parse of different text on the same instance.
  - `markdown_window` counts parses, inline queries and actual inline tree visits across distant scrolls among thousands of paragraphs. Seek directly to intersecting trees, restrict both queries to the window and return sorted disjoint clipped spans without reparsing. Check empty text, empty and past-end windows, and no spans before parsing or while edits await reparse. `markdown_limits` accepts exactly 8 MiB of input and a 256 KiB window, returns no highlights for larger requests before parsing oversized input or querying oversized windows, drops the tree on oversized input and preserves it on an oversized window. Check a 100 MiB source and a 5 MiB row followed by a short visible row.

### T89 Highlight Markdown blocks and inline content
- status: done
- needs: T116, T122
- crates: storm-syntax, storm-editor (Markdown tests and module declaration only), .claude/skills/syntax
- scope: Register .md and .markdown through the existing language table and delegate SyntaxTree parsing, edits, cancellation and highlighting to T122 in tree.rs. Forward changed ranges, wire both themes through the D11 editor path and document the verified syntax pattern.
- done when: Extend `syntax_paths` to README.MD and .markdown, names, ALL and comment style. Retain all T122 checks and repeat `markdown_layers` snapshots, `markdown_edits`, `markdown_cancel` and `markdown_window` through the registered path. Pass all three shared checks for Markdown including a literal in-token change range, stale delivery, undo, redo, folded windows and oversized recovery. In `syntax_editor_paint` check nested heading, link, inline code and fence runs in both themes after scrolling. `markdown_dispatch` opens mixed-case paths via Highlighter::for_path, checks HTML block comment delimiters for Cmd+/ and undo, and verifies that TS, JSX, JSON, CSS and unknown files retain their routing. Preserve the existing single-grammar API including structural queries. Use the current uncached editor on main.

### M4 Highlight delivery and Find reliability

### T132 Keep visible colors when a distant highlight job returns
- status: done
- needs: T116, T121
- crates: storm-editor (highlight.rs, editor.rs, scroll-work hooks and TypeScript tests)
- scope: [finish](https://github.com/harryy2510/openstorm/blob/7919932fcfa7de6f81207eb0363623bf7c60089b/crates/storm-editor/src/highlight.rs#L505-L528) replaces coverage on any current success before [the editor checks visibility again](https://github.com/harryy2510/openstorm/blob/7919932fcfa7de6f81207eb0363623bf7c60089b/crates/storm-editor/src/editor.rs#L1533-L1555). When the user scrolls away and back without editing, retain already current spans covering the returned view instead of evicting them for a disjoint result, while recovering its tree for incremental use.
- done when: In Actions mounted `highlight_return_trip` colors A on 10,000-line TS, holds a completed job for distant B, returns to A and releases B. Inspect the first paint before draining any follow-up. Require identical runs, no plain flash, no redundant notification or third launch, and an incremental next edit. Count actual accepted span deliveries in T121. Repeat across folded regions and a wrapped pane.
  - `highlight_return_guards` moves on to uncovered C and requires one coalesced request for C. Edit A while B runs and prove shifted old coverage cannot suppress reparsing. Check partial coverage, undo, cancellation, reload, stale success and T116 eviction. Preserve one job, one bounded coverage set and off-thread disposal. Link six T95 Mac scroll sessions with frame ranges, p99, late counts and T121 controls. This return trip differs from the forward-only scroll finding.

### T133 Keep Find matches across interrupted reads
- status: blocked
- reason: [#146](https://github.com/harryy2510/openstorm/pull/146#issuecomment-7891653813) remains open after two failed attempts. [Review](https://github.com/harryy2510/openstorm/pull/146#issuecomment-7891419691) confirmed the observer fix at `94dbc80`. The original 20 late paints in round three remain unexplained. The [Mac Find comparison](https://github.com/harryy2510/openstorm/actions/runs/50657954491/artifacts/17379168691) also failed without extra read attempts. Preserve the branch, worktree, tests, evidence and thresholds.
- needs: T111, T113, T120
- crates: storm-search (find.rs and tests)
- scope: Both [small-file reads](https://github.com/harryy2510/openstorm/blob/7919932fcfa7de6f81207eb0363623bf7c60089b/crates/storm-search/src/find.rs#L294-L326) propagate [Interrupted](https://doc.rust-lang.org/std/io/trait.Read.html#errors), so run can count a transient interruption as a skipped file. Retry that read on the same handle with cancellation in both ordinary and staged Find, preserving the prefix, one-byte EOF check and traversal order.
- done when: Actions `find_interrupted_reads` injects repeated interruptions at the initial read and separately at lookahead, then EOF or growth from `nee` to `needle\n` across a stale length of three. Check one exact hit, no lost or duplicated bytes, unchanged file order and first-hit cancellation, including growth through 8 KiB. `find_interrupted_stop` cancels during repeated interruptions and requires prompt termination without another read, callback or false skip. A hard error after interruption still skips the file without publishing a prefix hit.
  - `find_interrupted_costs` checks each attempt against controlled clocks, successful bytes once, disjoint T113 totals, no ordinary clock reads and unchanged uninterrupted read sizes. Retain T111 and T120. Link all six Mac first-hit samples and stage logs including worker CPU, 2,501 files, 114,494 bytes and zero streams. No evidence identifies interruptions in #115.

### T134 Replay one recorded highlight schedule through native scroll paint
- status: done
- needs: T130, T131
- crates: scripts/perf/scroll-replay, .github/workflows/scroll-replay.yml
- scope: [T130](https://github.com/harryy2510/openstorm/pull/142#issuecomment-7803263447) shared only two moving positions per traced block and [T131](https://github.com/harryy2510/openstorm/pull/141#issuecomment-7802707580) only the clamp in the second half. Reuse their drivers and reports read-only to compare M with P and R with U under one fixed sequence of real TypeScript span deliveries through mounted native preparation and paint, beyond the [immediate and every-ninth-step replay](https://github.com/harryy2510/openstorm/pull/115#issuecomment-7791308685).
- done when: Hosted Mac `record_scroll_delivery` takes the first scheduled P capture before comparisons. The earlier archives record event flags and palette hashes, insufficient to reconstruct spans. Record initial coverage and ordered job IDs, revision, requested byte windows, actual accepted spans and exact delivery boundary relative to dispatch and prepaint, including gaps and clamp. Bind the bounded immutable tape to fixture, geometry and source digests. Reject overflow, ambiguous boundaries, unmatched requests and malformed or out-of-range runs. No timing-based selection.
  - `replay_scroll_delivery` preloads that tape outside timing. Suppress live completions in disposable builds only. Match real requests and feed the same results at the same boundaries through normal acceptance, invalidation and paint, without sleeping or waiting inside D14. Check actual ordered deliveries, coverage and painted palettes against capture, including delayed results, no-delivery gaps and EOF. Fail on missing, duplicate, reordered or shifted deliveries, changed equal-count colors, live races or drift. Prove compatible overlap is borrowed only in R versus U with identical B digest. Off retains replay and identity checks without native clocks.
  - `replay_scroll_pairs` applies the T130/T131 slot and canvas guards to agent/T134-scroll-replay on first PR opening after independent source review. Use PM, MP, PP, MM and UR, RU, UU, RR in both modes and reversed blocks. Keep all 1,000 movements, misses and separate clamp. Feed synthetic slots through production reports to assert both signs, second-minus-first controls, exclusive CPU and wall costs, raster counted once, off elapsed only, p99 and late counts in each half and overall. Show common equal-work ordinals and exclusions across orders and controls per contrast. Flag empty halves, reversals and effects within control variation as inconclusive. Link sanitized tape, raw slots, patches, hashes, run and attempt even on failure. Replay excludes live scheduling cost and cannot establish ordinary causation. Preserve all ordinary sessions, D14, D15, published binaries and both reviews.

### M4 Round-three scroll work on #146 and #154

Keep [#146 in attempt 1](https://github.com/harryy2510/openstorm/pull/146#issuecomment-7881609098) and [#154 in attempt 2](https://github.com/harryy2510/openstorm/pull/154#issuecomment-7882102856). T135 saw round-three spikes within one build. On #154 the executable instructions matched. Ordinary logs lack work identities and later fixed-canvas controls cannot supply them. Freeze these one-based candidate round-three late movements from the original zero-miss reports before comparing new sessions.

- [#146](https://github.com/harryy2510/openstorm/actions/runs/50537702320/artifacts/17330492929) (20) 14, 68, 157, 337, 340, 344, 422, 434, 441, 461, 513, 517, 587, 615, 627, 643, 851, 877, 941, 980.
- [#154](https://github.com/harryy2510/openstorm/actions/runs/50589955541/artifacts/17351359146) (34) 49, 100, 162, 174, 198, 214, 230, 245, 263, 269, 292, 293, 298, 299, 330, 364, 386, 387, 394, 730, 784, 815, 816, 819, 840, 876, 887, 901, 911, 914, 939, 942, 962, 964.

Use T135's A and B source commits for #146. For #154 use one build of [7822233](https://github.com/harryy2510/openstorm/commit/782223376245f71e6c006ed519d7b98ff6060ef7) for both labels C (main) and D ([merge](https://github.com/harryy2510/openstorm/commit/15a995fdd63b9b05c01bf16856681cb760cc80be) role). CD and DC measure order only. Run named synthetic checks in agent-scripts on every head. Only T145 collects new evidence. Leave ordinary CI, all four viewport controls, published builds, D14, D15, reference budgets and T66/T67 unchanged.

### T143 Compare the same scroll positions across three rounds
- status: done
- needs: T135
- crates: scripts/perf/scroll-rounds (report and synthetic tests), scripts/agent/test.sh
- scope: Add an offline report over synthetic per-movement records with observed work identities and costs. Reuse T135's counting and ordering rules without downloading artifacts or depending on live hooks.
- done when: `round_positions` checks both lists exactly, including step 100 recurring in round two on #154. Keep every session's 1,000 moves, nearest-rank p99, late paints above 1000/120 ms, misses and total drops, with clamp separate. Show full and half counts, frozen positions, matches and exclusions by reason. Test 8,333 and 8,334 microseconds, known misses and unknown miss locations without shifting ordinals or inventing matches.
  - `round_contrasts` exercises the T145 schedule. Within each invocation and role show signed round 3 minus 1 and 3 minus 2 separately at equal-work positions, identifying the round-two order switch. Show elapsed and exclusive phase changes by actual order, B minus A and signed second minus first controls, with common ordinals for each comparison across orders and controls. Keep #154 separate. Test both signs, position swaps, changed work at equal counts, duration-only changes and a same-build spike. Empty matches, reversals and effects within control drift stay inconclusive.

### T144 Observe live scroll work at ordinary editor bounds
- status: todo
- needs: T139, T143
- crates: scripts/perf/scroll-rounds (disposable hooks and adapter tests), scripts/agent/test.sh
- scope: Adapt T139's live hooks and validated journal read-only to the three pinned sources in disposable trees. Feed T143 without replay, fixed deliveries or [T121's size override](https://github.com/harryy2510/openstorm/blob/782223376245f71e6c006ed519d7b98ff6060ef7/crates/storm-editor/src/editor.rs#L2891-L2913).
- done when: `round_geometry` exercises the adapter with synthetic journals. Bind each movement to observed window and canvas bounds, scale, line metrics, before and painted ranges, text and gutter row identities, exposed and overlapping rows, actual layout and paint work. Distinguish two viewport heights, changed clipping, cache results and equal-count color changes. Never infer reuse from overlap.
  - `round_live_work` joins actual highlight launches, request windows, worker outcomes, foreground deliveries, accepted spans, coverage and invalidation through paint, including gaps and pending jobs. Exclude delivery across preparation or changed requests from matches. Retain duration-only changes. Show exclusive wall and main CPU for sync, preparation, native layout, paint and acceptance, residual and worker overlap separately. Reject missing boundaries, overflow and double counting. Keep bounded recording in memory and write off the foreground after timing. No capture in this task.

### T145 Compare ordinary editor rounds in both launch orders
- status: todo
- needs: T144, T165
- crates: scripts/perf/scroll-rounds (driver and integration tests), .github/workflows/scroll-rounds.yml, scripts/agent/test.sh
- scope: Run one separate diagnostic on one fresh GitHub-hosted arm64 Mac with locked disposable builds. Feed observed driver events to T165 for the editor sequence, retain T135's launch and idle checks and apply T144 observations to scroll children only.
- done when: `round_guard` applies T135's reviewed opening-head guard to agent/T145-scroll-rounds, first attempt only, contents read only, pinned actions, no persisted credentials, caches or reruns. Check source and patch hashes, identical #154 build inputs, one C/D executable digest and fresh private paths per invocation. Test substitutions and later events without capturing.
  - `round_order` runs BA, AA, BB, AB and DC, CC, DD, CD once each with one harness per source family. Preserve [measure_sessions and measure_editor_session](https://github.com/harryy2510/openstorm/blob/782223376245f71e6c006ed519d7b98ff6060ef7/crates/storm-perf/src/main.rs#L500-L622), search preparation, warmups, five alternating startup and open pairs per round, [type then scroll per target](https://github.com/harryy2510/openstorm/blob/782223376245f71e6c006ed519d7b98ff6060ef7/crates/storm-perf/src/editor_logs.rs#L51-L95), reversed targets in round two, then project sessions and 30 s idle per target. Keep first highlight, 10,000 TypeScript lines, ten-line steps and D14 timing. Match all 12 index entries per invocation to observed roles, paths, hashes, reports and sample slices. Reject dropped, reordered, reused or misbound launches even with identical executables.
  - `round_join` reconciles all 48 scroll journals to reported microseconds and misses before T143 analysis. Link bounded sanitized records, patches, hashes, runner image, reviewed SHA, run and attempt even on failure. Report missing evidence and probe effects as limitations. Hand matched excess or unresolved differences to the DM. No historical cause or gate clearance follows. Preserve interrupted-read tests and opening captures. Any fix needs a demonstrated mechanism, failing regression case, fresh ordinary gate and exact-head reviews.

### M4 Find in Files on #159

Keep [T142 in attempt 2](https://github.com/harryy2510/openstorm/pull/159#issuecomment-7883519692). Attempt 1 resolved scroll. In [the closest Find pair](https://github.com/harryy2510/openstorm/pull/159#issuecomment-7883561527), opens accounted for 12.073 ms of the 17.637 ms excess. The drivers and app code and data matched. The cause remains open. Prioritize this independent capture before B expires on 2026-12-23 at 08:37:45 UTC.

Pin both CI attempt 1 `macos-binaries` archives. B's tested merge has parents A and PR head `bc43faf6e50deb0c143f63a29687b1e0bc110c68` in that order.

| App | Run | Artifact | Archive SHA-256 |
| --- | --- | --- | --- |
| A main 38b26d56fd842136b8aa2aaf056afe8d60d340e5 | 50598351089 | 17354739491 | e90cf42880867688a6c086518527b6af65d173ebcb18cbf51ee58e4c3ef2877b |
| B merge b115e90863d94aa55ffd852df5e655786dc55f53 | 50600457526 | 17356208853 | 021811d584221bba5c906ef09263169b2f9880d42f764402664177e0cfddbf61 |

### T146 Cross archived Find apps with both launch locations
- status: done
- needs: T135
- crates: scripts/perf/find-paths, .github/workflows/find-paths.yml, scripts/agent/test.sh
- scope: On one fresh GitHub-hosted arm64 Mac compare both apps at X `perf-main/openstorm` and Y `target/release/openstorm` under one private root. Use one archived storm-perf throughout with single-target `run --search-only --runs 1` and a shared private `--search-cache`, 100 picker queries then a separate Find process on one unchanged 50,000-file fixture.
- done when: Exercise these checks with synthetic inputs through production paths in agent-scripts on every head. `find_path_sources` applies T137's reviewed opening guard to agent/T146-find-paths and T135's archive checks to the two pins above. Require independent review of the exact opening head and archived diff, same-repo owner PR to main, first opening attempt only, SHA-pinned actions, contents and Actions read only, token confined to retrieval, clean measurement environment and no persisted credentials or shared caches. Verify supplying Mac jobs, merge parents, API and downloaded digests, bounded safe arm64 members and identical drivers. Stop before execution on expiry, ambiguity or substitution. No fallback, rebuild or rerun.
  - `find_path_slots` runs AB, AA, BB, BA each in XY then YX, then reverses the eight-pair list for block two. Both strings give actual launch order. Bind each fresh invocation to observed argv, position, app and driver digests before and after use, unique work directory, report and log. Check snapshot identity and contents outside timing. Reject changed fixture, switched paths even in AA, drift, missing, duplicate, reordered or reused evidence.
  - `find_path_work` matches each report sample to both logged first-hit times. Require one find_stages, find_io and find_worker record, 2,501 searched, 114,494 bytes, zero skips, streams, Git and index jobs or overlap and matching operation counts. Reject malformed or mismatched work. Keep metadata, open, initial read, EOF and matching times, worker elapsed, thread and process CPU separately. Allow 0 to 2 µs truncation in the open/read split. Aggregate logs cannot identify individual visits.
  - `find_path_contrasts` shows signed B minus A, Y minus X and second minus first per block for first hit and each cost. Compare the two-launch means varying one factor at a time with the other two fixed. Show AA and BB in both path orders. Require a consistent sign across strata and blocks beyond the largest within-cell spread at fixed app, location and position in that block. Test each isolated effect with distinct metrics, both signs, ties, control-sized drift, interactions, reversals and missing data. Leave ambiguous results inconclusive.
  - Link bounded sanitized samples, stage logs, schedule, hashes, runner image, reviewed SHA, run and attempt even on failure. Hand repeated app excess to the DM for T137-style matched metadata, open and read wall and worker CPU probes with off controls. For location or order effects isolate staging or prior launch work respectively. Otherwise report unresolved variation or missing evidence. No result clears #159. Any fix needs a demonstrated mechanism, failing regression test, fresh ordinary gate and exact-head reviews. Preserve product code, D14, D15, workloads, published binaries and reference budgets.

### M4 Find after startup work on #159

[T146's only slot](https://github.com/harryy2510/openstorm/pull/162#issuecomment-7884301220) had one Git job overlapping Find by 815 µs. It permits no comparison and cannot explain [#159's six zero-overlap samples](https://github.com/harryy2510/openstorm/pull/159#issuecomment-7883561527). Preserve both findings and T142 attempt 2. No retry or replacement of either capture.

Continue T147 (#165) and T149 (#164) independently. Start T151, T152 and T153 together using [#166's record format and tests](https://github.com/harryy2510/openstorm/tree/b75f9400a29b475cee82e162362546b710826253/scripts/perf/find-isolation) as the common interface. T154 joins them. Use separate modules under `scripts/perf/find-isolation` and separate test registrations in agent-scripts for offline checks on every head. Patch only disposable copies of T146's A source. T147 owns readiness in run and the worker bracket. T151 owns visit recording in measure and first_text_hit. T150 alone captures. Leave product code, ordinary CI sessions and controls, published artifacts, D14, D15, SPEC budgets and T66/T67 unchanged.

### T147 Wait for Git completion inside the diagnostic Find process
- status: done
- needs: T108
- crates: scripts/perf/find-isolation (readiness patch and tests), scripts/agent/test.sh
- scope: Extend the [existing bounded readiness loop](https://github.com/harryy2510/openstorm/blob/38b26d56fd842136b8aa2aaf056afe8d60d340e5/crates/storm-app/src/perf/search.rs#L40-L51) only for Find. Require the current index and a completed startup Git scan in the same project before dispatch, retaining normal startup work and both timer boundaries.
- done when: `isolated_git_ready` tracks [pending scans](https://github.com/harryy2510/openstorm/blob/38b26d56fd842136b8aa2aaf056afe8d60d340e5/crates/storm-app/src/git_panel.rs#L543-L609) from scheduling through debounce, queue, worker exit and foreground delivery. Use [find_overlap_workers](https://github.com/harryy2510/openstorm/blob/38b26d56fd842136b8aa2aaf056afe8d60d340e5/crates/storm-app/src/perf/search/worker.rs#L286-L343) to hold each phase in a disposable GPUI test. Require no early launch even at zero active jobs, with indexing still pending, or after replacement while a cancelled worker still runs. Accept delivered NotRepository. Fail on missing completion, unexpected error, lost window or deadline. Keep the picker unchanged.
  - `isolated_git_race` tests the real worker bracket. Record bounded lifecycle counts and generation at readiness and both endpoints. Invalidate new Git scheduling after readiness through return, including a queued-only race, and any Git or index jobs or overlap, even below one microsecond. Preserve all four T108 counters. No external delay, blocked foreground, suppressed work, resampling or timer change. Exercise the state transitions offline and supply mounted tests for T150.

### T148 Measure the same Find operations on each file
- status: blocked
- reason: [#166](https://github.com/harryy2510/openstorm/pull/166#issuecomment-7885219474) exhausted four rounds at [b75f940](https://github.com/harryy2510/openstorm/tree/b75f9400a29b475cee82e162362546b710826253). [Review](https://github.com/harryy2510/openstorm/pull/166#issuecomment-7885204931) confirmed six fixes. A tied CPU counter still lends rounding time to the other counter, and the schedule and callback can spend the same fraction of a microsecond twice. Keep the PR open and preserve its branch, worktree and tests for T151 through T154.
- needs: T137
- crates: scripts/perf/find-isolation (visit patch, decoder and tests), scripts/agent/test.sh
- scope: Adapt T137's observer read-only to include [metadata](https://github.com/harryy2510/openstorm/blob/38b26d56fd842136b8aa2aaf056afe8d60d340e5/crates/storm-search/src/find.rs#L523-L530), open, initial read and EOF. Use one identical patch without T137's compiled side label and bind a runtime ticket and mode to each launch.
- done when: `isolated_visit_clocks` exercises the injected helpers with controlled worker user CPU, system CPU and wall clocks. Retain T137's short read, growth, interruption, cancellation and error cases, metadata failures, exact request sizes and results, one call per original operation, clock resolution and ties. Reject reversed or failed clocks and overflow. Off has zero added per-operation clock reads or rows. No extra timed file work.
  - `isolated_visit_records` checks 10,004 ordered on rows by ordinal, path-free fixture ID and operation, including metadata length. Reconcile inner intervals within outer wall costs, raw outer sums to stage totals before rounding and T113 maxima and first maxima. Both modes retain snapshot prefix IDs recovered after timing, first hit, cancellation, callback return, ordinary stages and worker logs. Emit a bounded separate sidecar on the worker after timing before results, preserving T146's 64 KiB log limit. Reject changed work at equal counts, lost, repeated, switched or malformed rows and unbound sidecars. Keep paths and contents private.

### T149 Distinguish build, launch location and order effects
- status: done
- needs: T137, T146
- crates: scripts/perf/find-isolation (report and synthetic tests), scripts/agent/test.sh
- scope: Reuse T146's schedule and signed contrasts read-only for two new builds C and D in place of A and B. Apply them separately to off and on, using synthetic sessions and visits only.
- done when: `isolated_session_effect` checks all 32 T146 slots per mode, reversing pair order and which mode runs first between blocks. Report D minus C, Y minus X and second minus first with CC and DD in both path orders, by block and fixed strata for first hit, stage totals, worker elapsed, thread and process CPU and callback return. Require both off first hit and aggregate open to repeat for the same factor and direction beyond each metric's largest within-cell spread in each block across all strata. Require corroboration on before interpreting visits. Equal digests allow only same-build location and order conclusions.
  - `isolated_visit_effect` checks matched on visits and their session sums for all four operations by wall and both CPU components, with the same signed contrasts and control spreads. Test both signs, isolated effects, interactions, ties, control-sized spikes, reversed order or block, on-only signals, missing slots and [T137's isolated visit differences despite session reversals](https://github.com/harryy2510/openstorm/pull/153#issuecomment-7882174959). Keep ambiguous or unsupported results inconclusive. Never subtract probe costs or infer visit costs off.

### T151 Recover the disposable Find observer and sidecar writer
- status: done
- needs: T137, T146
- crates: scripts/perf/find-isolation (observer patch, Rust helpers and emitter tests), scripts/agent/test.sh
- scope: Recover #166's T137-based observer, finish and sidecar helpers without the decoder. Keep one patch for both builds, runtime ticket and mode, unchanged timers, original cancellation and no compiled side label.
- done when: `isolated_visit_patch` checks unique injection sites and ordering from preparation through worker return. Retain every T148 `isolated_visit_clocks` control on the injected helpers, including metadata, interrupted calls, growth, errors, ties, overflow and no operation clock reads or rows in off mode.
  - `isolated_visit_records` checks the actual writer independently in both modes. Recover the 2,501 IDs after timing. Write one new path-free file of at most 4 MiB on the worker before results, preserving the 64 KiB log. Check header, callback tail, three log copies, 10,004 on rows with gaps and outer costs, empty off rows and refusal to overwrite.

### T152 Bound Find CPU and wall time on one schedule
- status: done
- needs: T137
- crates: scripts/perf/find-isolation (schedule and synthetic clock tests), scripts/agent/test.sh
- scope: Adapt [#166's two passes](https://github.com/harryy2510/openstorm/blob/b75f9400a29b475cee82e162362546b710826253/scripts/perf/find-isolation/visits.py#L111-L151) to synthetic operation rows and an inclusive nanosecond deadline. In both directions enforce user, system and combined bounds together for each call and every contiguous span across gaps and files, allowing less than one quantum per component once per span.
- done when: `isolated_visit_schedule` checks linear work with bounded running state over 10,004 rows. Preserve sequential outer calls enclosing inner intervals, collapsed and reused gap failures, EOF overrun, both inflated endpoints, four-call and cross-file failures and the common origin and finish. Keep #166's early, late and combined deadline cases, each exact fit and one ns short.
  - `isolated_visit_components` repeats [the call and gap controls](https://github.com/harryy2510/openstorm/blob/b75f9400a29b475cee82e162362546b710826253/scripts/perf/find-isolation/visit_tests.py#L163-L197). At 3,001 ns accept a 3,000 plus 2,000 ns jump and reject it at 3,000 ns. With the same total reject user-only and system-only jumps at 3,001 ns in both cases. Check the single-counter 4,001 ns fit and 4,000 ns failure and mirrored spans.

### T153 Bind Find sidecars to the worker and callback deadline
- status: done
- needs: T137, T146
- crates: scripts/perf/find-isolation (record parser and synthetic sidecar tests), scripts/agent/test.sh
- scope: Recover #166's bounded record and log checks on synthetic sidecars without importing the observer or scheduler. Return checked fields and one inclusive first-hit deadline in ns, the lesser of `1000 * first_hit_us + 999` and `1000 * elapsed_us + 999 - callback_return_ns`.
- done when: `isolated_visit_binding` checks ticket, mode, process and thread fields, resolution, overflow, exact prefix, hit, cancellation, operation order, requests, results and clock validity. Require exactly three ordered numeric log records matching T146. Reject extra text, CR and CRLF in either mode, malformed or oversized data and every #166 row substitution. Reconcile raw totals, rounded stages, maxima and first maxima. Check combined worker CPU deltas from nonzero baselines, both inflated endpoints and the 30,012 µs span against 30,010 µs (pass) and 30,009 µs (fail).
  - `isolated_visit_deadline` requires the reported first-hit lower bound and raw metadata plus open/read total to fit that same deadline in both modes. Check exact fits and one ns overruns independently with consistent logs. At 40,000 µs first hit and 40,005 µs worker elapsed, tails of 5,000 and 5,001 ns give deadlines of 40,000,999 and 40,000,998 ns.

### T154 Validate emitted Find visits before comparison
- status: done
- needs: T151, T152, T153
- crates: scripts/perf/find-isolation (decoder and integration tests), scripts/agent/test.sh, .claude/skills/perf
- scope: Feed T151's real offline output through T153 and enforce its deadline in T152 before returning normalized visits in on mode. Document the complete T148 contract and return no visit costs in off mode.
- done when: `test_isolated_visit_records` runs every #166 decoder control and all six earlier fixes through the joined path. Check both modes, binding, identical work and exact elapsed, user and system fields for all four operations. Reject the two single-counter redistributions for both call and gap while accepting the split controls. In [the late-only exact fit](https://github.com/harryy2510/openstorm/blob/b75f9400a29b475cee82e162362546b710826253/scripts/perf/find-isolation/visit_tests.py#L129-L153) change only `header[13]`. Reject 5,001 ns and accept 5,000 ns. Link passing Actions evidence for all T148 and T151 through T154 checks before T150.

### T150 Capture isolated Find sessions on one hosted Mac
- status: done
- needs: T147, T149, T154
- crates: scripts/perf/find-isolation (driver and integration tests), .github/workflows/find-isolation.yml, scripts/agent/test.sh
- scope: Run one separate diagnostic on a fresh GitHub-hosted arm64 Mac. Build one unmodified A driver and two independent locked release apps C and D from A's identical Rust inputs with identical T147 and T151 patches in clean targets.
- done when: `isolated_opening` applies T137's independent exact-head review and first opening attempt guard to agent/T150-find-isolation from the owner repository to main. Pin actions by SHA, use contents read only, private directories, no persisted credentials, secrets or shared caches. Check source, dependencies, toolchain, patches and executable hashes, rejecting missing or ambiguous patch sites. Run the mounted readiness and race tests and a patched worker test on the expected fixture prefix in both modes through T154's sidecar decoder before measurement. Fail closed on any mismatch.
  - `isolated_launch` drives T149's 64 slots with T146's X and Y paths, fixture checks before and after each invocation and fresh single-target search-only launches. Keep 100 picker queries then a separate Find process on one 50,000-file snapshot. Verify observed argv, binary hashes before and after, slot, ticket, mode, readiness, unique evidence and actual order. Apply T146's sample, stage, operation and zero-work checks in both modes, matching T154's 2,501 visits, 114,494 bytes, zero skips or streams and same first hit and cancellation. Exercise switched paths, digest drift, reused evidence, timeouts and T146's first-slot overlap through collection with fake launches in agent-scripts. Stop on failure with the journal intact, no retry, substitution or partial comparison.
  - `isolated_report` feeds the validated slots through T149. Link bounded sanitized raw evidence, schedule, patches, hashes, runner image, reviewed SHA, run and attempt even on failure. Hand repeated excess to the DM with the implicated factor, operation and matched CPU and wall evidence, otherwise identify the missing distinction. These new builds and changed readiness cannot attribute the archived timings, establish scheduling or I/O cause or clear #159. Any fix still needs a demonstrated mechanism, failing regression test, fresh ordinary gate and exact-head reviews.

### M4 Ordinary scroll counts on #146

[Only the scroll count failed](https://github.com/harryy2510/openstorm/pull/146#issuecomment-7874805455). B dropped 1, 1 and 20 frames against A's 0, 0 and 4. [Round three](https://github.com/harryy2510/openstorm/pull/146#issuecomment-7874827044) had ten late paints per half on B. T121 changed the binary and canvas. Find ran later in separate processes. Keep T133 on #146 in attempt 1. T135 can start independently of T133 and T134. Retrieve before B expires on 2026-12-22 at 21:11:14 UTC.

Pin these CI attempt 1 inputs by ID and archive SHA-256. A is the first parent of B. The [tested merge](https://github.com/harryy2510/openstorm/commit/7cba707415e239c9a526e8e297d2ee9aa2018a7b) has second parent c8453a86bcd524c0318172c69761bc58384527d8.

| Input | Run | Artifact | SHA-256 |
| --- | --- | --- | --- |
| A main d3db3d5497c309535bb121879d53efbfc1ccf9a0 | 50042112282 | 17111755458 | 9e5b7d88dd738d1da683d1c4994cc909000a9a934ae0e57902d493a7dec3830e |
| B merge 7cba707415e239c9a526e8e297d2ee9aa2018a7b | 50537702320 | 17330482549 | a4070875cd6970bbb7f1e47d7c7dc5cac0ebc684002d57ef9507020b6b653824 |
| Original perf-report | 50537702320 | 17330492929 | dfd8d16531add12c00012dad75ae567da35e5616d34c81d52524737722f0147c |

### T135 Compare archived ordinary scroll counts in both launch orders
- status: done
- needs: T95
- crates: scripts/perf/scroll-archive, .github/workflows/scroll-archive.yml, scripts/agent/test.sh
- scope: On one fresh GitHub-hosted arm64 Mac use B's archived storm-perf throughout with the two archived openstorm executables. Keep this one-shot diagnostic separate from CI, with no rebuild, probes, rerun, publication or change to D14, D15, workloads or budgets.
- done when: Run the following negative and positive controls through production paths in ordinary agent-scripts with fake inputs, without a capture. `archive_guard` permits only the first attempt on pull_request opened from harryy2510/openstorm's agent/T135-scroll-archive to main after independent source review of the exact opening head and archived source diff. Pin actions by full SHA and checkout that head without persisted credentials. Limit permissions to contents and Actions read, token to retrieval, no secrets, caches or privileged triggers. Launch with a clean environment and fresh private directories.
  - `archive_sources` checks repository and head repository, ci.yml, successful main push and failed #146 PR, exact head, both merge parents, successful Perf runs, failed B gate, artifact names, run IDs and creation within the supplying Mac jobs. Require unexpired [downloads by ID](https://docs.github.com/en/rest/actions/artifacts#download-an-artifact) matching both pinned and API digests before extraction. Bound bytes and entries, reject traversal, links, duplicates and extra binary members. Require regular arm64 openstorm and storm-perf in each binary ZIP. Read only the original paired JSON, T95 index and indexed editor logs from the report. On missing, expired, changed or ambiguous inputs record the reason and stop before execution. Never substitute latest or rebuild.
  - `archive_order` runs BA, AA, BB, AB then AB, BB, AA, BA. Letters specify --app and --base. Use [ordinary run arguments](https://github.com/harryy2510/openstorm/blob/d3db3d5497c309535bb121879d53efbfc1ccf9a0/.github/workflows/ci.yml#L199-L211) including source revision and run ID per role, three rounds, five launches and 30 s idle. Give each invocation fresh reports and work paths. Journal actual argv and executable hashes, recheck after use and match both idle identities and all 12 T95 entries to the independent schedule, including reversed second round, distinct logs, sample indices and contiguous frame slices. Reject swapped paths despite correct flags, missing, reused or reordered evidence and digest drift.
  - `archive_counts` reconciles all six original scroll sessions and all 48 new ones. Report nearest-rank p99, painted samples above 1000/120 ms, misses (1,000 minus painted), their combined drop count and three-round mean against the reports. Show late ordinals, halves and recurrence at B's original 20 positions only for zero-miss sessions. Test 8,333 vs 8,334 µs, a one-sided miss with unknown location, the original spike and inconsistent totals. Preserve full counts even when matching fails.
  - `archive_contrast` shows B minus A drops by block, round and actual launch order against both signed second-minus-first controls (average the three actual launch differences per control). Flag a repeated binary association only for positive three-round mean excess in both pair orders in both blocks beyond the larger absolute same-block control mean drift. Test swapped signs, order and block reversals, ties, control-sized spikes and incomplete data. Link bounded sanitized raw samples, indices, logs, fixture and executable hashes, runner image, reviewed head, run, attempt and results even on failure. Ordinary data cannot prove equal geometry, native work or cause.
  - For repeated excess, hand the affected rounds and positions to the DM for a separate matched-work comparison of A and B at those positions, controlling canvas, highlight delivery and row work before proposing a fix. For reversals, overlap or missing evidence report the unresolved order, drift or provenance gap to the DM. Neither outcome clears #146. Require a demonstrated mechanism, failing regression case for any fix, fresh ordinary gate and exact-head reviews. Preserve interrupted-read coverage.

### M4 Live highlighting, Find reads and focused wake evidence

Keep [#115 in attempt 1](https://github.com/harryy2510/openstorm/pull/115#issuecomment-7874989461) and [#126 in attempt 2](https://github.com/harryy2510/openstorm/pull/126#issuecomment-7874992598). The [T134 opening capture](https://github.com/harryy2510/openstorm/actions/runs/50538246607/artifacts/17331208966) reversed direction for both PM and UR with native probes on and off. Its fixed deliveries exclude live job scheduling. T137 and T138 remain independent. Start T140 and T141 together. T142 joins them before T139. Leave T135 and #146 separate.

For T136 through T142, run named synthetic controls through production paths in ordinary agent-scripts, including after any fix. Keep each registration separate in scripts/agent/test.sh. T136 and its replacements T140 through T142 are offline only. No capture, product changes or new workflow. Each of T137 through T139 gets one fresh GitHub-hosted arm64 Mac job. Test that only the first attempt on opening the named branch from harryy2510/openstorm to main can capture, after independent review of the exact opening head. Pin actions by full SHA, check out that SHA without persisted credentials and use contents read only. Use private temporary directories and disposable locked builds. Link bounded sanitized evidence even on failure, including reviewed SHA, run, attempt, runner image, scheduled and observed slots, source pins, patches, dependency, executable and fixture hashes where applicable. Reject missing, duplicate, reordered or substituted evidence. Keep ordinary CI measurements, D14, D15, workloads, all four viewport controls, published binaries and reference budgets unchanged. No result clears a finding. Require a demonstrated mechanism, failing regression case, fresh ordinary gate and exact-head reviews for any product fix.

### T136 Join natural highlight jobs to scroll frames
- status: blocked
- reason: [#152](https://github.com/harryy2510/openstorm/pull/152#issuecomment-7881850919) exhausted four rounds at [7cea859](https://github.com/harryy2510/openstorm/tree/7cea859f1d6340afa17274ff2e6f9cd525e90d1b). [Review](https://github.com/harryy2510/openstorm/pull/152#issuecomment-7881841277) confirmed six earlier fixes. Cancellation can still occur inside immutable row preparation and replay can move delivery across preparation without changing either identity. Preserve the open PR, branch, worktree and all controls for T140 through T142.
- needs: T134
- crates: scripts/perf/scroll-live (event model and analysis), scripts/agent/test.sh
- scope: Define the bounded journal and comparison used by T139. Retain T134's actual requested windows and delivered spans while distinguishing natural completion from release at a later dispatch.
- done when: `live_job_timeline` joins revision, request ID, dispatch, worker start and finish, foreground receipt, acceptance or rejection, follow-up and invalidation on one monotonic timeline. Preserve initial highlight, delivery gaps, exact order relative to dispatch, prepaint and paint, no delivery, cancellation, stale results and pending work at clamp. Reject lost, duplicate, shifted or impossible events, ambiguous ties without sequence evidence, clock drift and overflow. Bind each tape to one launch, source, mode, fixture and canvas.
  - `live_job_intervals` intersects worker wall intervals with actual D14 and foreground phase intervals. Test jobs spanning frames and both halves, nested raster, simultaneous boundaries and work outside frames. Separate queue delay, execution, receipt delay, acceptance, exclusive main CPU and wall, worker CPU and residual. Never add nested or concurrent costs, apportion CPU by wall overlap or infer runnable time.
  - `live_job_contrasts` exercises the T139 schedule and report with known signs, swapped tapes, equal counts with changed palettes, missing frames, empty halves, reversals and effects within controls. Require complete full-session and half reports even when no steps match. Keep unknown miss locations unknown.

### T137 Compare Find initial reads and opens on the same visits
- status: done
- needs: T128
- crates: scripts/perf/find-reads, .github/workflows/find-reads.yml, scripts/agent/test.sh
- scope: [T128](https://github.com/harryy2510/openstorm/pull/115#issuecomment-7800272437) priced individual opens. On agent/T137-find-reads compare T130's P and M with identical search source, and separately H and P across the intervening stage changes, using T128's dc07029 harness and one 50,000-file snapshot.
- done when: `read_visit_clocks` brackets each original open, initial read and one-byte EOF check independently with elapsed and worker user and system CPU. Preserve each revision's outer clocks, original requests, results and cancellation. Check requested and returned bytes, errors, partial reads, growth, interrupted calls, disabled probes, clock resolution, zero deltas and failed reads of clocks. Reconcile nested stage totals only where recorded. H's historical aggregate cannot supply a split.
  - `read_visit_pairs` requires PM, MP, PP, MM and HP, PH, HH, PP in each of two reversed blocks with probes on and off, fresh processes and no extra file operations in the timed traversal. Bind each probed visit to ordinal and path-free file identity. Reject missing, duplicate or reordered visits, changed hits or skipped work. Require the same first hit and cancellation, 2,501 searched, 114,494 bytes, zero skips and streams. Keep first-hit latency, worker totals, callback return and Git and index overlap in both modes. Keep paths and contents private.
  - `read_visit_report` compares M minus P and P minus H per matched visit and session against signed second-minus-first same-build controls. Test order and block reversals, ties, control-sized spikes and unmatched work. Show on and off differences separately without subtraction. Use off for whole sessions only. Unexplained elapsed time needs independent runnable or wait evidence before attributing scheduling or I/O. Preserve T133's interrupted-read coverage.

### T138 Locate the failure in private System Trace export
- status: done
- needs: T129
- crates: scripts/perf/idle-source, .github/workflows/idle-source.yml, scripts/agent/test.sh
- scope: [T129](https://github.com/harryy2510/openstorm/pull/140#issuecomment-7799266364) reported export failure before a table count, while T127 found 53 tables. On agent/T138-wake-transport compare the existing child file-size limit with a separately bounded output stream on the same private control trace, without building or launching OpenStorm.
- done when: `wake_transport_pair` attempts both table-of-contents exports in fixed order with independent destinations and deadlines. Keep the 2 MiB table-of-contents limit, T129 aggregate bounds and bounded child cleanup. Distinguish spawn, exit, signal, timeout, missing output, cap, parse and discovery failures. Test a valid prefix truncated at the cap, oversize output, conflicting successful inventories and both failing. Report both outcomes. Failure alone cannot identify the cap as the cause.
  - `wake_transport_selection` uses a predeclared transport for candidate inspection. Require its complete inventory and agreement with every other successful inventory. Reject ambiguity before testing known wakes. Preserve all T129 candidate bounds, unique complete stream, clock, lifetime and both reader joins. Test preemption, missing classes, conflicting fields and an uninspected candidate. No fallback by outcome.
  - `wake_transport_privacy` inspects saved output and logs on success and each failure. Allow only fixed categories, bounded sizes, statuses, counts, flags and workflow provenance. Keep traces, XML, paths, identifiers, exception text and stderr private. Report unsupported evidence to the DM.
  - `wake_transport_handoff` rejects a positive handoff for any failed reader or ambiguous stream. Only if both reader controls pass on a unique stream, hand the verified selector and transport to the DM for a separate reviewed comparison of T127's A and B. Require AB, BA, AA, BB and untraced controls, the full focused 30 s handshake, process, main and other thread CPU, launcher counts and actual age intersections with 4–8 and 12–16 s. Link initiating events to runnable and disjoint running intervals. Keep boundary and unknown work separate. A callback or control pass cannot identify the sender on #126.

### T140 Validate highlight job order and frame costs
- status: done
- needs: T134
- crates: scripts/perf/scroll-live (timeline.py and journal tests), scripts/agent/test.sh
- scope: Recover #152's bounded journal and interval accounting independently of reports. Record each traced foreground event's position relative to ordinary row preparation in both the replay tape and per-step work identity.
- done when: Retain every T136 and #152 `live_job_timeline` and `live_job_intervals` control in Actions. Keep worker outcome, cancellation and revision separate. Check completion sync around optional child dispatch, ordinary dispatch within sync, then preparation on completed traced paints. Preserve exclusive charges, partial misses, clamp, legal asynchronous work and all nested receipt rejections.
  - `live_job_intervals` rejects foreground cancellation during active editor phases in capture and playback. In #152 step 502 move preparation to +23 through +24, stably reorder and regenerate sequence, deltas and CPU stamps. Job 4 cancels at +24 before leave, with receipt outside. Keep the original between-phase cancellation valid. [Frame construction](https://github.com/harryy2510/openstorm/blob/294326bbce595180d01e0ad97c4cfcf3101b7e6d/crates/storm-editor/src/editor.rs#L2268-L2276) borrows the editor immutably while edit, reset and drop require mutable access.
  - `live_job_timeline` keeps live step 502 unchanged and restamps playback alone with preparation at +22 through +23 after job 3 invalidation. Reject job 4 delivery moving from before preparation to after it even without nesting. Compare independent valid recordings on opposite sides and require different tapes and step identities. Replay each on its own side with changed durations and require identical identities. [Paint uses the prepared frame](https://github.com/harryy2510/openstorm/blob/294326bbce595180d01e0ad97c4cfcf3101b7e6d/crates/storm-editor/src/editor.rs#L2951-L2971).

### T141 Verify signed comparisons on synthetic scroll slots
- status: done
- needs: T134
- crates: scripts/perf/scroll-live (contrasts.py and report tests), scripts/agent/test.sh
- scope: Recover #152's schedule, source pins, matching and report independently using synthetic slot records at its existing report interface. Keep report validation self-contained without importing T140.
- done when: `live_job_contrasts` exercises the production report against an independently specified T139 order in both modes and reversed blocks. Retain all T136 contrast requirements and #152 report controls, including own-tape replay pairs, signed phase deltas and same-mode controls, exact surviving and excluded ordinals, equal-count palette changes, misses of known and unknown location, full and half populations, p99 and late counts. Reject switched bindings and incomplete schedules. Off reports elapsed only. Empty matches, reversals and effects within controls stay inconclusive.

### T142 Join recorded highlight journals to the scroll report
- status: blocked
- reason: [#159](https://github.com/harryy2510/openstorm/pull/159#issuecomment-7891748076) remains open after failed attempts [2](https://github.com/harryy2510/openstorm/pull/159#issuecomment-7891193077) and [3](https://github.com/harryy2510/openstorm/pull/159#issuecomment-7891718015). Green CI at `e1a4b7a` leaves the original Find file opening slowdown unexplained. Preserve the branch, worktree, tests, evidence and thresholds.
- needs: T140, T141
- crates: scripts/perf/scroll-live (integration tests and report adapter), scripts/agent/test.sh
- scope: Feed T140's validated synthetic live and replay journals directly through T141's schedule and reports. Restore every cross-module control from #152 and satisfy all of T136 before T139.
- done when: `live_job_join` runs the full T139 schedule with actual timeline outputs, checking source and launch binding, requests, delivered spans, gaps, cancellation, stale results, coverage, invalidation, borrowed rows and painted identities. Reject swapped tapes and playback across preparation before reporting. Across valid launches exclude the shifted ordinal as changed work, retain it for duration-only changes and check the resulting signed costs and exclusions in both halves and overall. Preserve off identities without inferred costs, all 1,000 movements, misses and separate clamp. Link passing Actions evidence for all three T136 suites, both new step 502 cases and this join.

### T139 Compare live highlight work with each launch's own replay
- status: todo
- needs: T142, T158, T184, T192, T193, T194
- crates: scripts/perf/scroll-live (mounted hooks and driver), .github/workflows/scroll-live.yml, scripts/agent/test.sh
- scope: On agent/T139-scroll-live use T130's P and M and T131's single B executable with reuse R or bypass U. Reuse T134's startup and identity guards, preserving the natural foreground completion path during live capture.
- done when: `live_scroll_capture` drives the full T136 replacement from the actual mounted job and frame paths. Record every scheduled launch without timing selection or deferring live results to the next dispatch. Preload each launch's own tape before GPUI in a fresh process with identical executable and viewport mode. Replay through normal acceptance at the recorded boundaries with live jobs suppressed. No foreground file work, waits or duplicate completions. Reject unrepresentable boundaries, stale tape, changes to requests, spans, coverage, invalidation, borrowed rows or painted output. Check delayed completion, gaps, cancellation and clamp in Actions.
  - `live_scroll_pairs` applies T130/T131 slot, canvas and matching checks to PM, MP, PP, MM and UR, RU, UU, RR in two reversed blocks with native clocks on and off. Counterbalance replay order across blocks. Each capture necessarily precedes its own replay. Report that order limitation and include replay versus replay controls on identical tapes. Preserve 1,000 movements, misses and separate clamp. Compare live minus own replay, M minus P and R minus U separately against signed second-minus-first controls. Show full and half p99, late counts and misses, matched ordinals, exclusions, traced preparation, native layout, paint, acceptance and worker overlap. Off retains identities and elapsed only. Flag reversals, empty matches and effects within drift as inconclusive. Overlap and replay differences alone cannot establish contention or historical cause.

### M4 packaged type-aware Oxlint

T42's Linux smoke sets `OXLINT_TSGOLINT_PATH`. Without it, `storm-analysis/src/lint.rs` silently skips requested rules. The Mac ZIP ships TypeScript and js-debug alone. Start T90 and T91 together. T92 follows T91. T93 joins both lanes and T94 proves the packaged path. Use immutable inputs throughout, with no process environment changes or additional helper processes. Run all checks in GitHub Actions.

### T90 Bundle the pinned Apple silicon tsgolint
- status: done
- needs: T11, T42
- crates: scripts/release, .github/workflows/ci.yml, .claude/skills/release
- scope: In the shared CI and Nightly `package-macos.sh` path, verify [@oxlint-tsgolint/darwin-arm64 7.0.2008](https://registry.npmjs.org/@oxlint-tsgolint%2fdarwin-arm64/7.0.2008) against `sha512-RXcQ439KXqspwHtw39825cyFmvrkOa1AA2CnqFNNG0pVJB0FdhpfQZsDLjRc/3Mt/uEG0MWOG50Hl09J2Ra9UA==` before extraction. Install only the executable and [MIT LICENSE](https://cdn.jsdelivr.net/npm/@oxlint-tsgolint/darwin-arm64@7.0.2008/LICENSE) under `Contents/Resources/tsgolint/` before sealing the app.
- done when: Mac `tsgolint_archive` checks the extracted ZIP for a regular executable arm64 Mach-O named `tsgolint`, the complete matching license with both notices, TypeScript, js-debug and deep strict signature verification. `reject_tsgolint_package` fails packaging before publication for corrupt bytes, linked or missing members, wrong architecture or missing license. Check the version against the Linux pin independently of the packaging helper.

### T91 Select a trusted lint executable
- status: done
- needs: T42
- crates: storm-analysis, .claude/skills/oxc
- scope: Separate project opt-in from executable selection in `lint.rs`. For `options.typeAware: true`, prefer the explicit `OXLINT_TSGOLINT_PATH` or, only when unset, derive T90's exact path from the running Mac app's canonical `.app/Contents/MacOS/openstorm` location, bypassing [Oxc discovery](https://github.com/oxc-project/oxc/blob/f6bebcc93578755daa0e9701e19090cefb0fd284/crates/oxc_linter/src/tsgolint.rs#L1454).
- done when: `lint_selection` covers relocated bundles with spaces, explicit absolute file and directory overrides, relative, non-Unicode or empty overrides with a valid bundle, non-bundle launches, missing or non-executable files and resource symlinks escaping the bundle. Invalid selections return errors without fallback. Keep bundle execution behind T92 until the child can be supervised. `lint_decoys` plants both `tsrs-lint` and `tsgolint` in project and ancestor `node_modules/.bin`, cwd and PATH. Neither runs. `lint_opt_out` checks absent config, absent option and false with a broken override, native findings and zero child launches.

### T92 Bound type-aware snapshot execution
- status: done
- needs: T91
- crates: storm-analysis, Cargo.lock, .claude/skills/oxc
- scope: Use the selected absolute executable for the pinned [headless snapshot protocol](https://github.com/oxc-project/oxc/blob/f6bebcc93578755daa0e9701e19090cefb0fd284/crates/oxc_linter/src/tsgolint.rs#L489) with cancellation, a deadline and bounded pipe I/O off the UI thread. Keep native Oxlint in process, preserve configured rules, severity, suppressions and fixes, and never mutate the process environment or write the snapshot to disk.
- done when: Linux `tsgolint_reports_type_aware_rule_against_the_current_snapshot` still passes with its explicit override. `lint_snapshot` checks Unicode byte spans, configured warnings, disabled rules, fixes and unchanged disk bytes. `lint_child_limits` uses controlled children that stall before reading a 512 KiB snapshot, flood output, send malformed frames or exit nonzero without diagnostics. Check bounded errors, prompt cancellation, kill and reap on timeout or cancellation, joined readers and success on the next request. Dropping stale output alone does not stop a child.

### T93 Connect packaged lint to Problems
- status: done
- needs: T90, T92, T65
- crates: storm-app, storm-analysis
- scope: Wire selection and cancellation into `storm-app/src/problems.rs` for the current document and project. Surface bounded, actionable lint failures in Problems while retaining independent TypeScript and native findings.
- done when: Mounted `lint_problems` checks the row, marker in both splits, navigation after emoji and clearing on an unsaved fix. `lint_stale` holds a success and an error across edits and close/reopen at the same path and version. Neither may restore rows, markers, fixes or status for the old rope. `lint_lifecycle` checks cancellation on replacement and project close, one active job per project, no launch above 512 KiB and no surviving child. `lint_failure` shows missing helper, spawn, exit and timeout errors and clears status after recovery.

### T94 Prove type-aware Problems from the Mac ZIP
- status: done
- needs: T93
- crates: storm-app, scripts/release, .github/workflows/ci.yml
- scope: Add a required hosted macOS CI smoke after packaging on PRs and main. Launch the extracted release app from an unrelated directory with a fresh profile, `OXLINT_TSGOLINT_PATH` unset and no installed linter, and drive the normal editor and Problems path.
- done when: `packaged_lint` opens a TS project with tsconfig, type-aware lint enabled and `typescript/no-floating-promises` set to error. With only an async function saved, insert an unsaved call, assert the exact Oxlint rule, severity, range and marker, then remove the call and require clearing with disk bytes unchanged. Record the actual bundled child path and check T91 decoys stay untouched. `packaged_lint_failure` uses a separately re-sealed test copy missing the helper and requires visible failure without fallback. Fail CI on timeout, missing assertions or leaked children.

### T95 Keep typing and scroll evidence for every round
- status: done
- needs: T69, T85
- crates: storm-perf, .claude/skills/perf
- scope: In `storm-perf run`, give each ordinary typing and scroll session its own stderr log under the existing work directory and index it in an uploaded `*.log` alongside the reports. Record the session, round, actual execution order, candidate or baseline, source run ID and full revision when supplied, and the corresponding per-role sample index and pooled frame range, keeping diagnostic work outside measured intervals.
- done when: In Actions, `editor_round_logs` drives three paired rounds with distinct stderr markers and unequal painted counts. Independently assert all 12 logs, candidate first then baseline first then candidate first, exact source identities and matching report slices, percentiles and miss or drop counts. Cover a single target and identical binaries in both roles. `failed_editor_round` forces a later malformed session with oversized stderr, checks a documented byte cap and truncation marker, and retains earlier logs and the failed attempt with its identity and no fabricated samples even without a final report. The run must still fail. `editor_evidence_upload` checks the existing unconditional macOS artifact paths include the index, logs and all prior evidence on session or comparison failure. Preserve workloads, timers, sample order, report values, self-checks, D15 comparisons and SPEC budgets.

### T239 Record foreground CPU around each ordinary Scroll sample
- status: done
- needs: T95, T108, T121
- crates: storm-app (perf.rs, perf/scroll_cpu.rs and tests), storm-perf (integration tests), .github/workflows/ci.yml, .claude/skills/perf
- scope: [#279](https://github.com/harryy2510/openstorm/pull/279#issuecomment-7943171062) lacks CPU for the original 102.730 and 54.314 ms paints at movements 929 and 930. Opt both roles into bounded T95 stderr evidence only in the hosted ordinary Perf run, using the existing release executable, full pane and [Scroll driver](https://github.com/harryy2510/openstorm/blob/90cfd02fba84bfc4ade3eef074d4ea168ed9f01a/crates/storm-app/src/perf.rs#L390-L490).
- done when: Mounted `scroll_cpu_steps` drives the real driver with controlled clocks. On the GPUI thread bracket D14 with outer Instant, [rustix ThreadCPUTime](https://docs.rs/rustix/1.1.6/src/rustix/clockid.rs.html#164-174), original start before delay, original elapsed at first pending paint, thread CPU, outer Instant. Keep the exact wall ns, CPU delta and outer excess ns per paint. Check injected delay, early and extra paints, middle and final misses with no sample or CPU, and unmoved clamp outside movement counts. Preallocate 1,000 slots before timing. No added allocation, formatting, IO or waits in measured frames.
  - `scroll_cpu_bounds` checks the in-frame CPU interval from delta minus outer excess through delta, widened both ways by a justified clock error allowance. Record clock resolution and mark unsupported accuracy unknown. Test ties, coarse ticks, long preemption at either boundary, reversed clocks, impossible deltas, conversion failure and overflow. Report uncertainty or unknown, never silently clamp bad evidence or claim scheduler, GPU or editor cause. Check zero added Scroll CPU reads, buffers and output when disabled, in regular editing, ToolScroll, other sessions and feature controls even with their probes off.
  - `scroll_cpu_log` checks one compact versioned numeric record after timing before end, worst-case encoded size within D26's 64 KiB, explicit overflow and unchanged stdout. Reconcile all 1,000 one-based moves against the T95 slice, advancing only on paints after whole-us truncation. Verify 8,333 vs 8,334 us, misses and total drops. Reject shifted, duplicate, incomplete or truncated evidence. Link all six ordinary entries by role, round, position, revision, run, attempt and report offsets with head, tested merge and supplying main. Compare late and on-time wall and CPU ranges at common ordinals only. Legacy or missing data stays unknown.
  - Hosted Mac `scroll_cpu_observer` runs fresh on/off, off/on, on/on and off/off Scroll pairs after existing measurements using the same hashed ordinary app and 10000.ts. Retain raw samples, order, logs and signed on minus off p50, p99 and drop differences beside second minus first same-mode drift in a separate artifact. Flag reversals and effects within drift as inconclusive. Never subtract overhead or substitute these runs for ordinary evidence. Preserve launch order, slowdown checks, controls, release input, D14, D15, reference budgets, all blockers and T66/T67. This evidence cannot clear historical failures.

### T121 Measure repeated editor work during TypeScript scrolling
- status: done
- needs: T72, T80, T95
- crates: storm-editor (frame and paint hooks), storm-app (scroll driver), both Cargo.toml files, storm-perf (diagnostic launch and tests), .github/workflows/ci.yml, .claude/skills/perf
- scope: [#116](https://github.com/harryy2510/openstorm/pull/116#issuecomment-7784377708) recorded 42 late frames against eight with six empty scroll logs. After timed Mac sessions, use a separate opt-in release build to trace the [same 10,000-line TypeScript input](https://github.com/harryy2510/openstorm/blob/7b507f2435eb49c06fd658185d80282033774daf/crates/storm-perf/src/main.rs#L577-L578) and ten-line steps from first highlight to the bottom, without changing ordinary builds, D14 timing, D15, T95 or published artifacts.
- done when: Mounted `scroll_work_counts` moves ten rows twice in a taller plain viewport and checks actual text layout and gutter shaping calls on exposed and overlapping rows against independently observed visible ranges. Count highlight job launches separately from accepted deliveries, including a held job spanning steps and an unrelated editor. `scroll_work_steps` uses controlled clocks to reconcile disjoint foreground highlight sync, row preparation, paint and residual time with each dispatch-to-paint sample before rounding. Keep misses distinct, exclude initial and extra paints and the final unmoved step, and reject overflow or missing or duplicate steps. Mac `scroll_work_trace` alternates tracing on and off in fresh processes of that same build in both orders. Require identical movement through the final clamp and zero diagnostic clock reads or counters when off. Buffer bounded records, write off-thread after timing and upload raw samples, step indices, viewport ranges, counts, order, binary digest, revision and run separately even on failure. Compare late and on-time work alongside all six ordinary paired sessions. Never subtract probe costs, attribute GPU time or clear #116 from these diagnostics.

### T123 Trace typing from dispatch through editor paint
- status: done
- needs: T95, T108, T121
- crates: storm-app (Cargo.toml, perf.rs and Type trace), storm-perf (diagnostic test only), .github/workflows/ci.yml, .claude/skills/perf
- scope: After ordinary Mac PR sessions, use a separate opt-in release build for the same 1,000 keys on generated 5000.ts after first highlight. For Session::Type only, buffer each zero-based ordinal with [monotonic elapsed time](https://doc.rust-lang.org/std/time/struct.Instant.html) and T108's safe [thread and process CPU clocks](https://github.com/bytecodealliance/rustix/blob/v1.1.6/src/clockid.rs#L158-L174) on the GPUI thread at D14 start (before injected delay), dispatch_keystroke return and the pending key's editor paint, then write off-thread after timing.
- done when: Actions `type_trace_phases` drives the real driver hooks with distinct controlled clocks, including elapsed delay without UI CPU and process CPU exceeding wall time. Check both phase deltas per clock, exclude initial and extra paints and keep null paint for a middle and final miss. Require no diagnostic reads, records or writes when off or outside Type.
  - `type_trace_reconcile` requires exactly ordinals 0 through 999 in order. Wall phases sum exactly to the same D14 interval before conversion. Truncate once to microseconds and match every painted value in order to that session's samples_us and every null to the missed count. Reject gaps, duplicates, reordered records, reversed clocks, overflow and altered samples or misses. Include fractional microseconds crossing a boundary and a miss between unequal samples.
  - Mac `type_trace_pairs` runs AB, BA, AA and BB in fresh processes of one binary (A on, B off). Reject missing or switched slots and reused evidence. Upload raw D14 frames, misses, traces, stderr, order, modes, executable hashes, revision, run and attempt separately even on failure. Link all six ordinary T95 typing sessions alongside control p99s. Compare traced keys over 8 ms with on-time keys at the same ordinal by phase and both CPU deltas where available. Preserve default builds, published artifacts, ordinary workloads, protocol, timers, uploads, self-checks, D15 and SPEC budgets. Never subtract probe costs or infer a cause or clearance for [#120](https://github.com/harryy2510/openstorm/pull/120#issuecomment-7790428215).

### T125 Time typing through the focused editor's edited frame
- status: done
- needs: T123
- crates: storm-app (perf.rs, typing probes and tests), storm-editor (view probe and tests), docs/DECISIONS.md, .claude/skills/perf
- scope: [214 of 1,000 D14 samples](https://github.com/harryy2510/openstorm/pull/120#issuecomment-7795317134) ended before key delivery in one instrumented main run. For Type and ToolType, keep the start before injected delay and stop only at the first successful paint of that key's actual edit in the same focused editor, using the frame's revision and visible caret.
- done when: In Actions, mounted `d14_focused_paint` forces [GPUI's dirty redraw](https://docs.rs/crate/gpui-pre/0.3.16/source/src/window.rs#6972-6978) before delivery. Check text and Enter in both modes, the resulting buffer and caret, no early sample and exactly one matching paint. Cover valid paint both inside and after dispatch with controlled timestamps, preserving the paint time through dispatch return.
  - `d14_misses` rejects unhandled or unchanged input, wrong focus, stale and superseded revisions, wrong caret and duplicate or late frames. Count unresolved middle and final keys once at the existing next step. Keep 1,000 attempts, timeouts, workloads, reporting, scroll, D23 and slowdown checks unchanged. Retain T123 phase and miss reconciliation with no added work outside probes.
  - Link all six T95 Mac typing sessions by revision, run, round, p50, p99 and misses. Require unchanged D15 and SPEC budgets. Label a legacy main endpoint explicitly. Keep T123 controls separate from the paired gate. Neither mixed endpoints nor these controls establish a like-for-like revision comparison or explain #120.

### M4 Native work behind the open scroll, idle and Find findings

These independent tasks use separate hosted Mac Actions jobs and disposable release builds. Each runs only after independent review of the diagnostic head. Pin source revisions and dependency checksums, record patches, binary digests, runner, order, run and attempt, and upload bounded sanitized records even on failure. Keep the ordinary workloads, reports, controls, D14, D15, reference checks and published binaries unchanged. No diagnostic clears a finding or reconstructs an earlier timing.

### T126 Separate native row layout from glyph submission on scroll
- status: done
- needs: T121, T95
- crates: scripts/perf/native-scroll, .github/workflows/native-scroll.yml
- scope: Extend the [native counters](https://github.com/harryy2510/openstorm/pull/126#issuecomment-7792992096) in disposable copies of storm-editor and GPUI 0.3.16. Compare 0955c40 with [294326b](https://github.com/harryy2510/openstorm/commit/294326bbce595180d01e0ad97c4cfcf3101b7e6d) and separately with [3e2cd92](https://github.com/harryy2510/openstorm/pull/115#issuecomment-7796750212). For body and gutter, time platform layout on actual cache misses including [Core Text](https://developer.apple.com/documentation/coretext/ctline) line creation and run extraction. Separate auxiliary tab lines. Separate platform, inner layout and native line costs. Time CPU and elapsed for row paint batches and nested raster misses, counting visible glyph and emoji requests, zero bounds, atlas raster callbacks and clipped versus accepted sprites. Keep nested work within its parent total. No per-glyph clocks or GPU claims.
- done when: Actions `native_row_costs` forces current and previous cache hits, a miss, tabs, repeated glyphs, blanks, clipping and another window. Require no native layout on hits, distinguish raster misses from repeated submissions and reconcile exclusive costs with controlled nested clocks. `native_scroll_pairs` rejects loss, duplicate steps, scope leakage and reversed clocks. Run the unchanged 10,000-line scroll in both orders, same-binary pairs and trace-off controls. Retain all 1,000 movements, misses and the terminal clamp. Compare late and on-time steps by ordinal, equal canvas and row ranges, overlap and accepted color changes. Show unmatched steps and residual CPU separately.

### T127 Identify the source waking the focused launcher's main thread
- status: done
- needs: T101, T110, T112, T114, T118
- crates: scripts/perf/idle-source, .github/workflows/idle-source.yml
- scope: [A's early CPU](https://github.com/harryy2510/openstorm/pull/126#issuecomment-7795325946) spans [run-loop notifications](https://developer.apple.com/library/archive/documentation/Cocoa/Conceptual/Multithreading/RunLoopManagement/RunLoopManagement.html) that identify no sender. First establish whether hosted [System Trace](https://developer.apple.com/videos/play/wwdc2025/308/?time=191) can export an identified wake mechanism and initiating event or stack linked to the target thread becoming runnable and its subsequent running intervals. Keep raw system traces private to the temporary runner. Stop before launching OpenStorm if the link, permissions or clock mapping are unavailable. Record the unsupported capability and leave attribution open.
- done when: Actions `wake_source_control` distinguishes a known explicit wake from a timer and an unrelated thread, requiring the correct source and target. `wake_source_join` rejects ambiguous links, reused IDs, lost events and clock drift. Only after the control succeeds, compare 0955c40 and 294326b in AB, BA, AA and BB order with untraced controls and the original focused 30 s handshake. Use actual process-age intersections with 4–8 and 12–16 s. Retain focus, launcher counts, independent process and main CPU endpoints, rejected reads and coverage. Report source counts and disjoint running time, unknown and boundary intervals separately. Neither cadence nor a later callback identifies a source.

### T129 Check System Trace exports against known wake sources
- status: done
- needs: T127
- crates: scripts/perf/idle-source, .github/workflows/idle-source.yml
- scope: [T127 found 20 name matches among 53 tables](https://github.com/harryy2510/openstorm/pull/136#issuecomment-7797902203) before inspecting fields. On one independently reviewed T129 head, use one hosted Mac control trace to inspect each plausible table by run and distinguishing attributes, then test a unique complete stream against T127's known wakes without building or launching OpenStorm.
- done when: Actions `wake_export_selection` drives the real selector and XML decoder with shuffled tables, repeated schema names, different attributes, decoys and interned values. Require exactly one independently addressable export with unambiguous time, process/thread identity, debug ID and arguments 1 through 3. Determine structural uniqueness before testing controls. Reject zero matches, two complete streams even if only one passes controls, multi-table results and any unresolved, failed, malformed, truncated or uninspected candidate. Bound table count, bytes and total time. Never combine tables or choose by order.
  - `wake_export_control` passes exported rows through both T127 joins. Require the correct writer and descriptor for each reader, the target timer, blocked-to-runnable transitions and subsequent running intervals. Reject missing event classes, swapped destinations, ambiguous sources, ID reuse, loss, reordering, incomplete lifetimes and missing or drifting clock anchors.
  - `wake_export_report` checks the saved report and logs on success and failure. Distinguish repeated names, attribute variants, missing fields, export errors, limits, absent lifetime, block, runnable, switch, write or timer events, clock and source failures using capped counts, flags and fixed reasons. Keep traces, XML, raw identifiers and arbitrary strings private to runner scratch. Verify the same-repo T129 branch, PR opening and first-attempt guards and zero app builds or launches in either outcome. Link the reviewed head, run, attempt and sanitized report. Report unsupported capabilities explicitly. Neither outcome explains #126.

### T128 Compare individual Find opens on matched revisions
- status: done
- needs: T113, T108
- crates: scripts/perf/find-opens, .github/workflows/find-opens.yml
- scope: [Paired blocks](https://github.com/harryy2510/openstorm/pull/115#issuecomment-7795659534) lack per-open CPU and [adjacent probes](https://github.com/harryy2510/openstorm/pull/115#issuecomment-7796750212) used B alone. Bracket only the worker's existing `fs::File::open(&path)` closure with elapsed and worker user and system CPU clocks. Compare dc07029 with [34f33c3](https://github.com/harryy2510/openstorm/commit/34f33c3cb494039d8cb5540dfd20314e9075aac1), then independently compare 0955c40 with 3e2cd92 where search sources match. Preserve each revision's own stage clocks. No extra opens, path rotation or replacement traversal. Keep observer costs visible. The [older pair](https://github.com/harryy2510/openstorm/pull/115#issuecomment-7783761750) predates comparable instrumentation.
- done when: Actions `paired_open_records` checks failed opens, disabled collection, duplicates, loss, reordered file IDs and reconciliation of retained outer T113 samples with unrounded totals where present, keeping inner open clocks separate. Buffer at most 2,501 visits and emit after timing without paths or contents. `paired_open_orders` requires AB, BA, AA, BB and unprobed controls on the same 50,000-file snapshot with identical ordered IDs, first hit, cancellation, 2,501 searched, 114,494 bytes, no skips or streams. Compare matched ordinal and file excess across orders against same-binary spread, retaining clock resolution and errors. Do not infer a syscall cause from elapsed time or CPU alone.

### M4 Isolate the two open scroll findings

Start T130 and T131 together. Each reads T126's `scripts/perf/native-scroll` helpers without editing them. Apply the following checks independently in each task's own hosted Mac Actions job. Run only on opening the same-repo task branch's PR (`agent/T130-scroll-syntax` or `agent/T131-scroll-reuse` respectively) to main, first attempt, after independent source review of that exact head. Use disposable locked release builds with GPUI 0.3.16. Keep product code, ordinary sessions, all four T119 controls, D14, D15, reference budgets and published binaries unchanged.

- `scroll_isolation_slots` runs at least two blocks on one runner, reversing pair order and which trace mode goes first between blocks. In every block run every listed pair both traced and trace-off, with a fresh process per slot. Check observed identities and order against an independent schedule. Test the repository, branch, event and attempt guards. Reject switched modes, wrong revisions or hashes, skipped, duplicate or reused records. Upload bounded sanitized per-slot evidence even on failure, including full head and source SHAs, dependency checksums, patches, executable and fixture digests, runner, run, attempt, block, order, modes and raw frames. Link the reviewed head, run and artifact.
- `scroll_isolation_canvas` retains T121's 800 by 550 logical pixel editor in both modes. Record actual canvas bounds, scale and visible ranges from the mounted view throughout, including off. Reject missing or drifting geometry, 576 vs 579 heights even with the same requested window, and unequal row ranges. Require the same generated 10,000-line TypeScript input, first highlight, 1,000 ten-line movements and final unmoved clamp at [10000, 10001). Reconcile ordered D14 samples and explicit misses by ordinal. Off keeps geometry and movement evidence with no native probes, diagnostic clocks or inferred costs.
- `scroll_isolation_pairs` compares all eligible ordinals before grouping by lateness. Show per-pair matches and the common ordinals across orders and same-mode controls within each block. Match traced steps on geometry, overlap, ordered highlight launches and accepted deliveries in gaps and steps, actual row colors, body and gutter platform misses and glyph work. Show exclusions by reason, including misses, and flag empty intersections as inconclusive. Report p99, late counts and signed paired median deltas by block and order, keeping candidate minus control and same-mode second minus first. Separate off elapsed comparisons on matched geometry from traced elapsed and main CPU for sync, preparation, native work, paint excluding nested raster, raster and residual. Test a reversed effect, same-build drift, changed work at equal counts and no matches. Report whether any excess repeats across both orders and blocks beyond same-mode spread and survives off, explicitly flagging reversals and inconclusive results. Never subtract observer costs, infer GPU time, claim a product cause or clear either finding.

### T130 Compare the original HTML and SCSS merge with its first parent
- status: done
- needs: T126
- crates: scripts/perf/scroll-syntax, .github/workflows/scroll-syntax.yml
- scope: [#115's traced deltas reversed with launch order](https://github.com/harryy2510/openstorm/pull/115#issuecomment-7798878347) on later sources. Compare M [34f33c3](https://github.com/harryy2510/openstorm/commit/34f33c3cb494039d8cb5540dfd20314e9075aac1) directly with first parent P `ba6a1ebdb4ee1a5004bdf2d34a7d1157adb37705`, retaining H `dc070298ef759d744902606b2671004c9004d664` as the older baseline before T112 and T113.
- done when: Pass all three shared checks with PM, MP, PP, MM, HM, MH and HH. `syntax_scroll_sources` checks both merge parents (second `8ea25515eba037c5b62a54c093777d33589c6206`) and rejects H as P. These sources predate T121. Adapt only the diagnostic hooks from [T121](https://github.com/harryy2510/openstorm/commit/6ea4b3538e4041d5409cf198e4e5f64a5b773cfe) and T126 to each, preserving each revision's syntax and scroll behavior. Reject missing or ambiguous patch sites.
  - `syntax_scroll_identity` fingerprints ordered attributed input, actual UTF-16 ranges, effective fonts, sizes and tab settings, resolved font runs and emitted glyph IDs, positions and text indices per lane and ordinal. Require stable identities across processes without pointers, local font IDs or raw text. Check reordered equal-count runs, fallback fonts, tabs, emoji and combining marks. Report mismatches separately before comparing equal work.
  - `syntax_scroll_phases` splits [row CTLine creation](https://developer.apple.com/documentation/coretext/ctline), run extraction and UTF-16 to UTF-8 conversion with glyph emission in [GPUI's Apple backend](https://docs.rs/crate/gpui-pre-apple/0.3.16/source/src/text_system.rs#664-710). Keep attributed string preparation and the auxiliary space separate. Use run-level intervals without per-glyph clocks. Check actual hits and misses and reconcile nested elapsed and thread CPU before rounding with controlled clocks. Reject reversed or double-counted intervals. Report M minus P separately from M minus H against same-build spread and off controls.

### T131 Switch viewport reuse within one build of the original scroll candidate
- status: done
- needs: T126
- crates: scripts/perf/scroll-reuse, .github/workflows/scroll-reuse.yml
- scope: [#126 had no matched AB steps and 687 BA matches](https://github.com/harryy2510/openstorm/pull/126#issuecomment-7798878775). In one disposable B [294326b](https://github.com/harryy2510/openstorm/commit/294326bbce595180d01e0ad97c4cfcf3101b7e6d) executable select reuse (R) or bypass (U) once per launch independently of tracing, with A `0955c401ab4ff67cc9bfe87458005a4f03621763` as a separate control.
- done when: Pass all three shared checks with UR, RU, RR, UU, AR, RA and AA. `reuse_scroll_switch` verifies one B digest across R and U and the actual selected path. Bypass only borrowing compatible previous rows at [viewport selection](https://github.com/harryy2510/openstorm/blob/294326bbce595180d01e0ad97c4cfcf3101b7e6d/crates/storm-editor/src/editor.rs#L2352-L2395). Mounted checks force down, up, accepted highlight delivery, an edit and changed gutter markers. Require identical painted content, colors and markers with sync, invalidation and viewport replacement intact in both modes. Prove actual reuse on compatible overlaps only in R and fresh preparation throughout U.
  - `reuse_scroll_work` distinguishes rows reused, requests, current and previous cache hits and platform misses per lane at [both GPUI cache lookups](https://docs.rs/crate/gpui-pre/0.3.16/source/src/text_system/line_layout.rs#895-914). In a synthetic replay of the archived 38-row case, accept 38 vs 10 requests with 28 rows reused and ten misses each. Reject unequal misses, glyph or sprite work from matched sets even with equal requests. Check partial overlap at EOF, a stale delivery and an accepted recolor. Report R minus U separately from R minus A for all 1,000 ordinals and each half split at 500, preserving on-time matches, unmatched totals and same-mode controls. Test a first-half spike hidden by the aggregate.

### M4 Run from a Mac app launch

An absolute [npm launcher](https://raw.githubusercontent.com/npm/cli/latest/bin/npm-cli.js) still needs `/usr/bin/env` to find Node. T102 replaces blocked T96. T97 has shipped. T98 connects both in the existing Run panel before T66. Use isolated temporary tools and injected search inputs in Actions, independent of software on the runner.

### T96 Resolve Run tools and interpreter paths
- status: blocked
- reason: [PR #82](https://github.com/harryy2510/openstorm/pull/82#issuecomment-7759414658) reached four fix rounds. The [review](https://github.com/harryy2510/openstorm/pull/82#issuecomment-7759382715) confirmed the earlier fixes but found that the [absolute runtime](https://github.com/harryy2510/openstorm/blob/f1e6699b211ddd8f3ab6bb1c2f827e6bff3f6383/crates/storm-run/src/discovery.rs#L62-L66) bypasses PATH lookup. The tests still pass if a descendant would find the wrong Node. Keep #82 open and preserve its branch and tests for T102.
- needs: T55, T59
- crates: storm-run (lib.rs, discovery module and configuration tests)
- scope: Add a configuration resolver returning an absolute `Invocation` and child PATH from immutable inputs, retaining the current explicit search API. Prefer explicit `OPENSTORM_NODE` for Node and Vitest, otherwise resolve node like npm, pnpm and bun from absolute PATH entries in order followed only on macOS by [Homebrew](https://docs.brew.sh/Installation) at `/opt/homebrew/bin` then `/usr/local/bin` without shell or version probes.
- done when: `run_tool_order` checks production Mac defaults, injected equivalents with minimal, absent and terminal PATH, spaces, non-UTF-8 paths, symlinks, non-executables and no Mac fallback elsewhere. `run_interpreter` checks the resulting PATH selects the intended Node for env-node wrappers even across separate prefixes. Honor the override for those wrappers or report an incompatible override explicitly if it cannot be selected by name. Native bun and standalone pnpm must work without Node. `run_tool_errors` names the missing tool or interpreter and remedy, rejects empty, relative, missing or non-executable Node overrides when needed without fallback, and preserves missing or unsupported project Vitest errors. `run_decoys` excludes empty and relative entries from both searches and child PATH, with no implicit cwd, project or node_modules/.bin lookup. Keep T55's validated project Vitest entry point.

### T102 Verify Node selection for Run and its descendants
- status: done
- needs: T55, T59
- crates: storm-run (lib.rs, discovery module and configuration tests), docs, .claude/skills/testing
- scope: Bring the full T96 resolver, tests, decision and testing notes from [#82 at f1e6699](https://github.com/harryy2510/openstorm/tree/f1e6699b211ddd8f3ab6bb1c2f827e6bff3f6383) onto main in a new PR. Preserve the explicit search API and bounded launcher inspection, pin the absolute Node override for env-node wrappers and put its directory first in their child PATH.
- done when: Meet every T96 criterion and retain every test from that head, including all six discovery tests such as `pinned_node_flags` and Linux `broken_node_override_never_falls_back`. In Linux and macOS Actions extend [`run_interpreter`](https://github.com/harryy2510/openstorm/blob/f1e6699b211ddd8f3ab6bb1c2f827e6bff3f6383/crates/storm-run/tests/configuration.rs#L370-L398) for npm and pnpm with a custom `OPENSTORM_NODE` and a working competing recorder in a separate fallback directory. Keep the pinned wrapper assertions and separately launch [`/usr/bin/env node`](https://www.gnu.org/software/coreutils/manual/html_node/env-invocation.html) by bare Node name with the same unmodified PATH from that resolution via [`Command::env`](https://doc.rust-lang.org/std/process/struct.Command.html#method.env). Require success and the custom recorder's exact path. Omitting the [directory prepend](https://github.com/harryy2510/openstorm/blob/f1e6699b211ddd8f3ab6bb1c2f827e6bff3f6383/crates/storm-run/src/discovery.rs#L111) must select the competitor and fail the test.

### T97 Apply PATH only to the Run child
- status: done
- needs: T54
- crates: storm-run (session.rs and session tests)
- scope: Add a RunSession entry point taking the existing Invocation and an explicit OsString PATH, using [Command::env](https://doc.rust-lang.org/std/process/struct.Command.html#method.env) on that child alone. Preserve the existing start API and inherited environment for callers without an explicit path, with no global mutation.
- done when: `run_env_node` starts an absolute executable with a real `#!/usr/bin/env node` line and a recording node in a separate directory with spaces. Verify interpreter identity, literal argv, cwd, unrelated inherited variables, output and exit status. `run_path_isolation` overlaps two sessions with different node executables, checks each descendant sees only its intended PATH, and checks the parent and an ordinary session remain unchanged. `run_path_cleanup` verifies stop and drop reap child work with the explicit PATH and a subsequent launch succeeds.

### T98 Use discovered tools in the Run panel
- status: done
- needs: T102, T97, T65
- crates: storm-app (run_panel.rs and tests)
- scope: Pass the app's PATH and Node override through T102 and T97 for Run, rerun and gutter launches. Keep all probes and spawning on the background executor, preserve Debug and Terminal behavior and show actionable lookup and launch failures in Run.
- done when: Mounted `finder_run` drives the normal panel through real child exit with `/usr/bin:/bin:/usr/sbin:/sbin` and injected Mac fallback directories. Assert Node file, Vitest gutter file and line, nested npm and pnpm env-node wrappers and native bun by recorded executable, interpreter, cwd, literal arguments including npm's separator, output and status. `terminal_run` repeats with competing PATH tools and an explicit Node override, checking precedence and untouched cwd decoys. `run_recovery` shows missing manager, missing interpreter, invalid override and spawn failure with remedies, then succeeds on rerun after repair. `run_pending` holds discovery across stop, replacement and close and checks no stale status or surviving session.

### M4 Focus during empty-window CPU sampling

SPEC measures a focused window. `cx.activate(true)` requests activation and startup reports a paint. Neither proves the measured window stayed active. A window can [lose key status](https://developer.apple.com/documentation/AppKit/NSWindow/didResignKeyNotification) and [regain it](https://developer.apple.com/documentation/appkit/nswindow) between reads. There is no evidence this explains #79.

Start T99 and T100 together. T101 consumes T99. T100 and T101 share this report contract under T69's `idle` object. Boolean `active_at_start` records the settled window's state and `active_throughout` requires an active start, no loss and an active finish on that same window. Both absent means unknown. Never infer focus from CPU, process identity or matching endpoints. Run all checks in Actions.

### T99 Observe the empty window across one idle sample
- status: done
- needs: T65
- crates: storm-app (perf.rs and perf/idle.rs)
- scope: Only for startup with `OPENSTORM_PERF_IDLE_FOCUS=1`, advertise `idle_focus: true` on the existing `first_frame` event and accept `begin` and `finish` lines on stdin off the UI thread. On begin, subscribe and read `is_window_active()` together on the GPUI thread before acknowledging `idle_begin` with `active_at_start`, then retain the observer as in perf/projects.rs and reply to finish with `idle_finish` and `active_throughout`.
- done when: Headless `idle_activation_history` drives the observer through steady active, inactive then active, loss, and loss then recovery before finish. Assert the exact flag pairs (true/true, false/false, true/false, true/false). `idle_window_lifetime` checks another window cannot certify a closed or replaced window, subscription cleanup on finish, EOF and error, and rejection of reversed commands. `idle_quiet_interval` counts zero probe writes, scheduled frames, timers or polls between replies even across transitions. `ordinary_startup` keeps warm-ups, timed launches, normal use and projects free of the new handshake.

### T100 Require focused empty-window evidence on the reference Mac
- status: done
- needs: T86
- crates: scripts/reference/measure
- scope: In reports.py require both focus fields to be literal true in the ordinary candidate report. Keep T86's other checks, failure diagnostics and separate assessment of inactive project CPU.
- done when: Hosted agent-scripts `test_reference_idle_focus` uses independent raw fixtures in test_collect.py. Accept a single macos-aarch64 candidate with the exact main SHA and Nightly run ID, 60 s configured, 61 s elapsed, 0.24 s process CPU, 0.4% and both flags true. Reject either missing, false, null, numeric, string or duplicated flag, contradictory flags, baseline role, paired report, wrong SHA or run, 30 s, elapsed below 60 s, division by elapsed time and 0.30 s CPU at exactly 0.5%. `test_complete_reports` still checks all four reports and retains failed evidence. No live dispatch is needed for this PR.

### T101 Bracket the existing idle sample and report focus per binary
- status: done
- needs: T69, T85, T99
- crates: storm-perf (main.rs, session.rs, idle.rs and tests), .claude/skills/perf
- scope: Opt only the empty-window startup child into T99 with piped stdin, begin after the two-second settle before RSS and finish after capturing final CPU and elapsed time. Record each role's own flags with its revision and run ID, keeping focus diagnostic on hosted CI and requiring positive proof for reference acceptance in T100.
- done when: `idle_protocol` uses scripted children and injected process reads to prove first frame, settle, begin acknowledgement, RSS, initial CPU, configured sleep, final CPU, elapsed capture and finish in order with no intervening probe traffic. `idle_protocol_errors` rejects malformed, duplicate or out-of-order replies, impossible flags, EOF and stalls after advertisement with bounded teardown and child reaping. `idle_pairing` covers single, paired, same-binary and legacy main launches. Require capability on the new candidate and self-pair. A legacy baseline's plain first frame continues immediately without commands or a timeout, with both fields absent and its CPU still compared. Preserve false flags and raw samples on regression. `idle_gate_parity` checks candidate then baseline after timed rounds, 30 s hosted and 60 s reference, process CPU divided by configured seconds times 100, unchanged 5% and 0.15 percentage point floors, strict reference limit, exit codes and unconditional failure uploads. Retain T69's planted regression and the five-second slowdown self-check without revision flags. Search-only and analysis-only self-checks still skip idle.

### M4 Select the same Node for Debug and Run

Debug accepts a relative `OPENSTORM_NODE` before starting js-debug in the project directory. [Rust leaves that lookup ambiguous](https://doc.rust-lang.org/std/process/struct.Command.html#method.current_dir). Debug already checks macOS install directories but inherits the original PATH. T103 and T104 shipped. T109 connects them after T107 and T108. Use immutable launch inputs and temporary tools in GitHub Actions only.

### T103 Share Run's direct Node resolver
- status: done
- needs: T102
- crates: storm-run (discovery.rs and configuration tests)
- scope: Expose the direct Node branch of T102 through RunTools, returning the absolute executable with its original shim name and the child PATH as OsString. Share selection and PATH construction with Configuration::resolve without requiring a project file or applying manager wrapper restrictions.
- done when: `direct_node_order` asserts literal executable and PATH values for both APIs with competing absolute entries, empty and relative entries, non-executables, absent PATH and Finder's `/usr/bin:/bin:/usr/sbin:/sbin`. Check injected fallbacks and D25 defaults (/opt/homebrew/bin then /usr/local/bin on macOS only). `direct_node_override` checks a symlink named node in a directory with spaces ahead of a competitor, a renamed executable with no search directories (/dev/null PATH), and non-UTF-8 path bytes. Reject empty, relative, missing, dangling, directory and non-executable overrides despite a working fallback. Retain T102's wrapper and descendant tests.

### T104 Isolate the debug adapter's child PATH
- status: done
- needs: T59, T65
- crates: storm-debug (lib.rs, client.rs and tests)
- scope: Thread an explicit OsString PATH through DebugSession and Session to [Command::env](https://doc.rust-lang.org/std/process/struct.Command.html#method.env) for the adapter alone. Keep existing start calls inheriting PATH, project cwd, private TMPDIR, D18 cleanup and separate Node and Chrome launch arguments.
- done when: `debug_path_isolation` overlaps two sessions with recording adapters. Assert each actual PATH, cwd, distinct temporary storage, unrelated inherited variables and the exact recorder chosen by a descendant invoking `/usr/bin/env node` against a competitor. Check the parent and an ordinary launch retain their environment. `debug_launch_arguments` captures DAP requests with PATH supplied. Require the exact absolute shim for Node and the configured browser or default for Chrome, preserving URL and runtime arguments. `debug_path_cleanup` checks stop and drop reap launched work and permit restart. Retain both mapped real adapter tests.

### T105 Use Run's Node selection in the Debug panel
- status: blocked
- reason: [PR #97](https://github.com/harryy2510/openstorm/pull/97#issuecomment-7763451411) reached four fix rounds. [Find in Files](https://github.com/harryy2510/openstorm/pull/97#issuecomment-7763402772) regressed in all three pairs at f69730a. The cause is unknown. Keep #97 open and preserve its branch and tests for T109.
- needs: T98, T103, T104
- crates: storm-app (debug_panel.rs and tests)
- scope: Replace debugger_executables' Node lookup with T103 on the background executor for Node and Chrome. Pass its path pair through T104, retaining the configured or bundled adapter, UTF-8 DAP checks and browser selection.
- done when: Mounted `debug_node_errors` checks T103's invalid overrides, missing Node and a non-UTF-8 Node runtime with a valid adapter. Require actionable panel errors before spawn, untouched project and PATH decoys and recovery after repair. A stale executable shim with a missing interpreter must fail without fallback. Extend Linux Actions' `js_debug_ui_` smoke with Finder PATH and injected fallback, terminal PATH precedence and an explicit name-sensitive symlink over a working competitor. Have forwarding shims record their invoked path, arguments, cwd and PATH before executing real Node. Prove separate launches of the pinned adapter and target script through the selected shim, distinguish version probes, and check a bare-name Node descendant independently for the named override. Repeat with a renamed absolute shim outside PATH so a bare runtime cannot pass. Retain the gutter breakpoint, watch, step and stop checks. `debug_chrome_selection` checks the same adapter selection with a distinct browser and unchanged browser arguments. Keep Linux's real Chrome and macOS's mapped Node smoke green.

### T106 Prove mapped Node debugging from the Mac ZIP
- status: done
- needs: T59, T65
- crates: storm-app (debug_panel/packaged.rs and opt-in wiring), scripts/release, .github/workflows/ci.yml
- scope: Add a required macOS Actions smoke on PRs and main after timed sessions whenever packaging succeeds, even after a perf failure. From an unrelated cwd with a fresh profile and `OPENSTORM_JS_DEBUG` unset, run the release app extracted from this job's ZIP under a path with spaces and drive the mounted Debug panel through normal actions, leaving the Debug panel's Node selection and existing smoke tests intact.
- done when: `packaged_debug` records the actual adapter process argv and requires the extracted app's `Contents/Resources/js-debug/src/flatSessionLauncher.js` over stdio (D18). Set a breakpoint on the TypeScript increment, add the watch `answer + 1` and invoke Debug Current File on the saved JavaScript with a source map that shifts line numbers. Require the exact TypeScript path and line in both the top frame and active editor at the breakpoint and after Step Over, local `answer` values 40 then 42 and watch values 41 then 43. Resume to console output `fixture answer 42` with the target kept alive. `packaged_debug_stop` verifies distinct live PIDs from the adapter launch and the target’s own `process.pid` before Stop and requires Stopped and both PIDs gone before app exit or harness cleanup. Fail on timeout, premature exit, missing evidence or leaks and clean up on failure.

### M4 Find in Files evidence and Debug recovery

Start T107 and T108 together. In storm-app/src/perf/search.rs, T107 owns first_text_hit and T108 owns its caller measure. Keep their signatures stable and use separate helpers for the two records in run. Each buffers one bounded, distinct diagnostic record for stderr emission in run after all timing and before search_results in the existing pr/main find-in-files-{round}.log. Use GitHub Actions only. No extra traversal, prewarming, waiting for other jobs, per-file output or changes to ordinary search behavior.

For both PRs and T109, keep the 50,000-file fixture, 100 picker queries, NeedleToken, serial snapshot order and the original timer from before Cancel creation through the first file callback including the injected delay. Cancel there as today. Keep sample counts, alternating order, legacy main comparison, uploads on failure, all self-checks, D15 rules and SPEC budgets. A missing legacy record means unknown. Never subtract diagnostic costs from the gated sample.

### T107 Separate file access from matching in Find in Files
- status: done
- needs: T21, T29
- crates: storm-search (find.rs and exports), storm-app (perf/search.rs and tests)
- scope: Add opt-in aggregate timings to the same traversal as find_in_files. Record first-hit microseconds, files visited, searched and skipped, bytes read, and disjoint elapsed times for metadata, open/read and slice matching including collection, identifying mixed streaming paths separately.
- done when: Actions `find_stage_costs` uses controlled clocks and inputs to distinguish each cost, skipped files, short reads and large streaming files without double counting. `find_probe_parity` compares hits, order, cancellation and errors with ordinary search, including binary, oversized and no-match cases, and checks no diagnostic clock reads on ordinary calls. Mac logs show 2,500 misses then the first hit, and each candidate time matches its report sample.

### T108 Measure search worker and overlapping project work
- status: done
- needs: T29, T65
- crates: storm-app (Cargo.toml, perf/search.rs, search_picker.rs, git_panel.rs and tests), .claude/skills/perf
- scope: Bracket the synchronous first_text_hit call on its worker with elapsed, [thread and process CPU](https://github.com/bytecodealliance/rustix/blob/v1.1.6/src/clockid.rs) deltas. Track actual file-index and Git scan worker intervals overlapping that bracket, including jobs already running, and distinguish this wider interval from the callback timer.
- done when: Actions `find_worker_clocks` injects distinct elapsed, thread and process readings and verifies deltas on the same worker. `find_overlap` checks queued, finished, spanning, wholly nested and cancelled work, with neither polling nor extra scheduling. Check real clock reads on Linux and macOS. Document how to match each role and zero-based round to its report, revision and source run. Mac logs retain all candidate records. Neither a CPU gap nor overlap proves contention.

### T109 Integrate Debug selection with fresh search evidence
- status: done
- needs: T98, T103, T104, T107, T108
- crates: storm-app (debug_panel.rs and tests), docs, .claude/skills/testing
- scope: Integrate [#97 at f69730a](https://github.com/harryy2510/openstorm/tree/f69730ac7351130e327b81fabd27449289d8f878) on current main, including its D25 and testing notes. Preserve every T105 requirement, test and shutdown fix, including worker checks for executable sh and pgrep before Node or Chrome spawn without widening PATH.
- done when: Pass every T105 check, `debug_node_stop_tools` and `debug_chrome_selection` rejection and repair cases, and all isolated real launches with every recorded PID gone after Stop. Inspect both diagnostics on both sides of all three fresh Mac pairs against instrumented main. Link the exact head, tested merge, baseline, runs, logs and samples, compare stages and worker activity, and require a passing unchanged gate and fresh Perf guard approval. If regression persists, isolate the cause and cover any production fix with an Actions regression test before acceptance. Split out work beyond this scope. Never replay a failed job or infer a cause from a later pass.

### T113 Separate file opens, initial reads and EOF checks in Find in Files
- status: done
- needs: T108, T111
- crates: storm-search (find.rs and tests), storm-app (perf/search.rs and tests), .claude/skills/perf
- scope: [The first search on #105](https://github.com/harryy2510/openstorm/actions/runs/49862197908/artifacts/17031386701) spent 392,548 of 419,496 µs in open/read. In the existing diagnostic traversal, split that interval at operation boundaries and keep count, total elapsed time, maximum and first visited ordinal attaining that maximum for each operation in constant space, without changing reads or retaining paths or contents.
- done when: In Actions, `find_io_costs` uses controlled clocks to reconcile the three disjoint totals with `open_read` before rounding, including failed opens and reads, empty files, ties, short reads, growth at 8 KiB and a large file with all tail work in `mixed_stream`. Retain T107 and T111 coverage, including exact byte counts, cancellation, hit order and zero ordinary clock reads. `find_io_log` checks one bounded record per successful Find session on a background worker after T108 timing and before the result, with the exact callback time and no output for Search Everywhere. Link all six ordinary paired Mac logs to their report samples, revisions and runs under unchanged D15. Compare maxima and totals alongside worker CPU, treating missing legacy fields as unknown. Elapsed time alone cannot establish the cause.

### T120 Measure the cost of Find stage diagnostics
- status: done
- needs: T113
- crates: storm-search (integration test only), .github/workflows/ci.yml (separate macOS step and upload), .claude/skills/perf (Find notes)
- scope: [#115's paired report](https://github.com/harryy2510/openstorm/pull/115#issuecomment-7783761750) compares different levels of instrumentation. After the ordinary Mac sessions, use one release integration test binary and one snapshot of the existing 50,000-file fixture to alternate public `find_in_files` and `find_in_files_with_stages` on the same thread, with real library clocks outside unit-test configuration.
- done when: In Actions, `find_probe_pair` records three pairs in each order plus same-mode controls, timing from before Cancel creation through the first NeedleToken callback and cancelling there. Require identical first path, hits and summary, 2,501 searched, none skipped, and 114,494 bytes with no streams on the measured stage path. `find_probe_pair_order` rejects missing or duplicate slots, switched roles, mismatched hits and incomplete pairs. Upload every raw time, order, mode, revision and run separately even on failure. Link both orders and controls alongside the six ordinary Mac samples and logs. Preserve T107, T111, T113, the unchanged D15 gate and all self-checks. Never subtract overhead from a gated result. This comparison measures total probe cost on a reused fixture and cannot isolate T113 alone or explain #115.

### M4 Empty-window activity during idle

[#98's paired gate](https://github.com/harryy2510/openstorm/pull/98#issuecomment-7764112964) measured 0.07 versus 0.02 CPU seconds in 30 s. [Same-build controls](https://github.com/harryy2510/openstorm/pull/98#issuecomment-7771278207) changed sign and no late profiler rows matched. It remains unknown whether the launcher rendered or painted during sampling. T106 stays in its existing fix round.

### T110 Count launcher renders and paints during the idle focus check
- status: done
- needs: T99, T101
- crates: storm-app (lib.rs, perf.rs, perf/idle.rs and tests), .claude/skills/perf
- scope: Within T99's begin and finish observations, count the sampled launcher's `MainWindow::render` calls and existing `paint_marker` canvas paint callbacks separately in constant space. After receiving finish, before replying, write one bounded stderr record to the existing `idle.log`, preserving the stdout protocol, workload, timing, focus checks, D15 comparisons and SPEC budgets.
- done when: In Actions, mounted `idle_launcher_activity` checks zero at rest, exact counts for controlled redraws and a render without paint, excluding work before begin, after finish and in another window. Exercise the real hooks beyond the first startup phases. `idle_activity_lifetime` checks cleanup on finish, EOF and error, no valid counts for a closed or replaced root and no instrumentation in ordinary sessions. Extend `idle_quiet_interval` to rule out extra frames, timers, polls or writes while armed. `idle_activity_log` checks record order and values. Retain all T99 and T101 tests. Match Mac `pr/idle.log` and `main/idle.log` to each report's revision, run, focus and raw CPU. A missing legacy record is unknown. The focus check spans more than the CPU interval. Counts cannot establish CPU attribution or GPU presentation.

### T111 Confirm EOF before searching a small file as a slice
- status: done
- needs: T21, T107
- crates: storm-search (find.rs and tests)
- scope: In both modes of `Probe::search`, a short read can equal stale metadata while more bytes remain. Confirm EOF within the existing 8 KiB plus one byte buffer before using the slice path, otherwise replay every buffered byte once into the stream from the same reader.
- done when: In Linux and macOS Actions, `find_stale_length` drives both modes with length 3 and chained chunks `b"nee"` and `b"dle\n"`. Require one `needle` hit at line 1, column 1, with preview `needle` and highlight `0..6`. `find_eof_boundary` covers empty input, true EOF at 8 KiB and growth past it with a match spanning the boundary and further tail hits in order. `find_eof_error` injects a read failure after a matching prefix and requires an error with no published hits. `find_eof_costs` checks seven bytes for the chained input, successful bytes even on error, no replay double count, no ordinary clock reads and disjoint controlled costs for open/read including lookahead, then either slice matching or one mixed stream. Retain T107 checks and link all three ordinary paired macOS Find in Files samples and logs against main with the unchanged D15 gate passing.

### T112 Count focus task polls and activation callbacks during idle
- status: done
- needs: T110
- crates: storm-app (perf/idle.rs and tests), .claude/skills/perf
- scope: For [#98's idle investigation](https://github.com/harryy2510/openstorm/pull/98#issuecomment-7771278207), count each activation observer callback and each repeat poll of the existing finish future that returns pending, excluding its initial poll and completion. Append both counts to T110's bounded background log write only after finish arrives following CPU collection, without adding timers, wakes, polls or changes to the protocol, workload or gates.
- done when: In Actions, mounted `idle_focus_activity` forces extra pending polls and focus loss then recovery independently and checks exact counts and latched focus loss. `idle_launcher_activity` and `idle_quiet_interval` verify zero extra polls and callbacks at rest and no added probe traffic. `idle_activity_lifetime` and `idle_activity_log` check cleanup, unavailable counts for invalid roots and one ordered record with all four counters before the finish reply. Retain T99, T101 and T110 checks. Link both Mac idle logs with each report's revision, run, focus flags and raw CPU under unchanged D15. Missing fields are unknown. The focus interval brackets the CPU sample and the counters cannot attribute CPU time.

### T114 Record the launcher's frame source after idle sampling
- status: done
- needs: T112
- crates: storm-app (perf/idle.rs, tests and Cargo.toml), Cargo.lock, .claude/skills/perf
- scope: For [#98](https://github.com/harryy2510/openstorm/pull/98#issuecomment-7771278207), after CPU collection and a valid finish, disarm T112 and call GPUI 0.3.16 `App::debug_state` once outside the window update only if the original launcher is the sole window. Match its window ID, discard the snapshot immediately and append only the [frame source](https://docs.rs/crate/gpui-pre-macos/0.3.16/source/src/window.rs#2343-2359) kind (CADisplayLink or CVDisplayLink), attached flag and CA-only active, paused and woken flags to the existing bounded background write.
- done when: In Actions, `idle_frame_source` checks both kinds including detached CV, false versus unknown, missing or mistyped fields, an updating or mismatched window and an oversized unknown kind. Assert exact bounded output with no snapshot, titles, IDs or arbitrary strings. Mounted `idle_frame_lifetime` counts one read after finish and none for ordinary sessions, EOF, errors, extra windows or a closed or replaced launcher. Retain T112's four counters, focus and reply order in `idle_activity_log` and no extra wakes, polls, timers, frames or writes in `idle_quiet_interval`. Link both Mac idle logs to each report's revision, run, focus and raw CPU under unchanged protocol, workload, D15 and SPEC budgets. Require the candidate's actual kind and supported flags. Missing evidence is unknown. Finish state cannot establish earlier activity or CPU cause.

### T118 Count frame requests that skip drawing during idle
- status: done
- needs: T114
- crates: storm-app (Cargo.toml, perf/idle.rs and tests), storm-perf (diagnostic test only), Cargo.lock, .github/workflows (separate hosted Mac diagnostic), .claude/skills/perf
- scope: [T114](https://github.com/harryy2510/openstorm/pull/114#issuecomment-7783697741) observed a paused link at finish and no launcher paints, but GPUI can [receive frame requests without drawing](https://docs.rs/crate/gpui-pre/0.3.16/source/src/window.rs#2126-2149). In a separate opt-in build with `gpui-kit/profiler`, start a foreground journal collector at begin and drain once at finish before the snapshot, reporting only bounded launcher counts by signal source and skip reason, draws, presents and journal loss through the existing background write.
- done when: In Actions, `idle_journal_counts` distinguishes native and local signals, no-render and throttled skips, reentry, draws and presents, excludes other windows and marks any loss or invalid root incomplete. Mounted `idle_journal_lifetime` proves real callback capture, boundary exclusion, abort cleanup and no extra timers, polls, frames or writes while waiting.
  - Hosted Mac `idle_journal_pair` builds ordinary (A) and profiled (B) apps once from the same checked-out merge SHA. On one VM run AA and BB controls alongside AB and BA, using fresh processes on T101's idle path with a two-second settle and 30 s sample. Report each signed CPU difference beside both same-build differences. Preserve separate logs, order, both focus flags, raw CPU, sample and elapsed seconds and T114 evidence per launch, including failures. Flag lost focus and incomplete pairs. Counts span the wider handshake and cannot assign CPU cost.
  - `idle_journal_provenance` binds each slot to its build mode, executable SHA-256, full checkout SHA, run and attempt. Reject switched binaries, different revisions, missing controls and reused logs. Check full PR head and tested base SHAs against the merge parents. Match the D15 candidate report to that merge and its CI run. Record the ordinary D15 baseline separately from the controls, matching its report revision and run to the supplying main run and binary artifact ID and digest. Mark missing provenance unknown and never count a different base as a matched control.
  - `idle_journal_baseline_mismatch` covers [#117's failed comparison](https://github.com/harryy2510/openstorm/actions/runs/49890162500/artifacts/17041909145). Merge `6b7bf4d` on `f218467` used 0.06 CPU seconds against 0.01 on [`dc07029`](https://github.com/harryy2510/openstorm/actions/runs/49879643138). Both held focus with zero renders and paints. Require the older baseline to remain labelled unmatched and its absent T112 and T114 fields unknown, never zero. Also cover an exact base match and a conflicting artifact run. Keep profiling out of default builds, existing CI measurements, published binaries and reference runs. Preserve D15 failures and thresholds. These diagnostics cannot clear [#98](https://github.com/harryy2510/openstorm/pull/98#issuecomment-7764055043).

### T124 Collect public Run, Debug, lint and archive links for T66
- status: done
- needs: T84, T94, T98, T106, T109
- crates: scripts/reference/inputs
- scope: Add a read-only helper beside resolve.py that reuses T84's snapshot and paginated API helpers to list job and step links for one full main SHA and its [exact CI attempt](https://docs.github.com/en/rest/actions/workflow-jobs#list-jobs-for-a-workflow-run-attempt). Keep this separate from private retrieval, measurement and candidate acceptance.
- done when: Hosted agent-scripts runs these fake API cases in test_inputs.py. `candidate_steps` checks the emitted SHA, CI run and attempt and exact links by job ID and step number across pages. Require successful workspace tests on Linux and macOS, Linux's JavaScript debug adapter stdio smoke test and the [Mac bundle, packaged_debug, tsgolint_archive and packaged_lint steps](https://github.com/harryy2510/openstorm/actions/runs/49947158605/job/153949628451) by full name. Links locate logs for T66 and do not prove individual tests ran.
  - `candidate_stale` rejects a changed snapshot during collection. `candidate_mixed` rejects jobs from another SHA, run or attempt. `candidate_skipped` rejects missing, duplicate, skipped or unsuccessful required jobs or steps even on a green run. Emit no complete list on failure.

### M4 Find cancellation, highlight delivery and Local History

Start T155, T156 and T157 together on main. Each fixes a separate user-visible failure. Run all checks in Actions. Link the failing case on the old behavior and its passing result, exact head, tested merge, baseline and fresh paired Mac report. Keep D14, D15, workloads, controls and budgets unchanged.

[All 64 T150 sessions](https://github.com/harryy2510/openstorm/actions/runs/50629882398/artifacts/17370151642) completed. Neither mode showed a repeated first-hit and open effect for one factor. The [12.073 ms open difference in #159's closest pair](https://github.com/harryy2510/openstorm/pull/159#issuecomment-7883561527) remains unexplained. Keep the original evidence. No rerun or attribution to noise, interruptions or cancellation.

Keep #159 and #154 in attempt 2, #146 and #115 in attempt 1 and #126 in attempt 2. Preserve their branches, tests and captures. Review T155 alongside Find on #159 and #115, and T156 alongside scroll on #146, #154, #115 and #126. Identify the actual operations or deliveries affected before claiming any connection. The ordinary first-hit callback cancels after timing. T155 cannot explain earlier opens. Keep T142, T139, T144 and T145 in that order and retain the separate #126 idle finding. Each red head still needs a demonstrated mechanism, a failing regression case for the fix, a fresh ordinary gate and independent exact-head reviews.

### T155 Stop cancelled Find work before opening files or publishing results
- status: done
- needs: T111, T113, T120
- crates: storm-search (find.rs traversal, Collector and tests)
- scope: [run](https://github.com/harryy2510/openstorm/blob/ce7a3a0766ab4658d2e8ad7c33dfaec7030f77de/crates/storm-search/src/find.rs#L512-L608) checks cancellation before metadata and [matched](https://github.com/harryy2510/openstorm/blob/ce7a3a0766ab4658d2e8ad7c33dfaec7030f77de/crates/storm-search/src/find.rs#L681-L779) checks once per matching line. Stop between metadata and open, during dense hit or edit collection and before publishing a cancelled file, including the final entry.
- done when: In ordinary Find, staged Find and Replace preview, `find_cancel_before_open` cancels deterministically after successful metadata on the only file. Count no open, read, callback, searched or skipped file, and require cancelled. Check 8 KiB, 8 KiB plus one and exactly 10 MiB. Without cancellation require the original operation order and results, including skipping 10 MiB plus one.
  - `find_cancel_dense_line` cancels within a single UTF-8 line containing 10,000 matches. Stop before building the next preview or interpolating another capture. Publish no partial file, retain earlier files and check exact summary counts. `find_cancel_last` cancels from the last callback, including at the result cap. Count the delivered file once, preserve truncation at the cap and report cancellation even without a next entry.
  - In ordinary Find, staged Find and Replace preview, `find_cancel_before_publish` cancels deterministically after successfully collecting the last file's single match and before counting or publishing it. Give the first file two matches. Require only the first callback with its results intact, no final callback, `cancelled = true`, one file searched, zero skipped and two total results.
  - Use controlled boundaries without sleeps. Retain T111's successful [short reads](https://doc.rust-lang.org/std/io/trait.Read.html#tymethod.read), T113 accounting and zero ordinary diagnostic clocks. Leave [Interrupted retries](https://doc.rust-lang.org/std/io/trait.Read.html#errors) at the initial and lookahead reads to T133 on #146. Reconcile both sets of tests when the branches meet. Link all six Mac first-hit samples, stages, worker CPU and overlap, 2,501 files, 114,494 bytes, zero skips and streams, and T120 controls.

### T156 Preserve partial viewport colors when a distant job finishes
- status: done
- needs: T132
- crates: storm-editor (highlight.rs, editor.rs, editor/highlight_return.rs and scroll-work tests)
- scope: When current coverage colors part of the visible source and an incoming window misses every visible region, [finish_visible](https://github.com/harryy2510/openstorm/blob/ce7a3a0766ab4658d2e8ad7c33dfaec7030f77de/crates/storm-editor/src/highlight.rs#L521-L563) replaces useful spans. Recover the tree, keep the visible colors and [request the remaining work immediately](https://github.com/harryy2510/openstorm/blob/ce7a3a0766ab4658d2e8ad7c33dfaec7030f77de/crates/storm-editor/src/editor.rs#L1521-L1544) without a redundant repaint or a second cache.
- done when: Strengthen `highlight_return_guards_partial_and_cancelled_windows` at the existing 0..5 and 800..805 folded view after 3000..3010 completes. Replace the intermediate acceptance expectation with checks for unchanged first-region keyword runs, no unrelated coverage installed and exactly one follow-up. Keep final colors, cancellation and incremental edit checks. Also accept useful incoming coverage and preserve T132's fully covered no-follow-up case.
  - Mounted `scroll_work_partial_delivery` holds both completions separately on 10,000 TypeScript lines. Inspect the next canvas paint before draining the second job, in folded and partially overlapping plain views. Require no lost current colors, no notification or accepted-delivery count for the disjoint output and one acceptance for the final fresh-equivalent palette. Verify pending bracket and fold work resumes, edits invalidate stale colors and T116 eviction still wins. Keep T119's viewport work separate. Link all six T95 Mac scroll slices, p99, late frames and misses alongside T121 controls.

### T157 Record Move File and undo in Local History
- status: done
- needs: T40, T60, T61
- crates: storm-app (refactor.rs, local_history.rs and mounted tests)
- scope: [A committed move](https://github.com/harryy2510/openstorm/blob/ce7a3a0766ab4658d2e8ad7c33dfaec7030f77de/crates/storm-app/src/refactor.rs#L1152-L1225) emits removal and creation, but [Local History](https://github.com/harryy2510/openstorm/blob/ce7a3a0766ab4658d2e8ad7c33dfaec7030f77de/crates/storm-app/src/local_history.rs#L134-L156) handles only removal. Record the verified disk version at the destination on successful apply and undo, preserving prior source history and ordering history writes with watcher events and later saves off the UI thread.
- done when: Mounted `history_move_undo` moves a saved BOM and CRLF TypeScript file across folders in two panes with import updates left unsaved. Before another save, open destination history and compare exact disk bytes. Require one source deletion after its earlier revision, no unsaved bytes in history, correct reverse records after undo, intact imports and persistence on reopen.
  - `history_move_order` interleaves watcher removals before and after commit, a duplicate notification and a subsequent different save. Require the latest version to be the save and no duplicate tombstones or versions. `history_move_guards` checks that collision, cancelled preview and successful rollback leave no phantom move. Verify exclusions, the 8 MiB byte limit including BOM, and successful move and undo if the history store fails. Retain T60 and T61 checks.

### M4 Find positions and scroll replay order

Start T158 and T159 independently. Keep [#159's Find opening costs](https://github.com/harryy2510/openstorm/pull/159#issuecomment-7883561527) and [#175's late frames](https://github.com/harryy2510/openstorm/pull/175#issuecomment-7889938648) open. T150 found no repeated effect. The ordinary scroll logs do not identify which job supplied a frame. Neither change below explains those failures or clears a red head. Keep T142 on #159, T156 on #175 and their current attempts, tests, workloads, D15 comparisons and reference requirements intact.

### T158 Keep the prepared frame identity when scroll probes are off
- status: done
- needs: T140
- crates: scripts/perf/scroll-live (timeline.py and synthetic controls)
- scope: [The canvas paints the frame returned by prepaint](https://github.com/harryy2510/openstorm/blob/294326bbce595180d01e0ad97c4cfcf3101b7e6d/crates/storm-editor/src/editor.rs#L2949-L2971). With probes off, [the journal uses the latest acceptance at paint](https://github.com/harryy2510/openstorm/blob/2a0ae4b7617dc139213a9c9489082fbba7d54fe4/scripts/perf/scroll-live/timeline.py#L262-L268), even if it arrived after preparation. Keep preparation order and the actual source in the tape and work identity without phase clocks, CPU or inferred costs.
- done when: In Actions, extend [live_job_timeline_prepared_coverage](https://github.com/harryy2510/openstorm/blob/2a0ae4b7617dc139213a9c9489082fbba7d54fe4/scripts/perf/scroll-live/test_timeline.py#L119-L171) to distinguish both off cases at step 1000. Accepting job 5 before preparation paints 5. Accepting it after preparation paints 2 and the separate clamp paints 5. Reject the opposite sources, missing or duplicate boundaries on a completed movement, and cancellation or receipt inside preparation. Keep a miss before preparation legal.
  - `live_job_off_order` repeats both step 502 orderings with no phase timings. Crossed playback fails even with equal colors. Independent recordings differ only at that movement in the work identities. Keep duration-only changes matched, including ordered ties, and off costs empty. Retain all on controls. Use the same event model and update synthetic producers as they land, including T142's `test_join.py` on whichever branch integrates second. T139 must emit these boundaries in live and playback and reject ambiguous input before comparisons.

### T159 Align first-line Find results with the UTF-8 editor buffer
- status: done
- needs: T155
- crates: storm-search (find.rs and tests), storm-app (project_find.rs mounted tests)
- scope: [Find disables BOM sniffing](https://github.com/harryy2510/openstorm/blob/2a0ae4b7617dc139213a9c9489082fbba7d54fe4/crates/storm-search/src/find.rs#L640-L652), so [grep-searcher passes the mark through](https://docs.rs/grep-searcher/0.1.18/src/grep_searcher/searcher/mod.rs.html#547-556). Match the [editor](https://github.com/harryy2510/openstorm/blob/2a0ae4b7617dc139213a9c9489082fbba7d54fe4/crates/storm-buffer/src/lib.rs#L219-L227) and Replace by ignoring exactly one leading UTF-8 mark before matching, while keeping byte limits and I/O counts on raw input.
- done when: In Actions, `find_bom_parity` checks plain and staged Find against Replace on a marked `λ need` first line with CRLF. Require `^λ` at column 1, `need` at character column 3, matching clipped highlights and unchanged later lines. Mounted `find_bom_navigation` chooses that hit with Enter and checks the actual caret at character offset 2. Preserve a second mark and interior marks as text.
  - `find_bom_stream` covers an initial short read splitting the mark, malformed and incomplete prefixes, files at and above 8 KiB, a 5 MiB single line and the raw size limit. Retain binary skips, cancellation, bounded memory, T111 EOF checks and T113 read accounting. Avoid an extra open or full-file copy. Reconcile T133's interrupted reads when the branches meet. Link all six ordinary paired Mac Find samples with exact source revisions, 2,501 files, 114,494 bytes and zero skips or streams.

### M4 Partial highlight delivery, Local History and Find navigation

Start T160, T161, T163 and T164 independently. T160 and T161 use separate modules and test registrations in agent-scripts. T163 and T164 edit separate storm-app modules. Preserve every open finding and attempt, including [#159's unexplained Find excess](https://github.com/harryy2510/openstorm/pull/159#issuecomment-7883561527) and [#175 attempt 1](https://github.com/harryy2510/openstorm/pull/175#issuecomment-7889956646). Keep ordinary workloads, viewport controls, D14, D15, reference budgets and T67 intact. Only T162 captures new diagnostic sessions.

[#175 measured 24 late frames against 5](https://github.com/harryy2510/openstorm/pull/175#issuecomment-7889938648). The [separate traces](https://github.com/harryy2510/openstorm/pull/175#issuecomment-7890003606) cannot identify the failed frames' deliveries. T143 through T145 compare round three on #146 and #154 without observing the partial-retention branch introduced on #175. For #175 distinguish S, the [supplying main](https://github.com/harryy2510/openstorm/commit/9a677bcc42524629decdba2f120d3dcaee4edf3a), P, the [first parent including T155](https://github.com/harryy2510/openstorm/commit/2a0ae4b7617dc139213a9c9489082fbba7d54fe4), and M, the [tested merge](https://github.com/harryy2510/openstorm/commit/378ff4dee4f37ad6e23fee0212da9b89efff8176) with second parent 3db3ba99539209b549508088b5308dbddf683541.

### T160 Separate the two changes in the #175 scroll comparison
- status: done
- needs: T143
- crates: scripts/perf/scroll-partial (report and tests), scripts/agent/test.sh
- scope: Reuse T143's matching, counts and signed costs read-only on synthetic three-round sessions. Report M minus P, P minus S and M minus S independently for the fixed T162 schedule.
- done when: In Actions, `partial_orders` asserts both signs in every contrast including reversed roles in round two, and actual second minus first for SS, PP and MM. Pin the schedule independently. Reject swapped sources, reused launches, missing sessions and round substitutions. Keep all 1,000 moves, separate clamp, per-round p99, late counts and misses. Detail round one steps 317, 318 and 565 and round two steps 8, 9 and 10 regardless of latency.
  - `partial_matches` compares each round on common equal-work ordinals across both orders and the two relevant same-build controls. Show matched totals, means and exclusions per contrast for elapsed, exclusive wall and main CPU phases, with worker overlap separate. Change only a delivery decision, preparation source or equal-count palette to exclude that step. Keep duration-only changes. Test unknown miss positions, disjoint matches, order reversal and effects no larger than control drift as inconclusive. No capture.

### T161 Identify partial retention at the actual delivery boundary
- status: done
- needs: T132, T158
- crates: scripts/perf/scroll-partial (delivery observer, decoder and tests), scripts/agent/test.sh
- scope: Prepare disposable hooks for S, P and M at [finish_visible and apply](https://github.com/harryy2510/openstorm/blob/3db3ba99539209b549508088b5308dbddf683541/crates/storm-editor/src/highlight.rs#L527-L579). Record bounded ordered byte windows and actual outcomes for T162, including delivery between movements. Keep the product untouched.
- done when: In Actions, `partial_delivery_records` drives the observer and decoder with controlled inputs. Bind each record to launch, job, revision, current spans, visible regions, previous and incoming coverage, actual disposition, invalidation and follow-up. Distinguish complete retention from partial retention with disjoint output, useful incoming output on only the far side of a fold, touching endpoints, empty views, cancellation, stale versions and eviction. Check expected decisions independently for all three sources. Preserve actual acceptance on P and S where M retains partial colors.
  - `partial_delivery_order` joins records to synthetic preparation, paint and clamp boundaries. Reject missing, duplicate, reordered, overflowed and misbound records. A post-preparation delivery changes the next prepared view only. Exercise a reverse scroll with two held completions as a positive control for T162, separate from timed forward movement. No waits, extra work requests or foreground writes in timed hooks.

### T162 Compare #175 with its first parent and supplying main
- status: todo
- needs: T145, T160, T161
- crates: scripts/perf/scroll-partial (integration, driver and tests), .github/workflows/scroll-partial.yml, scripts/agent/test.sh
- scope: Adapt T144 and T145 to S, P and M using T161 and one fixed P harness on one fresh hosted arm64 Mac. Run MP, SS, PS, MM, SM, PP, MS, SP, PM once each, retaining T145's complete launch sequence within each pair and ordinary bounds.
- done when: `partial_opening` tests T145's opening guard for agent/T162-scroll-partial, independent review of the [opening head](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#pull_request) and pinned diffs, owner PR to main, first attempt only, locked disposable builds, pinned actions, read-only contents and no persisted credentials, caches or retries. Reject source, parent, patch and executable substitutions.
  - `partial_join` reconciles all 54 forward scroll journals with T95 slices and T144 observed work before T160 reporting. Test switched and missing journals. Show actual delivery counts and decisions even for excluded movements. In separate untimed mounted `partial_reverse`, require the T161 positive control on all three builds with the same held job sequence, retained current colors on M and final fresh-equivalent paint on all. Never force a delivery in forward sessions.
  - Link bounded sanitized records, builds, patches, hashes, runner image, reviewed SHA, run and attempt even on failure. Report missing evidence and probe effects. No diagnostic clears a finding. Any product fix needs a demonstrated mechanism, failing regression test, fresh ordinary gate and exact-head reviews.

### T163 Invalidate stale Local History comparisons
- status: done
- needs: T61, T157
- crates: storm-app (local_history/panel.rs, editor_panes.rs and mounted tests)
- scope: [The panel publishes a completed diff unconditionally](https://github.com/harryy2510/openstorm/blob/228752a0c557d258700fee547f1f2ccfb0b2a823/crates/storm-app/src/local_history/panel.rs#L292-L366) and checks freshness only on Restore. Cancel comparisons and retire old rows and Restore when the source changes, including [a move of the same editor](https://github.com/harryy2510/openstorm/blob/228752a0c557d258700fee547f1f2ccfb0b2a823/crates/storm-app/src/editor_panes.rs#L28-L51), per SPEC Cancellation.
- done when: Mounted `history_compare_race` holds a completed comparison before publication, edits a plain text file from its other split and releases it. Require cancellation and no stale rows, Restore or late error. Repeat on reload with the same version and a [different rope](https://docs.rs/ropey/1.6.1/ropey/struct.Rope.html#method.is_instance), and after selecting a newer comparison. Keep the newer result intact.
  - `history_compare_current` edits after display, checks invalidation before clicking Restore, then compares again and restores with one undo and unchanged disk. Caret motion alone keeps the preview. `history_compare_move` moves and undoes with visible and hidden comparisons, checks the old session releases its snapshot and opens fresh history at the current path. Preserve unrelated tabs, T61 and T157. No foreground diff, document scan or polling.

### T164 Open Find hits on the correct line after a lone carriage return
- status: done
- needs: T159
- crates: storm-search (find.rs and tests), storm-app (project_find.rs mounted tests)
- scope: [Find](https://github.com/harryy2510/openstorm/blob/48ecfd02a4c2f60f9d48399cd83dc5aeb702db2d/crates/storm-search/src/find.rs#L671-L680) uses [LF and CRLF](https://docs.rs/grep-matcher/0.1.10/src/grep_matcher/lib.rs.html#213-222) while [the editor enables lone CR](https://github.com/harryy2510/openstorm/blob/228752a0c557d258700fee547f1f2ccfb0b2a823/crates/storm-buffer/Cargo.toml#L8). Align plain and staged Find, Replace preview and edit resolution with editor lines without changing stored endings or raw byte accounting.
- done when: `find_cr_lines` searches `a\rλ need\r\nnext\n` for `need` and anchored `^λ`. Require line 2, character columns 3 and 1, exact highlights and no adjacent rows in the preview. Mounted `find_cr_enter` selects the first query with Enter and checks caret offset 4 instead of the [clamped first line](https://github.com/harryy2510/openstorm/blob/228752a0c557d258700fee547f1f2ccfb0b2a823/crates/storm-buffer/src/lib.rs#L325-L331). Check identical replacement text via `apply_edits` and `into_text_replacements`, preserve every ending, reject changed source in the latter and undo once in the editor.
  - `find_cr_stream` covers adjacent CRs, trailing CR, CRLF split across reads, a leading BOM, both sides of 8 KiB and a 5 MiB row. Preserve binary and size skips, one open, bounded streaming, cancellation, T111, T113, T155 and all T159 BOM tests. Keep #146 intact and reconcile T133 retries and accounting tests when branches meet. Link all six paired Mac first-hit samples with exact revisions, 2,501 files, 114,494 bytes, zero skips and streams.

### M4 Find after the ordinary editor sequence

[#159 remains blocked](https://github.com/harryy2510/openstorm/pull/159#issuecomment-7891748076). The [attempt 3 analysis](https://github.com/harryy2510/openstorm/pull/159#issuecomment-7891718015) shows that even removing the 41 costliest candidate opens leaves an excess in the closest original pair. T146 stopped on overlap. T150 found no repeated build, path or position effect. Preserve both captures. [#146's later Find failure](https://github.com/harryy2510/openstorm/actions/runs/50657954491/job/156314195178) involves different code and needs separate evidence. Leave T142 and T133 blocked and their tests intact.

Start T165 through T168 independently. Use separate modules and test registrations in agent-scripts on every head. Only T169 captures. Use T146's A source, one disposable driver and one T150-style app at one fixed path for both roles. E and S each mean a whole paired invocation. Both [prepare the same search fixture first](https://github.com/harryy2510/openstorm/blob/38b26d56fd842136b8aa2aaf056afe8d60d340e5/crates/storm-perf/src/main.rs#L500-L545). E runs the complete editor sequence once before all search rounds. S goes straight to search. End both after search, before analysis and idle. Keep ordinary CI, all controls, published builds, D14, D15, reference budgets and T66/T67 unchanged.

In block one run ES, EE, SS, SE with visit probes off, then the same list on. In block two run SE, SS, EE, ES on, then off. These are 32 invocations and 192 Find launches. Within each invocation run candidate then baseline, baseline then candidate, candidate then baseline. Compare corresponding round and actual position across invocations. Never select by duration.

### T165 Verify the editor sequence before project sessions
- status: done
- needs: T95, T135
- crates: scripts/perf/editor-order (offline validator and tests), scripts/agent/test.sh
- scope: Generalize [T135's editor reconciliation](https://github.com/harryy2510/openstorm/blob/6c9cc4ce63eeecfa7acca12f9a9c52d454818b83/scripts/perf/scroll-archive/compare.py#L51-L103) for T145 and T169 without requiring idle samples or fixed A/B identities. Take expected targets and synthetic ordered child records from preparation through the first picker, T95 index, logs and report samples.
- done when: `editor_prefix_order` independently checks [both warmups and three rounds](https://github.com/harryy2510/openstorm/blob/38b26d56fd842136b8aa2aaf056afe8d60d340e5/crates/storm-perf/src/main.rs#L571-L622). Each round has five alternating startup pairs, five oppositely ordered open pairs with parity continuous across rounds, then type and scroll per target in actual round order. Check all 74 completed children against observed invocation, sequence, role, executable, PID, session, input and success. Require no editor children or evidence in S. Reject early search, reordered warmups, reset parity, missing completions and role swaps even with identical binaries.
  - `editor_prefix_samples` binds both sets of 15 startup and 15 highlight samples and all 12 indexed entries to those launches. Check first highlight, 5,000 and 10,000 line inputs, logs, 1,000 attempts, contiguous frame slices, percentiles, misses and drops. Reject shifted ranges, duplicate evidence, malformed samples and stale indices. Retain T135's archive and idle checks separately. No live hooks or capture.

### T166 Observe paired launches in a disposable Find driver
- status: done
- needs: T95, T150
- crates: scripts/perf/find-editor (driver patch, Rust helpers and tests), scripts/agent/test.sh
- scope: Patch only A's disposable storm-perf to exercise the two paths above through the original measure_editor_session, measure_project and [measure_search](https://github.com/harryy2510/openstorm/blob/38b26d56fd842136b8aa2aaf056afe8d60d340e5/crates/storm-perf/src/main.rs#L237-L268). Give each Find child its own ticket, mode and exclusive sidecar destination instead of inheriting T150's single ticket throughout.
- done when: `editor_driver_events` exercises the injected helpers with controlled children. Record actual preparation, child launch and validated completion in order with T165 fields, round, position, input identity, measured startup and open values, raw picker and Find samples and Find ticket. Reconcile T95 data without touching timed intervals. Preserve both reports including E's editor samples. Reject ambiguous patch sites, lost events, overflow, failure, a skipped baseline, and wrong or leaked child settings. Keep bounded evidence on failure.
  - `editor_driver_pairs` checks six separate 100-query pickers each followed by a fresh Find, including round two and equal app paths. Check the original timer and cancellation sites, no fixture walk, sleep or extra launch between editor and search, no added editor work in S and no later workloads in either. Supply a patched driver test for T169 preflight.

### T167 Bind each paired Find result to its own worker
- status: done
- needs: T150
- crates: scripts/perf/find-editor (paired decoder and tests), scripts/agent/test.sh
- scope: Adapt [T150's single-launch checks](https://github.com/harryy2510/openstorm/blob/6c9cc4ce63eeecfa7acca12f9a9c52d454818b83/scripts/perf/find-isolation/capture.py#L85-L118) to synthetic T166 child records, two reports and six sets of logs and sidecars per invocation. Return ordered slots with invocation, round, position, role, mode, T146 costs and T154 output.
- done when: `editor_find_binding` checks observed picker and Find order and distinct processes, report samples by role and zero-based log round, picker percentiles from all 100 samples and each first hit against both log copies. Allow [probe-only report semantics](https://github.com/harryy2510/openstorm/blob/38b26d56fd842136b8aa2aaf056afe8d60d340e5/crates/storm-perf/src/main.rs#L319-L355) without deriving order from the paired flag. Reject swapped rounds, repeated tickets, PID mismatch, reused or missing evidence, malformed values and silent baseline loss.
  - `editor_find_work` uses T147 at readiness, worker start, end and return, T146 records and costs and T154 decode in both modes. Require delivered Git, current index, no new work or overlap, identical 2,501 IDs, 114,494 bytes, no skips or streams, same first hit and cancellation, 10,004 ordered operation rows on and none off. Test T146's 815 µs overlap, queued races, changed work at equal counts and invalid clocks. Preserve log and sidecar bounds.

### T168 Compare prior editor work at matching search positions
- status: done
- needs: T149, T154
- crates: scripts/perf/find-editor (schedule, report and synthetic tests), scripts/agent/test.sh
- scope: Compare T167-shaped synthetic slots by block, mode, round and actual position. Use E minus S for both cross orders and actual second minus first for EE and SS.
- done when: `editor_find_contrasts` pins the full schedule and fields independently. Show signed first hit, all T146 costs and callback return. Require first hit and open total to share one nonzero direction across both orders, blocks, modes and all six positions, each strictly beyond the larger absolute same-condition delta for its metric in that stratum. Show each role gap within E and S separately. Reject missing, switched or duplicate slots. Test both signs, ties, equal drift, order, position and block reversals, and on-only effects.
  - `editor_find_visits` validates every slot before analysis. Only after joint qualification compare on-mode open wall, user and system deltas by matched ID and ordinal and their session sums against their own controls. Keep CPU signs independent. Check a repeated sum on disjoint ordinals gives no repeated visit, a shifted ID fails and off yields no visit estimates. No probe subtraction or inference of I/O or scheduling cause.

### T169 Capture the preceding editor workload comparison
- status: todo
- needs: T165, T166, T167, T168
- crates: scripts/perf/find-editor (integration, driver and tests), .github/workflows/find-editor.yml, scripts/agent/test.sh
- scope: Join the four offline paths on one fresh GitHub-hosted arm64 Mac using T150's build, preflight, fixture and evidence helpers read-only. Build one locked T166 driver and one locked app with unchanged T147 and T151 patches.
- done when: `editor_find_opening` tests T150's guard for agent/T169-find-editor. Require independent source review before opening, one `Independent GO <full head SHA>` line matching the checkout, owner PR from this repo to main, opening attempt one only, SHA-pinned actions, contents read only, no persisted credentials, secrets or shared caches. Verify source, toolchain, dependencies, patch and binary hashes. Require named T166 driver, mounted readiness, race and both worker prefix tests through T154 before capture.
  - `editor_find_join` drives fake launches through collection and reporting in agent-scripts. Bind actual argv, order, fresh private work directories, tickets, reports and journals to the fixed schedule. Check one unchanged 50,000-file snapshot and fixed app path and digests before and after each invocation. Fail inconclusive on drift, timeout, overlap, substitutions or incomplete evidence. Preserve the failed slot without retry, replacement or partial comparison.
  - Link bounded sanitized records, patches, hashes, runner image, reviewed SHA, run and attempt even on failure. Report carryover and probe limits. Hand sensitivity or unresolved differences to the DM. Both original sides followed editor work. Attribution needs evidence differentiating those sides. No result clears #159 or another failure. Any fix still requires a demonstrated mechanism, failing Actions regression case, passing correction, unchanged ordinary gate and fresh independent exact-head reviews.

### M4 Typing during the #191 slowdown

Keep [T166 attempt 1](https://github.com/harryy2510/openstorm/pull/191#issuecomment-7893207920) open. In [six ordinary sessions](https://github.com/harryy2510/openstorm/actions/runs/50666821751/artifacts/17382742662) pooled p99 rose from 5.166 to 6.874 ms with no misses. None of the late ordinals in the [separate candidate controls](https://github.com/harryy2510/openstorm/actions/runs/50666821751/artifacts/17384070867) was late in those candidate sessions. We need both revisions traced within the same slow comparison.

A is supplying main `6c9cc4ce63eeecfa7acca12f9a9c52d454818b83` (50660339290). B is tested merge `d30df9ee6eaac88d0af2aec463a47a90f170687e` (50666821751). Its first parent 6884ca0 did not supply the baseline. Verify B's tree `8ed3a31ef4c07190f7bba18943aa45257b6df688` against head c9894ca even if the merge ref moves. Keep original identities separate from diagnostic run IDs and rebuilt binary hashes.

Start T170 through T172 independently with separate modules and agent-scripts registrations. Only T173 captures. T145 observes scroll on other revisions. Leave its hooks, T166, T169, ordinary CI, T123 controls, published builds, D14, D15, SPEC budgets and T66/T67 unchanged.

Use one fixed [paired invocation](https://github.com/harryy2510/openstorm/blob/c9894ca/.github/workflows/ci.yml#L220-L232) per two letters (candidate slot then baseline slot). Run BA, AA, BB, AB with tracing off, then AB, BB, AA, BA on. Use the same T123 executable per revision in both modes. Keep both roles in the same mode. No injected delay or timing-based selection.

### T170 Observe Type children in the paired editor sequence
- status: done
- needs: T95, T123, T165
- crates: scripts/perf/typing-pairs (driver patch and tests), scripts/agent/test.sh
- scope: Add a disposable adapter to the identical A/B storm-perf sources. Reuse T165's E event contract and the child observation pattern from [#191](https://github.com/harryy2510/openstorm/blob/c9894ca/scripts/perf/find-editor/driver_mount.rs) without the Find patches or same-path restriction.
- done when: `typing_pair_driver` exercises the mounted helpers with controlled children. Preserve search preparation, both warmups, three rounds of five alternating startup and opposite open pairs with continuous parity, then Type and Scroll per target with round two reversed. Record actual launches and completions through the first picker launch for T165, retaining the original search, analysis and 30 s idle per target. Reject changed patch sites, lost events and failed children.
  - `typing_pair_outputs` binds each raw keystrokes event to invocation, round, position, role, executable, PID and a fresh private destination. Set OPENSTORM_TYPE_TRACE only for the six Type children when on. Test distinct and identical targets, leaked settings, stale paths and bounded failure output. Keep timers and workloads intact. Supply a mounted Actions preflight.

### T171 Bind both revisions' typing traces to their own frames
- status: done
- needs: T125, T165
- crates: scripts/perf/typing-pairs (decoder and tests), scripts/agent/test.sh
- scope: Join synthetic T170 records to T165 sessions and T95 slices. Reuse [T123 reconciliation](https://github.com/harryy2510/openstorm/blob/c9894ca/crates/storm-perf/tests/type_trace.rs#L48-L95) and the [T125 focused edit endpoint](https://github.com/harryy2510/openstorm/blob/c9894ca/crates/storm-app/src/perf/typing.rs#L34-L112) unchanged.
- done when: `typing_pair_binding` checks both reports, six Type launches, raw samples_us, misses and exactly one matching PID/path trace per on launch, none off. Reject switched roles or rounds, reused evidence, altered slices and missing or extra records even for AA and BB.
  - `typing_pair_phases` checks ordinals 0 through 999, wall, UI thread and process CPU in callback order through the next key. For deferred paint split dispatch and return to paint. For synchronous paint show start to paint and separate paint to return outside D14. Check exact nanoseconds, truncate once to sample microseconds, preserve null middle and final misses. Test tied stamps, process CPU above wall, reversed clocks, overflow and fractional boundaries.

### T172 Compare typing tails at matched launch positions
- status: done
- needs: T125, T165
- crates: scripts/perf/typing-pairs (schedule, report and tests), scripts/agent/test.sh
- scope: Compare synthetic T171 slots by revision in both role orders. Show B minus A within each AB and BA round, then match across AB and BA by mode, round and actual position alongside AA and BB second minus first.
- done when: `typing_pair_slowdown` pins all 48 sessions. Show per-session and pooled p50, p99, misses and counts over 8 ms. Flag B slowdown per cross invocation only when both pooled B against pooled A and every B session against the worst A session exceed 5% and 0.5 ms as in D15. Test the original six values, equality, pooled-only excess, reversed order, mode-only effects and missing or duplicate slots.
  - `typing_pair_tail` shows signed B minus A phase and CPU differences at equal traced ordinals within rounds and across orders, including both sides' p99 tails, ties and all paints above 8 ms. Keep missing paints, different callback orders and absent on-time matches explicit. Test slower dispatch, longer post-dispatch wall with flat UI CPU, synchronous paint and shifted late ordinals. Never infer off ordinals across misses, subtract probe costs or transfer phases between sessions.

### T173 Capture one bounded two-revision typing comparison
- status: done
- needs: T170, T171, T172
- crates: scripts/perf/typing-pairs (integration and tests), .github/workflows/typing-pairs.yml, scripts/agent/test.sh
- scope: Join the three paths on one fresh GitHub-hosted arm64 Mac with one disposable locked driver and two locked openstorm-type-trace builds. Use T150's guarded opening pattern and T165 read-only.
- done when: `typing_pair_opening` tests independent review before opening agent/T173-typing-pairs, exact Independent GO head and checkout, same-repo owner PR to main, opening attempt one only, pinned actions, contents read only, no persisted credentials, secrets or shared caches. Verify trees, toolchain, dependencies, patch and executable hashes and mounted preflight before capture.
  - `typing_pair_join` drives fake launches through the full schedule. Check actual argv, private work paths, fixed search fixture, generated inputs, first highlight, 1,000 keys on 5000.ts, ordinary 10,000-line scroll, all 74 editor children and 12 T95 entries per invocation, both reports and idle identities. Reject substitution, timeout, incomplete or reused evidence. Upload bounded sanitized logs, records, hashes, patch, runner image, reviewed head, run and attempt even on failure.
  - Stop after eight invocations or first invalid capture. Link all results to #191. Without a traced slowdown in both orders corroborated off, or if an absolute AA or BB p99 gap equals or exceeds the cross gap in the same round and mode or ambiguous phase evidence, report inconclusive and stop. No replacement slots, retries, automatic follow-up captures, historical attribution or gate clearance. Return any reproducible excess for mechanism review. A fix needs a demonstrated cause, failing regression case, passing correction, fresh ordinary gate and independent reviews.

### M4 Cancelled searches, undoable replacements and Debug replies

[T173 ended inconclusively](https://github.com/harryy2510/openstorm/pull/191#issuecomment-7895845896). Across 48,000 keys there were no misses, but the slowdown reversed with order and the round-one off AA gap exceeded BA. Stop this line here. No retry, replacement or further typing capture. Keep #191 in attempt 1 and T169 waiting for T166.

Start T174 through T177 independently. These cases follow from current product paths. None explains or clears [#159's opens](https://github.com/harryy2510/openstorm/pull/159#issuecomment-7891718015), [#146's scroll and Find failures](https://github.com/harryy2510/openstorm/pull/146#issuecomment-7891653813), [#175's late frames](https://github.com/harryy2510/openstorm/pull/175#issuecomment-7890003606), [#115's scroll and Find findings](https://github.com/harryy2510/openstorm/pull/115#issuecomment-7874989461), [#126's scroll and idle findings](https://github.com/harryy2510/openstorm/pull/126#issuecomment-7874992598) or another open finding. Preserve all PRs, attempts, blocked dependencies, worktrees, tests and evidence.

For each fix, link the failing case on the old behavior and the passing correction in Actions, exact head, tested merge, supplying main and fresh ordinary paired Mac report. Keep independent reviews, D14, D15, all workloads and controls, published builds and reference budgets intact. No new diagnostic runs.

### T174 Stop Find and Replace reads when a query is cancelled
- status: done
- needs: T155, T159, T164
- crates: storm-search (find.rs and find/cancellation.rs)
- scope: After [open and the first small read](https://github.com/harryy2510/openstorm/blob/e9dde18241ca2ee255533e9ba52b20201ccb3bb9/crates/storm-search/src/find.rs#L319-L370), cancellation can still lead to another read or slice match. Check cancellation between successful operations in ordinary and staged Find and during [Replace snapshot reads](https://github.com/harryy2510/openstorm/blob/e9dde18241ca2ee255533e9ba52b20201ccb3bb9/crates/storm-search/src/find.rs#L184-L200), leaving T133's interrupted reads on #146.
- done when: `find_cancel_after_open` uses T155's event harness and actual operation counts in all three modes. Cancel as the only open succeeds at 8 KiB, 8 KiB plus one and 10 MiB. Require no read, match or callback, cancelled with no searched or skipped file, and only metadata and open costs in staged Find.
  - `find_cancel_after_read` cancels on returning exactly the advertised small length before lookahead and separately on returning EOF before matching. Count successful bytes once and only completed operations. `replace_cancel_chunks` cancels after the first short chunk of a 10 MiB snapshot and requires no further read, fingerprint, interpolation or publication. Keep earlier deliveries. Use controlled readers without sleeps.
  - Preserve uninterrupted Find requests, one handle, T111, T113, T155, T159, T164, zero ordinary diagnostic clocks and `test_isolated_visit_patch` including both inline read sites. Link all six ordinary Mac first hits, stages and worker logs with 2,501 files, 114,494 bytes, zero skips and streams, and T120 controls.

### T175 Reject project replacements that would erase undo history
- status: done
- needs: T32, T164
- crates: storm-app (project_replace.rs, mounted tests in project_find.rs)
- scope: [Project preflight](https://github.com/harryy2510/openstorm/blob/e9dde18241ca2ee255533e9ba52b20201ccb3bb9/crates/storm-app/src/project_replace.rs#L126-L161) checks freshness but an [oversized group clears undo](https://github.com/harryy2510/openstorm/blob/e9dde18241ca2ee255533e9ba52b20201ccb3bb9/crates/storm-buffer/src/lib.rs#L380-L394). Use Buffer::replacements_fit_history on every prepared disk snapshot off the UI thread before staging any file, naming the offending file and remedy in the panel.
- done when: Mounted `project_replace_undo_limit` previews a small first file and a second with a single 5 MiB capture doubled by regex replacement. Stay inside the project limits. Repeat with the second tab open in splits and with it closed. Apply must leave every buffer, selection, dirty flag, prior undo, tab list and disk byte unchanged, with a visible error. Check an oversized first file too.
  - `project_replace_undo_fit` checks a group exceeding D12 only in aggregate, then narrows the preview and applies successfully. Verify exact UTF-8, BOM and mixed endings after one undo per file. Keep no-op filtering, whole-plan stale rejection, queued input and save guards and the 32 MiB bounds.

### T176 Discard obsolete debugger inspection failures
- status: done
- needs: T59, T109
- crates: storm-debug (client.rs and controlled adapter tests)
- scope: [Failed watch replies fall through to Console](https://github.com/harryy2510/openstorm/blob/e9dde18241ca2ee255533e9ba52b20201ccb3bb9/crates/storm-debug/src/client.rs#L536-L568) after a watch change or resume. Apply the [success path's revision checks](https://github.com/harryy2510/openstorm/blob/e9dde18241ca2ee255533e9ba52b20201ccb3bb9/crates/storm-debug/src/client.rs#L672-L739) to rejected watches, stack traces, scopes and variables before publishing errors.
- done when: `debug_stale_watch_error` holds an evaluate reply, removes and re-adds the same expression in one pause, delivers its new value and then rejects the old request. Require the current value alone, no new console row or state notification and normal request retirement. A current rejection still shows its bounded error beside the expression.
  - `debug_stale_pause_error` delays each inspection rejection separately through continue, a second stop reusing frame and thread IDs, and child termination. Check no stale state or follow-up request. Preserve current inspection errors, real output, fatal startup errors, D18 correlation and stop with pending requests. Link the pinned Node and Chrome and packaged Debug checks.

### T177 Keep editor Replace All undoable on large documents
- status: done
- needs: T19, T80, T82
- crates: storm-editor (find.rs, editor/find_bar.rs and tests)
- scope: [Replace All replaces the entire rope](https://github.com/harryy2510/openstorm/blob/e9dde18241ca2ee255533e9ba52b20201ccb3bb9/crates/storm-editor/src/editor/find_bar.rs#L657-L705) even for a single changed character. Prepare a bounded edit on the worker that excludes unchanged prefix and suffix, check D12 before applying Replace or Replace All, and show an actionable error for an edit that cannot be undone.
- done when: Mounted `editor_replace_sparse_undo` changes one unique token in a 5 MiB line with multibyte neighbors and CRLF. Require correct text in both panes, one undo and redo, and a prior small edit still undoable. Repeat at both ends and with a regex capture. `editor_replace_noop` keeps version, dirty state and history unchanged on identical output.
  - `editor_replace_undo_limit` swaps two distinct 2.5 MiB runs using regex captures with Replace and Replace All. Neither end is unchanged. Require visible refusal, unchanged text and history and successful recovery on a smaller edit. `editor_replace_order` holds the worker across a field change, split edit and queued save separately. Reject stale results and errors and preserve T81 through T83 input ordering, cancellation, zero-width match order, caret behavior and bounded storage independent of match count.

### M4 Interrupted Find after T174

Start T178 and T179 independently. T180 follows T178. Use one ready PR per task and GitHub Actions only. Keep [T133 blocked on #146](https://github.com/harryy2510/openstorm/pull/146#issuecomment-7891653813) at [94dbc80](https://github.com/harryy2510/openstorm/tree/94dbc80ae5c38c98e571e0a869420678de6b9373), including both failed attempts, branch, worktree, tests and evidence. These tasks cannot clear either finding or substitute for T133.

- [Original scroll](https://github.com/harryy2510/openstorm/pull/146#issuecomment-7874805455) dropped 1, 1, 20 against 0, 0, 4 before Find ran in other processes. T135's same-build spikes and empty scroll logs leave the cause open. Keep T142 and T158 before T139, T139 and T143 before T144, then T144 and T165 before T145. Require matched viewport, row work and highlight delivery across rounds, a demonstrated cause, a failing regression and fresh ordinary evidence for any correction.
- [Later Find](https://github.com/harryy2510/openstorm/actions/runs/50657954491/artifacts/17379168691) failed without extra attempts. T179 narrows that finding using existing records only. No new capture, rerun or change to #191, T166 or T169. Preserve every workload, control, D14, D15, reference budget and gate. A passing head cannot explain a historical failure.

### T178 Stop interrupted Find reads at the same boundaries as successful reads
- status: done
- needs: T111, T113, T120, T155, T159, T164, T174
- crates: storm-search (find.rs and find/cancellation.rs), .claude/skills/testing
- scope: Both [inline reads](https://github.com/harryy2510/openstorm/blob/5322d09d808c083d485fa17483aad73dcc49ecd7/crates/storm-search/src/find.rs#L348-L392) propagate Interrupted into the skip path before T174's successful return checks. Keep one concrete open per file and both inline read sites, time each staged attempt separately, enter recovery only on [Interrupted](https://doc.rust-lang.org/std/io/trait.Read.html#errors), check cancellation before each retry and extend T174's Controlled reader behind cfg(test) instead of replacing run or injecting a production opener.
- done when: In ordinary and staged public Find, carry all [#146 regression cases](https://github.com/harryy2510/openstorm/pull/146/files) forward. `find_interrupted_reads` injects two interruptions at each site separately and together on one handle per file. Assert exact requests (length plus one, then one), true EOF, growth from nee to needle with newline at stale length three and growth through 8 KiB. Preserve exact hits, order, first-hit cancellation and uninterrupted calls. `find_interrupted_prefix` splits a BOM and CRLF across successful short reads around interruptions, preserving lone CR, raw limits, columns and highlights. Replay each successful byte once. Errors consume no input.
  - `find_interrupted_stop` cancels on the second interruption at either site. `find_retry_return_cancel` cancels on the subsequent successful initial read, zero-byte EOF and growth byte separately. Trace actual attempts and stop before another read, slice, stream, collection or callback. Require cancelled, no current search or skip and intact earlier deliveries. A permanent failure after interruptions skips once without publishing a prefix hit and continues to the next file. Keep every T174 Find and Replace case.
  - `find_interrupted_costs` checks request and controlled clock at each attempt including cancellation and hard failure, counts, totals, maxima and first maximum visit, disjoint T113 open_read, successful bytes once and zero ordinary clocks. Keep `test_isolated_visit_patch` green with both original sites. Link old failure and corrected Actions results, head, tested merge, supplying main, all six ordinary paired Mac first hits, stage, I/O and worker logs with CPU and overlap, 2,501 files, 114,494 bytes, zero skips or streams and both T120 orders and controls.

### T179 Bound the contribution of read time to the original #146 Find gap
- status: done
- needs: T107, T108, T113, T120
- crates: scripts/perf/find-gap (offline report and tests), scripts/agent/test.sh
- scope: Use only the two reports and six Find logs from [run 50657954491 attempt 1](https://github.com/harryy2510/openstorm/actions/runs/50657954491/job/156314195178), artifact 17379168691. Retain the bounded numeric inputs with source links and archive digest for offline Actions tests and compare every candidate with every baseline to distinguish excess inside the two read timers from excess elsewhere.
- done when: `find_gap_sources` binds [merge 098da92 and main 48ecfd0](https://github.com/harryy2510/openstorm/pull/146) to roles, round indices, report samples and both first-hit fields. Require 2,501 visits, searches, opens, initial reads and EOF checks, 114,494 bytes, zero skips and streams. Reject swapped, duplicate, missing or altered records, extra attempts and impossible component sums. Preserve all worker CPU, elapsed, overlap and operation maxima with ordinals.
  - `find_gap_bounds` shows signed first-hit, metadata, open, initial, EOF, slice and uninstrumented remainder for all nine contrasts, marking the three same-round pairs. Bound the remainder and the difference outside both reads allowing for each truncated microsecond and the joint open_read total. Never add nested totals, CPU or overlap to elapsed. Test rounding boundaries, reversals, a read-only excess and a gap that survives outside reads. For 94,250 versus 84,175 µs require a 10,075 µs gap, metadata +6,952, open +252, initial +2,459 and EOF -216 µs from displayed values. Link the Actions table and identify which intervals exclude zero across all contrasts. Leave per-file identity, scheduling and causality unknown. Never adjust a gated sample.

### T180 Check the disposable observer across cancellation and recovery
- status: done
- needs: T151, T154, T174, T178
- crates: scripts/perf/find-isolation (observer.py, test_observer.py and visit_tests.rs), .claude/skills/perf
- scope: Exercise the [observer](https://github.com/harryy2510/openstorm/blob/5322d09d808c083d485fa17483aad73dcc49ecd7/scripts/perf/find-isolation/observer.py#L69-L82) on T178's actual patched open and read paths through the first match boundary in the existing offline Actions harness. Preserve [#146's repair](https://github.com/harryy2510/openstorm/pull/146#issuecomment-7891419691) and controls for pinned T146 A, archived shared retries and current inline sites without running historical builds.
- done when: `test_isolated_visit_patch`, `test_isolated_visit_patch_sites`, `test_isolated_visit_patch_pinned` and `test_isolated_visit_patch_layouts` require one wrap per actual metadata, opener, read and matching cost site. Reject missing, duplicate, mixed and swapped sites, including an outer cost moved outside the retry loop. Keep archived layouts as bounded offline inputs. Use real current control flow, never a handwritten retry loop.
  - `isolated_visit_retry_costs` retains two interruptions per kind, one open, requests 4 and 1, prefix nee then d, seven ordered rows with IDs 0, 1 and 2, exact inner clocks and one corresponding outer cost per attempt. `isolated_visit_retry_stop` cancels on interruption and on successful return at each site, including EOF, and checks hard failure separately. Require the exact final row, bytes and T113 totals with no later work. Off mode has identical operations and outcomes with no observer rows or clocks. Keep T151 through T154, downstream controls and fixed 10,004-row acceptance unchanged. Link agent-scripts results for all layouts and stop cases.

### M4 Live scroll evidence before the scheduled comparisons

Start T181, T182 and T183 independently. T184 combines T181 and T182. These are producer and mounted test changes only. Register T181 beside the timeline tests and T183 beside the typing driver tests in agent-scripts. T182 uses Linux's existing scroll-work test step. Run checks in Actions with controlled inputs, no diagnostic sessions or new workflow. Link the named passes and bounded sample records in the job logs. Keep private paths, source text and raw font or process-local object identifiers out of published evidence.

[On #115](https://github.com/harryy2510/openstorm/pull/115#issuecomment-7874989461) only two moving positions matched per T130 block. [On #126](https://github.com/harryy2510/openstorm/pull/126#issuecomment-7881030297) fixed replay excluded live scheduling. [On #175](https://github.com/harryy2510/openstorm/pull/175#issuecomment-7890003606) the ordinary frames lack bounds and delivery decisions. T134's [gap release](https://github.com/harryy2510/openstorm/blob/caaf537fc10cecba411941556e5a6f5798516631/scripts/perf/scroll-replay/patch.py#L36-L73) and latest acceptance at paint cannot supply these observations.

Use T184 for T139's live input. Keep [T142 blocked on #159](https://github.com/harryy2510/openstorm/pull/159#issuecomment-7891748076) and T158 required before T139, including the full T142 join. T191 through T194 prepare playback, native phases and launch binding offline. T139 owns their integration, source preflight and its sole capture. T144 adapts the validated hooks after T139 and T143. T145 uses T183 after T144 and T165. T162 uses that driver with T160 and T161 after T145. Preserve all original needs, PRs, attempts, tests and captures, including the stop after T173. Keep #115 Find and #126 idle separate. No historical attribution or clearance. Any fix still needs a demonstrated mechanism, failing Actions case, passing correction, fresh ordinary gate and independent exact-head reviews. Keep D14, D15, all workloads and controls, published builds, reference budgets and T66/T67 unchanged.

### T181 Record ordered scroll events across foreground and worker callbacks
- status: done
- needs: T140, T158
- crates: scripts/perf/scroll-live (Rust recorder and emitter tests), scripts/agent/test.sh
- scope: Add the bounded in-memory producer for [timeline.py](https://github.com/harryy2510/openstorm/blob/caaf537fc10cecba411941556e5a6f5798516631/scripts/perf/scroll-live/timeline.py#L1-L8). Reserve sequence, movement and stage at observation across the editor and its worker, retaining typed payloads for conversion off-thread after timing.
- done when: `live_record_order` drives the actual Rust recorder from two threads with controlled clocks through T140's unchanged decoder. Check tied events on opposite sides of preparation, a worker spanning steps 500 and 501, receipt in a gap, a follow-up, cancellation, stale success, a miss and work pending at clamp. Keep the two thread CPU origins separate and use [checked elapsed](https://doc.rust-lang.org/std/time/struct.Instant.html#method.checked_duration_since) from one origin. Reject reversals, failed reads, lost reservations and overflow without sorting or blocking the foreground on a worker.
  - `live_record_limits` accepts exact capacity and refuses one over for 500,000 events, 2,004 jobs, 1,000,000 spans and 256 KiB per requested window. Freeze one launch once, exclude later callbacks from the next launch and reject incomplete data. `live_record_off` checks identical ordered work under identical stimuli with no added clock reads, CPU values or phase costs off. Reuse D14 endpoints and preceding stamps for untimed boundaries. Keep both preparation boundaries even on ties.

### T182 Carry the prepared scroll view through canvas paint
- status: done
- needs: T121, T132, T158
- crates: storm-editor (test-only scroll_work_tests and frame hooks in editor.rs, reusable frame observer)
- scope: Under the existing scroll-work test configuration, carry a compact record from [frame construction through canvas paint](https://github.com/harryy2510/openstorm/blob/caaf537fc10cecba411941556e5a6f5798516631/crates/storm-editor/src/editor.rs#L2904-L2927). Keep the observer reusable in T184's disposable sources without changing ordinary or T121 release builds.
- done when: Mounted `scroll_work_prepared_source` uses real held TypeScript completions on 10,000 lines. Deliver before preparation and separately after construction before consuming that frame. Check job, coverage, ordered row colors and painted output against the actual frame even with equal palettes. In the latter case only the next prepared view may use the new source. Check both probe modes, an abandoned preparation, an extra repaint and an unrelated editor. Reading the latest highlighter at paint must fail this test.
  - `scroll_work_frame_bounds` checks observed host and canvas bounds, scale, line metrics, clipped text and gutter row identities at two ordinary heights and the fixed 800 by 550 control. Exercise a partial row, ten-line overlap, a disjoint move and EOF at [10000, 10001). Change colors at equal counts. Require zero borrowed rows on uncached main even with overlap. T184 supplies the positive R case. Bound work by visible rows and clipped cells, including a 5 MiB line, without retaining a rope or scheduling a paint. Link both named Linux scroll-work passes.

### T183 Bind disposable paired launches to the six Scroll children
- status: done
- needs: T165, T170
- crates: scripts/perf/scroll-rounds (driver adapter and mounted preflight), scripts/agent/test.sh
- scope: Adapt [T170's pinned driver](https://github.com/harryy2510/openstorm/blob/caaf537fc10cecba411941556e5a6f5798516631/scripts/perf/typing-pairs/driver.py) read-only for T145 and T162. Replace its Type-only output selection and eight-invocation typing mode rule in disposable copies with a unique ticket and fresh private journal destination per Scroll child.
- done when: `round_driver_children` runs the patched storm-perf with controlled children through T165. Check 74 completed editor children and the first picker launch per invocation, 12 T95 entries, six Scroll settings only, reversed round two, distinct and identical targets and the ninth T162 invocation. Preserve preparation, warmups, alternating pairs, subsequent project and 30 s idle paths. Reject inherited delays, trace leakage, changed patch sites or missing child completion. No Type capture.
  - `round_driver_frames` binds each validated raw scroll event and end to invocation, sequence, role, position, round, executable, PID, ticket, path and report slice. Preserve 1,000 attempts including middle and final misses. Reject switched or reused journals even with equal binaries, aliases with reports, truncation and overflow. Retain bounded events and failure details without overwriting evidence. Require both named mounted passes in agent-scripts. Leave schedule execution and actual journal analysis to T145 and T162.

### T184 Observe natural highlight delivery in the disposable editor
- status: done
- needs: T181, T182
- crates: scripts/perf/scroll-live (source adapter, mounted preflight and patch tests), scripts/agent/test.sh
- scope: Compose T181 and T182 with T130's transplant and T131's R/U switch on disposable P, M and B sources. Observe [request, job.run, foreground receipt, finish, resync and notification](https://github.com/harryy2510/openstorm/blob/294326bbce595180d01e0ad97c4cfcf3101b7e6d/crates/storm-editor/src/editor.rs#L1504-L1562) in place, keeping T134's gap queue out of live mode.
- done when: `live_mount_sites` checks bounded pinned source excerpts offline for unique hooks, unchanged natural delivery, original D14 endpoints and actual R borrowing versus U bypass. Reject a shifted or duplicate patch, delayed receipt, missing follow-up or changed notification. Supply `live_mount_delivery` for the T139 mounted preflight on each pinned build. Require named passes there before measurement. Hold a worker and separately its completed result in tests only. Check actual ordered spans, cancellation, stale delivery, invalidation and pending work without foreground file access or waits.
  - `live_mount_events` feeds the injected helpers' controlled on/off output through T140 and T158 in agent-scripts. Check first highlight, 1,000 ten-line movements, explicit misses before and after preparation and the separate unmoved clamp. Reconcile each painted interval to raw D14 microseconds after one truncation. Exercise both step 502 orderings and step 1000 with a later acceptance visible only at clamp. Reject crossed sources, loss, extra off-mode clocks or a fabricated delivery. Keep native cost integration, own-tape playback and the T142 report join outside this task.

### M4 Type server shutdown, request recovery and Local History lines

Start T185, T186 and T187 independently. T185 owns the shared pipe transport. T186 owns project.rs and language.rs. T187 owns separate comparison modules. For each fix link the failing regression on the old behavior and passing correction in Actions, exact head, tested merge, supplying main and ordinary paired Mac report. Use controlled barriers and bounded failure cleanup, without sleeps for ordering. Preserve all earlier findings, blocked work, attempts and evidence, including T133 and T142. Leave T184 on #210 and its downstream work separate. No new diagnostic runs or changes to D14, D15, workloads, controls or reference budgets.

### T185 Wake both LSP workers when retiring a type server
- status: done
- needs: T34, T36, T65
- crates: storm-lsp (transport, Cargo.toml and tests), storm-debug (lib.rs and pipe.rs only), Cargo.lock
- scope: [Drop joins the writer first](https://github.com/harryy2510/openstorm/blob/0258d8708d14628c5215d835b711bc2cc218ea82/crates/storm-lsp/src/lib.rs#L264-L280), but [the blocked reader owns a sender](https://github.com/harryy2510/openstorm/blob/0258d8708d14628c5215d835b711bc2cc218ea82/crates/storm-lsp/src/lib.rs#L132-L158) and a retained pipe peer can stall [refocus](https://github.com/harryy2510/openstorm/blob/0258d8708d14628c5215d835b711bc2cc218ea82/crates/storm-app/src/language.rs#L132-L141) even after reaping the server. Share [D18's interruptible Unix pipes](https://github.com/harryy2510/openstorm/blob/0258d8708d14628c5215d835b711bc2cc218ea82/crates/storm-debug/src/pipe.rs) through storm-lsp using the locked rustix, keep child ends blocking and signal both workers before joining on shutdown, timeout or drop.
- done when: Linux and macOS `lsp_shutdown_held_stdout` completes the real shutdown and exit exchange through ProjectSession while a controlled descendant retains stdout silently. Require success, direct child reaped and both workers finished within the existing test deadline while the peer is still open. Start a fresh session and route reversed replies before releasing the peer. Assert the same joins on direct Drop with an incomplete frame and a pending request resolved as Closed.
  - `lsp_shutdown_full_stdin` holds the stdin reader without draining, proves write backpressure on a legal frame and separately exercises Drop and unacknowledged shutdown returning Timeout. Hold both peers and check both worker exits before cleanup, including buffered flush. Bound and clean up helpers even on failure. Retain the D18 full-pipe test, spawn failure cleanup, framing, cancellation, queue limits, malformed-message restart, pinned TypeScript 7 hover and shutdown and real Debug launches. No detached workers, busy polling or new app processes.

### T186 Recover type requests on unchanged documents after server exit
- status: done
- needs: T36, T41, T65
- crates: storm-lsp (project.rs), storm-app (language.rs and controlled server tests)
- scope: After disconnect, [identical text skips sync](https://github.com/harryy2510/openstorm/blob/0258d8708d14628c5215d835b711bc2cc218ea82/crates/storm-lsp/src/project.rs#L162-L168), [the job sends Closed only to its caller](https://github.com/harryy2510/openstorm/blob/0258d8708d14628c5215d835b711bc2cc218ea82/crates/storm-app/src/language.rs#L185-L201) and [the worker returns the dead server for reuse](https://github.com/harryy2510/openstorm/blob/0258d8708d14628c5215d835b711bc2cc218ea82/crates/storm-app/src/language.rs#L239-L299). Retire a known closed session off the foreground and re-open current eligible documents on the next active demand before dispatching queued requests, without replaying failed requests or requiring an edit or refocus.
- done when: Mounted `language_restart_unchanged` uses a checked-in executable peer that exits with a hover outstanding and closes both pipes. Wait for the failed reply and worker return. Request hover again on the same unsaved Unicode text and caret through request_language. Require the replacement's exact answer, negotiated position, one fresh initialization after reaping and one didOpen per current document including a second dirty file and no duplicate for a split. Exercise forced sync and request in separate worker batches and together.
  - `language_restart_guards` holds the worker across an edit and last-tab close. Require latest snapshots, no stale publication and no reopened closed or over-limit file. Suspend before recovery and require no launch until active. Repeated startup failure must settle without spinning, then recover on fresh demand. A live server's request error must leave its PID intact. Retain the eight-request queue, 2 MiB limit, five-minute grace, cancellation and pinned TypeScript checks. Use normal EOF independently of T185's retained peers.

### T187 Show the changed Local History row after a lone carriage return
- status: done
- needs: T61, T163
- crates: storm-git (diff.rs and tests), storm-app (git_panel/diff_rows.rs, local_history/panel.rs and mounted tests)
- scope: [Snapshot comparisons](https://github.com/harryy2510/openstorm/blob/0258d8708d14628c5215d835b711bc2cc218ea82/crates/storm-git/src/diff.rs#L221-L270) and [row alignment](https://github.com/harryy2510/openstorm/blob/0258d8708d14628c5215d835b711bc2cc218ea82/crates/storm-app/src/git_panel/diff_rows.rs#L76-L80) treat lone CR as text, so a change beyond the first 512 characters can show identical clipped sides. Use the editor's LF, CRLF and lone CR boundaries for Local History line limits, hunk tokens and row numbers off the UI thread, retaining terminators for comparison and original bytes for Restore while preserving Git file diffs.
- done when: Mounted `history_cr_preview` compares current and saved BOM text with 512 x characters, lone CR, respectively `λ new` and `λ old`, then CRLF and an unchanged final row. Require first change at index 1, exact changed sides on line 2, unchanged neighbors and no embedded terminator. Restore, undo once and verify exact text, BOM, endings and unchanged disk. Keep T163 stale rejection.
  - `history_cr_hunks` checks independent row numbers across insertions and deletions, adjacent and trailing CR, CRLF as one delimiter, a changed terminator alone and a missing final newline. `history_cr_limits` accepts 25,000 CR-terminated rows and rejects 25,001 on either side before diffing. Retain 1 MiB, binary, cancellation, bounded preview, BOM mismatch and ordinary Git alignment checks.

### M4 Save safety during daily editing

Start T188, T189 and T190 independently, one PR each under about 800 changed lines. T189 owns reload state and a separate subscription in watch_editor. T190 owns editor_changed and close decisions. Use separate mounted test modules and coordinate registrations. Keep the existing save, observer and prompt interfaces usable by both lanes. No new UI. Preserve all earlier findings, blocked work, attempts, controls and thresholds. T173 stays stopped, #191 stays in attempt 1 and T169 waits for T166.

For each fix link the named regression failing on the old behavior and passing through production code in Linux and macOS Actions. Use controlled futures or barriers with bounded cleanup, no sleeps, live watcher timing or foreground waits. Link the exact PR head, tested merge, supplying main, run and attempt, named results and ordinary paired Mac report. Check typing, scroll, idle, RSS and saved-file indexing against unchanged D14 and D15. Keep all workloads, reference budgets and exact-head reviews. No new diagnostic captures.

### T188 Preserve a save link after its target disappears
- status: done
- needs: T12
- crates: storm-buffer (lib.rs and tests.rs)
- scope: [File open keeps the link path](https://github.com/harryy2510/openstorm/blob/77145d7a653c2d8a5c1c29020a56b217b7ba8425/crates/storm-app/src/lib.rs#L470-L480), and as [#1 noted](https://github.com/harryy2510/openstorm/pull/1#issuecomment-7676010105), [Snapshot::save](https://github.com/harryy2510/openstorm/blob/77145d7a653c2d8a5c1c29020a56b217b7ba8425/crates/storm-buffer/src/lib.rs#L136-L170) falls back to that path when [canonicalize](https://doc.rust-lang.org/std/fs/fn.canonicalize.html) returns NotFound and [rename](https://doc.rust-lang.org/std/fs/fn.rename.html) can replace the link. Use [symlink_metadata](https://doc.rust-lang.org/std/fs/fn.symlink_metadata.html) to allow that fallback only for an absent entry, propagating other lookup errors before creating a temp file.
- done when: Unix `save_missing_link_target` loads through a relative link, edits, removes the target before save and requires an error, identical link type and read_link bytes, absent target, dirty text and no temp residue. Repeat with an absolute link and a dangling chain. Restore the target and retry the same snapshot through the link. Check exact BOM, Unicode and CRLF bytes and preserved mode.
  - `save_new_entry` writes a genuinely absent leaf under an existing directory, including a non-UTF-8 name. Require a regular file and exact bytes. Check a missing parent, link loop and read-only referent fail without replacement. Retain T12's valid link, planted temp link, concurrent saves, permissions and snapshot undo controls. Keep D12 sync and atomic replacement. Concurrent path swaps during lookup are outside this case.

### T189 Recheck file changes received during save
- status: done
- needs: T17, T25, T60, T80, T157
- crates: storm-app (lib.rs watcher and reload paths, reload helpers and tests)
- scope: [reload_path](https://github.com/harryy2510/openstorm/blob/77145d7a653c2d8a5c1c29020a56b217b7ba8425/crates/storm-app/src/lib.rs#L1328-L1395) drops both events and read results during save, even after the write has landed. Coalesce them per live owner and path into a fresh background read after saving settles, using the actual successful snapshot for self-write comparison when newer input exists.
- done when: Mounted `reload_after_write` saves A to B, holds foreground completion after real B bytes reach disk, writes C externally and delivers one Modified batch through apply_changes before releasing completion. With no later event require both clean splits to show C, no conflict and disk C. Repeat with only a BOM change. In `reload_read_during_save` start a clean read before editing, hold its delivery, save B, write C and deliver the read while saving. Require a fresh read of C even when the held result said unchanged.
  - `reload_save_order` counts one follow-up for a burst during serialized saves and one more for events during that read. Reject superseded results, including a save crossing a read and close/reopen at equal path and version. Retire state on final close or owner change. Preserve Move File guards. With newer dirty text or queued split input, keep edits and undo, flag differing disk bytes in both panes and avoid a false conflict for the exact self-write. Equal content must preserve history and carets.
  - `reload_save_errors` checks missing and invalid UTF-8 files, failed save and recovery on the next event. Preserve save errors and local edits, flag unreadable disk and settle without polling. Keep one read and bounded pending state per owner, no retained snapshot per event or foreground file comparison even for a 5 MiB row. Retain T17 reload, tree and exclusion checks, Git and test gutter refresh and Local History ordering.

### T190 Protect Undo while a different snapshot is writing
- status: done
- needs: T12, T17, T25, T27, T80
- crates: storm-editor (editor.rs save state and tests), storm-app (lib.rs close, quit and editor_changed paths, mounted close tests)
- scope: [Undo restores the old version](https://github.com/harryy2510/openstorm/blob/77145d7a653c2d8a5c1c29020a56b217b7ba8425/crates/storm-buffer/src/lib.rs#L458-L485) before [finish_save marks the written version](https://github.com/harryy2510/openstorm/blob/77145d7a653c2d8a5c1c29020a56b217b7ba8425/crates/storm-editor/src/editor.rs#L1768-L1798), so [the owner can report clean](https://github.com/harryy2510/openstorm/blob/77145d7a653c2d8a5c1c29020a56b217b7ba8425/crates/storm-editor/src/editor.rs#L653-L663) and bypass [close](https://github.com/harryy2510/openstorm/blob/77145d7a653c2d8a5c1c29020a56b217b7ba8425/crates/storm-app/src/lib.rs#L1197-L1296) or [quit](https://github.com/harryy2510/openstorm/blob/77145d7a653c2d8a5c1c29020a56b217b7ba8425/crates/storm-app/src/lib.rs#L265-L349). Protect that owner until settlement and consume a Save response only for its live close request.
- done when: Mounted `undo_during_write` loads A, types to B, dispatches Save, holds the B write and dispatches Undo to A. Check the original buffer version, protected owner and tab, then release success without another save. Require disk B, dirty A and Redo to clean B. Failure instead leaves disk A, the previous saved version and an error from `save_error()`. Keep D9 serialization and D22 queued input.
  - Mounted `undo_close_save` repeats before completion through final-view Cmd+W, window close and Quit separately. Require the existing prompt. Cancel keeps A open after B lands. Save queues exactly one A after B and cannot close or quit until A succeeds. Check bytes and actual window or quit outcome. Keep explicit discard without another write, nonfinal split close, multiple windows, Save All and format-on-save controls.
  - `close_save_superseded` accepts Save on dirty B from the close prompt, then undoes to A before B completes. [editor_changed](https://github.com/harryy2510/openstorm/blob/77145d7a653c2d8a5c1c29020a56b217b7ba8425/crates/storm-app/src/lib.rs#L941-L977) must never close on transient clean state. After B lands keep dirty A open and retire the stale intent. Redo or a later ordinary save must not close it. Check a failed follow-up, retry, repeated close then Cancel, and newer split input during the final write. Preserve edits and clear obsolete close and quit requests without a timer or document scan.

### M4 Reformat Code in a selection

Start T241 independently of Debug, Git, search and performance work. Keep one PR under about 800 changed lines. Link the regression and correction in Actions, Linux and macOS results and ordinary paired Mac report by head, tested merge, supplying main, run and attempt. Retain the named checks on the T66 candidate. Preserve all blockers, D14, D15, reference budgets and T67.

### T241 Keep selected JavaScript and TypeScript in context during Reformat Code
- status: done
- status: blocked
- reason: [#284](https://github.com/harryy2510/openstorm/pull/284#issuecomment-7950518680) reached four fix rounds. [Review](https://github.com/harryy2510/openstorm/pull/284#issuecomment-7950464437) found that Tree-sitter can hide unary operators in a regex after `yield`. Oxc parses division and can exhaust the worker stack before the visitor runs.
- needs: T27, T80, T190
- crates: storm-format (JS family and tests), storm-editor (editor/reformat.rs and tests), Cargo.lock if needed for existing workspace crates, .claude/skills/oxc
- scope: [Reformat Code slices out the selection](https://github.com/harryy2510/openstorm/blob/b3bb9c766fef33e8c51b3527cf76550fe072daef/crates/storm-editor/src/editor/reformat.rs#L258-L295) and [prints it as a program](https://github.com/harryy2510/openstorm/blob/b3bb9c766fef33e8c51b3527cf76550fe072daef/crates/storm-format/src/js.rs#L25-L28). Use [pinned Oxc syntax](https://github.com/oxc-project/oxc/blob/f6bebcc93578755daa0e9701e19090cefb0fd284/crates/oxc_formatter/src/lib.rs#L240-L283) on the worker to identify complete expressions and statements in the document and check that splicing the formatted range preserves its syntactic role, grouping and statement boundaries. Leave uncertain ranges unchanged without widening, handwritten parsing or whole-file fallback.
- done when: Mounted `reformat_selected_argument` dispatches Opt+Cmd+L on `a+b` in `send(a+b, c);` and requires exactly `send(a + b, c);` with default options and with semi off. Cover JS, TS, JSX and TSX. Select `(a+b)` in `2*(a+b)` and preserve grouping. Check exact outside bytes with deliberately unformatted neighbors, multibyte text and CRLF, both selection directions, remapped endpoints, one Undo and Redo and a prior edit still undoable.
  - Mounted `reformat_selected_text` selects the identical `a+b` inside a quoted string, line and block comments and JSX text. Also select part of an identifier and a range crossing a quote. Require unchanged bytes, selection, version, dirty state and history. With semi off, selecting `foo();` before a newline and `(bar)();` must leave two calls in separate statements even though joining them also parses.
  - Mounted `reformat_selected_statement` formats only `const x={a:1};` between untouched statements with configured spacing and semicolons. Check idempotence, syntax errors without edits, T27 whole-file formatting with an empty selection and format on save with a selection. Retain JSON and JSONC behavior.
  - Mounted `reformat_selection_stale` holds real worker delivery across a selection change, a split edit and queued split input separately. Drop stale edits and errors without disturbing newer text, selection or history. Verify a fresh request succeeds. `reformat_selection_limits` checks a tiny range in a document over MAX_FORMAT_BYTES is refused before copying or parsing the document. Preserve cancellation and D12 undo limits. Keep document scans and edit preparation off GPUI.

### M4 Replay each live scroll launch

Start T191, T192 and T193 independently, one PR each under about 800 changed lines. T194 follows T191. Use separate modules under `scripts/perf/scroll-live` and separate agent-scripts registrations. Exercise the actual helpers with controlled inputs in Actions. Link the exact head, tested merge, supplying main, run, attempt, named passes and bounded, sanitized examples. No product edits, new workflow, capture, retry or replacement evidence. Preserve T181 limits, T184 live delivery and every existing test and control.

T139 must still wait for [T142 on #159](https://github.com/harryy2510/openstorm/pull/159#issuecomment-7891748076) and T158. There, compose the adapters on P, M and B, run [all four T184 preflights](https://github.com/harryy2510/openstorm/pull/210) and the corresponding native and playback checks before measurement. T139 alone connects the T191 loader, T192 native evidence, T193 driver and T194 delivery to the full T142 join. Require native matching without changing foreground tape identity. Keep T139 before T144, T145 and T162 with all their prerequisites. Leave every finding, attempt, D14 endpoint, D15 comparison, workload, published build, reference budget and gate intact.

### T191 Prepare one immutable playback input from a live journal
- status: done
- needs: T158, T184
- crates: scripts/perf/scroll-live (tape encoder, Rust loader and tests), scripts/agent/test.sh
- scope: Convert [T140's validated foreground projection](https://github.com/harryy2510/openstorm/blob/1c5c1aae0d0cc2fabbcfd7f1f90c7ddce467bfad/scripts/perf/scroll-live/timeline.py#L283-L304) into bounded playback input for T194. Preserve the capture Binding and tape digest, ordered request and receipt positions, actual results and pending job without worker events or timing.
- done when: `live_tape_roundtrip` sends T184 controlled journals through timeline, encoding and the real loader in both modes. Check initial spans, gaps, follow-up parent, stale success, stopped cancellation, empty success, a miss and pending clamp. Distinguish both step 502 orders even on ties and equal palettes. Keep the same input across duration-only changes. Require exact ordered span bytes and kinds with no source text.
  - `live_tape_limits` rejects a playback as origin, swapped launch, changed binding or projection, invalid window, kind or run, truncated, duplicate or trailing data and overflow before use. Bound bytes before allocating, check T181 limits and one over, and prepare typed results before GPUI. Keep matching and consumption in memory without timed decoding or file access.

### T192 Charge native layout and raster work to the observed frame
- status: done
- needs: T126, T130, T131, T184
- crates: scripts/perf/scroll-live (native patch, work adapter and tests), scripts/agent/test.sh
- scope: Adapt [T130's GPUI hooks](https://github.com/harryy2510/openstorm/blob/1c5c1aae0d0cc2fabbcfd7f1f90c7ddce467bfad/scripts/perf/scroll-syntax/hooks.py) to T184 disposable trees without repeating the transplant. Emit T181 Native inside preparation and Raster inside paint, keeping finer T126 and T130 breakdowns separate.
- done when: `live_native_costs` drives injected callbacks through T140 with controlled [checked elapsed](https://doc.rust-lang.org/std/time/struct.Instant.html#method.checked_duration_since) and main CPU readings. Reconcile exclusive phases and residual to D14 before rounding, worker overlap separately. Count nested raster once. Test tied, failed and reversed clocks, missing boundaries, other windows, abandoned frames, clamp and capacity. Off keeps geometry and painted identities with zero native probes or inferred costs. No per-glyph clocks.
  - `live_native_work` checks unique injection sites and actual body and gutter cache hits, platform misses, attributed runs, glyph and sprite identities. Exclude changed equal-count native work from traced cross-launch matches without rewriting the replay tape. Keep T131's synthetic 38 versus 10 requests with 28 borrowed and ten identical misses eligible. Supply mounted `live_native_delivery` for T139 on each path. Check clipped sprites, tabs and raster misses on the native backend.

### T193 Bind the live schedule to fresh processes and immutable inputs
- status: done
- needs: T134, T141, T184
- crates: scripts/perf/scroll-live (launch adapter and controlled child tests), scripts/agent/test.sh
- scope: Drive controlled children from [T141's schedule](https://github.com/harryy2510/openstorm/blob/1c5c1aae0d0cc2fabbcfd7f1f90c7ddce467bfad/scripts/perf/scroll-live/contrasts.py#L32-L38) and supply observed slot keys, PIDs and independent expected bindings to T139. Replace T134's single shared P tape in this adapter only.
- done when: `live_launch_order` independently checks 64 live launches and two fresh playbacks each, both reversed blocks, modes and replay orders. Match observed argv, child settings, ticket, PID, exclusive outputs, actual side, source, executable, fixture and canvas to the intended slot. Require one B digest across R and U. Use opaque test tapes here. Bind both playbacks to their own earlier capture tag and unchanged tape bytes even in PP and RR. Keep each process ticket distinct from the original capture tag. Reject inherited delays or replay settings before any launch. Reject substitutions, duplicate or missing slots, drift and timeout. Plant a later log alias and require rejection with earlier bytes intact. Stop with bounded evidence and no partial comparison.
  - `live_launch_inputs` tests T134's opening checks offline for agent/T139-scroll-live. Distinguish the independently reviewed [PR head from the merge SHA](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#pull_request). Reject wrong checkout, repository, branch, event, attempt, source parents, dependency or patch hashes before launch. Keep actual retrieval, builds and workflow in T139.

### T194 Deliver recorded results at their original foreground boundaries
- status: done
- needs: T191, T184
- crates: scripts/perf/scroll-live (playback patch, mounted preflight and tests), scripts/agent/test.sh
- scope: Layer playback on T184 in disposable sources. Match real [requests and finish_highlight](https://github.com/harryy2510/openstorm/blob/294326bbce595180d01e0ad97c4cfcf3101b7e6d/crates/storm-editor/src/editor.rs#L1504-L1562) to T191, suppressing worker launch only in playback and leaving acceptance, resync, viewport invalidation and notification to the editor.
- done when: `live_playback_events` drives the injected helpers in both modes through T140 with the original live result. Exercise initial delivery, delayed gaps, both step 502 orders, stale and cancelled results, child requests, misses and pending clamp. Require no playback workers, foreground waits or extra dispatches. Reject changed requests, missing or duplicate delivery, crossed preparation, unconsumed input and any unrepresentable boundary without moving it to the next gap.
  - `live_playback_sites` checks unique hooks and pre-GPUI installation on pinned excerpts. Supply mounted `live_playback_delivery` for P, M, R and U in T139. Deliver before construction and separately between [construction and paint](https://github.com/harryy2510/openstorm/blob/294326bbce595180d01e0ad97c4cfcf3101b7e6d/crates/storm-editor/src/editor.rs#L2949-L2971) under test control. In the five-job control require prepared source 2 at step 1000 and 5 at clamp for late acceptance, 5 at both for early acceptance. Verify observed colors, output, R borrowing and U bypass independently of the tape. Retain T184's natural live path.

### M4 Debug resume, Local History moves and terminal exit

Start T195, T196 and T197 independently. Each fits one ready PR under about 800 changed lines. Use controlled barriers and bounded cleanup in GitHub Actions only. Link the named regression failing on the old behavior and passing through production code on Linux and macOS, the exact head, tested merge, supplying main, run, attempt and ordinary paired Mac report. Preserve independent reviews, D14, D15, workloads, controls and reference budgets. Keep all existing findings, blocked work, attempts and evidence intact. No new diagnostic captures or retries.

### T195 Retire only the debugger pause that resumed
- status: done
- needs: T59, T109, T176
- crates: storm-debug (client.rs, client/tests and mock_adapter.py)
- scope: [The client ignores successful step replies](https://github.com/harryy2510/openstorm/blob/d6bf6460f82ddc21727fadf8a22e8617bd9d5a17/crates/storm-debug/src/client.rs#L620-L673) and clears the whole session's pause on any continued event. Bind user resume and step replies to the originating pause and honor [DAP ContinuedEvent and ContinueResponse](https://github.com/microsoft/debug-adapter-protocol/blob/main/debugAdapterProtocol.json) even when no event follows.
- done when: Using T176's controlled adapter, `debug_resume_reply` populates frames, variables and watches, then acknowledges continue, next, stepIn and stepOut separately without a continued event. Require Running and empty inspection rows before another stop, preserved console and watch expressions, and no new inspection or step on the old frame. Cover continue with allThreadsContinued false, true and omitted. Deliver late T176 inspection successes and errors without publication or follow-up. Check both request maps drain.
  - `debug_resume_order` sends the event first, then the reply, with and without a new stop reusing thread and frame IDs. Also stop again before the reply without an event. Late success or rejection cannot change the new pause or notify again. A current rejection retains the pause, reports one bounded error and allows retry. Check child termination and the [internal Node entry continue](https://github.com/harryy2510/openstorm/blob/d6bf6460f82ddc21727fadf8a22e8617bd9d5a17/crates/storm-debug/src/client.rs#L589-L606) separately so its reply cannot clear a user stop.
  - `debug_resume_thread` keeps a pause for another session's event and for another thread in the same session with allThreadsContinued false. Resume for the matching thread or a same-session all-thread event, including an omitted flag. Retain D18 response correlation, breakpoint ordering, Stop with pending requests and the pinned Node, Chrome and packaged Debug checks.

### T196 Commit a file move's Local History records together
- status: done
- needs: T60, T157, T189
- crates: storm-history (lib.rs and tests), storm-app (local_history.rs and local_history/panel/moves.rs)
- scope: [Apply and Undo](https://github.com/harryy2510/openstorm/blob/d6bf6460f82ddc21727fadf8a22e8617bd9d5a17/crates/storm-app/src/refactor.rs#L1165-L1185) drain a [pending move](https://github.com/harryy2510/openstorm/blob/d6bf6460f82ddc21727fadf8a22e8617bd9d5a17/crates/storm-app/src/local_history.rs#L137-L156) through separate [commits](https://github.com/harryy2510/openstorm/blob/d6bf6460f82ddc21727fadf8a22e8617bd9d5a17/crates/storm-history/src/lib.rs#L92-L137). Use one background redb write transaction for the eligible source deletion, verified disk snapshot at destination and any remembered or observed destination deletion, preserving independent filesystem success.
- done when: `history_move_atomic` seeds different older versions at both paths. Inject an error on the real move persistence path after source mutation and separately after destination insertion before its deletion. Reopen after each pre-commit failure and require both original version lists and bytes, indexes, blob references, byte count and next ID intact. Check a later successful write and pruning. Exercise the app caller so reverting to separate writes fails.
  - Mounted `history_move_commit` checks apply and undo, reopening the store to inspect each result, with a disk snapshot different from source history and unsaved import edits. Require exact BOM and CRLF bytes, ordered deletions, deduplication and a later queued save remaining newest. Keep T157 watcher races, cancellation, rollback, store failure, excluded endpoints and 8 MiB including BOM plus one-byte-over controls. No foreground database access or new retry loop.

### T197 Keep shell exit status when terminal output fills the queue
- status: done
- needs: T23, T24, T65
- crates: storm-terminal (session.rs, lib.rs and tests)
- scope: [The 32-event queue](https://github.com/harryy2510/openstorm/blob/d6bf6460f82ddc21727fadf8a22e8617bd9d5a17/crates/storm-terminal/src/session.rs#L57-L68) drops even [Alacritty's final events](https://docs.rs/alacritty_terminal/0.26.0/src/alacritty_terminal/event_loop.rs.html#258-270) when full. Preserve the shell's exit status through the [view's bounded drain](https://github.com/harryy2510/openstorm/blob/d6bf6460f82ddc21727fadf8a22e8617bd9d5a17/crates/storm-terminal/src/lib.rs#L84-L146) without blocking the PTY reader or growing the queue with output.
- done when: `terminal_exit_burst` holds the consumer, sends 32 Wakeups through the production listener, then ChildExit(37), Exit and Wakeup with no further traffic. Drive the real drain and notification path under test control despite the headless early return. Require the displayed status to include 37 after draining, even with one slot free or a drain between exit events. `terminal_exit_fallback` checks generic Exit alone, no downgrade of a known status and no status on output alone.
  - `terminal_exit_pty` holds consumption through real shell output and exit 37, then checks final grid text, status and reader release with the tab still open. Keep outstanding storage and per-update work bounded under repeated bursts. Check dropping the receiver while full cannot hang teardown or affect another session. Preserve resize, scrollback, input, PTY replies, idle behavior and the existing Unix shutdown tests.

### M4 Opening the requested source location

Start T198, T199 and T200 in parallel from main. Each owns a separate module and its tests. Keep each ready PR under about 800 changed lines. Use controlled barriers for races and run all checks in Actions. Link the named regression failing before the fix and passing through production code on Linux and macOS, with the head, tested merge, supplying main, run, attempt and ordinary paired Mac report. Preserve D14, D15, all workloads, budgets, prior findings and blocked branches. No new diagnostic captures or retries.

### T198 Retire superseded reads of the same tab
- status: done
- needs: T17, T25, T189, T190
- crates: storm-app (lib.rs and dedicated open tests)
- scope: Two [opens of an unloaded path](https://github.com/harryy2510/openstorm/blob/5019407253b8d9278e3f1e25e48423d3a7099c08/crates/storm-app/src/lib.rs#L1042-L1078) can finish in reverse order. A late read can select the earlier location or [recreate a closed tab](https://github.com/harryy2510/openstorm/blob/5019407253b8d9278e3f1e25e48423d3a7099c08/crates/storm-app/src/lib.rs#L1235-L1264). Keep only the current open for each pane and path eligible to publish, including when a newer open reuses an existing editor.
- done when: Mounted `open_same_path_order` holds the first read after loading, requests a different location in the same file and lets the newer request settle first. Release the old result and check the new caret, active tab and document identity. Repeat after closing that tab with another tab still open. No old tab, editor, focus change or language reopen may appear. Replace disk contents and explicitly reopen before releasing the stale result in a separate case. Preserve the replacement text and selection.
  - `open_same_path_splits` keeps independent locations in two panes sharing one document. Cover a pending read overtaken by a synchronous reopen from the other pane's owner, a removed pane, a read error followed by success and unrelated concurrent files. Retire completed and abandoned requests without retaining closed owners or accumulating per-path history. Keep file reads off the foreground thread.

### T199 Discard stale definition and usage results after reload
- status: done
- needs: T38, T186, T189
- crates: storm-app (navigation.rs and its tests)
- scope: [Both navigation checks](https://github.com/harryy2510/openstorm/blob/5019407253b8d9278e3f1e25e48423d3a7099c08/crates/storm-app/src/navigation.rs#L265-L314) accept a matching path, point and version after [a new buffer replaces the old one](https://github.com/harryy2510/openstorm/blob/5019407253b8d9278e3f1e25e48423d3a7099c08/crates/storm-editor/src/editor.rs#L958-L985). Bind the Oxc result, type-server fallback and final publication to the originating editor and immutable source as well.
- done when: Mounted `navigation_reload_origin` holds a resolved Oxc import jump to one module, then reloads the clean importer with a different same-length module name at the same caret and version. Release the result and assert no jump or back/forward mutation. Repeat with Find Usages and require no stale picker. Check close and reopen at the same path and point, and switching to a split at the same point. A fresh request must reach the new destination or usages and preserve Back and Forward.
  - `navigation_reload_fallback` holds an empty local result across replacement and verifies no request with the old byte offset reaches the server. Separately hold a completed member response before publication, replace the source, then release it. Reject stale definitions and references, including empty results. Keep current UTF-16 navigation, cancellation by a newer request and the existing result limits. Avoid full-text equality on the main thread.

### T200 Open Node ES module stack frames from Run
- status: done
- status: blocked
- needs: T54, T98
- crates: storm-run (session.rs and tests), storm-app (run_panel.rs and its tests), Cargo.lock if needed
- scope: [Run treats every frame as a path relative to the process](https://github.com/harryy2510/openstorm/blob/5019407253b8d9278e3f1e25e48423d3a7099c08/crates/storm-run/src/session.rs#L248-L262), so clicking `at start (file:///project/my%20app.mjs:2:1)` fails. Resolve [Node file URLs](https://nodejs.org/api/esm.html#urls) on the existing worker with the workspace's [url crate](https://docs.rs/url/2.5.9/url/struct.Url.html#method.to_file_path), keeping the canonical project and regular-file checks.
- done when: `run_esm_location` checks bare and named frames for local files with spaces, Unicode, encoded hash and literal percent sequences. Decode the URL path exactly once. Keep plain absolute and cwd-relative paths literal, including percent signs and colons. Reject nonlocal authorities, unrelated schemes, missing files, directories, zero or overflowing coordinates, and targets outside the project through traversal or symlinks. No URL lookup may fall back to a cwd decoy.
  - Mounted `run_esm_frame` runs a real throwing `.mjs` file under a project path containing a space. Select the actual captured frame through the [Run navigation handler](https://github.com/harryy2510/openstorm/blob/5019407253b8d9278e3f1e25e48423d3a7099c08/crates/storm-app/src/run_panel.rs#L197-L208) and check the canonical tab and exact caret on a known ASCII throw line. Keep the existing plain-path, child cleanup, interpreter selection and two-project checks.

### M4 Run frame safety and Local History previews

Keep [T200 blocked](https://github.com/harryy2510/openstorm/pull/229#issuecomment-7919265020) after four rounds. [#232](https://github.com/harryy2510/openstorm/pull/232) owns its status change. Preserve #229, its worktree, branch, [tests and evidence](https://github.com/harryy2510/openstorm/tree/19c4305e9817da86dd3c63a70f3a36c58cbfa524) and every T66 requirement. No fifth attempt. T201 and T202 start from main in separate modules, compiled only in tests until T203 connects them. T201 owns the declaration in session.rs and T202 in lib.rs. Pass the original source slice and a frame flag between them. T204 and T205 can start alongside both.

Keep each PR under about 800 changed lines. Use GitHub Actions only. Link named Linux and macOS results, head, tested merge, supplying main, run, attempt and ordinary paired Mac report. Show each regression failing on the old behavior and passing through the fix, using T203 for the joined path. Retain the Linux formatting check, D14, D15, all workloads, evidence and thresholds. No new capture or retry.

### T201 Separate Node frame syntax from plain Run output
- status: done
- status: blocked
- reason: [#237](https://github.com/harryy2510/openstorm/pull/237#issuecomment-7922063156) reached four fix rounds. [Review](https://github.com/harryy2510/openstorm/pull/237#issuecomment-7922017166) found that after `render (preview/v2).draw`, the parser accepts an unclosed HTTPS frame and includes part of the function name in the filename `a)b.mjs`. T203 still requires T201.
- needs: T54, T98
- crates: storm-run (session.rs declaration, session/frame.rs and unit tests)
- scope: [Run strips the frame marker](https://github.com/harryy2510/openstorm/blob/a971a9da56ef9350a79af5cc81df8ce48b5ae073/crates/storm-run/src/session.rs#L248-L260) before interpreting the source. Extract the source, frame flag and zero-based coordinates without URL parsing or I/O, following [V8's async, anonymous and named branches](https://github.com/nodejs/node/blob/v22.14.0/deps/v8/src/objects/call-site-info.cc#L768-L800).
- done when: `run_frame_syntax` checks indented bare, named, anonymous async and named async frames with file and HTTPS URLs at 2:9. Require the exact unmodified URL and (1, 8). Strip the async marker only in frame context. Keep plain `async main.mjs`, absolute and relative paths, spaces, parentheses, Unicode, colons and percent escapes intact. Exercise a function named async and an anonymous async path containing parentheses.
  - `run_frame_bounds` rejects empty sources, missing, zero, nonnumeric or overflowing positions on either axis, malformed wrappers and `at async Promise.all (index 0)`. Exercise a 4,096-byte line with many colons and parse the final pair without repeated scans.

### T202 Resolve a classified Run source within its project
- status: done
- needs: T54, T98
- crates: storm-run (lib.rs declaration, source_path.rs, unit tests and Cargo.toml), Cargo.lock
- scope: Given the source and frame flag directly, resolve one canonical regular file under the project or return no path. Use [url 2.5.9](https://docs.rs/url/2.5.9/url/struct.Url.html#method.to_file_path) for [Node file URLs](https://nodejs.org/api/esm.html#urls), converting once with local authority checks and no fallback after rejection.
- done when: `run_source_local` uses real files under a nested cwd. Check encoded spaces, Unicode, %23, %3F and %2520 against literal filenames, absolute and relative paths, `2026:/start.mjs` and an in-project link. Reject nonlocal file hosts, missing files, directories, traversal and symlink escapes, including sibling roots with the same prefix. Plant matching cwd files for rejected URLs.
  - `run_source_scheme` checks [#229's full decoy matrix](https://github.com/harryy2510/openstorm/blob/19c4305e9817da86dd3c63a70f3a36c58cbfa524/crates/storm-run/tests/session.rs#L217-L284). Reject parse errors and every hierarchical URL except local file URLs. Reject node, data, Blob with Node or HTTPS origins and all five special network schemes including mixed case and slashless forms. Reject every parsed non-file scheme in frames. Keep plain opaque names such as `part:one%20.mjs`, `about:blank`, mailto and custom names literal. Use the same files for both contexts.

### T203 Connect frame parsing and file resolution to Run clicks
- status: todo
- needs: T201, T202, T204
- crates: storm-run (lib.rs, session.rs and tests/session.rs), storm-app (run_panel/tests/discovery.rs), .claude/skills/testing
- scope: Use both tested modules in SourceLocation::resolve on the existing worker. Retain [the mounted child test](https://github.com/harryy2510/openstorm/blob/19c4305e9817da86dd3c63a70f3a36c58cbfa524/crates/storm-app/src/run_panel/tests/discovery.rs#L384-L419) and verified testing notes with the current click handler.
- done when: Pass every T200 check and retain all #229 assertions in `run_esm_location` and `run_esm_frame`. Repeat T202's frame rejections through both named and bare frames. For [the final finding](https://github.com/harryy2510/openstorm/pull/229#issuecomment-7919222735), create real cwd decoys at the paths obtained by joining the entire async-prefixed sources. Require `at async file:///project/main.mjs:2:9` with the fixture's absolute project path to return the actual canonical module at (1, 8), and `at async https://example.org/start.mjs:2:9` to return None. Without `at `, both literal async-prefixed paths must open their own files.
  - Mounted `run_esm_frame` selects the actual throwing Node child's captured frame and verifies the canonical tab and exact caret after delivery. Also feed both anonymous async cases through the mounted handler, checking that the HTTPS click opens no tab and leaves the caret unchanged. Preserve T204, ordinary navigation, interpreter, two-project and cleanup tests.

### T204 Discard superseded Run location lookups
- status: done
- needs: T54, T98
- crates: storm-app (run_panel.rs and dedicated click tests)
- scope: [Every completed lookup emits a jump](https://github.com/harryy2510/openstorm/blob/a971a9da56ef9350a79af5cc81df8ce48b5ae073/crates/storm-app/src/run_panel.rs#L197-L208), even after another selection or [replacement run](https://github.com/harryy2510/openstorm/blob/a971a9da56ef9350a79af5cc81df8ce48b5ae073/crates/storm-app/src/run_panel.rs#L75-L92). Cancel obsolete work and allow only the latest click for the displayed run to emit, independently of tab reads in T198.
- done when: Mounted `run_click_order` holds a resolved plain path before delivery, selects a second file, drains its jump, then releases the first. Assert one event, the second active tab and exact caret, and no first tab. Repeat with a missing second target and require zero events.
  - `run_click_generation` holds delivery through a rerun with identical cwd and text, then through panel disposal separately. Require no late jump. Fresh clicks still work after normal exit and during output updates. Keep independent panels isolated, lookup state bounded and all filesystem probes off the foreground thread.

### T205 Show the first differing text in long Local History rows
- status: done
- needs: T61, T163, T187
- crates: storm-app (git_panel/diff_rows.rs, local_history/panel tests)
- scope: [Local History clips both sides to their first 512 characters](https://github.com/harryy2510/openstorm/blob/a971a9da56ef9350a79af5cc81df8ce48b5ae073/crates/storm-app/src/git_panel/diff_rows.rs#L81-L151), hiding a later change on a single row. Prepare bounded excerpts starting near the first differing character on the comparison worker, marking omitted text and leaving ordinary Git previews unchanged.
- done when: Mounted `history_long_change` compares a shared prefix of 200,000 emoji followed by different short words. Require both differing words near the start of the displayed excerpts, correct line numbers, first changed row and the existing 512 characters plus one marker maximum per side. Restore the complete saved text and undo once to the complete current text.
  - `history_excerpt_edges` checks differences at and just beyond the clip, one side ending first, combining marks, tabs, CRLF and lone CR, unchanged context, inserts and deletes. Retain T163 freshness, T187 limits including the oversized refusal, BOM checks and existing Git truncation tests. Never scan the source during paint.

### M4 Debug thread exit, completion in splits and streamed files

Start T206, T207 and T208 independently. Each fits one ready PR under about 800 changed lines. Use controlled delivery without sleeps in GitHub Actions. Link the named regression on the old behavior and its passing correction on Linux and macOS, exact head, tested merge, supplying main, run, attempt and ordinary paired Mac report. Preserve D14, D15, workloads, controls, reference budgets, blocked tasks and existing evidence. No diagnostic capture or rerun.

### T206 Retire debugger inspection when the paused thread exits
- status: done
- needs: T59, T176, T195
- crates: storm-debug (client.rs, client/tests and mock_adapter.py)
- scope: [Pinned js-debug emits a thread exit](https://github.com/microsoft/vscode-js-debug/blob/2509223932b4728cba8e46a0934ef6b48302b45c/src/adapter/threads.ts#L1309-L1315), but [the client ignores it](https://github.com/harryy2510/openstorm/blob/df9f027718b485c93c29d0ac1b98a9cc6fae9b8c/crates/storm-debug/src/client.rs#L632-L654) and can still step that thread. On a matching session and thread exit, retire the pause immediately while keeping the target available for later events and disconnect.
- done when: In `debug_thread_exit`, populate a child pause with frames, variables and watches through the controlled adapter. Deliver only the [thread event](https://github.com/microsoft/debug-adapter-protocol/blob/main/debugAdapterProtocol.json) with reason exited. Require Running, empty inspection rows, preserved console and watch expressions and no outgoing step, continue or evaluation on that pause. Check started, another thread and another session with the same ID leave the pause intact. Duplicate exit and later termination must not republish the transition.
  - `debug_thread_exit_late` holds inspection and step replies across exit and a fresh stop reusing thread and frame IDs. Deliver old successes and errors separately. Check both request maps retire those entries without follow-up, console errors, notifications or changes to the new inspection. Verify fresh watches, child then root disconnect, T195 resume ordering and real Node, Chrome and packaged Debug checks.

### T207 Keep completion suggestions and resolved imports in their original editor
- status: done
- needs: T25, T41, T186, T199
- crates: storm-app (completion.rs and dedicated completion tests)
- scope: [CompletionOrigin](https://github.com/harryy2510/openstorm/blob/df9f027718b485c93c29d0ac1b98a9cc6fae9b8c/crates/storm-app/src/completion.rs#L30-L48) accepts the other split at the same caret, and [a resolved item](https://github.com/harryy2510/openstorm/blob/df9f027718b485c93c29d0ac1b98a9cc6fae9b8c/crates/storm-app/src/completion.rs#L133-L198) can apply after a newer completion request. Bind publication, acceptance and final edit to the originating editor ID and request generation alongside existing snapshot checks.
- done when: Mounted `completion_split_origin` holds completed suggestions before publication, activates the other split sharing the same file, rope, version and empty selection at the same offset, then releases. Require no popup or focus change. Repeat with the first split closed while the second retains the document. Check stale acceptance cannot edit or request resolution. A fresh completion in the second split must open and insert the selected local symbol.
  - Mounted `completion_resolve_order` accepts a server item needing resolution and holds its additional import edit before delivery. Switch splits as above and separately start a newer completion at the unchanged caret in the original view. Release the old response and require no insertion, import, dirty flag, undo entry or disturbance to the newer picker. Resolve a current item after a supplementary character and check exact import and insertion in both panes, one Undo and unchanged disk. Keep reload, edit, selection and size guards. Exercise the real asynchronous continuations without retaining closed editors.

### T208 Keep streaming a large document across interrupted reads
- status: done
- needs: T12, T71
- crates: storm-buffer (lib.rs and tests.rs)
- scope: As [the buffer retro review noted](https://github.com/harryy2510/openstorm/pull/1#issuecomment-7676010105), [Buffer::from_reader](https://github.com/harryy2510/openstorm/blob/df9f027718b485c93c29d0ac1b98a9cc6fae9b8c/crates/storm-buffer/src/lib.rs#L215-L253) retries Interrupted only during the BOM probe. [Ropey 1.6.1](https://docs.rs/ropey/1.6.1/src/ropey/rope.rs.html#186-189) returns subsequent errors directly, so handle [Interrupted](https://doc.rust-lang.org/std/io/trait.Read.html#errors) throughout the same stream without reopening, seeking or buffering a second copy.
- done when: `stream_interrupted_body` drives Buffer::from_reader with a scripted non-seekable reader. Interrupt twice immediately after the three-byte probe, between bytes of an emoji, between CR and LF and before EOF. Repeat with and without a BOM, a second literal mark, short prefixes and a document above STREAMING_THRESHOLD with a 5 MiB row. Check successful byte consumption exactly once, decoded text, BOM, line count, endings and exact serialized bytes against uninterrupted input.
  - `stream_interrupted_error` follows interruptions with a permanent read error and extra readable bytes. Require the original error without another read or partial success. Reject truncated UTF-8 at true EOF as InvalidData. Preserve empty input, short reads, reader_matches_bytes and large_files_stream. Keep this independent of Find and its outstanding T133 evidence.

### M4 Evidence for Run frames and the #234 scroll regression

Start T209 and T210 independently. T211 waits for T210 and the ordinary-bounds work through T145. Keep [#229](https://github.com/harryy2510/openstorm/pull/229#issuecomment-7919265020) and [#237](https://github.com/harryy2510/openstorm/pull/237#issuecomment-7922063156) blocked with their branches, worktrees, tests and findings intact. No fifth attempt. T203 still needs T201, T202 and T204. Keep [T205 attempt 2](https://github.com/harryy2510/openstorm/pull/234#issuecomment-7922335028), its excerpt tests and all earlier dependencies and captures intact. No change to ordinary sessions, D14, D15, controls, published builds, reference budgets or T66/T67. Link named Actions results, head, tested merge, supplying main, run and attempt. No result clears a finding or authorizes a fix.

### T209 Show which Run frame boundaries V8 loses in text
- status: done
- needs: T54, T98
- crates: storm-run (test data and test harness only), .github/workflows/ci.yml (Linux after setup-node), docs
- scope: [V8 writes the source verbatim](https://github.com/nodejs/node/blob/v22.14.0/deps/v8/src/objects/call-site-info.cc#L657-L687) and [adds async and name delimiters without escaping](https://github.com/nodejs/node/blob/v22.14.0/deps/v8/src/objects/call-site-info.cc#L768-L800). On the [pinned Node 24.24.0 child](https://github.com/nodejs/node/blob/v24.24.0/deps/v8/src/objects/call-site-info.cc#L864-L897), produce real structured CallSites alongside their rendered text for a decision on which spellings Run supports, without importing or changing either blocked parser.
- done when: In Linux Actions `run_frame_collision` uses controlled script filenames and named functions called without a receiver. Require distinct function and file fields for `render (preview/v2).draw` with `a)b.mjs` and `render` with `preview/v2).draw (a)b.mjs`, yet identical rendered frames at 2:9. Check the [other review case](https://github.com/harryy2510/openstorm/pull/237#issuecomment-7922017166) as an actual anonymous script named `render (preview/v2).draw (https://example.org/start.mjs` at 2:9. It looks like a missing close. Contrast a complete named HTTPS frame. Assert source, name, line and column independently before comparing bytes.
  - `run_async_collision` suspends an anonymous caller awaiting a child that throws after suspension. Require isAsync on the caller and compare its rendered frame to a synchronous anonymous script with literal `async ` before the same filename at the observed coordinates. Check false isAsync there and a named function called async separately. Use the actual CallSite formatter, no mocked stack strings. Fail on missing frames or unequal text. Record Node and V8 versions, the competing source slices and [what reaches Run](https://github.com/harryy2510/openstorm/blob/7c5e36e8e8b107797d3557a3c09ffb216d45c15a/crates/storm-run/src/session.rs#L248-L264). Hand the collisions and retained T201 and T203 expectations to the DM for an explicit precedence decision. No file-existence heuristic, parser change or new navigation policy.

### T210 Account for late paints that change sides on matched scroll work
- status: done
- needs: T143, T183
- crates: scripts/perf/scroll-history (report and tests), scripts/agent/test.sh
- scope: [The #234 count rose from 5 to 21](https://github.com/harryy2510/openstorm/pull/234#issuecomment-7922145970). Reuse [T143's counts, match and costs](https://github.com/harryy2510/openstorm/blob/7c5e36e8e8b107797d3557a3c09ffb216d45c15a/scripts/perf/scroll-rounds/rounds.py) read-only on synthetic T211 inputs to distinguish newly late and recovered paints even when total time or net count stays flat.
- done when: `history_scroll_transitions` checks all 24 sessions in T211 order, actual round-two reversal and 1,000 movements per session with clamp separate. For each round use common work across both orders and controls before looking at latency. List both on time, both late, newly late and recovered ordinals for B against A and actual second against first in AA and BB. Reconcile signed full drop differences exactly to newly late minus recovered plus unmatched late and miss differences. Count each excluded movement once even with several reasons. Test 8,333 and 8,334 µs, a swap at equal totals, changed work at equal counts, known misses and unlocated misses with no invented ordinals.
  - `history_scroll_costs` shows signed elapsed, exclusive phase wall and main CPU deltas and separate worker overlap for every crossing alongside the same ordinals in the other order and controls. Always detail one-based 9, 10, 11 and 16, including exclusions. Check [zero-based index 9](https://github.com/harryy2510/openstorm/pull/234#issuecomment-7922335028) maps to 10, with 50,158 versus 4,127 µs and 47,768 versus 3,039 µs in rounds one and three. Keep original totals 12/7/2 against 0/0/5 separate from synthetic identities. Test opposite signs, control-sized differences and empty matches. No capture or phase attribution to the archive.

### T211 Compare #234 late paints on both revisions at ordinary bounds
- status: todo
- needs: T145, T210
- crates: scripts/perf/scroll-history (source adapter, integration and tests), .github/workflows/scroll-history.yml, scripts/agent/test.sh
- scope: Use T145's driver and T144's live adapter on one fresh GitHub-hosted arm64 Mac with A `df9f027718b485c93c29d0ac1b98a9cc6fae9b8c` and [B](https://github.com/harryy2510/openstorm/commit/6aee626b66c7c2a3287e8e515b1497bd649f103c) `6aee626b66c7c2a3287e8e515b1497bd649f103c`. Compare BA, AA, BB, AB once each, letters denoting candidate and baseline, with one A driver and T145's full launch sequence.
- done when: `history_scroll_sources` applies T145's reviewed opening and isolation guards to agent/T211-scroll-history, first attempt only. Verify B's parents A and `cc2cd84798092f4a44e1fcb37d3721dc854c19b9`, tree `ba04b718f1b5fa758035755340e6bed9484cecb4`, locked disposable builds and identical observation patches. Reuse T161's delivery records where applicable. Preflight both [actual delivery paths](https://github.com/harryy2510/openstorm/blob/df9f027718b485c93c29d0ac1b98a9cc6fae9b8c/crates/storm-editor/src/editor.rs#L1567-L1638) including retained versus accepted output and the prepared source through paint. Reject [the capped canvas](https://github.com/harryy2510/openstorm/blob/df9f027718b485c93c29d0ac1b98a9cc6fae9b8c/crates/storm-editor/src/editor.rs#L3021-L3045), replay or changed timers.
  - `history_scroll_join` drives fake launches through T183, T144 and T210 in agent-scripts. Require each journal's observed viewport, row work, preparation, delivery and paint from the same launch as its D14 samples and T95 slice. Reject switched or reused evidence, partial runs and wrong order even in controls. Link bounded sanitized records, hashes, patches, runner image and both full and matched counts even on failure where available. Stop without replacement or retry. Report inconclusive if the full count regression does not recur in both orders under unchanged D15, either order's three-round matched B minus A late count does not exceed both absolute same-build gaps on those ordinals or work is missing. Return repeated crossings and costs for mechanism review only. These rebuilt, instrumented sessions cannot establish historical cause.

### T66 M4 engineering and candidate gate
- status: todo
- needs: T47, T57, T65, T89, T94, T98, T100, T101, T106, T109, T117, T124, T125, T133, T155, T156, T157, T159, T163, T164, T174, T175, T176, T177, T178, T179, T180, T185, T186, T187, T188, T189, T190, T195, T196, T197, T198, T199, T200, T203, T205, T206, T207, T208
- crates: docs, .github/workflows
- scope: verify the exact main Nightly on the reference MacBook and record the v1 engineering checklist, candidate revision and download.
- done when: before accepting the candidate, link a fresh passing D15 comparison in HANDOFF with T125 on both the tested merge and the supplying main revision. Link T155 cancellation, T156 partial colors, T157 move history, T159 Find navigation, T163 comparison freshness and T164 lone-CR navigation on the candidate. Link T174 read cancellation, T175 project undo, T176 Debug reply freshness and T177 editor undo checks for that revision. Link T178 cancellation and recovery and T180 observer checks for that revision and the original T179 evidence table. Link T185 worker shutdown, T186 type request recovery and T187 Local History preview and limit checks for that candidate. Link T188 save link, T189 watcher and T190 Undo and close results for that same candidate SHA, CI run and attempt. Link T195 Debug resume, T196 atomic move history and T197 terminal exit results for that same candidate SHA, CI run and attempt. Link T198 open ordering, T199 navigation freshness and T200 Node stack navigation for that same candidate SHA, CI run and attempt. Link T201 through T205 results for that same candidate SHA, CI run and attempt. T203 does not clear the T200 block. Link T206 thread exit, T207 completion and T208 streaming checks for that same candidate SHA, CI run and attempt. Link T133 Find parity and the successful T115, T116, T119, T117, T122, T132 and T89 syntax and editor checks and paired macOS reports in HANDOFF. Match the SHA, CI run and attempt in T124 to the measured T84 manifest. Check individual Run and Debug test results in the linked logs, including launches that the workspace suite ignores. Link T90 archive, T94 packaged Problems and paired macOS evidence for the measured main revision. Link the T98 Mac Run checks, T103, T104 and T109 selection, isolation and shutdown tests, Linux real Debug UI and Chrome launches and macOS mapped Node launch for that revision. Link T106's extracted ZIP launch and teardown from the same main CI run. Link T100's passing private Actions report for that exact Nightly with both empty-window focus flags true and CPU below 0.5% over 60 s. Confirm it includes all T88 behavior via T115 through T117 and T119, T89 through T94, T97, T98 and T102 through T104 and T106 through T109, including T105's full behavior via T109, and passes CI and Nightly. The exact published Apple silicon package passes the checksum and archive checks, the reference budgets pass and HANDOFF lists the remaining owner validation and signing steps.

### T67 M4 owner daily-use gate
- status: todo
- needs: T66
- crates: docs
- scope: track two weeks of daily use without returning to WebStorm and capture any regressions as follow-up tasks.
- done when: the owner confirms the candidate revision and the two-week workday results, and HANDOFF records that evidence.

### T75 Native workspace navigation and tool controls
- status: done
- needs: T6, T18, T25, T37, T64
- crates: storm-app, .github/workflows, scripts/agent
- scope: distinguish the project tree, active editor and tabs in both themes. Show file types, folder state and project-relative breadcrumbs. Give direct access to search, tool windows and file format without scanning the document during paint.
- done when: pointer tests open search, preserve a dirty background tab on cancel, toggle the project tree and switch tools. Test breadcrumb context and file format. Keep the 50,000-entry tree virtualized and capture the native app in both themes in CI.

### M4 Choose one Run source before file lookup

D31 settles [T209's collisions](https://github.com/harryy2510/openstorm/blob/b005ed4aeedc10fc1430163594027b07af8a510f/docs/run-frame-collisions.md) from [Linux attempt 1](https://github.com/harryy2510/openstorm/actions/runs/50883920436/job/157062400257#step:17:1). Start T212 and T213 independently once T209 is done on main. T214 checks their combined decisions against T202. Use separate test-only modules in storm-run, one ready PR each under about 800 changed lines. No edits to T209's evidence or T210's scroll work. For each task link the named Actions results on Linux and macOS, exact head, tested merge, supplying main, run, attempt and ordinary paired Mac report. Show each regression against the prior behavior and passing through the new helpers.

Keep [T201 on #237](https://github.com/harryy2510/openstorm/pull/237#issuecomment-7922063156) and [T200 on #229](https://github.com/harryy2510/openstorm/pull/229#issuecomment-7919265020) blocked. Preserve both open PRs, branches, worktrees, tests and findings. No fifth attempt or credit toward either block. T203 alone owns production wiring and mounted clicks after T201, T202 and T204 are done on main. Keep every T203 requirement including #229's real child, decoys, canonical tab, exact caret and no jump on rejection. T66 still requires T200 and T203. Keep the existing T66 and T67 gates, D14, D15, workloads, controls and reference budgets unchanged.

### T212 Select the location wrapper after a grouped function name
- status: blocked
- reason: [#248](https://github.com/harryy2510/openstorm/pull/248#issuecomment-7926498399) reached four fix rounds. [Review](https://github.com/harryy2510/openstorm/pull/248#issuecomment-7926462525) found that the slash in `render(preview/v2).draw` stops the scan before the location wrapper. The selector rejects the complete HTTPS frame and treats the unclosed one as bare. T214 still requires T212.
- needs: T54, T98, T209
- crates: storm-run (session.rs test declaration, session/wrapper.rs and unit tests)
- scope: Given the body after the frame marker and before the coordinate suffix, plus whether one final wrapper close followed the coordinates, select a borrowed source for a named call, indicate bare input or reject malformed syntax. Skip complete name groups including nested groups, aliases and attached member names before the location, then keep the source verbatim without balancing its filename or trying another split.
- done when: `run_wrapper_choice` covers [both findings](https://github.com/harryy2510/openstorm/pull/237#issuecomment-7922017166). For `render (preview/v2).draw (a)b.mjs` with the final close, require exactly `a)b.mjs`. For the same name with `https://example.org/start.mjs`, reject a missing close and return the whole URL with a close. Repeat with changed names, nested slash groups, multiple groups, a different member and an async prefix. A slash inside a name group cannot establish a path. Prefer the later wrapper when the preceding balanced group continues directly into a dotted member and then a wrapper. Once a path starts, later space-open sequences belong to that path.
  - `run_wrapper_literals` keeps `my (first) (second (copy)).mjs`, `src/a) (copy).mjs`, `(copy)/a)b.mjs`, `file:///project/a)b (copy).mjs` and `src/a (b.mjs` intact in named and anonymous frames. A group within a path or a filename suffix cannot become the wrapper. Check either literal parenthesis alone, doubled opens at the wrapper boundary, empty names, missing separators and extra closes. Count linear byte visits on 4,096-byte inputs with repeated groups, including malformed endings. No recursion, URL parsing or I/O.

### T213 Distinguish frame markers from literal async paths
- status: done
- needs: T54, T98, T209
- crates: storm-run (lib.rs test declaration, frame_fields.rs and unit tests)
- scope: Split the final coordinate pair once, retaining a borrowed body, frame flag and final-close flag for T212. Provide the bare-frame rule separately so T214 can check for a named wrapper before consuming one async marker.
- done when: `run_frame_fields` checks indentation, trailing whitespace, both flags and (1, 8) at 2:9. Preserve the name in `at async (file:///project/main.mjs:2:9)` for wrapper selection. For bare frames strip exactly one `async ` after `at ` from the file and HTTPS cases, `async async main.mjs` and `async (copy)/main.mjs`. Without `at ` preserve the entire source including leading spaces, async, parentheses, Unicode, percent signs and colons.
  - `run_frame_suffix` rejects missing or empty fields, signs, zero, nondecimal digits and overflow independently on both axes, a second wrapper close and Promise index output. Check the largest valid pair, an empty bare source after stripping and a 4,096-byte line with thousands of colons. Require checked zero-based conversion, original slices, bounded linear work and no lookup.

### T214 Check the selected Run source against competing project files
- status: todo
- needs: T212, T213, T202
- crates: storm-run (session.rs test declaration, session/frame.rs and unit tests)
- scope: Compose T213 and T212 behind the [test-only parse interface](https://github.com/harryy2510/openstorm/blob/3fb21ff92bfbc25a59fc0654e77e112cc8e15ca3/crates/storm-run/src/session/frame.rs#L1-L28). Exercise the selected slice and flag directly with T202 in tests, leaving SourceLocation::resolve and RunPanel untouched.
- done when: Retain every #237 `run_frame_syntax` and `run_frame_bounds` assertion and add both exact review lines. Require the selected filename, true and (1, 8), None for the missing close and the complete named HTTPS source before rejection. Check named async calls and the function named async across the same matrix. Retain all T202 controls.
  - `run_competing_sources` plants both T209 filenames in a nested cwd. Require only canonical `a)b.mjs` at (1, 8), then remove it while leaving the longer file and require no result. Test complete and incomplete HTTPS with decoys for the full body, wrong split and URL. Count zero resolver calls on syntax failure and exactly one on a selected source, even on rejection.
  - `run_competing_async` plants [both literal async-prefixed decoys](https://github.com/harryy2510/openstorm/pull/229#issuecomment-7919222735) alongside a real module under a project with spaces. Require the canonical module at (1, 8) for the frame file URL, None for framed HTTPS and each decoy's own canonical file without `at `. Repeat with a missing module and an escaping symlink, without fallback. Keep T203's separate end-to-end checks pending.

### M4 Debug breakpoint recovery and Run frame evidence

Start both independently on main. One PR each under about 800 changed lines. Link named Actions results, head, tested merge, supplying main, run and attempt. Keep the ordinary paired Mac report, D14, D15, reference budgets and T66 and T67 gates intact. Retain T215's candidate results with T59's real launches for T66. T216 supplies evidence only.

### T215 Recover rejected Debug breakpoint updates on the next gutter edit
- status: done
- needs: T59, T176, T195, T206
- crates: storm-debug (client.rs, client/tests and mock_adapter.py)
- scope: [Each gutter edit sends the full selection](https://github.com/harryy2510/openstorm/blob/8e46f7e158a70494e998c2ade8c730118b6d987f/crates/storm-app/src/debug_panel.rs#L680-L701). [The client records changes before the reply](https://github.com/harryy2510/openstorm/blob/8e46f7e158a70494e998c2ade8c730118b6d987f/crates/storm-debug/src/client.rs#L471-L504) and [advances even on failure](https://github.com/harryy2510/openstorm/blob/8e46f7e158a70494e998c2ade8c730118b6d987f/crates/storm-debug/src/client.rs#L530-L570), so editing B can leave A silently out of sync. Track acknowledged [DAP source replacements](https://microsoft.github.io/debug-adapter-protocol/specification#Requests_SetBreakpoints) per target and distinguish request failure from a successful response with unverified breakpoints.
- done when: In `debug_breakpoint_recovery`, have the controlled adapter reject adding A and separately reject clearing a previously accepted A. Keep its old state, show the error once and observe no automatic resend. Toggle B through a new full selection. Require the exact A replacement (empty array for removal) and B on the wire and the final adapter state. A successful unverified A must not be sent again on B's edit.
  - `debug_breakpoint_progress` holds A's reply across newer selections. Apply only the latest desired lines after it settles, including a change back to the acknowledged set. A persistent rejection cannot starve B, loop, stall configurationDone or strand a queued step. Check one outstanding replacement per target, independent child and root results, bounded source and line state under repeated churn, both request maps drained and clean disconnect. Keep T195 and T206 and real Node, Chrome and packaged launches passing.

### T216 Compare receiver-generated Run names with the actual Node stack line
- status: done
- needs: T209
- crates: storm-run (tests/frame-collisions.mjs only), docs (run-frame-collisions.md)
- scope: [T209 calls a renamed function without a receiver](https://github.com/harryy2510/openstorm/blob/8e46f7e158a70494e998c2ade8c730118b6d987f/crates/storm-run/tests/frame-collisions.mjs#L32-L38). Use the existing Linux Node 24.24.0 step to establish whether [V8's receiver, method and alias formatting](https://v8.dev/docs/stack-trace-api#appendix-stack-trace-format) produces [#248's attached group](https://github.com/harryy2510/openstorm/pull/248#issuecomment-7926462525) without putting the entire display name in the function.
- done when: `run_receiver_group` calls a real method named draw on an instance whose constructor name is `render(preview/v2)`. Assert the separate type, function, method, non-top-level flag, script name and 2:9 coordinates. Require `render(preview/v2).draw` with the exact wrapped HTTPS source and separately `a)b.mjs`. For each, compare the actual default Error.stack frame from a second identical call byte for byte with the indented at marker and the first CallSite's rendering. Restore the stack hook between captures.
  - `run_receiver_alias` changes the property to `draw[0]` while keeping the function named draw. Assert the changed method field and literal `[as draw[0]]` in the default line. Contrast the exact anonymous missing-close HTTPS spelling from #248 at 2:9 with the complete unaliased line, differing only by the final close. Record fields, bytes, Node and V8 versions and the retained selection expectations for the DM. No mocked frames, URL access, parser or policy changes. Keep both T209 tests and D31. Preserve #248, #237 and #229, their branches, worktrees, tests and blocks. No fifth round. T214 still needs T212, T213 and T202. T203 retains all prerequisites and mounted clicks.

### M4 Run name groups and Debug console bursts

Start T217 and T218 independently. Each gets one ready PR under about 800 changed lines. Link named Linux and macOS Actions results, head, tested merge, supplying main, run, attempt and ordinary paired Mac report. Preserve all review, D14, D15, workload and reference gates. Retain T218 results alongside T59's launches on the T66 candidate. T67 still requires T66 and two weeks of owner use.

### T217 Recognize balanced groups in a proposed Run receiver name
- status: done
- status: blocked
- needs: T209, T213
- crates: storm-run (lib.rs test declaration and name_groups.rs only)
- scope: [Node printed an attached group and a bracketed alias](https://github.com/harryy2510/openstorm/actions/runs/50908084944/job/157145644953#step:17:1) on [#251](https://github.com/harryy2510/openstorm/tree/b3d896b5e6f7b4f4955352eb268c7f06114b2f64). Given only a proposed name prefix ending before a possible space-open separator, report byte ranges of complete outer groups with a following nonempty dotted member or complete [V8 alias](https://github.com/nodejs/node/blob/v24.24.0/deps/v8/src/objects/call-site-info.cc#L824-L849), so a future D31 selector can distinguish slashes inside those groups from path separators.
- done when: `run_name_group_spans` uses T213 bodies and independently supplied prefix lengths for the four [receiver lines](https://github.com/harryy2510/openstorm/blob/b3d896b5e6f7b4f4955352eb268c7f06114b2f64/docs/run-frame-collisions.md#receiver-and-alias-controls-for-248). Require exactly `(preview/v2)` at the original byte offsets in each, identical with or without the final close. Check a spaced group, `async rénder(one(two/v2)).paint`, multiple groups with dotted members and `render (./preview/v2) [as draw[0]]`. Assert all outer ranges in order, excluding members and aliases.
  - `run_name_group_literals` returns no ranges for `src/render(preview/v2).draw`, `file:///project/a(copy).mjs`, `(copy)/a)b.mjs`, `my (first) (second (copy)).mjs`, lone dots, ordinary `[draft]`, unfinished groups and incomplete aliases. Require a name stem before the first group. A slash outside groups or a preceding group without a member or alias ends the candidate scan. `run_name_group_bounds` counts linear byte visits with constant auxiliary space apart from results on 4,096-byte repeated, deeply nested and truncated inputs. No recursion or repeated prefix scans.
  - Keep this test-only. No wrapper search, source choice, final wrapper close validation, lookup or production wiring. Leave [#248](https://github.com/harryy2510/openstorm/pull/248#issuecomment-7926498399), #237 and #229 open and blocked with branches, worktrees, findings and tests intact. No fifth round. T214 still needs T212, T213 and T202. T203 still needs T201, T202 and T204 and owns mounted clicks. T66 still requires T200 and T203.

### T218 Keep the newest Debug console lines across output bursts
- status: done
- needs: T59, T176, T195, T206
- crates: storm-debug (client.rs Publish::console, module declaration and a separate client/console.rs with tests)
- scope: [The first 100 rows](https://github.com/harryy2510/openstorm/blob/c17f344f5eddb8a51e184f96bad6cd8ed99eec38/crates/storm-debug/src/client.rs#L271-L279) can hide a final diagnostic in one [DAP OutputEvent](https://raw.githubusercontent.com/microsoft/debug-adapter-protocol/main/debugAdapterProtocol.json). Prepare at most the newest 1,000 shortened lines on the worker before locking, then evict the oldest excess and append in order in one update, preserving event-local line semantics and inspection limits.
- done when: `debug_console_batches` drives [Client::event](https://github.com/harryy2510/openstorm/blob/c17f344f5eddb8a51e184f96bad6cd8ed99eec38/crates/storm-debug/src/client.rs#L586-L591) with 101, 1,000 and 1,501 numbered lines ending in a distinct error. Compare one event, uneven whole-line batches and one line per event against the exact expected suffix. Include LF, CRLF, interior empty lines, a terminal newline and a final unterminated line. Show the lost diagnostic on main in Actions.
  - `debug_console_eviction` prefills the ring, crosses capacity by one and then replaces it with a much larger burst. Check every retained row, duplicate lines, subsequent small appends and valid prefixes up to 1,024 bytes with multibyte characters ending at and straddling the cut. Count at most 1,000 rows materialized per burst even with a huge discarded prefix. Keep splitting, truncation and row allocation outside the state lock.
  - `debug_console_events` checks stdout, stderr, console, missing and unknown categories, one revision and notification per visible event with the channel drained between events, and unchanged rows, revision and empty channel for telemetry. Preserve coalescing with a pending notification. Keep #252's breakpoint logic, test registration and mock peer untouched. Retain real Node, Chrome and packaged launches.

### M4 Protect edits across windows

Start T231 and T232 independently. Keep each PR under about 800 changed lines. Use mounted GPUI windows and controlled event delivery. Link the failing behavior and correction in Actions, exact head, tested merge, supplying main, run, attempt, Linux and macOS results and ordinary paired Mac report. Preserve all blockers, D15 and the existing candidate and owner gates.

### T231 Prevent Quit from saving two dirty owners over the same file
- status: done
- needs: T17, T190
- crates: storm-app (lib.rs Quit handling and close_tests.rs)
- scope: [Open](https://github.com/harryy2510/openstorm/blob/6cd0d068d0d03e655aef83d7948a8255fde46a35/crates/storm-app/src/lib.rs#L500-L525) [reuses folders only](https://github.com/harryy2510/openstorm/blob/6cd0d068d0d03e655aef83d7948a8255fde46a35/crates/storm-app/src/lib.rs#L563-L576), so [Quit then Save](https://github.com/harryy2510/openstorm/blob/6cd0d068d0d03e655aef83d7948a8255fde46a35/crates/storm-app/src/lib.rs#L360-L373) can launch two [writes to one path](https://github.com/harryy2510/openstorm/blob/6cd0d068d0d03e655aef83d7948a8255fde46a35/crates/storm-app/src/lib.rs#L1269-L1277) and [accept both by owner](https://github.com/harryy2510/openstorm/blob/6cd0d068d0d03e655aef83d7948a8255fde46a35/crates/storm-app/src/lib.rs#L297-L307) even though the [last rename wins](https://github.com/harryy2510/openstorm/blob/6cd0d068d0d03e655aef83d7948a8255fde46a35/crates/storm-buffer/src/lib.rs#L165-L175). Protect [daily editing across windows](https://github.com/harryy2510/openstorm/blob/6cd0d068d0d03e655aef83d7948a8255fde46a35/SPEC.md#L147-L152) by detecting distinct unsaved owners of the same absolute path before dispatching any Quit saves, identifying the conflict to the user and leaving the request retired.
- done when: Mounted `quit_duplicate_path` opens one file twice, makes different unsaved edits, chooses Save on Quit and holds watcher delivery. Require no writes or quit, a visible error naming the path, both edits and undo histories intact and an unrelated dirty file untouched. Repeat with a project tab and a standalone window, reversed window order and a 5 MiB line. Use path and owner identity without scanning text or doing foreground IO.
  - `quit_distinct_owners` resolves the conflict by explicitly discarding one copy, then issues a fresh Quit and saves. Verify exact disk bytes, one write for a shared split owner and one each for equal basenames in distinct folders. Hold completions out of order and require exactly one quit after the last success. Keep D30 cancellation, failed writes, queued input and ordinary Save behavior.

### T232 Keep Move File previews valid during unrelated project writes
- status: done
- needs: T17, T40, T65, T157, T196
- crates: storm-app (lib.rs MainWindow::apply_changes, refactor.rs and its tests)
- scope: The [shared watcher](https://github.com/harryy2510/openstorm/blob/6cd0d068d0d03e655aef83d7948a8255fde46a35/SPEC.md#L109-L114) [broadcasts to every window](https://github.com/harryy2510/openstorm/blob/6cd0d068d0d03e655aef83d7948a8255fde46a35/crates/storm-app/src/lib.rs#L474-L480) and [any nonempty batch](https://github.com/harryy2510/openstorm/blob/6cd0d068d0d03e655aef83d7948a8255fde46a35/crates/storm-app/src/lib.rs#L1431-L1436) advances [the refactor epoch](https://github.com/harryy2510/openstorm/blob/6cd0d068d0d03e655aef83d7948a8255fde46a35/crates/storm-app/src/refactor.rs#L373-L375), rejecting a different project's [pending](https://github.com/harryy2510/openstorm/blob/6cd0d068d0d03e655aef83d7948a8255fde46a35/crates/storm-app/src/refactor.rs#L754-L772) or [confirmed preview](https://github.com/harryy2510/openstorm/blob/6cd0d068d0d03e655aef83d7948a8255fde46a35/crates/storm-app/src/refactor.rs#L790-L805). Scope refactor invalidation to relevant paths while preserving [Move File import updates and one undo](https://github.com/harryy2510/openstorm/blob/6cd0d068d0d03e655aef83d7948a8255fde46a35/SPEC.md#L76), open source checks and all other watcher consumers.
- done when: Mounted `move_other_project_write` opens sibling roots app and app-old, holds an import preview in app and delivers app-old changes through crate::apply_changes before completion and separately after display. Require the exact preview, successful move, updated import in a dirty split and one undo restoring paths and unsaved text. Verify the other project's clean editor still reloads.
  - `move_own_project_write` mixes many unrelated events with one new importer inside the project, including a nested project root. At both boundaries require a fresh-preview message and no disk move or editor mutation. Rebuild and verify the new importer participates. Keep collision, stale source and Local History checks.

### M4 Type server startup and recovery without pipe closure

Start T220 and T221 independently. T220 owns demand and focus handling before the worker starts. T221 owns the two reuse checks inside the worker. Use separate mounted test modules and peers. Coordinate their declarations in language.rs. Keep each PR under about 800 changed lines. Link each regression on the old behavior and its passing correction in Linux and macOS Actions, exact head, tested merge, supplying main, run, attempt and ordinary paired Mac report. Use controlled barriers, the test clock and bounded helper cleanup. Keep T65's five-project checks and retain both results with T185 and T186 on the T66 candidate. Preserve all blockers, D14, D15, workloads, reference budgets and T67.

### T220 Start TypeScript on the first type request
- status: done
- needs: T36, T42, T65, T186
- crates: storm-app (language.rs demand and focus paths, mounted tests and controlled peer)
- scope: [Tab activation and text changes](https://github.com/harryy2510/openstorm/blob/0a5be550db2d3a8e490009fa9955dc93dbd950d1/crates/storm-app/src/lib.rs#L937-L970) can [start a server from a snapshot alone](https://github.com/harryy2510/openstorm/blob/0a5be550db2d3a8e490009fa9955dc93dbd950d1/crates/storm-app/src/language.rs#L283-L324), even if the tab closes before [Problems requests diagnostics](https://github.com/harryy2510/openstorm/blob/0a5be550db2d3a8e490009fa9955dc93dbd950d1/crates/storm-app/src/problems.rs#L298-L346). Defer first launch until an eligible active type request, including automatic diagnostics, while preserving live sync and restart on focus for previously started projects.
- done when: Mounted `language_lazy_open` opens a TS tab beside a text tab, edits, undoes and closes the TS tab before the 300 ms debounce. Drain past the deadline and require zero launches. Repeat with blur and refocus before demand. Keep a 512 KiB plus one byte TS file open past debounce with no launch, then request hover and check the actual answer. Reject a file over 2 MiB.
  - `language_first_demand` lets automatic diagnostics run on a small file and separately requests hover before debounce. Require a single initialization, one didOpen per eligible owner with latest unsaved Unicode text across splits, no closed files, correct response and subsequent didChange on the same child. Keep Problems markers and native lint. Check another edit can complete while initialization is held.
  - `language_focus_demand` exercises real activation callbacks with a controlled server. Refocus at 299 seconds and keep the PID. After a fresh 300 seconds inactive, require shutdown, exit and reaping, then one restart on focus with current documents and no new edit. Repeat with memory pressure before expiry, preserving the focused project. Retain T186 restart, failure and queue controls.

### T221 Recover a type server that exits while both pipes stay open
- status: done
- needs: T65, T185, T186
- crates: storm-lsp (project.rs and tests), storm-app (language.rs worker reuse checks, mounted tests and controlled peer)
- scope: [is_closed](https://github.com/harryy2510/openstorm/blob/0a5be550db2d3a8e490009fa9955dc93dbd950d1/crates/storm-lsp/src/project.rs#L146-L155) only sees transport failure. Check the [direct child's exit](https://doc.rust-lang.org/std/process/struct.Child.html#method.try_wait) on the [project worker](https://github.com/harryy2510/openstorm/blob/0a5be550db2d3a8e490009fa9955dc93dbd950d1/crates/storm-app/src/language.rs#L307-L359) before reuse and dispatch so an inherited stdin reader and stdout writer cannot keep routing fresh requests to a dead server.
- done when: Mounted `language_exit_held_pipes` completes a hover and parks the session, then exits the direct child with a silent descendant retaining both peers. Establish exit independently without reaping it in the test or closing either peer. The next hover on unchanged unsaved text must succeed on one fresh child before releasing the holder, without first timing out, editing or refocusing. Check the old child reaped before replacement, T185 worker cleanup, exact UTF-16 position, both dirty files opened once and no duplicate from a split.
  - `language_exit_before_dispatch` establishes exit after reuse begins but before the final dispatch check. Recover only unsent current requests. Check an obsolete request after an edit or close, no replay of an already dispatched hover, no launch while suspended and no retry loop on failed startup. A live child returning a request error keeps its PID. Preserve T186 normal EOF, bounded queues and backpressure, T185 held-pipe shutdown and pinned TypeScript 7 [shutdown then exit](https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#shutdown). No foreground process checks, waits or idle polling.

### M4 Debug watch freshness

Start T219 independently of T217 and T218. Keep T218's console code and tests separate. Use one ready PR under about 800 changed lines. Link named Linux and macOS Actions results, head, tested merge, supplying main, run, attempt and ordinary paired Mac report. Retain the watch checks alongside T59 on the T66 candidate. Preserve all blockers, D14, D15, reference budgets and T67's two weeks of owner use.

### T219 Keep old results off a re-added Debug watch
- status: done
- needs: T59, T176, T195, T206
- crates: storm-app (debug_panel.rs and mounted tests), storm-debug (client.rs watch settings, state, controlled adapter and tests)
- scope: [The panel matches cached results by expression](https://github.com/harryy2510/openstorm/blob/4287d542b2eb823bdcbfd6799e6655dc3137d708/crates/storm-app/src/debug_panel.rs#L309-L334), so removing and re-adding x can show its old value or error before the worker [drains the latest selection](https://github.com/harryy2510/openstorm/blob/4287d542b2eb823bdcbfd6799e6655dc3137d708/crates/storm-debug/src/client.rs#L435-L460). Identify the accepted watch selection before [settings coalesce](https://github.com/harryy2510/openstorm/blob/4287d542b2eb823bdcbfd6799e6655dc3137d708/crates/storm-debug/src/client.rs#L224-L226) and carry that identity through evaluation and panel refresh alongside the session and pause.
- done when: Mounted `debug_watch_readd` shows x with a value and separately an error. Hold the worker before settings drain, remove x through the rendered control and add x back in the same pause, restoring the identical list. Check the actual row text immediately and after a queued old snapshot refresh. Require x alone until its new reply, then the exact new text. Show the stale row on main and the fix in Actions.
  - `debug_watch_coalescing` exercises DebugSession::send and the worker with barriers. Deliver old successes and rejections between submission and drain and again after replacement, including a new pause reusing thread and frame IDs. No obsolete result may reach the row or console. Require only the final coalesced selection to launch, both request maps to drain and clean Stop with pending requests. Preserve T176, T195 and T206.
  - `debug_watch_progress` holds the first evaluation while later ones succeed and fail in reverse order. Check [DAP request_seq](https://raw.githubusercontent.com/microsoft/debug-adapter-protocol/main/debugAdapterProtocol.json), command and session, one request per selected expression and incremental panel text in user order with the first row pending. A duplicate add keeps the current result without another request. Exercise 16 watches, refusal of a seventeenth and the 1,024-byte UTF-8 limits on input and displayed values and errors. Retain real Node, Chrome and packaged Debug launches.

### M4 Debug commands across consecutive stops

Start T240 independently of the Git, search, memory pressure and performance work. Keep one ready PR under about 800 changed lines. Link the regression and correction in Actions, Linux and macOS results, head, tested merge, supplying main, run, attempt and ordinary paired Mac report. Retain the checks alongside T59 on the T66 candidate. Preserve all blockers, D14, D15, reference budgets and T67.

### T240 Keep Continue and Step on the pause the user saw
- status: todo
- needs: T59, T195, T206, T215, T219
- crates: storm-app (debug_panel.rs and mounted tests), storm-debug (client.rs, controlled adapter and tests)
- scope: [The panel checks its cached pause](https://github.com/harryy2510/openstorm/blob/b3bb9c766fef33e8c51b3527cf76550fe072daef/crates/storm-app/src/debug_panel.rs#L243-L263), but [the worker assigns the revision at dequeue](https://github.com/harryy2510/openstorm/blob/b3bb9c766fef33e8c51b3527cf76550fe072daef/crates/storm-debug/src/client.rs#L472-L483) and [sends to the latest thread](https://github.com/harryy2510/openstorm/blob/b3bb9c766fef33e8c51b3527cf76550fe072daef/crates/storm-debug/src/client.rs#L942-L955). Carry the originating session and pause from the panel through the bounded queue and breakpoint wait, discarding obsolete commands before any DAP request.
- done when: Mounted `debug_step_snapshot` shows pause A. Let the worker publish B while holding the panel refresh, then dispatch F8 and separately click the rendered Continue control. Show the unwanted request to B on main in Actions. On the candidate require no resume or step on the wire, then refresh and verify B's frames, variables and watches. Repeat the action and require exactly one correct request for B.
  - `debug_step_queue` uses barriers around the real worker receive and command queue. Submit each of Continue, Step Over, Step Into and Step Out during A before the worker processes a [new stop](https://github.com/microsoft/vscode-js-debug/blob/2509223932b4728cba8e46a0934ef6b48302b45c/src/adapter/threads.ts#L1982-L2007) ahead of dequeue. Cover a [sibling target](https://github.com/microsoft/vscode-js-debug/blob/2509223932b4728cba8e46a0934ef6b48302b45c/src/flatSessionLauncher.ts#L74-L90) and a later pause reusing session, thread and frame IDs. Check the adapter transcript through a fresh command, with no stale request to any target and exactly the expected command, session and thread for the fresh action.
  - `debug_step_backlog` holds a breakpoint replacement with one step waiting and more queued. Fill the 16 slots and check Busy. Replace A before releasing the reply and require all old steps discarded, a fresh step delivered once and both request maps drained. With A unchanged, watch and console updates must still allow the waiting step after acceptance or rejection. Check Stop with the queue full and retain T195, T206, T215, T219 and real Node, Chrome and packaged launches.

### M4 File events across a project switch

Start T222 and T223 in parallel. Keep each PR under about 800 changed lines. Use mounted windows, controlled watcher batches and real activation changes. Check the inactive project starts no indexing work until focus and the other project stays unchanged. Link the regression and correction in Actions, Linux and macOS results, head, tested merge, supplying main, run, attempt and ordinary paired Mac report. Include the five-project report where triggered. Retain both checks on the T66 candidate alongside T45 and T65. Preserve all blockers, D14, D15, reference budgets and T67.

### T222 Refresh project search when ignore rules change
- status: todo
- needs: T17, T20, T22, T45, T65
- crates: storm-app (search_picker.rs and its tests)
- scope: [Search drops modifications](https://github.com/harryy2510/openstorm/blob/aa757b1ca2f66ed7c75e504c4bae9641c883dc1f/crates/storm-app/src/search_picker.rs#L200-L222) and [ordinary file insertion or removal](https://github.com/harryy2510/openstorm/blob/aa757b1ca2f66ed7c75e504c4bae9641c883dc1f/crates/storm-search/src/index.rs#L133-L171) misses unchanged descendants affected by a rule. Invalidate the affected project's file list on in-root .gitignore and .ignore changes and use the existing cancellable worker to restore [scan semantics](https://docs.rs/ignore/latest/ignore/struct.WalkBuilder.html#ignore-rules) when active.
- done when: `search_deferred_ignore` creates, edits and removes each rule file in separate inactive intervals without descendant events. On each return compare every sorted Find input with a fresh scan and check exact Go to File targets for affected and unaffected files. Cover [nested rules and negation](https://git-scm.com/docs/gitignore), dotfiles, Unicode paths and default exclusions. Repeat an edit while focused with the picker open.
  - `search_ignore_in_flight` holds an earlier result through a rule change and verifies it cannot replace the new list. Exercise repeated changes across blur, pressure before focus and an event overflow past 8,192 in bounded batches. Require the final scan's paths, no lost additions or removals and no rebuild for an ordinary content edit or unrelated root. Retain interrupted directory recovery and completed-index pressure checks.

### T223 Keep ignored sources out of Oxc after deferred writes
- status: done
- needs: T17, T35, T45, T65
- crates: storm-analysis (project.rs and project index tests), storm-app (analysis_index.rs and its tests)
- scope: [Later batches replace a queued create](https://github.com/harryy2510/openstorm/blob/aa757b1ca2f66ed7c75e504c4bae9641c883dc1f/crates/storm-app/src/analysis_index.rs#L89-L110). For an unknown modified source, [check membership before loading](https://github.com/harryy2510/openstorm/blob/aa757b1ca2f66ed7c75e504c4bae9641c883dc1f/crates/storm-analysis/src/project.rs#L190-L232) against the [same rules as initial indexing](https://github.com/harryy2510/openstorm/blob/aa757b1ca2f66ed7c75e504c4bae9641c883dc1f/crates/storm-analysis/src/project.rs#L372-L392), keeping known-file saves incremental.
- done when: `analysis_deferred_ignore` starts with an indexed project and an ignored directory. While inactive deliver Created then Modified for a new ignored TS file in distinct batches with no other topology event. After focus require no facts or exported symbol for that path. Repeat with an allowed Unicode path and require only its final declaration. Compare both outcomes with clean builds, including after pressure.
  - `analysis_unknown_modified` supplies Modified alone and [coalesced remove then create](https://github.com/harryy2510/openstorm/blob/aa757b1ca2f66ed7c75e504c4bae9641c883dc1f/crates/storm-workspace/src/watch.rs#L117-L140). Cover nested .ignore and .gitignore, a newly allowed file, excluded trees and cancellation without partial publication. Check unchanged facts and revision for ignored-only writes, current import resolution for the added source and no full walk on a known source edit. Retain T35 dependent invalidation and the paired cold and saved-file measurements.

### M4 Memory pressure during ordinary typing

[On #268](https://github.com/harryy2510/openstorm/pull/268#issuecomment-7936014598), pooled Type p50 rose from 2.374 to 2.950 ms. All six ordinary logs were empty. [Editor focus at paint](https://github.com/harryy2510/openstorm/blob/0406b0578e9525bac66c46853edd437bad225482/crates/storm-app/src/perf/typing.rs#L86-L99) cannot establish window activation between paints. The [eight later controls](https://github.com/harryy2510/openstorm/actions/runs/50961369684/artifacts/17507598276) used a separate executable. T233 observes future ordinary sessions only. No new launches, retries or repeat of T173. Keep #265, #268 and #269 unresolved and all existing gates intact.

### T233 Report pressure handling in each ordinary Type log
- status: todo
- needs: T65, T95, T125
- crates: storm-app (perf.rs, project_runtime.rs, language.rs, analysis_index.rs, search_picker.rs and tests), .claude/skills/perf
- scope: For ordinary Type only, count [shared warning deliveries](https://github.com/harryy2510/openstorm/blob/0406b0578e9525bac66c46853edd437bad225482/crates/storm-app/src/project_runtime.rs#L46-L50), window activation changes and actual resource effects at existing callbacks. Read [driver progress](https://github.com/harryy2510/openstorm/blob/0406b0578e9525bac66c46853edd437bad225482/crates/storm-app/src/perf.rs#L413-L435) only on events and write one bounded numeric summary, including explicit zeros, to [T95 stderr](https://github.com/harryy2510/openstorm/blob/0406b0578e9525bac66c46853edd437bad225482/crates/storm-perf/src/editor_logs.rs#L56-L73) after timing and before end.
- done when: Mounted `type_pressure_effects` switches two GPUI windows and delivers the shared warning while active, inactive and refocused. Count one delivery per warning across windows. Separate the measured window's blur and return, eligible suspension calls, newly signalled stops, owned servers scheduled for shutdown, Oxc indexes taken and nonempty search indexes removed. Check against actual tokens, peer and index state. Repeat under held shutdown and on a lone file without resources. Exclude peer effects and grace expiry from pressure totals. Scheduling does not prove exit.
  - `type_pressure_bounds` distinguishes setup from the first attempt through final paint or miss, including events between keys, a synchronous final paint, a final miss and callbacks after completion. Check actual initial window activation and runtime active state, loss and recovery even with unchanged editor focus at both ends. Flag provisional paints with uncertain boundaries, other ambiguous observations or counter overflow explicitly. No attribution to individual samples. Require constant space, no text or paths, no extra work per key or paint, no polling, new subscriptions or timed IO.
  - `type_pressure_log` checks the exact quiet and busy summaries, isolation across sessions and silence for normal use, ToolType, Scroll and trace controls. Retain D26 truncation, T125 endpoints, stdout, samples, workloads, slowdown checks, D15 and reference budgets. In Actions link Linux and macOS results and all six ordinary T95 entries by revision, role, round, position and report slice with head, tested merge, supplying main, run and attempt. Treat absent, incomplete, duplicate, truncated or legacy evidence as unknown. Observed activity establishes neither cause nor recovery.

### M4 Returning to a project after memory pressure

Start T224, T225 and T226 independently in separate storm-app modules. Each gets one PR under about 800 changed lines. Use mounted windows, real activation callbacks and deterministic holds in Actions. Link the failing behavior and correction, Linux and macOS results, head, tested merge, supplying main, run, attempt and ordinary paired Mac report. Keep five-project results with T65 for T66. Preserve D14, D15, reference budgets, all blocks and T67.

### T224 Retire Find in Files hits when the project loses focus
- status: done
- needs: T31, T32, T65, T174, T175
- crates: storm-app (project_find.rs and its tests)
- scope: [Pause](https://github.com/harryy2510/openstorm/blob/329b6945edc15542b8b195c26b02a1e383865e65/crates/storm-app/src/project_find.rs#L621-L632) leaves rows and [confirmation targets](https://github.com/harryy2510/openstorm/blob/329b6945edc15542b8b195c26b02a1e383865e65/crates/storm-app/src/project_find.rs#L163-L174) live until [index recovery](https://github.com/harryy2510/openstorm/blob/329b6945edc15542b8b195c26b02a1e383865e65/crates/storm-app/src/search_picker.rs#L184-L189). Clear stale hits, count and picker items on blur while preserving the user's search and replacement fields.
- done when: `find_focus_rebuild` selects a hit in an unopened file, blurs, applies pressure and moves the match past Unicode text on a different line. Refocus before the rebuild returns. Require no old row, count or target and dispatch Enter while pending. The panel stays open with no tab or open request. After recovery require the exact fresh preview, count and Enter destination. Repeat with the only match removed.
  - `replace_focus_rebuild` blurs with a preview ready and separately with work outstanding. Hold the new inputs and deliver old work. Require no stale rows, plan or edits on Apply. Retain query, mask, options and replacement text. Check a fresh preview and one undo per changed file. Include a normal switch without pressure and keep disk bytes unchanged.

### T225 Recover interrupted Problems diagnostics on focus
- status: done
- needs: T42, T65, T93, T220, T221
- crates: storm-app (problems.rs, its tests and controlled peer)
- scope: A [failed diagnostic request](https://github.com/harryy2510/openstorm/blob/329b6945edc15542b8b195c26b02a1e383865e65/crates/storm-app/src/problems.rs#L384-L402) can leave a lint-only result [cached as current](https://github.com/harryy2510/openstorm/blob/329b6945edc15542b8b195c26b02a1e383865e65/crates/storm-app/src/problems.rs#L245-L260) while [resume](https://github.com/harryy2510/openstorm/blob/329b6945edc15542b8b195c26b02a1e383865e65/crates/storm-app/src/problems.rs#L315-L325) only drains pending paths. Recover an interrupted automatic check on return without requiring another edit.
- done when: `problems_focus_recovery` holds the first document diagnostic reply for a dirty split TS file, blurs and forces pressure before grace expires. Reap the first peer without that reply. Refocus after job completion and separately before its foreground delivery. Require no inactive restart, one fresh diagnostic request on the replacement for the exact unchanged text, one TypeScript row alongside the native lint finding, both panes' markers and navigation after emoji.
  - `problems_focus_guards` edits while away and separately closes or reopens the same path at equal version with different text. Only current eligible owners may publish. Verify no duplicate diagnostics or retry loop on repeated focus, persistent server failure or no configured server. Keep lint available, one job per project, the 48 pending and 512 KiB limits and T93 cancellation and teardown.

### T226 Suspend all background language sessions before evicting indexes
- status: done
- needs: T45, T65, T185, T220, T221
- crates: storm-app (project_runtime.rs and its tests)
- scope: The [warning loop](https://github.com/harryy2510/openstorm/blob/329b6945edc15542b8b195c26b02a1e383865e65/crates/storm-app/src/project_runtime.rs#L46-L50) can [evict both indexes](https://github.com/harryy2510/openstorm/blob/329b6945edc15542b8b195c26b02a1e383865e65/crates/storm-app/src/project_runtime.rs#L166-L173) before the next background window receives its stop request. Under SPEC Multi-project model, issue every eligible suspension first, then evict background indexes, keeping [shutdown and reaping asynchronous](https://github.com/harryy2510/openstorm/blob/329b6945edc15542b8b195c26b02a1e383865e65/crates/storm-app/src/language.rs#L153-L173).
- done when: `pressure_suspend_order` drives the shared warning with at least two indexed background projects with live servers, a focused project and an empty launcher. At the first actual eviction of either index check every background stop token and cancelled grace timer. Check both indexes leave every background project, the focused PID and indexes survive, and the launcher acquires no resources. Vary activation order and include an in-flight batch.
  - `pressure_repeat_focus` holds shutdown acknowledgement while a second warning arrives. Show foreground input still completes, no duplicate shutdown or inactive launch, then eventual reaping and one restart for the refocused project with current documents and rebuilt indexes. Retain the five-project PID checks and close during retirement. Use no foreground waits or polling.

### M4 Window work during the #265 scroll burst

[Run 50956758485](https://github.com/harryy2510/openstorm/actions/runs/50956758485/artifacts/17506260242) recorded 0/2/9 late paints on A and 2/32/3 on B. In round two 30 of B's late paints fell at movements 105 through 231. The [later controls](https://github.com/harryy2510/openstorm/pull/265#issuecomment-7935265705) used one build and a [capped pane](https://github.com/harryy2510/openstorm/blob/e8b7f3a63fdcfe99227eb01359555fe01d9cc3a2/crates/storm-editor/src/editor.rs#L3025-L3032). Neither archive times the window callbacks. T210 supplies the transition accounting. T211 targets #234 and waits through T145, T144 and T139 on blocked T142.

Start T227, T228 and T229 independently under scripts/perf/scroll-window. Use separate files and append each test command locally in scripts/agent/test.sh. Each PR stays under about 800 changed lines. Only T230 captures. Use disposable copies and completed helpers read-only. Keep #265, every blocker, D14, D15, reference budgets and T66/T67 unchanged.

### T227 Observe window work during a scroll movement
- status: todo
- needs: T110, T181
- crates: scripts/perf/scroll-window (window hooks and tests), scripts/agent/test.sh
- scope: Time the [editor observer and root notification](https://github.com/harryy2510/openstorm/blob/e8b7f3a63fdcfe99227eb01359555fe01d9cc3a2/crates/storm-app/src/lib.rs#L961-L1014) separately from actual MainWindow::render entry and return at lib.rs:1521. Observe watcher batch application at lib.rs:1431 and [Git completion](https://github.com/harryy2510/openstorm/blob/e8b7f3a63fdcfe99227eb01359555fe01d9cc3a2/crates/storm-app/src/git_panel.rs#L564-L605), including their notification sites.
- done when: `window_scroll_callbacks` mounts the clean single-file TS path on both T230 sources in preflight. Exercise real scroll notification, multiple requests coalescing into one render, an unrelated window, Git success and no repository, and an empty and a populated watcher batch. Distinguish notification calls, observer deliveries, renders and paints even when one is absent. Never force a draw in capture.
  - `window_scroll_spans` checks bounded records keyed by T183 ticket, window, movement and ordered event within dispatch, prepaint, paint or gap. Accept injected dispatch boundaries and a foreground thread CPU clock, supplied by T228 at integration. Keep source, nesting and both endpoints across ties and boundaries. Test a delayed render, nested notification, overflow and clock failure. Off keeps order without diagnostic clock reads. No foreground waits, file access or retained paths.

### T228 Follow ordinary Scroll dispatch through editor paint
- status: todo
- needs: T184, T192
- crates: scripts/perf/scroll-window (editor adapter and tests), scripts/agent/test.sh
- scope: Adapt T181/T182 and T184's natural highlight hooks to the two T230 sources without the old source transplant, viewport cap, reuse switch, replay or extra clamp notification. Bind editor notification, preparation and paint to the [original dispatch and elapsed sample](https://github.com/harryy2510/openstorm/blob/e8b7f3a63fdcfe99227eb01359555fe01d9cc3a2/crates/storm-app/src/perf.rs#L390-L410).
- done when: `window_scroll_frames` preflights both builds at two ordinary pane sizes. Verify actual host and canvas bounds, scale, line metrics, clipped text and gutter rows, layout and paint identities and the prepared colors consumed at paint. Move a natural highlight delivery across preparation with counts held equal. Retain requests, worker overlap, receipt, acceptance or rejection, follow-up, invalidation and pending work in steps and gaps. Reject cap activation, altered delay hook or a shifted paint endpoint.
  - `window_scroll_clocks` exercises both modes through the same executable with controlled clocks. Export T143 work identities, D14 elapsed ns and exclusive phase wall and foreground thread CPU ns per movement, including residual, and expose ordered boundaries for T227. Test tied stamps, middle and final misses, extra paints and separate unmoved clamp. Off preserves D14 and work with no added clock reads or invented CPU. Bound to visible work and T181 limits, freeze once and emit off-thread after timing.

### T229 Compare window costs at late and on-time positions
- status: todo
- needs: T210
- crates: scripts/perf/scroll-window (comparison and synthetic tests), scripts/agent/test.sh
- scope: Use [T210 transitions](https://github.com/harryy2510/openstorm/blob/6cd0d068d0d03e655aef83d7948a8255fde46a35/scripts/perf/scroll-history/history.py#L22-L36) and T143 matching on synthetic T230 sessions. Keep window activity as an observed difference, separate from editor work used to select matches.
- done when: `window_scroll_positions` checks BA, AA, BB, AB in each mode, letters denoting candidate then baseline. Within each round intersect equal editor work across both modes, orders and controls before looking at times. Show all counts and exclusions, matched transitions, misses and p99, signed B minus A and actual second minus first for controls. Detail one-based 105 through 231 including 137 and 158, 367, 695 and every other crossing alongside same-position on-time samples. Test round-two reversal, 8,333 and 8,334 microseconds, unlocated misses, equal counts with changed colors and zero matches.
  - `window_scroll_costs` joins T227 spans to T228 intervals by launch and sequence, splits at observed boundaries and charges each foreground interval once. Reconcile exclusive wall and CPU totals with dispatch through paint. Separate gaps, worker overlap and unexplained elapsed time. Use ordered synthetic records here and wire both producers in T230. Reject switched launches, double counting, impossible CPU and missing boundaries. Compare on against off elapsed without subtracting overhead. Reversed effects, probe-only spikes and same-build drift covering the excess are inconclusive.

### T230 Capture one paired window comparison for #265
- status: todo
- needs: T173, T183, T227, T228, T229
- crates: scripts/perf/scroll-window (driver integration and tests), .github/workflows/scroll-window.yml, scripts/agent/test.sh
- scope: Use one fresh GitHub-hosted arm64 Mac, one A driver and locked disposable builds of A `329b6945edc15542b8b195c26b02a1e383865e65` and [B](https://github.com/harryy2510/openstorm/commit/3d41c136b015f9bce4c714914f8bbb07be764096) `3d41c136b015f9bce4c714914f8bbb07be764096`. Verify B's parents A and `e8b7f3a63fdcfe99227eb01359555fe01d9cc3a2` and shared B/head tree `6acfc874d5bdcbc60e6c85e79d82884da659bf38`.
- done when: `window_scroll_opening` tests T173's independent GO before opening agent/T230-scroll-window, exact reviewed checkout, same-repo ready OWNER PR to main, opened attempt one only, pinned actions, contents read only, no credentials persisted, secrets or shared caches. Verify source, dependency, patch and executable hashes, identical hooks and named mounted passes before timing. Retain the first failure without retry.
  - `window_scroll_join` exercises fake children through T165 and T183. Run BA, AA, BB, AB once off then once on. Pass mode and unique private destination only to Scroll. Preserve preparation, warmups, alternating startup and open pairs, Type then Scroll per target with candidate first in rounds one and three and baseline first in two, project sessions and idle. Check 74 editor children, 12 T95 entries and six journals per invocation, first highlight on 10000.ts and 1,000 ten-line movements each. Reject swapped, missing or reused evidence, including equal executables. Bind actual PID, ticket, path, mode, input, role, log, raw samples and report slice. Publish bounded sanitized evidence, hashes, runner image, run and attempt even on failure where available.
  - Require the full D15 drop regression in both revision orders in both modes and repeated excess on matched work beyond both absolute same-build gaps, with the same measured path contributing in both traced orders. Compare summed three-round B minus A late counts and signed exclusive path costs on the common ordinals against corresponding AA and BB second minus first magnitudes. Otherwise report inconclusive. A repeat identifies a path for investigation only. Preserve the historical failure and require a causal finding, regression test and fresh ordinary D15 before accepting a fix.
### M4 Watcher delivery during ordinary Find in Files

[#273](https://github.com/harryy2510/openstorm/pull/273#issuecomment-7937524497) recorded no Git or index overlap in six searches. [#271](https://github.com/harryy2510/openstorm/pull/271#issuecomment-7937368238) recorded Git overlap in one. Neither measured delivered watcher batches. [Filtering Access still admits Any](https://github.com/harryy2510/openstorm/blob/1f1390cc43d82fd21c369582adbe9c17bc7c736b/crates/storm-workspace/src/watch.rs#L57-L71). These observations cannot establish a cause, recover missing per-visit timings or clear either failure.

Start T234 independently in one PR under about 800 changed lines. Keep T166's disposable driver, T227 through T230's Scroll work and T233's Type work separate. Preserve every blocker and dependency, D14, D15, all reference budgets, T66 and T67.

### T234 Measure watcher delivery and window work during Find
- status: done
- needs: T17, T29, T108, T113
- crates: storm-app (lib.rs watcher dispatch, perf/search.rs, perf/search modules and tests), .claude/skills/perf
- scope: For ordinary Find only, record [foreground batch delivery](https://github.com/harryy2510/openstorm/blob/1f1390cc43d82fd21c369582adbe9c17bc7c736b/crates/storm-app/src/lib.rs#L464-L480) and each actual MainWindow::apply_changes span against [T108's worker bracket](https://github.com/harryy2510/openstorm/blob/1f1390cc43d82fd21c369582adbe9c17bc7c736b/crates/storm-app/src/perf/search/worker.rs#L165-L190). Reuse the original query start and first callback reading to distinguish work before the hit from the cancellation tail.
- done when: Mounted `find_watch_delivery` feeds controlled batches through shared dispatch to two windows. Check one arrival per batch, its change count and separate real handler entries and returns, including an unrelated root, a removed window and 4,096 changes. Queued work alone counts neither delivery nor handling. Verify unchanged window effects and no observer output or clock reads in Picker or normal use.
  - `find_watch_intervals` injects clocks and checks worker-relative arrival and handler offsets, sizes, counts and union of handler wall time clipped separately to the worker and query through first hit. Cover work already active at entry, still active at exit, wholly outside, tied boundaries, sub-microsecond spans and tail-only work. Use [checked differences](https://doc.rust-lang.org/std/time/struct.Instant.html#method.checked_duration_since). Flag clipping and mark reversal, lost events and capacity overflow incomplete. Never wait for a handler to finish.
  - `find_watch_log` checks one bounded path-free stderr record after worker timing and before results, explicit observed zeros, incomplete evidence and a flood beyond the fixed cap. Preserve find_worker, find_stages, find_io, samples, injected delay and cancellation. No added per-file work, polling, scans, scheduling, timed logging or readiness changes. Document and link Linux and macOS Actions results and all six ordinary logs by role, round, sample, head, tested merge, supplying main, run and attempt. Check 2,501 searched, 114,494 bytes, no skips or streams. Missing, truncated or incomplete evidence is unknown. A zero covers foreground delivery only.

### M4 Git reads across a worktree change

Start T235 and T236 independently. A [nested worktree can lose its repository](https://github.com/harryy2510/openstorm/blob/f4975a3bf5cb34960631ea1c3cd27a9766e77f06/crates/storm-app/src/git_panel.rs#L924-L995) while its files stay open. T235 protects reads before status catches up. T236 retires results already computed when status changes. Keep [Git work off the UI thread and stale results off screen](https://github.com/harryy2510/openstorm/blob/f4975a3bf5cb34960631ea1c3cd27a9766e77f06/SPEC.md#L60-L62). Keep each PR under about 800 changed lines. Link the regression and correction in Actions, Linux and macOS results and ordinary paired Mac report by head, tested merge, supplying main, run and attempt. Retain both results on the T66 candidate. Preserve all blockers, prerequisites, D14, D15, reference budgets and T67.

### T235 Reject Git history and blame redirected to a parent worktree
- status: done
- needs: T48, T49, T52
- crates: storm-git, storm-app (git_panel.rs existing tests only)
- scope: [History](https://github.com/harryy2510/openstorm/blob/f4975a3bf5cb34960631ea1c3cd27a9766e77f06/crates/storm-git/src/history.rs#L145-L162), [blame](https://github.com/harryy2510/openstorm/blob/f4975a3bf5cb34960631ea1c3cd27a9766e77f06/crates/storm-git/src/history.rs#L49-L61) and [commit comparison](https://github.com/harryy2510/openstorm/blob/f4975a3bf5cb34960631ea1c3cd27a9766e77f06/crates/storm-git/src/diff.rs#L190-L204) reuse [upward discovery](https://github.com/harryy2510/openstorm/blob/f4975a3bf5cb34960631ea1c3cd27a9766e77f06/crates/storm-git/src/lib.rs#L178-L203) with a root already supplied by status. Require the opened worktree to match that root for these three reads, retaining existing call signatures, isolated configuration and driver removal.
- done when: Mounted `git_history_before_refresh` opens a tracked nested file, moves the nested Git metadata aside and holds watcher delivery with the nested status still loaded. Dispatch the panel's repository history, file history and blame actions separately. Give the parent a distinct HEAD and a matching relative file and line with a different author. Require an unavailable result each time with no parent commits or attribution. Check the original actions succeed before removal.
  - `git_read_parent` captures the nested root, a cursor with another page and a commit and parent also present in the enclosing repository. After metadata removal require errors for first and continued pages, blame and commit comparison using the old root. Prove the parent reads succeed explicitly with the expected values, including the shared objects.
  - `git_read_root` removes the only repository and checks rejection, then restores it and checks fresh reads. Verify full and scoped status still discover from a subdirectory, and reads from their returned root work for ordinary and detached linked worktrees. Keep cancellation, binary and size limits and the 5,000-commit traversal bound.

### T236 Retire Git history and blame when status changes worktrees
- status: done
- needs: T17, T50, T52
- crates: storm-app (git_panel.rs status handling, git_panel/history.rs and separate tests)
- scope: [Status refresh](https://github.com/harryy2510/openstorm/blob/f4975a3bf5cb34960631ea1c3cd27a9766e77f06/crates/storm-app/src/git_panel.rs#L543-L605) clears the return target but [keeps the comparison](https://github.com/harryy2510/openstorm/blob/f4975a3bf5cb34960631ea1c3cd27a9766e77f06/crates/storm-app/src/git_panel.rs#L718-L730), and [blame delivery](https://github.com/harryy2510/openstorm/blob/f4975a3bf5cb34960631ea1c3cd27a9766e77f06/crates/storm-app/src/git_panel/history.rs#L387-L419) checks only the editor, path, source and caret. On an accepted root change or loss, cancel old page, comparison and blame requests and return to current working tree status without stale actions or results.
- done when: Mounted `git_history_root` opens repository and file history in separate cases, selects a merge comparison and moves nested Git metadata aside. Drive a real refresh through a controlled watcher batch and test clock. With a matching relative path in the parent and separately with no repository, require current rows or absence notice, no old commits, cursor, selection, parent controls, columns or diff, and no work from stale More, Select or Next Parent actions. Reopen on the parent and verify the exact new history and comparison for the active file under its new relative path.
  - Mounted `git_history_late` holds completed page, comparison and blame results separately before foreground delivery across root change and loss. Keep the editor, absolute path, rope and caret fixed. Check cancellation, then release old successes and errors, including after returning to the original root with fresh requests pending. Require no stale rows, notice or prompt and no cleared replacement request. Check fresh results and exactly one current blame prompt with the expected author and line.
  - Mounted `git_history_same_root` refreshes after a new commit with more than 50 original commits. Keep the displayed comparison and load the next page from the [original head](https://github.com/harryy2510/openstorm/blob/f4975a3bf5cb34960631ea1c3cd27a9766e77f06/crates/storm-git/src/history.rs#L23-L28) without gaps or duplicates. Preserve the existing working tree return selection and stale editor guards.

### M4 Git results after status refresh

Start T237 and T238 independently, one PR each under about 800 changed lines. T237 owns status and blame. T238 owns action output and its controls. Coordinate separate edits in git_panel.rs and retain T235 root checks and T236 retirement. Use controlled delivery through mounted panels in Actions, without sleeps or live watcher timing. Link each regression and correction, Linux and macOS results and ordinary paired Mac report by head, tested merge, supplying main, run and attempt. Require both results on the T66 candidate. Preserve all blockers, prerequisites, D14, D15, reference budgets and T67.

### T237 Retire pending line blame when the worktree tip changes
- status: todo
- needs: T48, T52, T236
- crates: storm-git (status and tests), storm-app (git_panel.rs status acceptance and git_panel/history tests)
- scope: [Status](https://github.com/harryy2510/openstorm/blob/fe7d226ef9102a7cecb84814a215a8619b6e5014/crates/storm-git/src/lib.rs#L137-L147) drops a branch's tip and [refresh](https://github.com/harryy2510/openstorm/blob/fe7d226ef9102a7cecb84814a215a8619b6e5014/crates/storm-app/src/git_panel.rs#L580-L589) leaves [blame](https://github.com/harryy2510/openstorm/blob/fe7d226ef9102a7cecb84814a215a8619b6e5014/crates/storm-app/src/git_panel/history.rs#L410-L452) live at the same root. Carry the [resolved ID or unborn state](https://github.com/GitoxideLabs/gitoxide/blob/541b4db0a59644b617a8b706b83af23e0b17f7f3/gix/src/head/peel.rs#L24-L31) from the worker's HEAD observation and cancel pending blame on an accepted tip change, preserving editor guards and pinned history.
- done when: Mounted `git_blame_tip` starts with Ada's line at A, changes it in an intermediate commit and restores identical bytes as Bea at B. Hold completed A blame before foreground delivery, advance the same branch to B and accept a real refresh. Repeat in reverse by resetting to A. Keep root, branch, path, editor, rope and caret fixed. Prove cancellation before any new request. Retain the [old publisher independently](https://github.com/harryy2510/openstorm/blob/fe7d226ef9102a7cecb84814a215a8619b6e5014/crates/storm-app/src/git_panel/history/tests.rs#L357-L395) and release it both alone and while fresh blame is held. Require no stale prompt, the replacement token intact and exactly one fresh prompt with the current author, short ID, subject and original line.
  - Mounted `git_blame_same_tip` refreshes with an unrelated unstaged change. Require the original pending token uncancelled and exactly one correct prompt on release without redispatch. Keep `git_history_same_root` paging and comparison and `git_history_late` green.
  - `git_status_tip` checks full and scoped status against exact IDs through unborn, first commit, same-branch advance, reset and detached HEAD. Preserve branch labels and existing cancellation and content limits.

### T238 Identify Git action output from a previous worktree
- status: todo
- needs: T51, T236
- crates: storm-app (git_panel.rs action handling, toolbar and separate mounted tests)
- scope: [Panel sync](https://github.com/harryy2510/openstorm/blob/fe7d226ef9102a7cecb84814a215a8619b6e5014/crates/storm-app/src/git_panel.rs#L624-L635) and [Show Output](https://github.com/harryy2510/openstorm/blob/fe7d226ef9102a7cecb84814a215a8619b6e5014/crates/storm-app/src/git_panel.rs#L500-L515) present the last result under any root, including [late completions](https://github.com/harryy2510/openstorm/blob/fe7d226ef9102a7cecb84814a215a8619b6e5014/crates/storm-app/src/git_panel.rs#L677-L724). Keep one bounded outcome tied to its dispatch root and clearly identify previous-worktree output in the control and prompt after root change or loss.
- done when: Mounted `git_output_root` checks a successful stage and a rejected commit with distinct hook text separately. Verify current output, then move nested metadata aside and refresh into a parent with the same branch and relative path or no repository. Check the rendered control identifies previous output and Show Output gives the original root, success or failure and exact detail. A real parent action replaces that result with current output only.
  - Mounted `git_output_late` holds each real completed result before foreground publication, accepts each transition while busy and verifies a second write cannot start. Release and check the same previous-output control and prompt before and after the completion refresh, busy cleared, nested index or rejected commit as expected and parent index and HEAD untouched. A same-root successful branch switch must still reload clean editors, refresh branch status and show current output. Keep writes running to completion, existing hook behavior, output caps and root protection.
### M4 Terminal paste and Debug variable delivery

Start T242 and T243 independently. Keep each PR under about 800 changed lines. Collect the named regression and correction in Actions, Linux and macOS results and ordinary paired Mac report by head, tested merge, supplying main, run and attempt. Require both sets of passing checks on the T66 candidate. Preserve all blockers, prerequisites, D14, D15, reference budgets and T67.

### T242 Honor bracketed paste before the terminal repaints
- status: done
- needs: T23, T24, T197
- crates: storm-terminal (lib.rs, session.rs, input.rs and tests)
- scope: [Paste reads the last painted mode](https://github.com/harryy2510/openstorm/blob/f6478adb38e59efeacf02003237647e55b1ebb4e/crates/storm-terminal/src/lib.rs#L160-L185), which can [survive a failed refresh](https://github.com/harryy2510/openstorm/blob/f6478adb38e59efeacf02003237647e55b1ebb4e/crates/storm-terminal/src/lib.rs#L259-L263) and [turn newlines into returns](https://github.com/harryy2510/openstorm/blob/f6478adb38e59efeacf02003237647e55b1ebb4e/crates/storm-terminal/src/input.rs#L103-L110). Read the receiving session's live [bracketed paste mode](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html#h2-Bracketed-Paste-Mode) at paste dispatch without waiting on the terminal lock or copying the grid.
- done when: Mounted `terminal_paste_before_paint` paints with mode off, processes CSI ? 2004 h through Alacritty and dispatches the platform paste shortcut before repaint. Capture the actual outgoing bytes. Require exactly one ESC [ 200 ~ and ESC [ 201 ~ pair around the clipboard's UTF-8 bytes with embedded ESC removed and CRLF and LF preserved. Repeat before the first screen snapshot. After painting with mode on and processing CSI ? 2004 l, require no wrappers and exactly one CR per CRLF or LF.
  - Mounted `terminal_paste_busy` holds the grid lock on another thread through dispatch with stale mode in both directions. Require immediate return, no bytes and a visible retry notice while busy. Release the lock and require a new paste to clear the notice and send exactly once in the current mode. Never replay a refused paste after another key, tab switch or close. Keep shell exit status authoritative.
  - `terminal_paste_sessions` alternates two sessions with opposite modes and a multiline multibyte clipboard larger than a PTY read buffer. Check exact bytes per session, no cross-tab input and ordinary typing, selection copy, scroll to bottom and T197 teardown.

### T243 Keep Debug variables in scope order across out-of-order replies
- status: done
- needs: T59, T176, T195, T206, T219
- crates: storm-debug (client.rs inspection replies, separate variable tests and controlled adapter)
- scope: [js-debug returns the scope chain in order](https://github.com/microsoft/vscode-js-debug/blob/2509223932b4728cba8e46a0934ef6b48302b45c/src/adapter/stackTrace.ts#L471-L547), but [Variables fills its 100 rows in reply order](https://github.com/harryy2510/openstorm/blob/f6478adb38e59efeacf02003237647e55b1ebb4e/crates/storm-debug/src/client.rs#L809-L835). Keep the four concurrent eligible scope requests and publish the first 100 rows of available results in adapter scope order, retaining row order within each scope and bounded storage per pause.
- done when: `debug_scope_order` uses a controlled child adapter with Local, Closure and Block scopes, shadowed names with distinct values and a 1,000-row last scope. Hold Local and return the last scope first. Require its first 100 rows immediately, then require earlier replies to displace the tail. Compare the exact final names and values across all six reply orders. Never exceed 100 published rows or retain unbounded response bodies.
  - `debug_scope_limits` interleaves expensive and zero-reference scopes with five eligible ones. Check exactly the first four requests in flight before any reply, each with count 100. Reject one, return an empty scope and include long Unicode values in the others. Require one current console error, ordered remaining rows, existing string limits and normal request retirement.
  - `debug_scope_retirement` holds successes and failures through resume, thread exit, child termination and a new stop reusing thread, frame and variable references. Require no old rows, errors or notifications, including when a sibling target reuses those IDs. Verify fresh rows, watches, drained request maps and Stop with requests outstanding. Retain D18 correlation and real Node, Chrome and packaged launches.

### M4 Local History after an external folder removal

Start T244 independently of T242 and T243. Keep it under about 800 changed lines. Link the failing regression and passing correction in Actions, Linux and macOS results and ordinary paired Mac report by head, tested merge, supplying main, run and attempt. Require the named checks on the T66 candidate. Preserve all blockers, prerequisites, D14, D15, reference budgets and T67.

### T244 Record missing files in Local History when only their folder reports removal
- status: done
- needs: T60, T157, T189, T196
- crates: storm-history (lib.rs and tests), storm-app (local_history.rs and its tests)
- scope: A [folder removal or rename away](https://github.com/harryy2510/openstorm/blob/9f53779a9e80aabbbb623a00e7a30d1faa7ee280/crates/storm-workspace/src/watch.rs#L77-L104) can reach the [history worker](https://github.com/harryy2510/openstorm/blob/9f53779a9e80aabbbb623a00e7a30d1faa7ee280/crates/storm-app/src/local_history.rs#L180-L207) without child events, so the [exact path lookup](https://github.com/harryy2510/openstorm/blob/9f53779a9e80aabbbb623a00e7a30d1faa7ee280/crates/storm-history/src/lib.rs#L243-L272) misses child deletions and can discard an identical later save. On the serialized worker, reconcile removed paths and their tracked descendants against disk and pending moves without walking the project or inferring destination versions.
- done when: Mounted `history_folder_removed` saves direct and nested files under src, closes their tabs and reopens the store. Externally move src away and separately delete it, delivering only the folder removal through apply_changes. Reopen and require one deletion after each saved version, exact earlier BOM and CRLF bytes and no invented destination history. Recreate and save identical bytes twice. Require exactly save, deletion, save in chronological order.
  - `history_folder_overlap` mixes repeated parent, nested and exact file removals in both orders and later batches. Keep missing paths under src-old, unrelated projects, excluded paths, already deleted files and untracked paths unchanged. In a folder-only batch, recreate one child before the worker checks and leave another missing. Record only the missing child, treating metadata errors other than NotFound conservatively. Cover non-UTF-8 names on Unix.
  - `history_folder_move_order` removes only the destination folder while a move awaits commit, with and without an existing store. Observe the absence before a queued save recreates the path as in [history_move_removed_before_queued_save](https://github.com/harryy2510/openstorm/blob/9f53779a9e80aabbbb623a00e7a30d1faa7ee280/crates/storm-app/src/local_history/panel/moves.rs#L421-L460). Require no premature database creation, then the verified destination bytes, one deletion and the later save in order. Cover a pending source under a removed folder, rollback and duplicate events. Retain `history_move_atomic` and `history_move_commit`.
  - `history_folder_bounds` counts index visits, metadata probes and commits for 4,096 overlapping removals against 10,000 retained entries. Require at most one full index pass to select candidates, one absence check per distinct candidate and one batch write on an open store without a pending move. Check pruning by age, entries and bytes, shared blob counts and indexes after reopen under small limits. Keep database and filesystem work off GPUI and preserve ordinary single-file deletion and save limits.

### M4 Type server recovery, terminal input and Run output

Start T245, T246 and T247 independently. Keep each PR under about 800 changed lines. Link the failing behavior and passing correction in Actions, Linux and macOS results and ordinary paired Mac report by head, tested merge, supplying main, run and attempt. Require all three sets of checks on the T66 candidate. Preserve all blockers, prerequisites, D14, D15, reference budgets and T67.

### T245 Recover unsent requests when a newly initialized type server exits
- status: done
- needs: T185, T186, T220, T221
- crates: storm-app (language.rs worker, mounted tests and controlled peer)
- scope: A [forced sync before enqueue](https://github.com/harryy2510/openstorm/blob/a3d8fa69cbdd7543803ad6038f6cef32b114fc1f/crates/storm-app/src/language.rs#L221-L236) can return disconnected and [put the queued hover in the replacement batch](https://github.com/harryy2510/openstorm/blob/a3d8fa69cbdd7543803ad6038f6cef32b114fc1f/crates/storm-app/src/language.rs#L424-L435), where [only reused sessions get checked before dispatch](https://github.com/harryy2510/openstorm/blob/a3d8fa69cbdd7543803ad6038f6cef32b114fc1f/crates/storm-app/src/language.rs#L381-L397). Apply the worker's [child and transport check](https://github.com/harryy2510/openstorm/blob/a3d8fa69cbdd7543803ad6038f6cef32b114fc1f/crates/storm-lsp/src/project.rs#L156-L162) before each dispatch on a fresh session too, allowing one further recovery per still-current unsent job after successful initialization.
- done when: Mounted `language_replacement_exit` parks A, exits it and requests hover on unchanged unsaved text through request_language without forcing a combined batch. After B initializes and receives both opens, establish its exit before dispatch with a silent descendant holding both peers. Use [non-consuming exit observation](https://github.com/harryy2510/openstorm/blob/a3d8fa69cbdd7543803ad6038f6cef32b114fc1f/crates/storm-app/src/language/held_pipes.rs#L30-L46) and verify [reaping](https://doc.rust-lang.org/std/process/struct.Child.html#method.try_wait) before each replacement. Before releasing the holder require no hover sent to B, both transport workers finished and one exact answer from C with the UTF-16 position and one open per dirty owner across splits.
  - `language_replacement_tail` lets B receive one unanswered hover before exiting ahead of the second. Require Closed for the first and only the second on C. Hold recovery across an edit, final close and suspension separately. Reject obsolete jobs, reopen only current eligible text and never launch while suspended.
  - `language_replacement_limit` repeats B's successful initialization then exit on C. Require prompt retirement without another launch, timeout or idle polling, then success on new demand. Check an actual initialization failure gets no retry and a live request error keeps its PID. Preserve the newest eight jobs, backpressure, T220 focus behavior, T221 reuse and pinned TypeScript 7 checks. Keep process work off GPUI and bound helper cleanup.

### T246 Send terminal cursor keys in the active application mode
- status: done
- needs: T23, T24, T197, T242
- crates: storm-terminal (lib.rs, session.rs, input.rs and tests)
- scope: [Key dispatch](https://github.com/harryy2510/openstorm/blob/a3d8fa69cbdd7543803ad6038f6cef32b114fc1f/crates/storm-terminal/src/lib.rs#L160-L196) still feeds the last screen or an empty mode to [cursor encoding](https://github.com/harryy2510/openstorm/blob/a3d8fa69cbdd7543803ad6038f6cef32b114fc1f/crates/storm-terminal/src/input.rs#L13-L31) after [Alacritty changes APP_CURSOR](https://github.com/alacritty/alacritty/blob/94e7c8874e526b1e67b349d9ba30ddf81669119e/alacritty_terminal/src/term/mod.rs#L1952-L2015). Use the receiving session's live [DECCKM mode](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html#h3-PC-Style-Function-Keys) without waiting on the grid or copying it on GPUI.
- done when: Mounted `terminal_cursor_before_paint` paints normal mode, processes CSI ? 1 h through Alacritty and dispatches Up, Down, Right, Left, Home and End before repaint. Capture exact outgoing PTY bytes, ESC O followed by A, B, C, D, H or F respectively for each key. Repeat before the first screen snapshot. Paint application mode, process CSI ? 1 l and require ESC [ instead for each key.
  - `terminal_cursor_busy` holds the grid lock on another thread across dispatch with stale mode in both directions. Require foreground return before release, then exact ordered bytes for a cursor key, ordinary text and another cursor key, once each, without another paint or key. Keep pending work bounded and tied to the receiving session. Check close while busy releases resources without forwarding input to a replacement.
  - `terminal_cursor_sessions` alternates sessions with opposite modes and repeated toggles. Check per-session bytes, Shift+Up as CSI 1 ; 2 A in both modes, ordinary UTF-8 input, IDE shortcut propagation, scroll to bottom, T242 paste and T197 exit handling.

### T247 Clip Run output at complete UTF-8 characters and exclude CRLF from the limit
- status: done
- needs: T54, T56
- crates: storm-run (session.rs OutputReader and tests)
- scope: [Run counts CR before stripping it](https://github.com/harryy2510/openstorm/blob/a3d8fa69cbdd7543803ad6038f6cef32b114fc1f/crates/storm-run/src/session.rs#L183-L222), so 4,096 payload bytes plus CRLF gain an ellipsis, and [lossy decoding](https://doc.rust-lang.org/std/string/struct.String.html#method.from_utf8_lossy) can invent a replacement character for a valid scalar crossing the cut. Keep the longest complete valid prefix within the existing byte limit for UTF-8 lines and mark only actual payload clipping, independent of read boundaries.
- done when: `run_output_endings` feeds the reader 4,095, 4,096 and 4,097 ASCII payload bytes with LF, CRLF and end of stream. Split before and after CR across drains and check exact equal output, one ellipsis only in the last size case, empty lines and a following short line. Preserve interior CR, including a retained CR followed by omitted payload.
  - `run_output_unicode` places two-, three- and four-byte scalars ending exactly at the limit and crossing it at every interior byte. Split reads through each sequence. Require exact whole characters that fit, one ellipsis for overflow and no spurious U+FFFD. Retain lossy decoding for genuinely invalid input and incomplete untruncated final bytes.
  - `run_output_burst` drives RunSession with a real child writing over 2,000 lines, a multi-megabyte line, a full CRLF line and a final unterminated Unicode line. Verify the exact newest 2,000 rows, final status and notification, bounded pending storage and [existing per-drain limit](https://github.com/harryy2510/openstorm/blob/a3d8fa69cbdd7543803ad6038f6cef32b114fc1f/crates/storm-run/src/session.rs#L20-L23). Retain [T56's verbose output check](https://github.com/harryy2510/openstorm/blob/a3d8fa69cbdd7543803ad6038f6cef32b114fc1f/crates/storm-app/src/run_panel.rs#L757-L763) and Stop and Drop cleanup. Leave frame parsing, resolution and all blocked Run work untouched.

### M4 Cold start on #292

In [the paired run](https://github.com/harryy2510/openstorm/pull/292#issuecomment-7959558787) the median rose 24.696 ms. Five of 15 pairs crossed both thresholds. Pair 6 added 217.953 ms between two harness receipts. The report cannot split GPUI callback spacing from event delivery. A is supplying main `db9208c743ace8aa0934b6758891cd3ed6618c69` (51103087920/1). B is merge `a4af5080e94ca1d7b558d0acdaffcca15a0da31a` (51107999346/1), with parents A and `8a7393519348bcb4fd2814f2b811635af15672bc` and the latter's tree `26572314c5c0a1e186b167bde33377ca46bed0e0`.

Start T248, T249 and T250 independently under `scripts/perf/startup-pairs`. Use separate test registrations. Join by invocation, launch sequence, role, pair, actual position, child PID and unique ticket. For each enabled child use one versioned record carrying its ticket, PID and ordered T248 offsets from registration. The driver owns the launch mapping and T249 offsets from spawn. Use checked integer ns and process-local intervals. Only T251 captures. Rebuild in disposable trees and leave ordinary CI, release builds, D14, D15, all blockers and reference requirements intact. New observations cannot explain old launches by themselves or clear a gate.

### T248 Observe both startup callbacks in the same window
- status: done
- needs: T99, T110
- crates: scripts/perf/startup-pairs (app mount, observer and tests), scripts/agent/test.sh
- scope: Patch only disposable A and B at [the nested callbacks](https://github.com/harryy2510/openstorm/blob/8a7393519348bcb4fd2814f2b811635af15672bc/crates/storm-app/src/perf.rs#L274-L279) and [ordinary announcement](https://github.com/harryy2510/openstorm/blob/8a7393519348bcb4fd2814f2b811635af15672bc/crates/storm-app/src/perf/idle.rs#L157-L162). GPUI 0.3.16 takes the pending batch before invoking it (window.rs:2271-2277), so observe both entries rather than assuming a draw or one refresh.
- done when: Mounted `startup_callback_order` advances the real window twice, checking only frame1 after the first batch and first_frame after the next. Record registration, both entries, before and after each original write and flush together, and nested registration in causal order. Plant separate delays in the first write and between callbacks using controlled clocks. Require distinct intervals and unchanged original stdout lines. Reject a second window, failed write or incomplete sequence as evidence.
  - `startup_callback_isolation` checks one bounded numeric record with ticket and PID on a separate channel after the final flush. Use fixed storage without added waits, formatting or IO inside timing. Require no probe records or extra clock reads off, for warmups, idle focus, Open or normal editing. Test changed mount sites and clock reversal offline and supply the mounted tests for T251.

### T249 Follow each startup line from the pipe to the harness
- status: done
- needs: T165, T170
- crates: scripts/perf/startup-pairs (driver mount, reader and tests), scripts/agent/test.sh
- scope: Adapt T170 to disposable A. For measured startups when enabled, stamp each [complete line before channel send](https://github.com/harryy2510/openstorm/blob/db9208c743ace8aa0934b6758891cd3ed6618c69/crates/storm-perf/src/session.rs#L315-L329) against the harness start and retain the [original post-receive timestamp](https://github.com/harryy2510/openstorm/blob/db9208c743ace8aa0934b6758891cd3ed6618c69/crates/storm-perf/src/session.rs#L396-L425) on that same line.
- done when: `startup_reader_queue` drives controlled children with split writes, adjacent lines in one read, unrelated stdout and a held consumer. Require exact reader and receipt stamps for frame1 and first_frame, including a queued first marker. Check the original first_frame receipt still supplies cold_start_ms even with a delayed observer record. Preserve phase values, decoder failures, deadlines and reaping.
  - `startup_reader_lifetime` uses a controlled T248 producer. Opt in only the 30 measured startups per enabled invocation. Collect one private record per launch before dropping the child, with a bounded wait only after timing. Reject inherited settings, missing, duplicate, stale, oversized or switched records, EOF and a held channel without hanging. Test off with no producer or extra reader stamps. Preserve T165 launch order, both reports and T95. Supply mounted preflight for T251.

### T250 Separate callback spacing from changes in delivery time
- status: done
- needs: T165, T172
- crates: scripts/perf/startup-pairs (offline decoder, comparison and tests), scripts/agent/test.sh
- scope: Join synthetic T248 and T249 evidence to T165 and the two reports. For each enabled launch show frame1 to first_frame spacing at app pre-write, reader and receipt, plus spawn to frame1 receipt and both write durations.
- done when: `startup_delivery_balance` reconciles receipt spacing to pre-write spacing plus the signed change from pre-write to reader and the change in reader-to-receipt delay. Compute the first change by differencing intervals, never subtract absolute clocks across processes. Test a stalled first flush, a later callback, delayed reading, queued delivery, ties and a reader that sees a line before flush returns. Show overlapping writes separately. Reject reversed local time, overflow and impossible channel order. Leave unresolved pipe and scheduling costs unattributed.
  - `startup_pair_binding` checks every observed launch against the schedule, report samples, phase arrays and executable identity. Reject missing, duplicated, reordered or substituted evidence even for identical binaries. Show all 15 signed B minus A differences per cross invocation, both medians and their difference, paired threshold counts and same-position comparisons across orders. Test changed median rank, equality at 5% or 15 ms, five versus twelve crossings, reversed order, same-build drift and absent off-mode probe data. Keep the independent finding separate from D15's sign test.

### T251 Capture the two startup revisions in both orders
- status: done
- needs: T248, T249, T250, T173
- crates: scripts/perf/startup-pairs (integration, provisioning and tests), .github/workflows/startup-pairs.yml, scripts/agent/test.sh
- scope: Reuse the [T173 opening guard](https://github.com/harryy2510/openstorm/blob/6f7fa9c4413fb30bb2dae127ad8010c560c523f1/.github/workflows/typing-pairs.yml#L1-L41) on one fresh hosted arm64 Mac with one locked A driver and one locked executable per revision for both modes. Run BA, AA, BB, AB off and AB, BB, AA, BA on, candidate slot first in each label.
- done when: `startup_opening` requires independent GO on the exact opening head before opening agent/T251-startup-pairs, same-repo OWNER ready PR to main, first attempt only, pinned actions, read-only contents and no persisted credentials, secrets or shared caches. Verify source identities above, mounted patches, dependencies, executable hashes and both mounted preflights before capture. Reject substitutions and later events.
  - `startup_capture` drives fake children through all eight invocations. Check fresh private paths, T165's 74 editor children per invocation including alternating pairs across rounds, five starts and five opposite-order opens per role per round, unchanged Type, Scroll, search, analysis and idle workloads, both reports and all 240 measured starts. Stop on first invalid capture. Upload bounded sanitized evidence, hashes, runner image, reviewed SHA, run and attempt even on failure. No retries or replacement slots.
  - `startup_contrasts` tests isolated callback and queue changes, order reversals, probe-only effects and AA or BB drift as large as the cross gap. Require excess over both median thresholds in both orders on and off, beyond same-mode absolute control gaps and consistent matched phase evidence before returning a mechanism for investigation. Otherwise report inconclusive. Link results to #292. No historical attribution, timing correction or automatic follow-up.

### M4 Vitest gutter selection and cancelling Run discovery

Start T252 and T253 independently alongside T248 through T250. Keep each of T248 through T253 under about 800 changed lines. Link failing behavior and passing correction in Actions, Linux and macOS results and ordinary paired reports by head, tested merge, supplying main, run and attempt. Require both product checks on the T66 candidate. Preserve all earlier prerequisites, blockers, reference budgets and T67.

### T252 Show Vitest gutter actions for static template names
- status: done
- needs: T35, T55, T98
- crates: storm-analysis (vitest.rs), storm-app (run_panel.rs test registration and run_panel/tests/templates.rs)
- scope: [Discovery accepts only quoted strings](https://github.com/harryy2510/openstorm/blob/6f7fa9c4413fb30bb2dae127ad8010c560c523f1/crates/storm-analysis/src/vitest.rs#L38-L54). Accept [Oxc's cooked single quasi](https://github.com/oxc-project/oxc/blob/f6bebcc93578755daa0e9701e19090cefb0fd284/crates/oxc_ast/src/ast_impl/js.rs#L675-L689) for a template without substitutions wherever a [Vitest string name](https://github.com/vitest-dev/vitest/blob/v3.2.4/packages/runner/src/suite.ts#L821-L827) works today.
- done when: `vitest_static_templates` compares quoted and backtick forms for aliased tests, namespace suites, modifiers and supported globals. Check cooked escapes, Unicode, empty and multiline names, exact callee byte ranges, suite flags and the 200-character limit. Exclude substitutions, tagged templates, type-only and shadowed bindings. Keep the 512-marker cutoff safe when a template and quoted test share the boundary row.
  - Mounted `vitest_template_gutter` opens a CRLF test file with a static template suite and nested test. Assert exact labels and launch each via RunCurrentTest with a recording child, checking the canonical file and one-based declaration line despite a multiline name and same-name decoy. Put one quoted and one template call on a single row. Require [no ambiguous action](https://github.com/harryy2510/openstorm/blob/6f7fa9c4413fb30bb2dae127ad8010c560c523f1/crates/storm-app/src/run_panel.rs#L383-L406) or child. Preserve edit invalidation and reload ordering.

### T253 Stop Run discovery after the picker closes during script expansion
- status: done
- needs: T53, T54
- crates: storm-run (lib.rs discovery and focused tests)
- scope: [Closing the picker](https://github.com/harryy2510/openstorm/blob/6f7fa9c4413fb30bb2dae127ad8010c560c523f1/crates/storm-app/src/search_picker.rs#L102-L108) signals [the discovery worker](https://github.com/harryy2510/openstorm/blob/6f7fa9c4413fb30bb2dae127ad8010c560c523f1/crates/storm-app/src/search_picker.rs#L701-L723), but [the final walk check precedes all manager lookups, script expansion and sorting](https://github.com/harryy2510/openstorm/blob/6f7fa9c4413fb30bb2dae127ad8010c560c523f1/crates/storm-run/src/lib.rs#L210-L276). Carry cancellation through those stages and return Interrupted without partial results.
- done when: `run_discovery_cancel_scripts` sets the real cancellation flag at deterministic worker boundaries after the last walk entry, during ancestor lookup and midway through a many-script manifest under the JSON limit. Count actual probes and candidates. Require no further manager probes or script expansion after the next check, including invalid names, and no sort or successful return.
  - `run_discovery_cancel_order` cancels during ordering of 50,000 synthetic candidates and just before publication. Require Interrupted with a documented fixed bound on additional comparisons independent of input size, without sleeps or panic unwinding. With cancellation off compare exact stable name and cwd order, including ties, inherited pnpm, local bun and npm, non-UTF-8 paths, exclusions and existing truncation behavior. Preserve the public API, ordinary walk cancellation and saved configurations.

### M4 Debug source navigation and Local History retention

Start T254 and T255 independently, one PR each under about 800 changed lines. Use existing Actions jobs. Link each regression and correction, Linux and macOS results and the ordinary paired Mac report by head, tested merge, supplying main, run and attempt. Require both results on the T66 candidate alongside T59 and T60. Keep all blockers, prerequisites, D14, D15, reference budgets and T67.

### T254 Prevent Debug from opening a disk copy for an adapter source
- status: todo
- needs: T59, T109, T243
- crates: storm-debug (client.rs frame decoding and tests), storm-app (debug_panel.rs and mounted tests)
- scope: [Frame decoding](https://github.com/harryy2510/openstorm/blob/7c3197ae7d428afffec7ad27c90101d4d2f877f3/crates/storm-debug/src/client.rs#L102-L121) drops sourceReference, so [navigation](https://github.com/harryy2510/openstorm/blob/7c3197ae7d428afffec7ad27c90101d4d2f877f3/crates/storm-app/src/debug_panel.rs#L537-L550) opens an absolute display path even when [js-debug](https://github.com/microsoft/vscode-js-debug/blob/2509223932b4728cba8e46a0934ef6b48302b45c/src/adapter/source.ts#L269-L282) cannot verify the [local file](https://github.com/microsoft/vscode-js-debug/blob/2509223932b4728cba8e46a0934ef6b48302b45c/src/adapter/source.ts#L318-L346). Honor [DAP Source](https://github.com/microsoft/debug-adapter-protocol/blob/221bcb97ed3202abae2056dbc241e08ed02cb5c4/debugAdapterProtocol.json#L3691-L3700) on automatic and Stack navigation, identifying adapter-only frames without a clickable disk target or adding a virtual editor.
- done when: Mounted `debug_adapter_source` delivers a paused top frame with a positive reference and an absolute path to a real file containing different text. Check no open request, tab change or caret jump on snapshot delivery or a press on the rendered Stack row. Repeat with that path already open and dirty. Require a visible explanation on the row, preserved editor contents and normal variables and watches for the original frame even with a navigable caller below.
  - `debug_source_reference` decodes actual stackTrace replies with 1 and 2147483647, zero and omitted references, a missing source and a relative path. Preserve frame order and IDs. Mounted `debug_disk_frame` clicks the caller and checks a later pause with the same absolute path and zero or absent reference automatically opens the right file at the exact UTF-16 position after an emoji. Retain the single navigation per pause, D18 and real Node, Chrome and packaged Debug checks.

### T255 Prune expired Local History versions after a clock reversal
- status: done
- needs: T60, T196, T244
- crates: storm-history (lib.rs and store tests)
- scope: [Writes](https://github.com/harryy2510/openstorm/blob/7c3197ae7d428afffec7ad27c90101d4d2f877f3/crates/storm-history/src/lib.rs#L258-L269) use [nonmonotonic SystemTime](https://github.com/rust-lang/rust/blob/1.90.0/library/std/src/time.rs#L160-L172), but [pruning](https://github.com/harryy2510/openstorm/blob/7c3197ae7d428afffec7ad27c90101d4d2f877f3/crates/storm-history/src/lib.rs#L366-L384) stops at the first unexpired [version ID](https://github.com/harryy2510/openstorm/blob/7c3197ae7d428afffec7ad27c90101d4d2f877f3/crates/storm-history/src/lib.rs#L332-L342) in [redb order](https://github.com/cberner/redb/blob/v5.0.1/src/table.rs#L583-L584). Enforce the existing age cutoff across all IDs at open and write, before evicting survivors by ID for byte and entry limits, without changing timestamps or display order.
- done when: `history_clock_reversal` uses controlled seconds and a real store with age 60. Save distinct paths at 100, 90 and 101 in that ID order. At 160 require only IDs 3 and 1 to survive, with exact bytes and timestamps, and no content or path entry for 2. Exercise reopen and an unrelated write independently, including an existing database without any new metadata. At 161 expire 1 and keep 3. Use no sleeps or host clock changes.
  - `history_expiry_order` interleaves expired saves and deletions with live revisions, shared blobs across Unicode paths and tied timestamps. Check newest-first IDs, no lost live bytes, exact reference counts, byte totals, both indexes and next ID after reopen. An expired deletion between identical saves must not cause the next real save after deletion to be deduplicated against an older surviving version. Check byte and entry pressure separately where removing the expired middle row suffices. Retain atomic rollback and move and folder checks.
  - `history_expiry_work` counts visits with 10,000 retained entries. Require bounded initial discovery, no full rescan on each ordinary unexpired save and no repeated scan per expired entry in a batch. Keep all database work on the existing worker.

### M4 Breakpoints after Move File, Vitest selection and npm scripts

Start T256, T257 and T258 independently, one PR each under about 800 changed lines. Keep T256 in the pane and Debug modules and T257 in analysis and Run tests. Use existing Actions jobs. Link each regression and correction, Linux and macOS results and ordinary paired Mac report by head, tested merge, supplying main, run and attempt. Require all three results on the T66 candidate. Preserve existing prerequisites, blockers, D14, D15, reference budgets and T67.

### T256 Keep breakpoints with a moved source through Undo
- status: done
- needs: T40, T59, T196, T215
- crates: storm-app (editor_panes.rs, debug_panel.rs and dedicated move tests and adapter fixture)
- scope: [Committed moves and Undo](https://github.com/harryy2510/openstorm/blob/2e243e44e03f0d82826c541124cef2e8a5a63cc4/crates/storm-app/src/refactor.rs#L1164-L1184) [rekey editors](https://github.com/harryy2510/openstorm/blob/2e243e44e03f0d82826c541124cef2e8a5a63cc4/crates/storm-app/src/editor_panes.rs#L33-L69) but leave [breakpoints under the old path](https://github.com/harryy2510/openstorm/blob/2e243e44e03f0d82826c541124cef2e8a5a63cc4/crates/storm-app/src/debug_panel.rs#L704-L741), so [reactivation](https://github.com/harryy2510/openstorm/blob/2e243e44e03f0d82826c541124cef2e8a5a63cc4/crates/storm-app/src/lib.rs#L957-L967) drops the markers. Transfer the current lines on commit, refresh every split and send the full updated selection through the existing Debug path.
- done when: Mounted `debug_move_gutters` sets two breakpoints in a split TS file, applies Move File to a Unicode path, switches tabs and returns in both panes. Require the exact one-based lines only at the destination in the map and both gutters. Toggle one there and Undo the move. Check only the surviving line returns, including after close and reopen. Keep unrelated sources unchanged at 32 sources and 256 lines. If a previously closed and deleted destination still has selected lines, take the set union on commit and carry that current set back on Undo. Check both shared and distinct lines. Preserve both maps on a refused move or rollback.
  - `debug_move_adapter` records [DAP replacements](https://github.com/microsoft/debug-adapter-protocol/blob/221bcb97ed3202abae2056dbc241e08ed02cb5c4/debugAdapterProtocol.json#L1310-L1335) for an acknowledged source. [Pinned js-debug keys them by path](https://github.com/microsoft/vscode-js-debug/blob/2509223932b4728cba8e46a0934ef6b48302b45c/src/adapter/breakpoints.ts#L601-L614). Require an empty old selection and the exact new lines, then the reverse on Undo. Hold an old reply across a move and separately move during launch. Check convergence after release, fresh launch with only current paths, no traffic on rollback and T215 rejection recovery. Retain Node, Chrome and packaged checks.

### T257 Distinguish Vitest expected failures and shuffled suites in the gutter
- status: done
- needs: T55, T252
- crates: storm-analysis (vitest.rs), storm-app (run_panel.rs test registration and run_panel/tests)
- scope: [Discovery skips](https://github.com/harryy2510/openstorm/blob/2e243e44e03f0d82826c541124cef2e8a5a63cc4/crates/storm-analysis/src/vitest.rs#L91-L112) [test.fails](https://github.com/vitest-dev/vitest/blob/v3.2.4/packages/runner/src/suite.ts#L794-L797) and [describe.shuffle](https://github.com/vitest-dev/vitest/blob/v3.2.4/packages/runner/src/suite.ts#L655-L658). Recognize each on its own declaration kind so [the gutter](https://github.com/harryy2510/openstorm/blob/2e243e44e03f0d82826c541124cef2e8a5a63cc4/crates/storm-app/src/run_panel.rs#L383-L406) suppresses a lone apparent action when [Vitest would run both declarations by line](https://github.com/vitest-dev/vitest/blob/v3.2.4/packages/runner/src/utils/collect.ts#L42-L74).
- done when: `vitest_modifier_kind` checks names, full callee byte spans and suite flags for test and it with fails and describe and suite with shuffle, including aliases, namespaces, globals, chained concurrent or only, Unicode strings and static templates. Reject crossed kinds anywhere in a chain, unknown members, shadowed and type-only bindings and dynamic names. Check the 512-marker cutoff with an ordinary and a modified declaration sharing its last row in either order.
  - Mounted `vitest_modifier_gutter` opens a CRLF test file with separate expected failure and shuffled suite rows. Check both labels and RunCurrentTest launches through a recording child with the canonical file and exact one-based line. Put `test('a', fn); test.fails('b', fn)` on one row and a shuffled suite beside a plain suite on another. After indexing require neither marker nor launch on either ambiguous row. Keep edit invalidation and reload ordering.

### T258 Discover and launch npm scripts from UTF-8 BOM manifests
- status: done
- needs: T53, T98, T253
- crates: storm-run (lib.rs and tests/configuration.rs)
- scope: [npm run](https://github.com/npm/cli/blob/v11.6.2/lib/commands/run.js#L88-L104) uses a [manifest parser](https://github.com/npm/cli/blob/v11.6.2/node_modules/@npmcli/package-json/lib/read-package.js#L5-L19) that [strips one leading BOM](https://github.com/npm/cli/blob/v11.6.2/node_modules/json-parse-even-better-errors/lib/index.js#L113-L116). Run passes [raw bytes](https://github.com/harryy2510/openstorm/blob/2e243e44e03f0d82826c541124cef2e8a5a63cc4/crates/storm-run/src/lib.rs#L114-L125) to [serde_json](https://github.com/serde-rs/json/blob/v1.0.157/src/de.rs#L255-L265), so handle that prefix in package manifests during [discovery](https://github.com/harryy2510/openstorm/blob/2e243e44e03f0d82826c541124cef2e8a5a63cc4/crates/storm-run/src/lib.rs#L259-L265) and [launch validation](https://github.com/harryy2510/openstorm/blob/2e243e44e03f0d82826c541124cef2e8a5a63cc4/crates/storm-run/src/lib.rs#L425-L439).
- done when: `run_manifest_bom` compares discovery with and without a single UTF-8 BOM in root and nested package.json files. Check identical ordered rows, inherited npm from a marked parent with a competing lockfile, a nested override and exact Unicode script names. Resolve discovered and saved npm runs through the existing recording tools. Check executable, cwd and literal argv including the argument separator. Remove the script before launch and require the existing missing-script error.
  - `run_manifest_bom_bounds` counts the prefix inside the 1 MiB raw limit. Accept exactly the limit and reject one byte over, a second mark, a mark after whitespace, truncated UTF-8 and malformed JSON. Preserve a mark inside a quoted name. Check invalid packages leave valid siblings discoverable and fail direct launch without spawning. Retain T253 cancellation, path containment and the existing .openstorm/run.json contract.

### M4 Breakpoint verification, saved versions and type server startup

Start T265, T266 and T267 independently after this plan lands. Each fits one PR under about 800 changed lines. Use existing Actions jobs and controlled ordering. Link each regression and correction, Linux and macOS results and ordinary paired Mac report by head, tested merge, supplying main, run and attempt. Retain all three results on the T66 candidate. Preserve existing blockers, D14, D15, reference budgets and T67.

### T265 Report unverified Debug breakpoints and their later resolution
- status: done
- needs: T59, T215, T218
- crates: storm-debug (client.rs, controlled adapter and tests)
- scope: [Successful replacements](https://github.com/harryy2510/openstorm/blob/0f33ee9754ae29190988305e84df171eed642d7a/crates/storm-debug/src/client.rs#L642-L654) retain [requested lines only](https://github.com/harryy2510/openstorm/blob/0f33ee9754ae29190988305e84df171eed642d7a/crates/storm-debug/src/client.rs#L365-L376), and [events fall through](https://github.com/harryy2510/openstorm/blob/0f33ee9754ae29190988305e84df171eed642d7a/crates/storm-debug/src/client.rs#L756-L768) even when [js-debug later verifies the breakpoint](https://github.com/microsoft/vscode-js-debug/blob/2509223932b4728cba8e46a0934ef6b48302b45c/src/adapter/breakpoints.ts#L663-L696). Match [ordered results](https://github.com/microsoft/debug-adapter-protocol/blob/221bcb97ed3202abae2056dbc241e08ed02cb5c4/debugAdapterProtocol.json#L1359-L1370) to submitted lines and use the bounded Debug console to report unverified locations and subsequent verification changes by target and adapter ID.
- done when: `debug_breakpoint_verification` returns success for two lines with only the second unverified. Check the target, file, requested line and available reason in the console, then a changed event resolving it at a different line. Require the actual line, no duplicate on repeated identical events, no false resolution on missing data, no resend on an unrelated edit and normal configuration and stepping.
  - `debug_breakpoint_identity` reuses an ID in two children. Change only one, reject a replacement and still resolve its previous binding. After successful removal or target termination ignore late changes for retired IDs. Exercise repeated replacements at capacity and a long multiline Unicode reason. Bound retained metadata by T215 limits and output by T218, keeping user selections and real Node and Chrome launches intact.

### T266 Refresh an open Local History list after saving
- status: done
- needs: T60, T61, T163
- crates: storm-app (local_history.rs, local_history/panel.rs and mounted tests)
- scope: [Saving records the snapshot](https://github.com/harryy2510/openstorm/blob/0f33ee9754ae29190988305e84df171eed642d7a/crates/storm-app/src/local_history.rs#L162-L178), but [the panel reads versions once and observes only comparison freshness](https://github.com/harryy2510/openstorm/blob/0f33ee9754ae29190988305e84df171eed642d7a/crates/storm-app/src/local_history/panel.rs#L301-L328). Refresh the displayed file's persisted versions after its save commits, coalescing worker reads separately from comparisons and discarding obsolete deliveries without polling.
- done when: Mounted `history_live_saves` starts with an empty list, saves A and then B through a split without reopening the panel, and checks newest-first IDs and exact stored bytes. Select A from that list, compare against B, restore and undo once with disk still B. Failed writes, duplicate saves, edits alone and saves of other paths add no rows.
  - `history_list_order` holds the opening result across a save and a refresh across several more saves. Require the final bounded list from storage with no stale overwrite, at most one read and one pending refresh per live panel, and no new reads from caret motion. Close and reopen on another file before delivery. Check its rows and status survive. Preserve a still-current comparison by ID and T163 invalidation after edits, with no store access on GPUI.

### T267 Retire a silent type server during initialization
- status: todo
- needs: T185, T220, T221
- crates: storm-lsp (lib.rs, project.rs and transport tests), storm-app (language.rs startup and stop paths, language/demand tests and controlled peer)
- scope: [Suspension sets the stop token](https://github.com/harryy2510/openstorm/blob/0f33ee9754ae29190988305e84df171eed642d7a/crates/storm-app/src/language.rs#L159-L169), but [startup](https://github.com/harryy2510/openstorm/blob/0f33ee9754ae29190988305e84df171eed642d7a/crates/storm-app/src/language.rs#L344-L365) can hold the only batch through the [entire reply timeout](https://github.com/harryy2510/openstorm/blob/0f33ee9754ae29190988305e84df171eed642d7a/crates/storm-lsp/src/lib.rs#L198-L207), delaying refocus. Wake an unfinished initialize wait on suspension or window close and reap on the worker, respecting [LSP initialization ordering](https://github.com/microsoft/language-server-protocol/blob/f0e04f524315ea1e9d431437c6a566abdc1b59cb/_specifications/lsp/3.17/general/initialize.md#L3-L10) including [implicit cancellation on drop](https://github.com/harryy2510/openstorm/blob/0f33ee9754ae29190988305e84df171eed642d7a/crates/storm-lsp/src/lib.rs#L345-L382).
- done when: `lsp_stop_initializing` holds the initialize reply with both pipes open and a long injected timeout. Signal retirement after the peer receives initialize. Before release and well before timeout require child reaping, both workers joined and no further outbound frame, including cancellation or shutdown. Exercise stop before wait registration and normal success, timeout and initialization error controls.
  - Mounted `language_suspend_startup` holds [first demand](https://github.com/harryy2510/openstorm/blob/0f33ee9754ae29190988305e84df171eed642d7a/crates/storm-app/src/language/demand.rs#L385-L406), suspends, and separately closes the window. Require responsive input in a surviving window, no obsolete answer or inactive launch, and prompt retirement without releasing the peer. On immediate refocus require the old PID reaped before one replacement opens current unsaved documents once each and answers fresh hover. Preserve normal initialized shutdown, T220 lazy launch and pinned TypeScript checks. No idle polling or changes to pressure order or post-initialize retry policy.

### M4 Paused Debug targets, type server logs and Local History line endings

Start T259, T260 and T261 independently after this plan lands. Each fits one PR under about 800 changed lines. Use controlled ordering in existing Actions jobs. Link each failing regression and passing correction, Linux and macOS results and ordinary paired Mac report by head, tested merge, supplying main, run and attempt. Retain the three results on the T66 candidate. Preserve all blockers, prerequisites, D14, D15, reference budgets and T67.

### T259 Return to a still-paused Debug target after continuing another
- status: blocked
- reason: [#311](https://github.com/harryy2510/openstorm/pull/311#issuecomment-7973436060) reached four fix rounds at `16d1996`. [CI passed](https://github.com/harryy2510/openstorm/actions/runs/51201560680). The [corrected independent performance review](https://github.com/harryy2510/openstorm/pull/311#issuecomment-7973399910) blocked the head on scroll p99 (5.764 to 6.711 ms), late scroll frames per session (2 to 6) and Find in Files first hit (76.989 to 137.749 ms). The samples do not establish a cause.
- needs: T59, T195, T206, T219, T243
- crates: storm-debug (client.rs pause handling, client/tests and controlled adapter)
- scope: [js-debug attaches separate children](https://github.com/microsoft/vscode-js-debug/blob/2509223932b4728cba8e46a0934ef6b48302b45c/src/flatSessionLauncher.ts#L74-L90) and [resumes one target](https://github.com/microsoft/vscode-js-debug/blob/2509223932b4728cba8e46a0934ef6b48302b45c/src/adapter/threads.ts#L293-L303). When A and then B stop, [B replaces A](https://github.com/harryy2510/openstorm/blob/e37ecb11e52ec0404279d6f1839befb33d7da3eb/crates/storm-debug/src/client.rs#L715-L736) and continuing B [reports Running](https://github.com/harryy2510/openstorm/blob/e37ecb11e52ec0404279d6f1839befb33d7da3eb/crates/storm-debug/src/client.rs#L886-L894), [disabling Continue](https://github.com/harryy2510/openstorm/blob/e37ecb11e52ec0404279d6f1839befb33d7da3eb/crates/storm-app/src/debug_panel.rs#L259-L263) for A. Keep the latest user stop per live target within MAX_TARGETS and return to the newest remaining stop with fresh inspection when the visible one ends.
- done when: In `debug_sibling_continue`, stop two attached children with identical thread and frame IDs but distinct locals. Continue B with a success alone and separately with a [continued event](https://github.com/microsoft/vscode-js-debug/blob/2509223932b4728cba8e46a0934ef6b48302b45c/src/adapter/threads.ts#L1988-L2006) before its reply. Require Paused on A with a fresh publication revision, new stack and scopes, exact A variables and current watches. Check no automatic resume, exactly one subsequent user Continue to A and Running only after A resumes. Repeat with B stepping, exiting its thread or terminating.
  - `debug_sibling_retirement` stops A, B and C, then checks reverse order and skips hidden stops retired by continued, thread exit or termination. Hold A's sent Continue reply across B's stop and separately across B's retirement. Success retires only that original A stop, rejection leaves it resumable and neither can retire a newer A stop. Release stale inspection successes and errors across reselection without publishing them. Check repeated stops replace one target's slot, internal entry stops stay hidden, both request maps drain and Stop disconnects all live targets. Preserve T195 ordering, D18 and real Node, Chrome and packaged launches.

### T260 Keep type requests alive through server log bursts
- status: done
- needs: T34, T36, T185
- crates: storm-lsp (lib.rs, tests.rs, project.rs tests and mock_server.py)
- scope: The app [discards notifications after sync](https://github.com/harryy2510/openstorm/blob/e37ecb11e52ec0404279d6f1839befb33d7da3eb/crates/storm-app/src/language.rs#L362-L397). With a hover pending, the 33rd unread [window/logMessage](https://github.com/microsoft/language-server-protocol/blob/f0e04f524315ea1e9d431437c6a566abdc1b59cb/_includes/messages/3.17/logMessage.md#L1-L22) [returns Busy from the reader](https://github.com/harryy2510/openstorm/blob/e37ecb11e52ec0404279d6f1839befb33d7da3eb/crates/storm-lsp/src/lib.rs#L433-L443) and [disconnects the session](https://github.com/harryy2510/openstorm/blob/e37ecb11e52ec0404279d6f1839befb33d7da3eb/crates/storm-lsp/src/lib.rs#L169-L174). On a full notification queue discard excess incoming log messages without blocking, increasing capacity or suppressing other transport errors.
- done when: `lsp_log_burst` makes the child send 32, 33 and 1,000 numbered log notifications before two reversed replies. Wait for both exact answers before draining. Require the first 32 notices in order, then an empty queue, delivery of a new log after draining and normal shutdown. Include a queued non-log notice and a server request with an ID while full. Check its matching error response, continued cancellation delivery after draining and unchanged malformed frame and EOF failures.
  - `project_hover_after_logs` opens unsaved Unicode text through ProjectSession, receives the original hover after a burst without draining or retrying, changes the text and checks a distinct answer at the new UTF-16 position on the same live PID. Check one initialize, one open, the exact incremental change and clean shutdown. Retain T185 and pinned TypeScript checks.

### T261 Identify line-ending changes before restoring Local History
- status: blocked
- reason: [#312](https://github.com/harryy2510/openstorm/pull/312#issuecomment-7973440266) reached four fix rounds. [Perf guard](https://github.com/harryy2510/openstorm/pull/312#issuecomment-7973252467) flagged cold start and scroll p50 and p99. The [fourth investigation](https://github.com/harryy2510/openstorm/pull/312#issuecomment-7973406079) could not establish the cause.
- needs: T61, T163, T187
- crates: storm-app (local_history/panel.rs and mounted tests, git_panel/diff_rows.rs rendering)
- scope: [T187 detects ending-only changes](https://github.com/harryy2510/openstorm/blob/e37ecb11e52ec0404279d6f1839befb33d7da3eb/crates/storm-git/src/diff.rs#L391-L407), but [alignment strips the endings](https://github.com/harryy2510/openstorm/blob/e37ecb11e52ec0404279d6f1839befb33d7da3eb/crates/storm-app/src/git_panel/diff_rows.rs#L82-L91) before [Restore becomes available](https://github.com/harryy2510/openstorm/blob/e37ecb11e52ec0404279d6f1839befb33d7da3eb/crates/storm-app/src/local_history/panel.rs#L389-L411). Use the [original tokens](https://github.com/harryy2510/openstorm/blob/e37ecb11e52ec0404279d6f1839befb33d7da3eb/crates/storm-git/src/diff.rs#L251-L267) on the comparison worker to label both sides of paired changed rows with differing endings as LF, CRLF, CR or no final newline, visible before clipped text.
- done when: Mounted `history_ending_labels` compares `kept\rline\r` with the same second line ending in LF, CRLF and no newline. Assert the visible Current and Saved labels on row two, equal displayed source text, correct first change and no labels on row one. Reverse the sides. Restore and undo once, checking exact bytes, unchanged disk and T163 invalidation of labels and Restore after a split edit.
  - `history_ending_alignment` checks mixed endings after an insertion and deletion, empty lines, a simultaneous text and ending change, and a 200,000-emoji final row. Verify independent line numbers, no labels on absent sides or matching endings, bounded excerpts and labels visible without scrolling horizontally. Keep ordinary Git rows, T187 limits and BOM refusal unchanged. Leave [#234](https://github.com/harryy2510/openstorm/pull/234) excerpt selection separate and avoid source scans during paint.

### M4 Working tree diffs, Project listings and Vitest line selection

Start T262, T263 and T264 independently, one PR each under about 800 changed lines. Use separate Git, Project and Run test modules. Link the failing regression and passing correction in Actions, Linux and macOS results and ordinary paired Mac report by head, tested merge, supplying main, run and attempt. Require all three results on the T66 candidate. Preserve existing prerequisites, blockers, D14, D15, reference budgets and T67.

### T262 Keep staged and unstaged diffs in the worktree selected by status
- status: todo
- needs: T49, T50, T235
- crates: storm-git (diff.rs and tests), storm-app (git_panel.rs mounted tests)
- scope: Both the [panel](https://github.com/harryy2510/openstorm/blob/7c2586fdba9922814686787aae2ef11f32815255/crates/storm-app/src/git_panel.rs#L738-L760) and [gutter](https://github.com/harryy2510/openstorm/blob/7c2586fdba9922814686787aae2ef11f32815255/crates/storm-app/src/git_panel.rs#L806-L843) pass the status root to [diff_file](https://github.com/harryy2510/openstorm/blob/7c2586fdba9922814686787aae2ef11f32815255/crates/storm-git/src/diff.rs#L131-L149), which can read the parent index if nested Git metadata moves. Apply the [existing root check](https://github.com/harryy2510/openstorm/blob/7c2586fdba9922814686787aae2ef11f32815255/crates/storm-git/src/lib.rs#L203-L212) before reading either layer, retaining upward discovery for status.
- done when: `git_diff_root` gives nested and parent repositories the same relative path with distinct HEAD, index and disk versions. Capture the nested status root, move its metadata aside and require NotRepository for both layers using that root. Verify exact parent diffs when requested explicitly and exact nested diffs after restoration. Include a staged rename with matching old and new names, a detached linked worktree, scoped status from a subdirectory and cancellation. Keep driver isolation and content limits.
  - Mounted `git_diff_before_refresh` holds watcher delivery across removal after loading nested status. Select each layer in the Git panel and require an unavailable notice and no comparison rows. Trigger a fresh gutter read with the parent's after text identical to the open nested buffer but a different changed line. Require no markers. Check the original and restored nested reads show only their own rows and markers.

### T263 Discard superseded Project directory listings
- status: todo
- needs: T6, T17, T75
- crates: storm-app (lib.rs directory loading and dedicated Project tests)
- scope: A [watcher batch](https://github.com/harryy2510/openstorm/blob/7c2586fdba9922814686787aae2ef11f32815255/crates/storm-app/src/lib.rs#L1455-L1470) can start another read while [the first is pending](https://github.com/harryy2510/openstorm/blob/7c2586fdba9922814686787aae2ef11f32815255/crates/storm-app/src/lib.rs#L1168-L1199), and [expansion alone](https://github.com/harryy2510/openstorm/blob/7c2586fdba9922814686787aae2ef11f32815255/crates/storm-workspace/src/tree.rs#L141-L157) lets an old result replace the new rows or collapse a reopened folder. Accept only the latest request per expanded directory and retire descendant requests on collapse, keeping reads on workers.
- done when: Mounted `project_listing_order` holds a completed listing before foreground delivery, replaces old.ts with new.ts and delivers a create and removal batch for that directory. Publish the newer listing first, then release the old success or error separately. Require exactly new.ts, still expanded, with no change to a sibling's independent listing. Repeat with the old result arriving while the new request is pending and verify the latter still publishes.
  - Mounted `project_listing_reopen` collapses and reopens the directory and separately its ancestor while a child read is held. Re-expand the child, finish a fresh read and release the old success or error. Check exact visible paths and loaded counts, current failure followed by successful click retry, and no retained request entries after repeated collapse or completion. Retain the closed-folder and 50,000-entry virtualization tests.

### T264 Suppress a Vitest gutter action when a dynamic name shares its line
- status: todo
- needs: T55, T252, T257
- crates: storm-analysis (vitest.rs), storm-app (run_panel/tests)
- scope: With `const name = 'b'` in scope, `test('a', fn); test(name, fn)` leaves [only the first declaration](https://github.com/harryy2510/openstorm/blob/7c2586fdba9922814686787aae2ef11f32815255/crates/storm-analysis/src/vitest.rs#L37-L62) for the [gutter](https://github.com/harryy2510/openstorm/blob/7c2586fdba9922814686787aae2ef11f32815255/crates/storm-app/src/run_panel.rs#L383-L406), but [Vitest selects both by line](https://github.com/vitest-dev/vitest/blob/v3.2.4/packages/runner/src/utils/collect.ts#L42-L74). Account for nonliteral names on recognized Vitest calls when determining ambiguity without evaluating expressions or offering dynamic markers.
- done when: `vitest_dynamic_collision` pairs a static call with an identifier or interpolated template in both orders, including aliased tests, namespace suites and supported modifiers. Suppress the static marker on that row only. Keep adjacent static calls, exact Unicode spans and labels, shadowed and non-Vitest controls, and no markers for dynamic calls alone. Cover the 512th marker with a dynamic neighbor on either side and a long run of dynamic calls before a unique static one. Keep bounded marker storage and avoid rescanning the file per call.
  - Mounted `vitest_dynamic_gutter` waits for a known marker in a CRLF test file, then checks neither a marker nor a RunCurrentTest launch on mixed rows. Separate those calls onto different lines and reload. Require only the static actions, with exact labels and recorded canonical file and one-based line for each launch. Preserve edit invalidation and existing ambiguity checks.
