---
name: testing
description: OpenStorm test layers, conventions, worst-case inputs and flaky-test policy, with the patterns already used in the repo. Read before writing or changing any test.
---

# Testing in OpenStorm

A test exists to fail when the behavior breaks. Reviewers check this by asking whether the test would still pass with the feature's key line deleted; if it would, it is not a test.

## Debug sibling pauses

Give attached children the same thread, frame and variable IDs. The controlled adapter checks the session on every request and returns distinct local and watch values for each inspection (`crates/storm-debug/src/mock_adapter.py:404-475`). Hold a Continue across another stop and release it while the original is hidden, reselected or replaced (`crates/storm-debug/src/client/tests/siblings.rs:166-207`). Drain the one-slot notification channel before delivering an obsolete reply so a spurious wake cannot hide behind an earlier publication. For commands still in the queue, submit through DebugSession::send, retire the visible target before drain_step and check that the adapter sequence stays unchanged until a fresh Continue (siblings.rs:124-160).

## Layers

| Layer | Tool | Where | Runs on |
| --- | --- | --- | --- |
| Unit | cargo test | `mod tests` next to the code, or `src/tests.rs` | Linux and macOS CI |
| Property | proptest | `tests/props.rs` per crate: buffer, offsets, ranges, edits | Linux and macOS CI |
| Snapshot | insta (add as a dev-dependency when first needed) | highlight spans, analysis output; files in `snapshots/` | Linux and macOS CI |
| Headless UI | GPUI test context | views, actions, keymap dispatch | Linux and macOS CI |
| Golden fixtures | `cargo xtask fixtures` repos | analysis, search, tree loading on real code | Linux CI |
| Type server | pinned TypeScript 7 binary | LSP client and lifecycle | Linux CI |
| Benchmarks | `benches/` with `harness = false`, storm-perf | budgets | macOS CI decides |

## Execution

Write tests alongside code. GitHub Actions runs all checks in `.github/workflows/ci.yml`. Commands below describe CI fixtures only. Do not execute them locally.

## Patterns in use

- For a real Chrome debug session on Linux, set `OPENSTORM_JS_DEBUG` to the pinned bundle's `src/flatSessionLauncher.js` and `OPENSTORM_CHROME` to the Chrome executable. Install `xvfb xauth dbus-daemon dbus-bin` on Ubuntu. CI sets `OPENSTORM_TEST_CHROME_WINDOWED=1` and runs [dbus-run-session](https://dbus.freedesktop.org/doc/dbus-run-session.1.html) inside `xvfb-run -a`. In that same session, [dbus-send --session --print-reply](https://dbus.freedesktop.org/doc/dbus-send.1.html) must receive a `ListNames` reply before the shell executes `cargo test --locked -p storm-debug js_debug_ -- --ignored` (.github/workflows/ci.yml:116-125). This starts sandboxed Chrome on X11 with automation enabled and no desktop keyring or search-choice prompt in the disposable test profile (`crates/storm-debug/src/client.rs:1204-1221`). Only the Xvfb fixture passes `--disable-gpu`. Chrome 159 skips [early GPU channel setup](https://github.com/chromium/chromium/blob/159.0.8154.58/content/browser/browser_main_loop.cc#L1486-L1494) and [hardware acceleration modes](https://github.com/chromium/chromium/blob/159.0.8154.58/content/browser/gpu/gpu_data_manager_impl_private.cc#L478-L505) on this display without DRM or DRI3. Keep the X11 window and browser sandbox. The pinned js-debug launcher waits for a page before navigating (`src/targets/browser/browserLauncher.ts:286–305`). Its root `launch.timeout` defaults to 10,000 ms and covers browser startup as well as that wait (`src/configuration.ts:881`, `src/binder.ts:242–255`). OpenStorm sends 20,000 ms for Chrome only. Keep the fixture’s 30 s deadline and check the serialized launch arguments without sleeping. CI prints the Chrome version and tails `CHROME_LOG_FILE` on failure, preserving the original exit status. Without `OPENSTORM_TEST_CHROME_WINDOWED` the fixture uses headless Chrome. Both paths check the mapped breakpoint, watch, step, console result and process teardown.

Headless GPUI test (storm-app, `src/lib.rs`). The crate needs `gpui-kit = { workspace = true, features = ["test-support"] }` under `[dev-dependencies]`.

```rust
#[gpui_kit::test]
async fn opens_one_window_and_cmd_w_closes_it(cx: &mut TestAppContext) {
    cx.update(init);
    let task = cx.update(open_main_window);
    cx.run_until_parked();
    let window = task.await.expect("main window opens");

    cx.simulate_keystrokes(window.into(), "cmd-w");
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
}
```

To reproduce input arriving during a pending layout, pass the whole key sequence to `VisualTestContext::simulate_keystrokes` in one call. GPUI drains the executor after the sequence (`gpui-pre` 0.3.16, `src/app/test_context.rs:651–662,956–957`).

Other calls verified there: `cx.dispatch_action(window.into(), Action)`, `cx.key_bindings().borrow().bindings_for_action(&Action)`, `cx.is_action_available(&Action)`, `cx.get_menus()`. The test platform's `quit()` does nothing and OS appearance changes cannot be simulated; see the gpui skill.

Model-based property test (`crates/storm-buffer/tests/props.rs:47`): apply generated edits and group boundaries to the buffer and a plain `String` model. Keep a model state per undo group and compare the text after each edit, each undo and each redo. Check that both stacks are exhausted at the expected points.

