# Decisions

One entry per decision that SPEC.md does not already make. Newest first.

Format: `## D<n> <title> (<date>)`, then context, decision and consequences in a few lines each.

## D32 Ordinary Scroll CPU uncertainty (2026-12-22)

- T95 preserves wall samples but cannot identify CPU spent inside their boundaries. Record thread CPU between two reads just outside D14, and the sum of both extra wall intervals.
- With absolute error at most e per reading, the CPU delta has uncertainty 2e and the two extra intervals together 4e. Widen both ends by 6e, with zero as the physical lower bound. Reject an impossible CPU delta against the outer wall interval plus 4e, or any overflow.
- Clock resolution supplies no accuracy guarantee. Store unknown accuracy and range on hosted Macs. Preserve the observed delta and gaps. Separate observer controls cannot establish a cause, correct a measurement or clear a historical gate.

## D31 Choose one source from a Run frame (2026-12-21)

- Run receives text. Different [CallSites](https://v8.dev/docs/stack-trace-api) produce [identical lines](https://github.com/harryy2510/openstorm/actions/runs/50883920436/job/157062400257#step:17:1) on Node 24.24.0, V8 13.6.233.17-node.66. The [formatter](https://github.com/nodejs/node/blob/v24.24.0/deps/v8/src/objects/call-site-info.cc#L864-L897) adds the name wrapper and async marker without escaping the fields. These choices deliberately exclude the competing readings in [#244](https://github.com/harryy2510/openstorm/blob/b005ed4aeedc10fc1430163594027b07af8a510f/docs/run-frame-collisions.md).
- For `at render (preview/v2).draw (a)b.mjs:2:9)`, take `render (preview/v2).draw` as the name and `a)b.mjs` as the source. Keep literal parentheses and groups within a source. Reject `at render (preview/v2).draw (https://example.org/start.mjs:2:9` even though an anonymous script can print it. With the close, pass the whole HTTPS URL to the resolver for rejection.
- Only after `at `, prefer the async marker in a bare frame. Keep `at async (source:2:9)` as a function named async. Resolve the file URL to its canonical project file and refuse HTTPS even with matching cwd files. Without the frame marker, keep both async-prefixed paths literal.
- Choose once from syntax before any filesystem access. Never try another split or a literal fallback if the chosen source fails. The blocked reviews and production integration prerequisites remain in force.

## D30 Close after a save (2026-12-21)

- Undo can return to the last saved version while another snapshot is writing. Keep the owner protected until that write settles. Only successful writes advance the saved version.
- A close response belongs to the accepted input across all splits. Count queued edits on receipt and include formatting requested by that save. Retire the request on new input, failure or a replacement prompt. An ordinary Save remains independent.
- Track outstanding owners for window close and Quit. Each notification settles only its own entry. The final successful owner releases the request.

## D29 File changes across a save (2026-12-21)

- A replacement can produce just one watcher batch before foreground save completion. Keep one pending read per document through the entire save queue. A later batch invalidates an outstanding read.
- Count successful writes separately from edit versions. A save can start and finish during a read without changing that version. Compare disk on a worker against the snapshot from load, accepted reload or successful save. Move File supplies its own disk text until the next save.
- Keep a watcher conflict through Undo until a successful write, a matching read or an accepted reload resolves it. Clean history alone says nothing about disk equality.
- Close retires the owner. Never apply an earlier owner's read to a reopened path, even if the versions match.

## D27 Snapshot lint in Problems (2026-12-16)

- A project runs one Problems job at a time. An edit or final tab close signals cancellation immediately. Keep the slot until the worker has reaped its helper. Dropping the project also signals cancellation.
- A file can reopen with its old version. Match both the version and the rope before publishing findings, fixes or errors.
- Keep native Oxlint and TypeScript findings when type-aware lint fails. Show the first current failure in the header even when the row limit hides its file. Replace the status on the next snapshot.

## D26 Ordinary editor stderr retention (2026-12-16)

- A later round used to erase an earlier session's stderr. Keep a 64 KiB prefix per role, round and session, including a truncation marker on overflow. Three paired rounds retain at most 768 KiB of editor stderr.
- End capture at app teardown. Shut down the shared Unix socket writer and drain queued data so a helper holding stderr cannot stall the harness or invalidate a complete session.
- Write the index after each attempt so diagnostics survive a failed run. Only validated sessions get report offsets. Keep the index separate from D15 reports and gate inputs.

## D25 Run interpreter selection (2026-12-16)

- Finder launches can lack the [Homebrew directories](https://docs.brew.sh/Installation). Use absolute PATH entries first, then the Apple silicon and Intel bin directories on macOS.
- Inspect the manager's first 512 bytes for an env-node shebang. Resolve the manager before prepending an explicit Node directory. Reject an override that the wrapper cannot select by name. Direct Node and Vitest runs accept renamed executables.
- Accept simple literal assignments before node in [env -S](https://www.gnu.org/software/coreutils/manual/html_node/env-invocation.html) launchers. Reject PATH changes and unsupported split syntax so the launcher cannot silently replace the selected interpreter.
- Pass an explicit Node path to /usr/bin/env as an absolute command with literal assignments, interpreter flags and the original manager path. A stale shim can pass access checks and still let a name lookup fall through to a different Node. Reject '=' in the override for these wrappers because env parses that argument as an assignment.
- [Empty PATH entries can search cwd](https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/V1_chap08.html). When a direct override needs no search and no directories remain, use /dev/null as a non-searchable child PATH.
- For Node and Chrome debugging, check the resolved child PATH for executable sh and pgrep before starting the adapter. The pinned adapter needs both to stop a process tree, including a detached browser after a failed attach. Reject missing tools instead of appending directories that could change Node selection.

## D24 Private reference dispatch (2026-12-16)

- A public PR must never schedule work on the owner's MacBook. Ship an inert template and require a protected private workflow and a runner group restricted to that workflow and ref.
- The owner dispatches one reviewed main SHA. Pin helpers independently of the candidate. Keep retrieval credentials out of measurement, check the exact published pair and upload evidence under the private run and attempt even on measurement failure.
- D15 still requires actual reference results and a manual inactive CPU assessment. Without runner isolation, leave the gate open.

## D23 Large-file paint evidence (2026-12-15)

- Use separate plain-text processes for typing and scrolling in each fixture and wrap mode. Oversized files may never get syntax colors. Start after a ready paint with actual row breaks when wrapping is on.
- Require 1,000 insertions or 1,000 eight-cell or eight-row moves. A delayed change counts as missed once. Keep its timer running through layout until the matching revision and viewport paint. Reject incomplete sessions even on the hosted Mac.
- Keep the paired comparison, idle check and Git and Run workload separate. The hosted run shows absolute timings. The D15 reference gate requires typing p99 below 8 ms, zero misses and no scroll frame over 1/120 s.

## D22 Soft wrap belongs to each editor view (2026-12-15)

- Alt+Z toggles visual wrapping for one pane. A split inherits the initial mode and can change it independently. With wrapping off, even minified lines use the horizontal viewport.
- The owner retains a split while its accepted input waits for reflow. Refuse reload until that input drains, count pending edits when closing, and defer saves so they include the final text.
- Wrap at the last character that fits the grid. A shared boundary belongs to the next row. Continuations restart tab stops and omit the gutter number and actions. Use the same bounded combining-mark walk as painting.
- Use cell columns for vertical movement even when every row fits. A queued gutter action keeps the painted source offset in its pane through reflow. An earlier edit invalidates test and fold markers. A breakpoint then uses the edited row under the pointer.
- Reflow on a worker keyed by rope identity, fold generation, mode and width. A manual scroll overrides a pending caret reveal. Preserve the receiving pane’s source offset and fractional scroll through shared edits. Up to 512 wrapped lines use strides or individual break bitmaps. Beyond that, two flat bitmaps index all visible line and row starts, bounding foreground disposal even for millions of short tabbed lines.

## D21 Native workspace navigation (2026-12-15)

- The project tree and tabs inherited a larger type size than the code. Their backgrounds blended into the editor and most tool windows were only discoverable through menus or shortcuts.
- Use 13 px navigation text, 24 px tree rows, a 36 px tab and project header, and a 30 px tool bar below the work area. Reuse shared theme colors and draw original icons inline. Keep the native window frame and the user's editor font.
- Hiding Project retains its state. The file format comes from the active editor's stored metadata. No extra editor subscription or timer is needed.

## D19 User preferences across windows (2026-12-15)

- Store editor settings in a single user TOML file under the macOS Application Support directory or the XDG configuration directory. Open it in a normal editor tab with a template of available shortcuts. Saving applies the latest valid revision to every window.
- Limit the file to 64 KiB. Invalid shortcuts and unavailable monospace fonts fall back to the bundled defaults. A malformed file leaves the current settings intact.

## D18 Build the external JavaScript debugger's stdio entry point (2026-12-14)

- The Microsoft js-debug v1.151.0 standalone release bundles its socket server. OpenStorm's debugger uses the separate stdio `flatSessionLauncher.js`. CI builds it with the upstream `flatSessionBundle` target from the checksum-verified tag commit and npm lock file, with install scripts disabled. Node and the adapter run out of process.
- The root DAP session omits `sessionId`. Child messages carry the adapter's ID and responses must match the request's ID, command and session. The upstream `attachedChildSession` request announces a child without expecting a response. Close launched children before waiting for root disconnect, then stop and reap the adapter even if Node keeps handles open after disconnect.
- On Unix use two anonymous pipes, one for the adapter's stdin and one for stdout. Make only the parent ends nonblocking. Both transport workers also poll a separate Stop pipe. After reaping the adapter, write one byte to the Stop pipe before joining either worker. Leave the byte unread so both workers wake even if another process keeps the inherited stdio peers open.

## D20 Parallel delivery with one task per PR (2026-12-15)

- A failed check on a batch held up unrelated features. Shared local builds also queued on Cargo locks.
- Supersede D7 batching and D13 solo delivery. One orchestrator dispatches independent tasks concurrently and refills capacity as work returns. Open a separate ready PR immediately for each task. GitHub Actions runs all validation. The watchdog recovers interruptions.
- Keep every required job, exact-head verdict, fix limit and reference budget.

## D17 Continue delivery while owner validation is pending (2026-12-14)

- Context: M1 shipped and passed its reference benchmarks. Waiting for the owner's workday halted delivery even though M2 had independent work.
- Decision: Track owner validation in HANDOFF and close milestones in order once their evidence is present. Start subsequent plans and eligible tasks while validation runs. Keep one persistent delivery goal in the agent host and resume using the queue on main, exact-head PR and CI state, and the recorded worktree for in-progress changes.
- Consequences: T30 records the measured benchmark and publishes the manual checklist. The workday stays pending until the owner reports it. Per-PR review and performance requirements and the reference budgets still apply.

## D16 Formatter libraries and configuration (2026-12-14)

- TypeScript, TSX, JavaScript and JSX use Oxc's formatter directly. The workspace pins the unpublished library and its sibling crates at `f6bebcc93578755daa0e9701e19090cefb0fd284`. Later Oxc consumers should use the same revision.
- The formatter reads supported options from the nearest `.oxfmtrc.json` or `.prettierrc`. Its JSON and JSONC printer is in Rust because the Oxc formatter library handles JS-family source. The formatter produces byte-range replacements suitable for a single editor undo group and runs on a background executor.

## D15 Where perf is judged (2026-12-14)

- Context: SPEC sets the budgets on an M-series MacBook. On the owner's M4 Max every budget passes (cold start 177 ms, open to highlight 173 ms, keystroke p99 5.2 ms, no dropped scroll frames, 78 MB). The same binaries on GitHub's free macOS runner, an M1 VM with no GPU acceleration, start about 3.5 times slower (630 ms) and drop scroll frames now and then. Between runs on the same commit that runner's cold start ranged from 199 to 653 ms, so a baseline stored from one run says little about the next.
- Decision (owner): keep the free runner and gate only regressions there. Each PR is measured side by side with main's last `macos-binaries` artifact on the same VM, in alternating rounds, and fails on a metric more than 5% and more than its noise floor worse than main. Budgets are shown on the VM, not gated (`storm-perf compare --budgets show`). They are gated on the reference MacBook (`--budgets gate`), which every milestone needs green, and which the perf check uses when a PR could move a budget the VM cannot settle. With no main artifact, CI compares the PR with itself and proves the gate fails a 3 ms injected slowdown (`OPENSTORM_PERF_DELAY_US`).
- Consequences: no `perf/baseline.json`. The macOS job runs about 5 minutes longer. A PR that changes the perf session protocol cannot be measured against an older main; it says so in its PR, and the perf check runs it on the MacBook. Count metrics (dropped frames, missed keystrokes) are the mean per session, and a rise must also exceed three standard deviations of Poisson counting noise: on the first CI run, the PR measured against itself dropped 13 then 16.33 frames per session. Frame-time percentiles are also kept per session, and every PR session must be worse than main's worst session by the 5% and the floor: on the second, the same commit's scroll p50 moved +7.2% and its keystroke p50 -14.2% in one job. A third run of the identical binary measured open at 584 ms versus 650 ms with grouped measurements. Startup and open now alternate binary order for each adjacent pair, and an increase beyond the existing thresholds has to recur across enough pairs for a one-sided sign test (12 of 15 pairs in CI). Idle CPU and RSS are measured separately after timed sessions. A 3 ms injected delay still fails every metric it touches, so the VM catches large slowdowns, and small ones are left to the MacBook run.

## D14 How the perf harness measures (2026-12-14)

- Context: T8 and T9 need numbers that a 5% gate can rely on, from a CI runner that is a shared VM, without hooks in GPUI itself.
- Decision: the app has a perf mode (`OPENSTORM_PERF=<session>`, `crates/storm-app/src/perf.rs`) that runs one scripted session and prints JSON lines; `storm-perf` starts it once per session and times, samples and compares from outside.
    - Frame time is the main-thread work a change costs: a change is dispatched in an `on_next_frame` callback, which GPUI runs at the start of a frame before it draws, and the editor's paint probe stops the clock at the end of its paint in that same frame. Waiting for the display refresh and the GPU present are not counted. A change that paints no frame before the next is dispatched counts as missed, and a missed scroll step counts as a dropped frame.
    - For Type and ToolType, GPUI can repaint a dirty window before delivering input. Start before the injected delay. Count only the first successful paint of the focused editor's edited revision with the expected character and visible caret. Keep a synchronous paint's timestamp until the handled dispatch confirms that edit. Retire a missing match at the next step, including the final key.
    - Cold start runs from spawn to the start of the second frame, so it may be late by one refresh but never early. Open-to-highlight runs from spawn to the first painted frame with syntax colors, so it includes startup.
    - Medians over `--runs` (default 3) for cold start and open; p50 and p99 over 1,000 keystrokes and every scroll step of a 10,000-line file. The files are generated TypeScript, not the downloaded fixtures, so the run needs no network.
    - A regression fails only when it is over 5% and also over the metric's noise floor (`crates/storm-perf/src/lib.rs`, `METRICS`), so a 0.3 ms p50 cannot fail on 0.02 ms of jitter. Budgets themselves have no tolerance.
    - A baseline from another `<os>-<arch>` host is ignored and the run is checked against budgets only. Where the baseline comes from is D15.
- Consequences: frame times do not show GPU-bound regressions; those need a GPU timer later. Idle CPU and RSS are read with `/proc` on Linux and `ps` on macOS, so no unsafe code is needed. Numbers from Linux under Xvfb use software rendering and are only a hint.

## D13 The OpenStorm agent does the work itself (2026-12-14)

- Context: the owner wants the OpenStorm agent to do the work, not hand tasks to Claude Code sessions and subagents and relay their output ("you do the job and update claude md"). Hand-offs cost a round trip per step, the sessions could not run cargo or gh, and the agent could not answer for the code.
- Decision: the agent writes the code, builds, tests, reviews, perf-checks and merges in its own session. The role files in `.claude/agents/` become checklists it reads before each step. It posts `REVIEW` and `PERF` keys itself after going through `reviewer.md` and `perf-guard.md` at that head and running the benches that cover it. gate.sh and the merge rule are unchanged: CI green on linux, macos and agent-scripts, both keys for the head, mergeable.
- Consequences: CLAUDE.md "Who does what", "The loop", "Fix rounds" and the comment protocol table changed to match. The PR #4 lesson in HANDOFF now concerns fix rounds carrying exact items.

## D11 Editor highlighting runs one coalesced job at a time (2026-12-13)

- Context: T14 wires `storm-syntax` (D8) into the editor. A reparse of a 5,000-line file takes about 15 ms, over the 8 ms keystroke budget, so it cannot run on the main thread.
- Decision: `storm-editor/src/highlight.rs` holds the state. The editor records each edit as a tree edit (byte offsets and rows from the rope, before the change) and bumps its own text version. One job at a time owns the tree, the queued edits and a rope clone, and runs on the background executor. Edits that arrive meanwhile queue (at most 1,024, then the next job parses from scratch) and go into one follow-up job. A result is kept only if its version is the current one; otherwise it is dropped, but the tree it returns is kept, so the follow-up stays incremental. Until the result arrives, the spans held are moved with each edit, so colors stay on their words. Undo and redo report every edit in application order from the buffer history, so colors stay on unchanged text and the next parse is incremental (T28). The version is the editor's own counter, because `Buffer` has no public version and `snapshot()` needs `&mut` and ends the undo group. A job highlights the visible lines plus a margin (at least 20 lines each side, at most 256 KiB of text); scrolling past it starts a job with no reparse. The paint step looks up spans by binary search and converts bytes to cells while it clips each line. Buffers over 8 MiB are not highlighted. The tree is built in the first job, so the query compile is off the main thread.
- Consequences: the first frame of a file paints plain text and colors arrive when the first job ends. Lines past the 256 KiB cap of one job stay plain. A file with lone CR line breaks has rows that differ from the parser's (`\n` only), which can make an incremental reparse less exact. Colors come from the `storm-syntax` theme and the text, background and caret colors stay the editor's.

## D10 Project tree listing and Cmd+W with tabs (2026-12-13)

- Context: T6 adds the project tree and editor tabs. SPEC names the default exclusions but not how the tree lists or what Cmd+W does with tabs.
- Decision: the tree lists one directory level per expand with the `ignore` crate (`.gitignore` of the directory and its parents, dot files shown, `.git` and the SPEC exclusions `node_modules`, `dist`, `build`, `.next`, `coverage`, `.turbo` hidden when they are directories). Listing runs on the background executor and the tree state takes the result. Collapsing drops the listing, so the next expand shows the disk again. Cmd+W closes the active tab; with one tab or none it closes the window. Ctrl+Tab goes to the next tab and wraps.
- Consequences: no file watcher yet, so a listing is stale until the directory is collapsed and expanded. Closing a modified tab drops its edits without asking, as closing the window already does. Rows are not virtualized, so a directory with tens of thousands of entries renders slowly until a list element replaces the plain column.

## D9 Editor actions, undo groups and save queue (2026-12-13)

- Context: T4 binds the core keymap to GPUI actions and adds Cmd+S. The T12 review (D12) left save ordering to T4: two saves finishing out of order could mark the buffer saved at an older version.
- Decision: action ids are `editor::<Name>` and never change meaning once shipped. Each typed char or key is its own undo group for now. No IME composition or dead keys yet, since no platform input handler is registered. A Cmd+S during a running write is queued, not dropped: one fresh save starts when the write ends if the buffer is still modified, so saves of one buffer never overlap. Drag autoscroll uses a 16 ms timer that runs only while a drag is outside the viewport.
- Consequences: coalescing typed runs into one undo step, IME and dead keys are later work. The headless drag test calls the autoscroll tick directly, because the test clock does not advance on its own.

## D8 Highlighting runs the query on our own incremental tree (2026-12-13)

- Context: T5 needs a reparse per keystroke. `tree-sitter-highlight` parses the source from scratch on every call (`highlight.rs` 0.27.2, `HighlightIterLayer::new`, passes `None` as the old tree), so it cannot be incremental.
- Decision: `storm-syntax` keeps a `tree_sitter::Tree` per document, applies `Tree::edit` and reparses with the old tree, and runs the grammars' bundled highlight queries over the visible byte window with `QueryCursor`. Capture precedence copies `tree-sitter-highlight`: a later pattern wins for the same range, and a nested capture wins over its parent. Output is flat, non-overlapping spans. Columns are bytes. JSON keys get one extra pattern appended so they win over the generic string pattern. Theme colors are our own palette (no intellij-community values), checked for 4.5:1 contrast.
- Consequences: no locals query, so `(#is-not? local)` guards are ignored and a local named `console` is still `variable.builtin`. No injections (no HTML in template strings). `tree-sitter-highlight` is not a dependency.

## D7 Batch PRs (2026-12-13)

- Context: most tasks are small, and every PR pays for a full CI build, a review and a gate pass. The owner's rule: do more work in fewer PRs, think of 5 or 6 PRs in one, build once, and run the work in parallel.
- Decision: the orchestrator bundles 5 or 6 ready tasks (same pick rules as before) into one batch branch `agent/batch-<name>`. Their Implementers run in parallel in separate worktrees, with no fixed cap, sized to the server. The orchestrator merges their branches into the batch branch, builds and tests once, and opens one PR. That PR goes through one Reviewer, one Perf guard if any crate in it needs one, and the gate. It sets every bundled task to `done`. Fix rounds name the task id of each item. The two-key gate, comment protocol and hard rules are unchanged.
- Consequences: one CI run covers the whole batch, but one failing item holds the batch, so tasks with overlapping crates or a needs link stay in separate batches. A blocked item is removed from the batch and returned to `todo` rather than blocking the rest.

## D12 Buffer save and undo history (2026-12-13)

- Context: T12 makes saves independent of the live buffer and bounds the history kept per document.
- Decision: keep at most 100 groups and 8 MiB of recorded edit text and edit records per buffer. Evict the oldest groups first. Drop a group in full if it exceeds the cap by itself.
- Consequences: a save syncs the temp file and atomically replaces the target. This preserves permission bits. Inode metadata such as ownership, ACLs and xattrs, hard-link identity, and durability of the directory entry after power loss are outside this save contract. A caller should serialize saves for one buffer so saved-version updates follow the on-disk write order.

## D6 xtask finds the workspace root at run time (2026-12-13)

- Context: `env!("CARGO_MANIFEST_DIR")` bakes the build-time path into the binary. Worktrees share one `CARGO_TARGET_DIR`, so one worktree's xtask binary can run from another worktree and would write fixtures into the wrong checkout.
- Decision: xtask reads the root when it runs. The search starts at the current directory, because that is the checkout the caller is working in, and walks up to the nearest directory holding `Cargo.toml` and `xtask/Cargo.toml`. `OPENSTORM_ROOT` overrides the search and must name an existing directory. If neither gives a root, xtask exits non-zero with "cannot find the workspace root".
- Consequences: tests run the real binary (`CARGO_BIN_EXE_xtask`) with `OPENSTORM_ROOT` set to a temp dir. xtask also clears `GIT_DIR`, `GIT_WORK_TREE` and `GIT_INDEX_FILE` for its git calls, so running from a git hook cannot touch the enclosing repo.

## D5 One orchestrator, no run lock (2026-12-13)

- Context: the run lock (`scripts/agent/lock.sh`) existed because hourly cloud runs could overlap. Each review of it found a new race, and the harness it was built for is gone.
- Decision: the OpenStorm agent on agentes.chat is the only orchestrator and owns every agent PR, branch and worktree. It runs continuously, with passes driven by events (a subagent returning, CI finishing) and at least every 10 minutes. The lock script, its tests and the `agent-lock` branch are removed. Roles whose harness cannot run `gh` hand their PR body or comment back as a file, and the orchestrator posts it unchanged.
- Consequences: never start a second orchestrator; the owner stops the old one before any handover. The two-key gate, the comment protocol and fix-round rules from D2 are unchanged. This supersedes the lock parts of D2's amendment.

## D4 Editor layout on a monospace grid (2026-12-13)

- Context: T3 needs caret placement and click hit-testing that headless tests can check without a real text system.
- Decision: the editor lays text out on a grid of one cell per char, sized from the bundled JetBrains Mono advance; layout math lives in `storm-editor/src/layout.rs` with no GPUI types. A tab advances to the next 4-cell tab stop. Caret x, selection rects, hit-testing and the clip of long lines all map a char column to a display column through `display_column`, and the clipped text has its tabs expanded to spaces so the shaped width matches the grid. Only the first screen width of each line is scanned or shaped, so frame cost does not grow with line length.
- Consequences: wide glyphs from fallback fonts (CJK, emoji) and combining marks still drift from the caret (a task in TASKS.md covers them). Vertical layout uses f64 so line positions stay exact at millions of lines. T15 maps wide chars to two cells and combining marks to none with `unicode-width` per char; ZWJ emoji sequences and variation selectors still count per char, not per cluster.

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
    - (Superseded by D5.) The lock was a heartbeat (`scripts/agent/lock.sh`): beaten every pass, stale after 10 minutes, taken and released with `--force-with-lease`, released by a backdated `unlock` commit rather than deletion.
    - The gate is one script (`scripts/agent/gate.sh`) so every harness applies it the same way. It counts only comments from the owner account, because the repo is public, and any `CHANGES` or `FAIL` verdict for a head blocks it even if an approval follows. A cancelled CI job is re-run by the orchestrator, not handed back as a failure.
    - Reviewer and Perf guard start as soon as a head is pushed, in parallel with CI.
    - "2 failed attempts" means 2 fix rounds that left an item they were handed unfixed (or 4 rounds in all), tracked with `ATTEMPT` comments, one per handed-back head. New findings in a later review do not count against a round.
    - Tasks carry a `crates` field so parallel picks can be checked mechanically.

## D1 Name: OpenStorm (2026-12-13)

- Context: the name should say "open WebStorm" without using JetBrains trademarks.
- Decision: OpenStorm, with a not-affiliated notice in the README.
- Consequences: never use JetBrains, WebStorm or IntelliJ in product names, crate names or the UI.