For a disappearing save target, load through the link and remove only its referent after editing. [symlink_metadata](https://doc.rust-lang.org/std/fs/fn.symlink_metadata.html) inspects the final entry even when following it fails. Compare the [read_link](https://doc.rust-lang.org/std/fs/fn.read_link.html) result as an OsStr to catch changes to the exact spelling. Restore the referent and retry the original snapshot (`crates/storm-buffer/src/tests.rs:155-209`).

Concurrent save test (`crates/storm-buffer/src/tests.rs:303`): use `std::thread::scope` and a `Barrier` to release two snapshots onto one path. Require both calls to succeed and the final file to contain one complete version. Use a fresh directory per test to isolate permissions, symlinks and temp files.

Benchmark (storm-buffer, `benches/load.rs`): a `harness = false` binary that builds its own input, times several runs, and prints one JSON line (`{"bench":"buffer_load","median_ms":...}`) for the perf harness to collect. No benchmark framework dependency.

Logic that needs no GPU (layout math, hit-testing, selection geometry, argument parsing) goes in plain functions with plain unit tests, so it runs everywhere, including machines that cannot build GPUI.

For the native TypeScript smoke tests (storm-lsp), set `OPENSTORM_TYPESCRIPT7` to an absolute path to the unpacked platform package's `lib/tsc`, then run `cargo test --locked -p storm-lsp typescript_7_ -- --ignored`. Linux CI fetches Microsoft's 7.0.2 native package and verifies SHA-512 before running it. Launch with `--lsp --stdio` and omit params for `shutdown` and `exit`. A status of 1 after the acknowledged shutdown is normal for that binary. The standard tests use a stdio fixture peer.

The deterministic GPUI executor cannot wait for an external child or watcher thread. For a mounted LSP request, drain the executor with `run_until_parked` (gpui-pre 0.3.16 `src/app/test_context.rs:914`), then take the dispatched request with `try_recv` (futures-channel 0.3.34 `src/oneshot.rs:450`). Wait for its reply with a bounded real timeout. In `crates/storm-app/src/language/restart.rs:120-139`, the peer records each hover after the preceding opens. Wait for EOF before asking again. The [LSP didOpen contract](https://raw.githubusercontent.com/microsoft/language-server-protocol/gh-pages/_specifications/lsp/3.17/textDocument/didOpen.md) permits one open per URI until close. Check both split views against one wire record per replacement.

For LSP log bursts, make the peer wait for the unsupported request response while the notification queue is full. Wait for both reversed answers before draining the queue. This proves the reader still handles IDs and preserves the oldest notices without relying on sleeps (`crates/storm-lsp/src/mock_server.py:44-66`, `crates/storm-lsp/src/tests.rs:43-82`).

For inherited LSP pipes, signal the parked peer over a separate socket and observe only its direct PID with rustix 1.1.6 `waitid` and `EXITED | NOWAIT | NOHANG` (`src/process/wait.rs:54-67,383-390,488-493`). This leaves reaping to the worker's [Child::try_wait](https://doc.rust-lang.org/std/process/struct.Child.html#method.try_wait). Confirm the replacement's answer before asking the holder to check EOF on stdin and a broken pipe on stdout. In the transport-only control, read the misrouted hover from the inherited stdin instead (`crates/storm-app/src/language/held_pipes.rs:23-47`, `held_peer.py:27-58`).

For a disconnect between two LSP opens, let the peer record the first open and exit. Before syncing the second path, wait on the worker with a deadline for `ProjectSession::is_closed` (`crates/storm-lsp/src/project.rs:153-155`). This checks the same transport flag as `notify` (`src/lib.rs:252-255`). Child exit alone does not establish reader EOF. See `crates/storm-app/src/language/held_pipes.rs:74-85,437-476` and `held_peer.py:88-94`.

For a replacement that exits before dispatch, bind a control socket per PID before replying to initialize. Accept after both opens, then acknowledge from the silent descendant (`crates/storm-app/src/language/held_peer.py:27-62,88-108`). Queue the hover normally so A takes the forced sync first. Install `hold_sync` after enqueue to hold B's result across edits, closes or suspension (`held_pipes.rs:480-523`). [Child::try_wait](https://doc.rust-lang.org/std/process/struct.Child.html#method.try_wait) is nonblocking and reaps on Unix but leaves stdin open. Check both pipe ends separately after recovery.

To cancel during recovery, hold the first sync result on cold demand or the next result after enqueue on a parked server. Drop the reply receiver before releasing the worker result. Check the event log and empty queues before issuing fresh demand (`crates/storm-app/src/language/held_pipes.rs:651-708`). The sender sees cancellation without registering a wake (futures-channel 0.3.34 `src/oneshot.rs:370-378`).

For a slow replacement, gate peer reads after initialize and release on the first [Full](https://doc.rust-lang.org/std/sync/mpsc/enum.TrySendError.html#variant.Full) from [try_send](https://doc.rust-lang.org/std/sync/mpsc/struct.SyncSender.html#method.try_send). The frame is still unsent. With a blocked writer and 32 slots, 33 large opens leave the hover waiting. Use 40 to stop during opens instead (`crates/storm-app/src/language/restart.rs:260-319`). The stuck case leaves the gate closed and checks reaping on fresh demand.

For a terminal keyboard test, wait for the interactive shell to print its prompt before typing. `Session::visible_text` can return an empty grid as soon as the PTY exists (`crates/storm-terminal/src/session.rs:108`). Keep the original deadline and require the exact command output on its own line.

For a warning in a GPUI test, assert the message using `cx.pending_prompt()` and dismiss it with `cx.simulate_prompt_answer("OK")` (`gpui-pre` 0.3.16, `src/app/test_context.rs:434–445`).

## Worst-case inputs

Cover the ones your code claims to handle:

- Empty file, file without a final newline, a 100 MB file, a 5 MB single line.
- CRLF, lone CR, mixed line endings, a BOM.
- Tabs (GPUI draws them to 4-cell stops), wide CJK and emoji, combining marks.
- Non-UTF-8 bytes in a file, non-UTF-8 paths, missing, read-only and symlinked files.
- Concurrent saves or edits, cancellation midway, a 50,000-file directory.

## Conventions

- Every done-when item maps to a named test, listed in the PR body's table.
- Test names say the behavior: `rename_updates_imports_in_other_files`, not `test_rename_2`.
- No tautologies, no snapshots of empty output, no "doesn't panic" as the only assertion.
- Tests are independent of each other and of the machine: temp dirs per test, no network (except the fixture tests, which use pinned commits), no wall-clock assertions outside benchmarks.
- Review snapshot changes with `cargo insta review` before committing them; never accept blindly.
- Fixtures are downloaded at pinned commits, never vendored into the repo.

## Flaky tests

A flaky test is fixed in the same PR, or marked `#[ignore = "flaky: <issue link>"]` with an issue opened and a task added. Never re-run CI hoping it passes, and never delete a test to get green.

### Git history and delayed blame results

For a reload race, start the action and call `editor.reload_from_disk` in the same window update. Keep the caret and buffer version equal, then drain the GPUI executor and check `cx.pending_prompt()` (`gpui-pre` 0.3.16 `src/app/test_context.rs:444`). A new buffer can reuse the initial version. Match the captured rope with `Rope::is_instance` (`ropey` 1.6.1 `src/rope.rs:1195`) and the selected path before showing blame. For tab changes, select a commit with distinct contents in both files and assert the actual diff row.

For a real CRLF checkout, commit a file with `*.ts text eol=crlf` in `.gitattributes`, remove the file and restore it from the index. Assert LF bytes in `git show HEAD:lines.ts` and CRLF bytes on disk. `gix-imara-diff` 0.3.4 includes terminators in its string tokens (`src/sources.rs:15-20,48-55`). Normalize CRLF only for blame mapping, preserving lone carriage returns and missing final newlines.

## Watcher events during save

Use `TestAppContext::dispatch_keystroke` and a bounded loop of `dispatcher.tick(true)` to run a real save while holding its foreground completion (gpui-pre 0.3.16 `src/app/test_context.rs:35-42,682-687`, `src/platform/test/dispatcher.rs:68-74`). Assert both disk bytes and `is_saving()`. Inject the single batch through `apply_changes`. A foreground session runs in queue order (gpui-pre-scheduler 0.3.16 `src/test_scheduler.rs:314-365`). To hold read delivery through a later save, gate it after the worker with futures-channel 0.3.34 `src/oneshot.rs:104,341`.

Use `Context::observe` for settlement (gpui-pre 0.3.16 `src/app/context.rs:63-76`). Check Ropey 1.6.1 root identity with `is_instance` and compare bytes on a worker with `bytes` (`src/rope.rs:984,1195`). Include the BOM separately. See `crates/storm-app/src/reload_tests.rs`.

Delete the first character of `x\u{feff}a` to expose a leading U+FEFF without setting the BOM flag. Saving and loading those bytes changes the representation (`crates/storm-buffer/src/lib.rs:228-234,350-363,529-535`). Check both the rope and flag after the watcher settles, then Undo the deletion (`crates/storm-app/src/reload_tests.rs:398`).

When asserting split warnings after Undo, drain notifications before delivering the matching disk event. GPUI runs the tab observer before the later reload observer. In gpui-pre 0.3.16, `src/app.rs:2526-2531` dispatches via `retain` on subscriptions ordered by increasing ID (`src/subscription.rs:24-26,69-78,128-143`).

## Closing a source editor

For Quit conflicts, open the same path in two windows and hold every writer, including an unrelated file. Headless views receive watcher events only through explicit delivery (`crates/storm-app/src/lib.rs:484-491`). Inspect both strings from `pending_prompt` before answering OK (gpui-pre 0.3.16 `src/app/test_context.rs:444-445`, `src/platform/test/platform.rs:341-347`). Check undo and redo independently in both windows (`crates/storm-app/src/close_tests.rs:526-588`).

To hold a real format, call `Editor::hold_next_format` before Save. Drain GPUI, delay the split's next row and use `dispatch_keystroke` for Down and text. It leaves replay pending (gpui-pre 0.3.16 `src/app/test_context.rs:682-687`). Check the advanced edit generation and unchanged buffer before `Editor::release_format` delivers the worker result. Then drain and check disk, writer count and both views (`crates/storm-app/src/close_tests.rs:449-500`).

To hold a real save, use `Editor::before_write` in a mounted test. Give each write its own futures-channel 0.3.34 oneshot (`src/oneshot.rs:104,341,458`). Release one sender and drain GPUI before inspecting disk, the tab and the next pending writer. The gate runs before the existing saver so success exercises normal snapshot writing and save observers (`crates/storm-app/src/close_tests.rs:59-85`).

For a tool window that follows an editor, keep a weak handle with `Entity::downgrade` and assert `upgrade().is_none()` after closing and reopening the tab (`gpui-pre` 0.3.16 `src/app/entity_map.rs:550,874`). Keep the old panel handle, send its stale action and check both the new preview and the new buffer. Cover hidden panels too. `Dock::close` hides a slot but leaves registered views alive (`crates/storm-ui/src/dock.rs:165-184`).

## Terminal exit under load (T197)

Alacritty 0.26.0 sends an optional ChildExit before its final read, then Exit and Wakeup (src/event_loop.rs:258-270, src/term/mod.rs:806-811). Publish status before calling async-channel 2.5.0 try_send (src/lib.rs:230-244). On Full a drain is pending. On Closed the view is gone.

Hold the headless receiver before its first recv. Release it from the test thread after the reader relinquishes its grid reference. Observe the actual view with gpui-pre 0.3.16 App::observe (src/app.rs:1578-1590). To test the batch limit, refill from a TextAreaSizeRequest formatter (Alacritty src/event.rs:43-44) after reader exit. One request plus 32 wakeups must give two notifications.

After the last drain, close the channel on the GPUI test thread while the view is alive. Park the executor and require the receiver count to drop from one to zero without another notification. Otherwise the PTY reader can drop the final sender and wake the pending receive on the wrong thread (async-channel 2.5.0 `src/lib.rs:95-101,389,504,557`, gpui-pre-scheduler 0.3.16 `src/test_scheduler.rs:609`). Keep the full-queue tab drop separate to exercise receiver cancellation.

## PTY shutdown

On macOS enable IXON on the slave before printing. Setting attributes on the master can discard queued bytes (XNU `bsd/kern/tty_dev.c` master ioctl, lines 1060-1067). Read a marker byte and require level readiness again before writing VSTOP. Check IXON and VSTOP via rustix 1.1.6 `src/termios/tc.rs:30` and `types.rs:284,1284`. Expect WouldBlock without resuming output (XNU `tty.c:651-657`, `tty_ptmx.c:864-866`, `tty_dev.c:680-689`).

Leave output queued by observing PTY readiness without reading. Keep a duplicate master to check that shutdown removed the bytes and assert ECHILD after the worker finishes. On macOS, the session leader can wait for output before revoking the terminal (XNU `bsd/kern/kern_exit.c:2327-2336`, `tty.c:1763-1792`). Output flush also clears stopped output and wakes waiters (`tty.c:1832-1843,1892,2909-2914`). Alacritty 0.26.0 exposes a nonblocking master (`src/tty/unix.rs:114,293`). Poll the signal socket between teardown reads (rustix 1.1.6 `src/event/poll.rs:45`, `src/termios/tc.rs:176`). Keep a duplicate close socket alive when testing shutdown before and after registration to model a concurrent fork.

[Alacritty 0.26.0](https://docs.rs/alacritty_terminal/0.26.0/src/alacritty_terminal/event_loop.rs.html#205-325) waits before checking messages and returns the PTY in the thread result. Test a silent shell with no poll notification and close its socket on each side of registration. Require the shutdown key itself. A concurrent SIGCHLD can also wake the poller. For an early exit, check the status before PTY drop with `waitid(NOWAIT)` and require ECHILD afterward (`src/tty/unix.rs:310-320,384-403`, rustix 1.1.6 `src/process/wait.rs:488`, storm-terminal `src/session/shutdown.rs`).

For a real shell that must ignore hangup before the test drops its session, pass the script to `/bin/sh -c` through `Shell::new` (`alacritty_terminal` 0.26.0, `src/tty/mod.rs:49-60`). Print a standalone marker after installing the trap and block in `read`. Typing the setup into an interactive PTY can put the prompt on the marker line. Give readiness and reader release separate diagnostics (`crates/storm-terminal/src/session.rs:338-351`).

## Window notifications while typing

Use `window.entity(cx)` and keep an `App::observe` subscription on the root view (`gpui-pre` 0.3.16 `src/window.rs:8439`, `src/app.rs:1578`). Reset a flag between simulated inputs. Check both the updates that must fire and the ones that should stay inside the editor. Verify the saved text too, so dropped input cannot pass as a performance improvement.

## Split editor delivery

Queue changes in one entity update. GPUI 0.3.16 appends each emitted event to the effect queue (`src/app/context.rs:739-752`) and drains from the front (`src/app.rs:2404-2410`). Keep the receiving split off screen with a positive viewport height and call `run_highlights` explicitly. Check shifted spans before the next parse can replace them. Use edits that give different results in reverse order, as in `queued_split_edits_shift_carets_folds_and_cached_syntax_in_order` in `crates/storm-editor/src/editor.rs`.

To exercise row mapping, remove the character between CR and LF in one row and insert a character inside another CRLF in the same group. The line count returns to its starting value, but an intermediate fold must move. Check both panes and the two events, including undo in reverse order. The history observer sees the rope before each mutation (`crates/storm-buffer/src/lib.rs:458-521`), so the next callback supplies the previous edit's result. Ropey 1.6.1 treats CRLF as a single break (`src/lib.rs:129-149`).

For a long row, count every index launch before spawning the worker (`crates/storm-editor/src/editor/horizontal.rs:648`). A cancelled task disappears from the current job slot. Inspect both panes with `Entity::read_with` immediately after each keystroke and again after `run_until_parked` (`gpui-pre` 0.3.16 `src/app/entity_map.rs:571`, `src/app/test_context.rs:629`). Check cumulative launches and character visits alongside painted text, caret and click offset. Exercise adjacent and distant edits with `toggle_caret` and `type_at_cursors` (`crates/storm-editor/src/editor.rs:2844`). The single-selection helper clears secondary carets.

Use `add_empty_window` and `VisualTestContext::update` (`gpui-pre` 0.3.16 `src/app/test_context.rs:345,897`) to run Enter and undo on an unattached editor without draining its worker queue first. When the target row moves, pass its new index to both `for_line` and `line_y` and derive the expected click offset independently from the new prefix (`crates/storm-editor/src/editor.rs:2666-2735`).

## Node child sessions

Wait for both the child initialize response and its initialized event, in either order. Send attach, set the first-line breakpoint and wait for its response before configurationDone. Do not wait for attach to return first. In the pinned js-debug source, `src/binder.ts:475-500` waits on `src/adapter/debugAdapter.ts:274-279` before releasing Node. `src/adapter/threads.ts:805` starts target initialization without awaiting the async entry breakpoint in `src/targets/node/nodeLauncher.ts:265-307`. The transport fixture in `crates/storm-debug/src/lib.rs:394` uses a configured breakpoint and keeps stopOnEntry enabled. The mock adapter sends reverse requests as barriers to detect early writes without sleeps.

## Deferred gutter clicks

For a mounted click between queued keys, move the pointer before delaying input. Then use `VisualTestContext::update` with `window.dispatch_event(PlatformInput::MouseDown(click), cx)` inside it (`gpui-pre` 0.3.16, `src/app/test_context.rs:897`, `src/window.rs:6545`). `simulate_event` drains the executor immediately (`src/app/test_context.rs:1107`). Subscribe to the issuing document with `App::subscribe` (`src/app.rs:1660`), switch panes before draining, then assert the event count, resolved line and actual debug state.

## Ordered input across split views

Use one update per issuing view without draining the executor between keystrokes. Check both selections after switching back as well as after each undo. When replaying between views, emit document edits before calling `cx.defer` for the next view. GPUI 0.3.16 drains those effects in order (`src/app.rs:2400-2426,2743-2747`). Calling the other view directly would use stale offsets. Test a closed split with two layout waits and no further paint, then check the saved file.

## Wrapped input and row edges

Use `Editor::update_bounds` to narrow a settled 20-cell view to 10 cells. Dispatch a selection, replacement and drag before parking the executor. Compare both event orders against settled geometry, including the release position, disk bytes and redo (`crates/storm-editor/src/editor.rs`, `delayed_drag_and_typing_match_immediate_input`). For a mounted prompt, pin only the measured cell count so the buttons still fit. Use the actual wrap worker and dispatch each key and pointer event without parking (`gpui-pre` 0.3.16 `src/app/test_context.rs:651-687,954-964`, `crates/storm-editor/src/editor/find_bar.rs`, `prepare_row`).

For shared edits, compare the receiving pane’s first source column and fractional pixel displacement. For exact-fit EOF, inspect both painted caret bounds at the right clip. A click at the right edge of a continuation must stay with its last base and combining marks. `Rope::chars_at(end).reversed()` starts immediately before the boundary (`ropey` 1.6.1 `src/rope.rs:1032`, `src/iter.rs:439`). Bound that walk to the current row and one base plus `MAX_ZERO_WIDTH_RUN` marks (`crates/storm-editor/src/layout/wrap.rs`, `Row::offset_at_cell`).

To catch gutter retargeting on resize, put different test names on consecutive source lines. Change the mounted view’s wrap width from 40 to 20 cells and dispatch clicks before parking. Inspect the document events and final caret, then click the same locations on the resulting continuation (`crates/storm-editor/src/editor.rs`, `gutter_actions_keep_the_painted_source_through_resize`). `Rope::is_instance` compares snapshot roots in O(1) (`ropey` 1.6.1 `src/rope.rs:1195`). Verify vertical goals both with and without a break elsewhere in the document.

To distinguish saved character and cell goals, move two carets onto tabs before toggling wrap or changing width. Cell three snaps to cell four at character one. Queue Down before parking and check both destinations, the edited text and a single undo (`crates/storm-editor/src/editor.rs`, `wrap_changes_reset_vertical_goals_for_every_caret`). `simulate_click` forwards the modifiers on both events (`gpui-pre` 0.3.16 `src/app/test_context.rs:1012-1026`).

## Project teardown

Test both sides of watch ownership. Inject `AppWatcher` to count one add and remove per window lifetime (`crates/storm-app/src/project_runtime.rs:166`). Use the native watcher separately and remove its registration before releasing the workspace root (`crates/storm-workspace/src/watch.rs:449`). The pinned `notify` 9.0.0 backends report a missing watch in `src/inotify.rs:1320` and `src/fsevent.rs:651,671`. Other errors still propagate.

## Shared memory warnings (T226)

Check the original stop tokens and grace timers immediately before each index is taken (`crates/storm-app/src/language/demand/pressure.rs:15-30`). Use the borrowed view for the entity being updated and read the other entities by handle. GPUI 0.3.16 takes the current entity out during an update (`src/app/entity_map.rs:287-306`). For a held shutdown, use the T220 completion handoff and release the peer before delivering the result. Check the old PID is gone before allowing the foreground continuation to restart it.

## Node ES module frames

Select the actual `at start (file://...)` line from Run output and send it through `RunPanel::open_location` (`crates/storm-app/src/run_panel.rs:197-208`). In url 2.5.9, check `Url::scheme` after parsing (`src/lib.rs:340,902`). On Unix `to_file_path` checks the host and decodes each segment once (`src/lib.rs:2725-2733,3087-3089`). Put local decoys under cwd for rejected URLs so a fallback cannot silently open the wrong file.

Pair a nested literal like `2026:/start.mjs` with a decoy for `HtTpS:example.org/start.mjs`. Without a base, only `RelativeUrlWithoutBase` means no scheme (url 2.5.9 `src/parser.rs:374-413`). Special network schemes take an authority even without slashes (`src/parser.rs:175-182,437-458`). Use `cannot_be_a_base` (`src/lib.rs:1027-1029`) to distinguish opaque names from hierarchical URLs. Include malformed hosts to catch fallback on parse errors.

Keep the [Node frame](https://nodejs.org/api/errors.html#errorstack) prefix until classifying the location (`crates/storm-run/src/session.rs:252-272`). An opaque URL can look like a literal Unix name. In `run_esm_location`, use the same local file for plain output, a bare frame and a named frame. Only plain output should open `part:one%20.mjs`.

Check the normalized `blob` scheme before accepting literal colon paths. Both [Node object URLs](https://nodejs.org/api/url.html#urlcreateobjecturlblob) and `blob:https://example.org/<uuid>` have opaque paths even when the latter carries an HTTPS origin (url 2.5.9 `src/parser.rs:398-408`, `src/lib.rs:1027-1029`, `src/origin.rs:20-26`). Test both with matching local files.

## Run output boundaries

For deterministic drains, give the Run reader a byte slice per drain and call finish only after the last slice (`crates/storm-run/src/session/output_tests.rs:5-16`). Test a complete scalar crossing the cut beside an invalid continuation beyond it. Rust [Utf8Error::error_len](https://doc.rust-lang.org/std/str/struct.Utf8Error.html#method.error_len) returns None for a potentially incomplete sequence. Check the omitted bytes before dropping the partial character (`crates/storm-run/src/session.rs:246-269`). For a real child, consume any coalesced notification before releasing its final unterminated line (async-channel 2.5.0 `src/lib.rs:637-648`).

## Run interpreter discovery

For package size limits, pad valid JSON with ASCII spaces after adding the UTF-8 BOM. One more space must fail even though the document still parses without a byte cap. Launch the recorder at the limit and remove its marker before checking that rejected manifests never start it (`crates/storm-run/tests/configuration.rs:805-851`).

When replacing a wrapper, unlink only the temporary name before linking the next checked-in script. Writing or changing permissions through the link would modify the shared fixture. Check both the outer npm link and the resolved script after each replacement (`crates/storm-run/tests/configuration.rs:243-272`, `run_tools_use_checked_in_executables`).

Use a real `#!/usr/bin/env node` launcher with a separate executable named `node` that prints its own path and each argument. Apply the resolved PATH with [Command::env](https://doc.rust-lang.org/std/process/struct.Command.html#method.env) on that child alone (`crates/storm-run/tests/configuration.rs:372,384`, `launch` and `run_interpreter`). Use executable permissions plus the caller's execute access for lookup (`crates/storm-run/src/discovery.rs:84`, rustix 1.1.6 `src/fs/abs.rs:244`).

For [env -S](https://www.gnu.org/software/coreutils/manual/html_node/env-invocation.html) assignments, record both the interpreter path and NODE_ENV with a competing node on PATH. Keep that competitor available when testing a missing override (`crates/storm-run/tests/configuration.rs:425,542`).

For native package managers, symlink each name to `/bin/sh` and link the recorder as `web/run` (`crates/storm-run/tests/configuration.rs:437-446`). [POSIX sh](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/sh.html) opens the command file in the working directory. Print `"$0"` and `"$@"` one per line to check argument boundaries, including empty arguments. A multicall `/bin/echo` can reject the manager name.

On Linux, use an executable shim whose shebang names a missing interpreter. [execvp continues searching after ENOENT](https://github.com/bminor/glibc/blob/glibc-2.39/posix/execvpe.c#L136-L163). Have a competing node write a marker, then require no marker and a failed launch naming the shim (`crates/storm-run/tests/configuration.rs:451-474`).

A pinned wrapper can bypass PATH. In `run_interpreter` (`crates/storm-run/tests/configuration.rs:402-422`), launch [`/usr/bin/env node`](https://www.gnu.org/software/coreutils/manual/html_node/env-invocation.html) separately with the same resolved child PATH. Check the fallback recorder first, then keep it available and require the override's exact path for both npm and pnpm.

For pending Run discovery, retain the panel's task in the test while stopping, replacing or closing it. Otherwise dropping the task can cancel the suspended future before it reaches the post-probe guard. Release the worker with a oneshot, drain the executor and assert `Task::is_ready` before inspecting the panel (`futures-channel` 0.3.34 `src/oneshot.rs:104,341,455`, `gpui-pre-scheduler` 0.3.16 `src/executor.rs:600`, `crates/storm-app/src/run_panel/tests/discovery.rs`, `run_pending`).

## Debug adapter environment

On macOS [Rust 1.100.1](https://github.com/rust-lang/rust/blob/20ddd0171/library/std/src/sys/pipe/unix.rs#L30-L37) sets close-on-exec after creating the pipe. A parallel spawn can inherit a writer. In `debug_path_inherited_stdio`, [send_fds and recv_fds](https://docs.python.org/3/library/socket.html#socket.send_fds) put both peer descriptors in a second live adapter before Stop (`crates/storm-debug/src/mock_shutdown.py:80-93`). Wait for its acknowledgement, stop the first session and check both cleanups. Keep the adapter ends of [std::io::pipe](https://doc.rust-lang.org/std/io/fn.pipe.html) blocking. Only the parent uses nonblocking I/O and polls a separate pipe alongside each descriptor (rustix 1.1.6 `src/io/ioctl.rs:64`, `src/event/poll.rs:45`, `src/backend/libc/event/poll_fd.rs:88,123`). Write one byte and leave it unread so both workers see Stop even if a concurrent spawn inherited a writer of the wake pipe too (`crates/storm-lsp/src/pipe.rs:22-42,62-83`, `crates/storm-debug/src/lib.rs:327-339`).

For LSP shutdown, keep a descendant alive until it confirms the inherited handles after both joins. During a small frame flush, fill stdin with copies of that frame until the same write would block. Restore the original nonblocking flag before delegating the flush (rustix 1.1.6 `src/fs/fcntl.rs:30`, `src/io/ioctl.rs:64`, `src/io/read_write.rs:69`, `crates/storm-lsp/src/shutdown.rs:36-53,114-145`). [Pipe capacity varies](https://doc.rust-lang.org/std/io/fn.pipe.html#capacity).

Link temporary command names to checked-in executable scripts (`crates/storm-debug/src/client/tests/path.rs:19-30`). A concurrent [fork](https://man7.org/linux/man-pages/man2/fork.2.html) can inherit a generated script's writer and cause [execve](https://man7.org/linux/man-pages/man2/execve.2.html) to fail with ETXTBSY. Check the resolved targets separately from the names recorded by `$0`.

Record the adapter's PATH as bytes and capture a separate `/usr/bin/env node` invocation from the adapter (`crates/storm-debug/src/mock_shutdown.py:48-59`). Keep the absolute forwarding shim outside the two competing search directories. Check its invoked name and the DAP runtime separately. [Command::env](https://doc.rust-lang.org/std/process/struct.Command.html#method.env) preserves unrelated inherited variables and [current_dir](https://doc.rust-lang.org/std/process/struct.Command.html#method.current_dir) makes relative program paths ambiguous (`crates/storm-debug/src/lib.rs:136-143`).

## Mounted Problems

- Inspect the last frame with `Window::painted_quads` (gpui-pre 0.3.16 `src/window.rs:3504,3751`). Match the scaled 3 px error fill at distinct horizontal positions in a vertical split (`crates/storm-editor/src/editor.rs:2511-2518`).
- GPUI's deterministic scheduler polls background work while advancing time (gpui-pre-scheduler 0.3.16 `src/test_scheduler.rs:452-470`). For a stalled child, poll the same future on a real thread with `block_on` (futures-executor 0.3.34 `src/local_pool.rs:313`). Require `test_kill_process` to return `SRCH` for the recorded PID after cancellation (rustix 1.1.6 `src/process/kill.rs:65`). For stale replies, hold the finished result before publication with oneshots (futures-channel 0.3.34 `src/oneshot.rs:104,341,450`).
- To inspect cancellation at sender drop, poll the queued receiver once with a test waker and hold the worker before its own await. In futures-channel 0.3.34, the receiver stores the latest waker and sender drop invokes it synchronously (`src/oneshot.rs:192-219,256-285,455-460`). Record the stop token inside that wake. Draining GPUI afterward alone misses the ordering race.

## Find in Files stage costs

A [short read](https://doc.rust-lang.org/std/io/trait.Read.html#tymethod.read) can leave a tail. Split a match between chained byte slices and check the whole hit, with the replayed prefix counted once (`crates/storm-search/src/find.rs:263,867`). Use the production searcher for this test. grep-regex 0.1.15 sets a CRLF terminator in `src/matcher.rs:322-329` and grep-searcher 0.1.18 checks it in `src/searcher/mod.rs:859-875`.

For large files, grep-searcher 0.1.18 defaults to no mmap and no multiline search (`src/searcher/mmap.rs:22-23`, `src/searcher/mod.rs:199-201`). Its `search_path` opens the file and delegates to `search_reader` under those settings (`src/searcher/mod.rs:658-671,704-742,785-817`). Count file reads below that reader. Report its combined read and match time separately from the initial open/read and from `search_slice`. The app uses one temporary project (tempfile 3.27.0 `src/dir/mod.rs:64,379`) to check the single-use stderr record in `crates/storm-app/src/perf/search.rs:138`.

## Debug panel Node selection

Record the executable, cwd, PATH and arguments separately for each PID before forwarding to real Node (`crates/storm-app/src/debug_panel/selection.rs`, `Selection::install`). The pinned js-debug adapter can probe a different Node with `--version` for renamed runtimes (`src/targets/node/nodeBinaryProvider.ts:302-326,386-392`). Match the adapter file and the actual program independently. In the project directory js-debug rewrites the absolute script to `./debug.cjs` (`src/targets/node/processLauncher.ts:32-42`). For a bare-name child, inherit PATH alone so the adapter does not attach to that second process.

For isolated Node smokes, link only sh and pgrep into a mirrored system directory. The pinned adapter starts sh by name (`src/targets/node/killTree.ts:42-54`). Its script uses pgrep and shell kill (`src/targets/node/terminateProcess.sh:6-13`). Stop waits for child exit (`src/targets/node/program.ts:65-78`). After Stop, check each forwarding shim's PID with `test_kill_process` (`crates/storm-app/src/debug_panel/selection.rs`, `Selection::assert_calls`). The shim uses exec, so Node keeps that PID.

For restricted PATH coverage, start with a working Node recorder in the fallback directory and no inherited PATH. Add sh alone, then repair pgrep on the same panel. Require untouched launch markers until both tools are executable and verify the adapter's exact PATH after repair (`crates/storm-app/src/debug_panel/selection.rs`, `debug_node_stop_tools`). The worker checks execute access with rustix 1.1.6 (`src/fs/abs.rs:244`).

Repeat the restricted PATH test for Chrome (`debug_chrome_selection`). The pinned adapter starts the browser detached (`src/targets/browser/launcher.ts:126-143`). When attachment fails, it can call the same killTree helper before a browser connection exists (`src/targets/browser/browserLauncher.ts:220-235`, `src/targets/browser/spawn/browserProcess.ts:206-208`).

## Idle protocol fixtures

Keep distinct checked-in launchers for each role. The idle harness compares device and inode to decide whether a baseline can use the legacy protocol (`crates/storm-perf/src/main.rs:632-636`). Each launcher reads its generated commands with shell dot in the same process (`crates/storm-perf/src/idle_tests/pr.sh:4` and `main.sh:4`). Hold writable handles on both command files through ordinary and idle launches to reproduce the writer overlap without relying on fork timing (`idle_tests.rs:291-308`).

## First paint after a delayed highlight

In a mounted editor, hold the completed output, scroll back and let the view settle. Observe the editor with `Context::observe_self` (gpui-pre 0.3.16, `src/app/context.rs:79-90`). After releasing the output, inspect any immediate paints and force a canvas draw before draining the executor. Call `window.refresh()` then `window.draw(cx).clear(cx)` in one window update (`src/window.rs:2964,4119,490`). Compare all row color runs as in `crates/storm-editor/src/editor/highlight_return.rs`.

For partial coverage, scroll one margin plus five rows before holding the distant job. Release it and arm the next hold in the same entity update. Compare the next paint to the partial palette, then the second delivery to the original fully colored paint (`crates/storm-editor/src/editor/highlight_return.rs:194-287`). The scroll probe counts jobs in the gap after `take` clears the active sample (`crates/storm-editor/src/scroll_work.rs:54-72`).

## Find cancellation

Return false inside each match iterator to stop a dense line (grep-matcher 0.1.10 `src/lib.rs:625-638,749-763`). Stop the sink too so it will not request another line. In `crates/storm-search/src/find/cancellation.rs:30-43` the test thread records completed previews and capture expansions and cancels at a chosen event. Check collection separately from delivery. For large files check one open followed by streaming in both Find modes.

Wrap the opened handle to observe successful [reads](https://doc.rust-lang.org/std/io/trait.Read.html#tymethod.read) inside snapshot loading (`crates/storm-search/src/find/cancellation.rs:287-313`). A short read can leave more input. Cancel on its return and check the event sequence through the last completed operation, including zero bytes for EOF (`find_cancel_after_read` and `replace_cancel_chunks`).

For [Interrupted](https://doc.rust-lang.org/std/io/trait.Read.html#errors), return the error before consuming input. A successful short read can still leave more data. Script each opened handle separately and record the request and current clock inside the reader (`crates/storm-search/src/find/cancellation.rs:313-375`). Check cancellation at the second error and on the next successful return, including zero bytes. In `check_costs` (`cancellation.rs:522-586`), every initial and EOF attempt advances the staged clock separately. Tail reads share the stream interval.

A scripted short read caps the caller’s request. Even with sniffing disabled, encoding_rs_io 0.1.8 wraps the stream in BomPeeker and requests three bytes first (`src/lib.rs:164-173,384-387`, `src/util.rs:134-168`). grep-searcher 0.1.18 uses a 64 KiB line buffer and propagates read errors (`src/searcher/mod.rs:326-331,795-816`, `src/line_buffer.rs:6,418`). In `find_interrupted_prefix`, check the request and result together. After the three bytes of "én", six more reach CR. Interrupt the one-byte LF lookahead and the following read with LF pending.

## Find line endings

Ropey 1.6.1 with `cr_lines` counts CR, LF and CRLF as line breaks (`src/lib.rs:129-149`). grep-matcher 0.1.10 CRLF mode recognizes LF and CRLF (`src/lib.rs:215-222`). For grep-searcher 0.1.18 test both the rolling reader and slice paths (`src/searcher/mod.rs:806-848`). Split the same input at every byte and assert raw counts, line numbers and previews. Change only a lone CR to LF to check that replacement fingerprints cover the original endings (`crates/storm-search/src/find.rs`, `find_cr_lines` and `find_cr_stream`).

Use grep-regex 0.1.15 `multi_line(true)` with `crlf(true)` for line anchors (`src/matcher.rs:125-134,305-329`). With input anchors, grep-searcher 0.1.18 checks each line after stripping only the exact CRLF pair (`src/searcher/core.rs:114-122`, `src/lines.rs:136-146`). Test `^needle$` on CRLF, LF and normalized lone CR together, with nonmatching prefixes and suffixes (`find_cr_anchors`).

## Find byte order marks

With BOM sniffing disabled, grep-searcher 0.1.18 passes marks through unchanged (src/searcher/mod.rs:325-331,544-556). Split the three bytes across chained readers, including a one-byte lookahead after stale metadata. Check raw bytes below replay and anchored matches above it (crates/storm-search/src/find.rs:351-405,1133). In mounted tests, dispatch Enter and check the editor caret as well as the picker point (crates/storm-app/src/project_find.rs:645-674, gpui-pre 0.3.16 src/app/test_context.rs:647-662).

## Move File and Local History

For Move File, drain only background work with bounded `dispatcher.tick(true)` before writing a new importer. This keeps the old preview pending until the shared batch arrives (gpui-pre 0.3.16 `src/platform/test/dispatcher.rs:68-74`, `crates/storm-app/src/refactor/writes.rs:122-142`). Repeat after the final rows appear. Check both the rows passed to the picker and its item count, then confirm. [Path::starts_with](https://doc.rust-lang.org/std/path/struct.Path.html#method.starts_with) compares components. Use sibling roots `app` and `app-old` plus an open nested project inside `app`.

For move deduplication, seed the matching destination first and the source second. Reopen after the move with two entries to check replacement after eviction and three to check ID reuse (`crates/storm-history/src/lib.rs:440-472`).

For move rollback, leave one or two IDs in the store's counter. The next append then fails at the destination snapshot or its deletion. Reopen and inspect both indexes, blob references and metadata before writing again (`crates/storm-history/src/lib.rs:368-436`). redb 5.0.1 aborts an unfinished transaction on ordinary error return. Drop tables before commit and propagate commit errors, which can occur after durability (`src/transactions.rs:1641-1658,2645-2666`). Inject an invalid destination key after the real rename to catch separate app writes (`crates/storm-app/src/local_history/panel/moves.rs:573-608`).

Confirm a preview and request a save in the same window update to queue it before the rename completion. The editor can start that save as soon as its path changes (`crates/storm-editor/src/editor.rs:1705-1746`). To drive rollback, dismiss the preview in that update instead. Drain with `VisualTestContext::run_until_parked` (gpui-pre 0.3.16, `src/app/test_context.rs:914-916`). See `crates/storm-app/src/local_history/panel/moves.rs:189-256`.

For contention, hold the history mutex on a scoped thread. Signal from the move worker when the mutex is busy, replace the source bytes and release the lock. Check both apply and undo without depending on sleep timing (`crates/storm-app/src/local_history.rs:101-116`, `crates/storm-app/src/local_history/panel/moves.rs:311-363`). For deletion during a provisional rename, inspect the committed versions before sending duplicate notifications so a later watcher event cannot mask a missed deletion (`moves.rs:366-410`).

For a save that overtakes the move flush, remove the renamed destination and deliver duplicate removals while it is absent. Publish the commit, write the new snapshot, then invoke the observer in the order used by `crates/storm-editor/src/editor.rs:668-676`. Check all three versions with and without a preexisting store (`crates/storm-app/src/local_history/panel/moves.rs:415-456`). Keep verification and rename under the same [mutex guard](https://doc.rust-lang.org/std/sync/struct.Mutex.html#method.lock) and confirm absence with [symlink_metadata](https://doc.rust-lang.org/std/fs/fn.symlink_metadata.html) so stale events and dangling links do not count as deletions (`crates/storm-app/src/local_history.rs:120-130,169-210`).

For repeated separators, compare the editor path as an `OsStr` and reopen history using the project tree spelling before and after undo (`crates/storm-app/src/local_history/panel/moves.rs:463-496`). Path equality can hide a spelling difference that changes the stored key (`crates/storm-history/src/lib.rs:302-313`).

For comparison races, hold the publisher after the worker returns and signal whether it succeeded. Retain the suspended task with `Task::ready` as its replacement, then require cancellation before release and `is_ready` afterwards (gpui-pre-scheduler 0.3.16 `src/executor.rs:577,600`, futures-channel 0.3.34 `src/oneshot.rs:104,341,450`). See `crates/storm-app/src/local_history/panel/freshness.rs:15-23,87-113`. Observe the source editor directly (gpui-pre 0.3.16 `src/app/context.rs:63`). Split edits notify it even for plain text (`crates/storm-editor/src/editor.rs:571-618`). Match the version and Ropey 1.6.1 root pointer (`src/rope.rs:1193-1197`) to distinguish reloads from caret motion in constant time.

For Local History, compare borrowed tokens against Ropey 1.6.1 `RopeSlice::lines` on the same text, excluding only the zero-byte final slice (`src/slice.rs:615,808,1737`). Keep original endings in gix-imara-diff 0.3.4 `update_before` and `update_after` (`src/intern.rs:139-152`). Check both sides after a full 512-character row so clipping cannot hide a missed CR boundary (`crates/storm-app/src/local_history/panel/freshness.rs:232-267`).

## Local History excerpts (T205)

Check the mounted panel's row strings separately from the full editor contents after Restore and one Cmd+Z (`crates/storm-app/src/local_history/panel/freshness.rs:308-335`). The worker aligns the comparison at `crates/storm-app/src/local_history/panel.rs:398`. Count Unicode scalars including both omission marks, and use [char_indices](https://doc.rust-lang.org/std/primitive.str.html#method.char_indices) for UTF-8 byte boundaries in the shared prefix (`crates/storm-app/src/git_panel/diff_rows.rs:95-116,174-183`). Check both complete lines when they fit, including a 512-scalar pair (`history_excerpt_edges`, lines 190-207).

## Project replacement history

Seed a saved edit with `Buffer::insert` and `mark_saved(buffer.version())` before adding the tab. This keeps undo history while matching disk. Order the mounted preview plans before Apply so directory enumeration cannot hide partial staging (`crates/storm-app/src/project_find.rs:771-856`). Check the complete group after no-op filtering with `Buffer::replacements_fit_history` (`crates/storm-buffer/src/lib.rs:427-444`).

## Delayed debugger replies

For [DAP source replacements](https://microsoft.github.io/debug-adapter-protocol/specification#Requests_SetBreakpoints), keep the peer's accepted lines separately for each session. Reject a clear without removing the old lines. A successful response with unverified locations still replaces the source. Send a reverse request between rejection and the next edit to detect unsolicited retries on the wire (`crates/storm-debug/src/mock_adapter.py:209-312`, `crates/storm-debug/src/client/tests/breakpoints.rs:65-97`).

Pair [ordered DAP results](https://github.com/microsoft/debug-adapter-protocol/blob/221bcb97ed3202abae2056dbc241e08ed02cb5c4/debugAdapterProtocol.json#L1359-L1370) with the submitted lines. Reuse an ID across two children, then reject only one replacement. Check retained source and ID counts after each reply as well as late events (crates/storm-debug/src/mock_adapter.py:253-293 and client/tests/breakpoints.rs:247-270,390-465). Read IDs and status with serde_json 1.0.157 Value::as_i64 and Value::as_bool (src/value/mod.rs:658,735) so missing fields cannot create a transition.

On Linux, create real files named `a\xff.js` and `z\xff.js` with byte FF, one per run. They sort on opposite sides of `z.js` after canonicalization. Require the exact empty replacement on both sessions and a later valid edit while the invalid path remains selected (`crates/storm-debug/src/client/tests/breakpoints.rs:99-149`, `crates/storm-debug/src/mock_adapter.py:264-281`).

Reuse thread, frame and variable IDs at the second stop. The [DAP schema](https://raw.githubusercontent.com/microsoft/debug-adapter-protocol/main/debugAdapterProtocol.json) limits variable references to the suspension. Have the stdio peer emit an output event before releasing the held response (`crates/storm-debug/src/mock_adapter.py:71-122`). Drain the notification, deliver that response alone and inspect both pending maps, the outgoing sequence, the state revision and the notification queue (`crates/storm-debug/src/client/tests/stale.rs:41-69`).

For a resume with no continued event, read through the output marker after inspection, then deliver only the step or continue reply. Check both request maps and the next outgoing sequence before any later stop (`crates/storm-debug/src/client/tests/resume.rs:13-55,87-119`). The [DAP schema](https://raw.githubusercontent.com/microsoft/debug-adapter-protocol/main/debugAdapterProtocol.json) defaults omitted `allThreadsContinued` to true. A false continue response still resumes the requested thread. A false event applies to its named thread.

The [pinned adapter](https://github.com/microsoft/vscode-js-debug/blob/2509223932b4728cba8e46a0934ef6b48302b45c/src/adapter/threads.ts#L1309-L1315) sends a [thread event](https://github.com/microsoft/debug-adapter-protocol/blob/main/debugAdapterProtocol.json#L309-L336) with reason exited. Hold one inspection reply and one step reply together. Drain any concurrent watch before the first output marker. After the second marker, check each stale reply separately and require child then root disconnect (`crates/storm-debug/src/mock_adapter.py:94-111,164-188`, `crates/storm-debug/src/client/tests/resume.rs:183-254`). Drain the previous notification with `try_recv` before checking silence with `is_empty` (async-channel 2.5.0 `src/lib.rs:637,772`).

## Delayed tab reads (T198)

Hold the foreground continuation after the worker returns. Signal the load outcome and wait on a separate release channel (futures-channel 0.3.34 `src/oneshot.rs:104,341,450`). Drain the mounted window before inspecting the first signal (gpui-pre 0.3.16 `src/app/test_context.rs:629`). Use a weak editor handle across close (`src/app/entity_map.rs:550,874`) and check the surviving focus handle (`src/window.rs:622`). Ropey 1.6.1 `src/rope.rs:1195` compares snapshot identity without scanning the text.

## Run click cancellation (T204)

Check both paths with a suspended delivery. Leave its task in the panel and drain after replacement to verify the receiver was dropped with `Sender::is_canceled` (futures-channel 0.3.34 `src/oneshot.rs:376`). Separately take the task before replacement, release it and check `is_ready` so cancellation cannot hide a missing delivery guard (gpui-pre-scheduler 0.3.16 `src/executor.rs:437,600`). Subscribe to the panel itself to count events before tab selection can mask them (gpui-pre 0.3.16 `src/app.rs:1660`, `crates/storm-app/src/run_panel/tests/click.rs:78-84`).

GPUI 0.3.16 dispatches mouse events through the last rendered frame (`src/window.rs:6683-6685,6892-6904`). Test mode can draw immediately where a platform window schedules a frame (`src/app.rs:2436-2460`). Retain the same row target the listener captures, replace the run and invoke that target before and during a fresh lookup. A matching decoy under the new cwd exposes accidental retargeting.

## Interrupted buffer reads

[Ropey 1.6.1](https://docs.rs/ropey/1.6.1/src/ropey/rope.rs.html#170-189) returns read errors directly and rejects leftover UTF-8 bytes at EOF. To exercise both the BOM probe and the body, queue [interruptions](https://doc.rust-lang.org/std/io/trait.Read.html#errors) by byte offset and cap each successful read at the next offset. Leave readable bytes after a permanent error and check the call count and unread suffix (`crates/storm-buffer/src/tests.rs:599-693`).

## Run file URLs

Plant both the decoded target and a cwd file named by the full URL before asserting rejection in plain output and frames. Check the encoded pathname alone for [Node's separator rule](https://github.com/nodejs/node/blob/v22.14.0/lib/internal/modules/esm/resolve.js#L216-L240). In url 2.5.9, `Url::path` excludes query and fragment and Unix file conversion decodes each segment once (`src/lib.rs:1390-1397,3087-3089`). Keep a literal `%2F` file for the `%252F` control in `run_source_local`.

For malformed paths, keep both a real `bad%ZZ.mjs` and a valid `bad%25ZZ.mjs` URL. percent-encoding 2.3.2 preserves malformed escapes (`src/lib.rs:252-267`) and url 2.5.9 builds Unix paths from raw bytes (`src/lib.rs:3087-3101`). Check invalid UTF-8 before filesystem access on both runners and create the raw byte target on Linux (`crates/storm-run/src/source_path.rs`, `run_source_local`).

In `run_source_local`, pair `report%3A` and `report%7C` with real Unix files ending in a colon or pipe. The Unix conversion in url 2.5.9 (`src/lib.rs:3087-3101`) adds a slash after a decoded ASCII letter followed by either character. Reject explicit trailing slashes in the URL pathname before removing a slash added by conversion. Keep double-encoded controls for literal percent names.

## Completion delivery (T207)

Hold suggestions and resolved items after the worker finishes, using separate test app globals for each app (gpui-pre 0.3.16 `src/app.rs:2829`, futures-channel 0.3.34 `src/oneshot.rs:104,341,450`). Start in the mirror because the window keeps the document owner while any split remains (`crates/storm-app/src/lib.rs:1289-1309`). Check the closed mirror through a weak handle before releasing the reply. The [LSP 3.17 completion contract](https://raw.githubusercontent.com/microsoft/language-server-protocol/gh-pages/_specifications/lsp/3.17/language/completion.md) preserves data for resolve and permits a separate, non-overlapping import. Return only that extra edit on resolve and check both edits with one Undo (`lsp-types` 0.97.0 `src/completion.rs:519,537`).

## Run frame evidence

Use [Node's runInThisContext](https://github.com/nodejs/node/blob/v24.24.0/lib/vm.js#L314-L319) with an explicit filename. Return the [V8 CallSites](https://v8.dev/docs/stack-trace-api) from Error.prepareStackTrace and restore the hook immediately after reading the stack. Compare structured fields before comparing CallSite.toString() bytes (`crates/storm-run/tests/frame-collisions.mjs:8-42`). V8 can infer a name from assignment. Use a standalone anonymous function expression and suspend the child before throwing to expose the caller's async await frame (lines 60-80).

For Run frame fields, compare the body and bare source with the expected text and use `std::ptr::eq` on slices of the input to check their origin. Derive the bare range from the end of the body so a repeated async prefix cannot hide the wrong offset (`crates/storm-run/src/frame_fields.rs:64-81`).

For receiver frames, use a literal key for the anonymous class (`crates/storm-run/tests/frame-collisions.mjs:112-117`). V8 [names the constructor during parsing](https://github.com/nodejs/node/blob/v24.24.0/deps/v8/src/parsing/parser.cc#L3652-L3675) and [reads its shared debug name](https://github.com/nodejs/node/blob/v24.24.0/deps/v8/src/objects/js-objects.cc#L556-L573). With a computed key, [Linux observed](https://github.com/harryy2510/openstorm/actions/runs/50905956724/job/157138091450#step:17:1) `getTypeName()` returning `Receiver` even though `constructor.name` matched the key. Check both fields.

For proposed Run names, supply the expected name length separately from each frame and index the borrowed body in bytes (`crates/storm-run/src/name_groups.rs:87-112`). [V8 copies the method name literally](https://github.com/nodejs/node/blob/v24.24.0/deps/v8/src/objects/call-site-info.cc#L843-L849). Pair a nested alias with one missing the outer bracket so stopping at the first closing bracket fails.

## Debug console bursts

Build expected rows before adding terminators. Compare the entire suffix after changing only the event boundaries. Rust [str::lines](https://doc.rust-lang.org/std/primitive.str.html#method.lines) supports reverse iteration, preserves a lone CR and omits the extra row after a terminal newline. Count row allocations before collection on the calling thread (`crates/storm-debug/src/client/console.rs:5-23`). Drain the one-slot channel between visible [OutputEvents](https://raw.githubusercontent.com/microsoft/debug-adapter-protocol/main/debugAdapterProtocol.json) and check telemetry with the channel empty (async-channel 2.5.0 `src/lib.rs:637,772`).

## Debug watch selection

For a watch removal and re-add, hold the settings drain through both edits. Capture the old snapshot before the click and defer its application after the picker confirms. Use selector bounds only to click Remove. GPUI registers them before the visibility check (gpui-pre 0.3.16 `src/elements/div.rs:2640-2648`). Clear the probe before each forced draw and read the painted child's `TextLayout::text` only inside the content mask (`src/elements/text.rs:310-358,1046`, `src/window.rs:2964,4119,5049`). Page through virtual rows in order with `scroll_to_item_strict` (`src/elements/uniform_list.rs:163,430-486`). The PR control in `crates/storm-app/src/debug_panel/selection/watch_control.py` runs the same mounted scenario with the watch arm from the pinned main source.

For worker coverage, answer a reverse request after submitting the replacement and before draining it. Check each obsolete reply separately. A mismatched sequence, command or session must leave the valid request pending (`crates/storm-debug/src/lib.rs:303-321`, `crates/storm-debug/src/client/tests/watches.rs:51-60,82-93`).

## First language demand (T220)

For a held initialize, run only the first batch on a real thread (futures-executor 0.3.34 `src/local_pool.rs:313`). Pass a completion closure through std mpsc and invoke it on the GPUI test thread after releasing the peer (`crates/storm-app/src/language/demand.rs:17-34,385-402`). Sending a oneshot result wakes a registered receiver on the sending thread (futures-channel 0.3.34 `src/oneshot.rs:192-219`). GPUI rejects that wake from another thread (gpui-pre-scheduler 0.3.16 `src/test_scheduler.rs:565-587,636-641`). Read the hover with [try_recv](https://docs.rs/futures-channel/latest/futures_channel/oneshot/struct.Receiver.html#method.try_recv) after draining the executor. It registers no waker (`src/oneshot.rs:441-451`).

Keep Unix datagram names short with a private directory under /tmp (tempfile 3.27.0 `src/dir/mod.rs:106`). For a restart, acknowledge didOpen independently so the test cannot start the server by probing it. Activate the other window and drain both callbacks (gpui-pre 0.3.16 `src/window.rs:7600`, `src/platform/test/platform.rs:391-410`) before advancing the grace clock.

## Project search after ignore changes

Hold a successful scan with the job slot occupied by `Task::ready(())` (gpui-pre-scheduler 0.3.16, `src/executor.rs:577-579`). Deliver the rule change through `crate::apply_changes` and return the old completion before draining the executor. Check Find inputs, Go to File targets and visible row count before draining the replacement worker (`crates/storm-app/src/search_picker.rs:1032-1037,1199-1228`). Then compare every path and ranked target with a fresh scan. Use the same walker as production (`crates/storm-search/src/index.rs:216-250`). The pinned ignore 0.4.35 walker gives .ignore priority over .gitignore and prefers deeper rules within a type (`src/walk.rs:486-495`).

Mount both projects with Go to File open. Activate the other window and drain both callbacks before delivering watcher batches to all windows (`crates/storm-app/src/lib.rs:474-480`). The test platform ignores activation of the same window (gpui-pre 0.3.16 `src/platform/test/platform.rs:391-410`). Check the focused snapshot by pointer and its exact picker target while the inactive project has a pending rebuild and no job (`crates/storm-app/src/search_picker.rs:1075-1106`).

## Deferred analysis across windows (T223)

Activate two distinct indexed windows and drain the executor after each switch. Activating the same window skips both callbacks (gpui-pre 0.3.16 `src/platform/test/platform.rs:391-410`). Check both projects immediately after each `crate::apply_changes` and again after draining. Keep the focused project's snapshot and compare its Arc identity to catch a rebuild even if the revision and facts match (`crates/storm-analysis/src/project.rs:115-116,133-135`).

## Debug variable order

The [pinned adapter](https://github.com/microsoft/vscode-js-debug/blob/2509223932b4728cba8e46a0934ef6b48302b45c/src/adapter/stackTrace.ts#L471-L547) supplies scope order. Use nonmonotonic references and a reverse request after reading every expected Variables request, before sending any result (`crates/storm-debug/src/mock_adapter.py:312-351`). Compare the full visible prefix after each reply in all six orders (`crates/storm-debug/src/client/tests/variables.rs:60-96`). A full last scope exposes a client that appends until the limit.

## Mounted terminal paste (T242)

Feed CSI bytes to the receiving term with a typed `vte::ansi::Processor` (vte 0.15.0 `src/ansi.rs:271,285-304`). Alacritty 0.26.0 uses this parser on a 1 MiB read buffer (`src/event_loop.rs:24,154,404`). Hold the grid through first mount to exercise the missing snapshot path. Read `Term::mode` through `FairMutex::try_lock_unfair` (`src/term/mod.rs:709`, `src/sync.rs:46`). For paste and cursor keys, capture bytes at `Output::write` before the shell can echo or translate them (`crates/storm-terminal/src/session.rs:96-104`).

For T246, send CSI ? 1 h or l through that parser to change APP_CURSOR (Alacritty 0.26.0 `src/term/mod.rs:1952,2015`). Dispatch keys with GPUI 0.3.16 `src/window.rs:6503-6525` while a separate thread holds the grid. After release, wait for the pending count to reach zero before comparing writes. A dequeued key can still be waiting in `FairMutex::lock` (`src/sync.rs:33-38`, async-channel 2.5.0 `src/lib.rs:710`, `crates/storm-terminal/src/session.rs:211-227`).

## Folder removals in Local History

Keep an unrelated tab open before closing the saved files. Closing the last tab removes the window (`crates/storm-app/src/lib.rs:1358-1364`). Drop the store handle before delivering just the parent change and again before inspecting rows (`crates/storm-app/src/local_history.rs:290-366`). Reopen fresh input and edit it before each identical save. A clean Save returns early (`crates/storm-editor/src/editor.rs:1788`).

In redb 5.0.1, the tuple key compares path bytes before version ID (`src/tuple_types.rs:333-360,429-436`). Reverse iteration puts the latest version first (`src/table.rs:630,973`). Count visits inside that loop, probes in the missing-file callback and successful commits around the batch alone (`crates/storm-history/src/lib.rs:138-163,272-274,427-466`).

## Local History expiry (T255)

Seed only the original four tables before testing migration (`crates/storm-history/src/expiry.rs:10-32`). In redb 5.0.1, a fixed-width tuple compares fields in order (`src/tuple_types.rs:363-385,429-436`) and `first` returns the smallest key (`src/table.rs:583-584`). Count visits during backfill, expiry and capacity eviction separately from folder discovery (`crates/storm-history/src/lib.rs:314-332,421-462`). Use a live lowest ID and tie several later timestamps so neither ID order nor a timestamp-only key can pass.

For a downgrade, reopen the file with redb 5.0.1 `Database::open` (`src/db.rs:884-886`) and change only the four original tables. Replace one ID at equal counts and separately prune without advancing the counter (`crates/storm-history/src/expiry.rs:271-373`). Clear stale keys with `retain` (`src/table.rs:195-206`). Drop the repair transaction before commit to check rollback of both keys and markers (`src/transactions.rs:1653-1656,2645-2666`).

## Run discovery cancellation (T253)

Set the worker's atomic flag from a synchronous observer. Count completed lockfile probes separately from ancestor lookups, and validated keys separately from emitted candidates. A block of leading-dash script names exercises cancellation without a single candidate. Compare the entire sorted result against a stable sort with distinct file targets for equal keys (`crates/storm-run/src/discovery_cancel.rs:4-97`). A small walk limit exercises truncation without creating 50,000 files (lines 132-142).

## Interrupting language startup (T267)

Observe requests before enqueue to catch cancellation even if teardown wins the race with the writer. Gate each side of wait registration separately and publish the PID by rename after the peer reads initialize. Keep a descendant holding both pipes until the worker has checked the PID and both joins (`crates/storm-lsp/src/shutdown.rs:162-251`, `held_server.py:42-76`). Match the initialize method via lsp-types 0.97.0 `src/request.rs:218-224`.

## Debug adapter sources

A positive [DAP sourceReference](https://github.com/microsoft/debug-adapter-protocol/blob/221bcb97ed3202abae2056dbc241e08ed02cb5c4/debugAdapterProtocol.json#L3691-L3700) takes precedence over an absolute path. Gate the second stop until the editor is dirty. Check both scopes and watch frame IDs on the wire and accept either order for the watch and variables requests (`crates/storm-debug/src/watch_adapter.py:75-101`).

## Local History list delivery

Count list dispatches before spawning the worker. Hold its completed result after releasing the store and before updating the panel. Install the next hold before releasing the first to inspect the visible versions between deliveries (`crates/storm-app/src/local_history/panel/live_saves.rs:8-29,184-225`). Use a small real retention limit to exercise eviction through ordinary saves. GPUI 0.3.16 drains simulated keystrokes in `src/app/test_context.rs:651-662`.
