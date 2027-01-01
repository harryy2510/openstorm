---
name: gpui
description: Verified patterns for building OpenStorm UI with GPUI and gpui-kit at the pinned version. Read before touching storm-app, storm-editor, storm-workspace or any UI crate; add each newly verified pattern.
---

# GPUI in OpenStorm

GPUI changes fast upstream, so blog posts, Zed's own code and older examples are often wrong for our pinned version. Every pattern here was checked against the pinned source.

## Labels before clipped diff text

Use a non-shrinking, single-line text child before the excerpt (gpui-pre 0.3.16 `src/styled.rs:82,208,546`). For a mounted test, compare the label's whole size with the intersection against the content mask and check that wrapped and original text agree (`src/geometry.rs:1144`, `src/window.rs:5049`, `src/elements/text.rs:1046-1077`). A nonempty intersection can still hide most of the label. See `crates/storm-app/src/git_panel/diff_rows/paint.rs`.

GPUI 0.3.16 gives each uniform list item a definite available width and lays it out as a root (`src/elements/uniform_list.rs:503-513`). Set the Local History row width to the list width before resolving its two half-width columns. Use `flex_1().min_w_0()` for the excerpt so the text does not set the column width (`src/styled.rs:181-186,208-213`).

## Navigation after reload

Capture the active editor ID and a clone of its buffer rope before analysis. Recheck both before fallback and publication. GPUI 0.3.16 returns the entity ID without retaining the editor (`src/app/entity_map.rs:544`). Ropey 1.6.1 checks root identity in constant time with `Arc::ptr_eq` (`src/rope.rs:1195-1196`). A split shares the rope and a reload can reuse a version (`crates/storm-editor/src/editor.rs:545,972`).

## Mounted Quit requests

In gpui-pre 0.3.16, `App::quit` delegates to the platform (`src/app.rs:1456`). The test platform ignores it (`src/platform/test/platform.rs:536`). Count calls at the production request with a test-only app global (`src/app.rs:2810,2829`). Check actual window removal separately. The test prompt takes the first pending prompt and resolves its button by label (`src/platform/test/platform.rs:319-333`).

## Split breakpoint markers

In gpui-pre 0.3.16, painted quad bounds use scaled pixels (`src/scene.rs:866-870`). Scale the expected row position with `Pixels::scale` before comparing it with `ScaledPixels::as_f32` (`src/geometry.rs:2927,3178`). Allow for snapping at the device pixel boundary (`src/window.rs:3954-3964,5422-5430`). Deduplicate bounds for round fills and require two distinct horizontal positions per row (`crates/storm-app/src/debug_panel/moves.rs:90-125`).

For a move during a held adapter reply, emit an output event after release and before the reply (`crates/storm-app/src/debug_panel/move_adapter.py:24-33`). The worker drains the new selection between messages (`crates/storm-debug/src/client.rs:474-501`).

## Packaged Debug actions

Check `Window::is_action_available` after switching editors. It uses the focused node from the rendered frame. `dispatch_action` defers delivery to that node (gpui-pre 0.3.16 `src/window.rs:3141-3153,4021-4054`). Let the watch picker render before typing through `dispatch_keystroke` (`src/window.rs:3302,6503`). The picker takes text from `key_char` and emits the confirmation that opens the panel (`crates/storm-ui/src/picker.rs:219-231,245-259`).

## Rules

- Confirm every API in the pinned source (`cargo fetch`, then `~/.cargo/registry/src` or `~/.cargo/git/checkouts`) before using it.
- The main thread handles input and painting only. Spawn analysis, IO and search on the background executor and drop results that are stale.
- Never copy code from Zed's GPL crates; GPUI itself and gpui-kit are Apache 2.0.

## Pinned version

Recorded by T1 (crate, version or git rev, date checked).

- `gpui-kit` =0.13.0 with default features off and `gpui-pre`, `x11` on. It pins `gpui-pre` =0.3.16 and `gpui-pre-platform` =0.3.16. Checked 2026-12-13.
- Needs a Rust newer than 1.97: `gpui-pre-macros` calls `str::trim_prefix` and `gpui-pre` uses `DropGuard`. Build it with current stable Rust (CI uses it) and the Linux packages below; a machine without them checks GPUI crates in CI only.

## Verified patterns

Each entry: what it does, a minimal snippet, and the source file and line it was checked against.

Verified by T1 (green on Linux and macOS CI):

- Import everything through the facade: `use gpui_kit::{App, Window, ...}`, `gpui_kit::actions!`, `#[gpui_kit::test]`. GPUI's macros rewrite `gpui::` paths to `gpui_kit::` (`gpui-pre-macros` src/gpui_pre_facade_paths.rs).
- `cx.open_window(options, |window, cx| cx.new(...))` returns `Task<Result<WindowHandle<V>>>` (`gpui-pre` src/app.rs:1768). In tests: `let task = cx.update(...); cx.run_until_parked(); task.await`.
- Close a window from its view with `window.remove_window()` (src/window.rs:2972).
- A binding with a key context only fires when the focused element is inside that context: `.key_context("X").track_focus(&handle)` plus `window.focus(&handle, cx)` (src/window.rs:2994).
- Query bindings: `cx.key_bindings().borrow().bindings_for_action(&Action)` (src/keymap.rs:95).
- Test platform: `cx.get_menus()` returns what `set_menus` stored (src/platform/test/platform.rs:756); `quit()` does nothing; `test_window()` is crate-private, so OS appearance changes cannot be simulated from our tests.

Verified by T50 against `gpui-pre` 0.3.16 `src/`

- In headless tests, let drawing settle with `cx.run_until_parked()`, then inspect `window.painted_quads()` inside `window.update`. This reads the latest rendered scene, including each quad's background and scaled bounds. Compare widths with `px(width).scale(window.scale_factor())` (`window.rs:3504,3751`, `scene.rs:866`, `geometry.rs:2927`).
- T62: For exact painted quad origins, use `window.pixel_snap(y).scale(window.scale_factor())`. `paint_quad` snaps each edge to the nearest device pixel with ties toward zero (`window.rs:3838,3954,5422`, `util.rs:140`).

- T80: For exact Find rectangles, compare the whole list of matching quad bounds against `Bounds::from_corners` with each edge snapped and scaled separately (`gpui-pre` 0.3.16, `src/window.rs:3504,3954,5422`, `src/geometry.rs:822`). Snapping the width independently can differ by one pixel. Keep EOF outside the viewport when testing a multiline `$` at a physical break. Regex 1.13.2 matches before LF by default and before CR with `(?mR)$` (`src/lib.rs:577-578,862-870`).

Verified by T3 (paths under `gpui-pre` 0.3.16 `src/`):

- Custom painting without a new element type: `canvas(prepaint, paint)` (elements/canvas.rs:10). `prepaint(bounds, window, cx) -> T` runs first and may shape text; `paint(bounds, T, window, cx)` gets its result. Add `.size_full()` so it fills its parent.
- Shape then paint a line: `window.text_system().shape_line(SharedString, font_size, &[TextRun], None)` (text_system.rs:685) returns a `ShapedLine`; `ShapedLine::paint(origin, line_height, TextAlign::Left, None, window, cx) -> Result<()>` draws it (text_system/line.rs:107). The text must not contain a newline (debug assert at text_system.rs:692). `TextRun.len` is in bytes.
- `shape_line` calls `layout_line` (text_system.rs:865), whose cache key holds the whole text (text_system/line_layout.rs:874-890). Even a cache hit hashes the full string, and a miss shapes all of it, so cost per frame grows with line length. Clip a line to the visible columns before shaping.
- Bundle a font: `cx.text_system().add_fonts(vec![Cow::Borrowed(bytes)])` (text_system.rs:304). It clears the font cache, so call it before windows open.
- Measure a monospace cell: `text_system.resolve_font(&font(FAMILY))`, then `text_system.advance(font_id, font_size, 'm')` returns `Size<Pixels>` (text_system.rs:406). It fails when the glyph is missing, so keep a fallback width. Do it once, not on every render.
- Scroll wheel: `.on_scroll(|&ScrollEvent, window, cx|)` (elements/div.rs:389); `on_scroll_wheel` is the deprecated old name (elements/div.rs:400). `event.delta.pixel_delta(line_height)` gives pixels (interactive.rs:635).
- The mouse listeners `on_mouse_down`, `on_mouse_up` and `on_mouse_move` only fire while the element is hovered (`hitbox.is_hovered`, elements/div.rs:125-135, 209-222, 302-312). A drag that leaves the element stops receiving moves; `on_mouse_up_out` (elements/div.rs:282) is the release outside it.
- Clip painting: `window.with_content_mask(Some(ContentMask { bounds }), |window| { ... })` (window.rs:4901; `ContentMask` at window.rs:2772). It intersects with the current mask. Use it so a partly scrolled line does not draw above the element.

Verified by T4 (paths under `gpui-pre` 0.3.16 `src/`; built, clippy clean and tested on the server):

- Actions and keys: `actions!(namespace, [A, B])` makes unit-struct actions named `namespace::A` (action.rs:25). `Action::name(&self)` and `name_for_type()` return that name (action.rs:126-129). `KeyBinding::new("cmd-z", Undo, Some("Editor"))` takes a `&'static str` (keymap/binding.rs:35); `binding.action()` and `binding.keystrokes()` read it back (keymap/binding.rs:127-132). `cx.bind_keys(iter)` adds bindings (app.rs:2995). Register the same name twice and App creation panics, so keep a namespace per crate.
- Handle an action on an element: `div().on_action(cx.listener(|view, _: &Undo, window, cx| ...))`, many in a chain (elements/div.rs:481). `cx.listener` wraps a `Fn(&mut T, &E, &mut Window, &mut Context<T>)` (app/context.rs:241). A bound action stops the keystroke: `on_key_down` listeners do not run for it (window.rs:7080-7110).
- Typed text without an input handler: `.on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| ...))` (elements/div.rs:519). `event.keystroke.key_char` is the typed text, `None` for Cmd shortcuts and for keys like backspace (platform/keystroke.rs:18-33). Call `cx.stop_propagation()` (app.rs:3034) after inserting, or `dispatch_keystroke` offers the text to an input handler as well (window.rs:6513-6523). This does not do IME composition or dead keys.
- A drag that outlives the element: in the `canvas` paint closure call `window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| ...)` (window.rs:6383). These listeners are not tied to a hitbox, and every one of them runs in the capture phase wherever the pointer is (window.rs:6903-6913), so act when `phase == DispatchPhase::Capture`. Register them again on every paint, because the list is cleared each frame.
- Background work from a view: `cx.background_executor().spawn(future)` needs `Future + Send + 'static` (executor.rs:120); `cx.spawn(async move |this, cx| ...)` runs on the main thread with a `WeakEntity` (app/context.rs:225), and `this.update(cx, |view, cx| ...)` returns `Result` (app/entity_map.rs:886). `cx.background_executor().timer(duration)` inside it is a sleep (executor.rs:200). Keep the returned `Task` in a field: dropping it cancels the work.
- Headless input: `cx.add_window_view(|window, cx| View)` returns the root entity and a `VisualTestContext` (app/test_context.rs:366). The window is the whole test display. Wrap the view in a host with padding to get a pointer position that is inside the window but outside the view. `cx.simulate_keystrokes("cmd-z shift-a")` is space separated and runs until parked (app/test_context.rs:651); a single char becomes typed text (platform/keystroke.rs:268). `simulate_input` on `VisualTestContext` splits the text on `""` and unwraps a parse of each piece, including the empty ones at both ends (app/test_context.rs:668-679), so use `simulate_keystrokes`. Pointer: `simulate_mouse_down/move/up(position, button, Modifiers::none())` (app/test_context.rs:967-1010). Timers only fire if the test advances the clock, so call a tick method directly.

Verified by T6 (paths under `gpui-pre` 0.3.16 `src/`; built, clippy clean and tested on the server):

- A scrolling list needs an id: `div().id("name")` returns `Stateful<Div>` (elements/div.rs:802), and `overflow_y_scroll()` is on `StatefulInteractiveElement` (elements/div.rs:1352, 1581). `on_mouse_down` needs no id. `gpui_kit` re-exports all of `gpui` (gpui-kit 0.13.0 src/lib.rs:104), so `Stateful`, `Div`, `MouseButton` and the traits import from it.
- `Context::spawn` hands the closure `(WeakEntity<T>, &mut AsyncApp)` (app/context.rs:225-233). Do not return `impl IntoElement` from a `&self, cx: &mut Context` helper that is called twice in one `render`: edition 2024 captures both borrows, so return `Div` or `Stateful<Div>`.
- `flush_effects` redraws every dirty window (app.rs:2400-2455), so a keystroke after a `cx.notify()` sees the new element tree and focus path.
- Only the active tab's editor is rendered. `window.focus(&handle, cx)` on a handle that is not in the tree yet is fine: the focus path is computed when the next keystroke dispatches, after the redraw.

Verified by PR 9 fix round 1 (paths under `gpui-pre` 0.3.16 `src/`; built, clippy clean and tested on the server):

- Long lists use `uniform_list(id, item_count, f)` with `f: Fn(Range<usize>, &mut Window, &mut App) -> Vec<R>` (elements/uniform_list.rs:22-26). It calls `f` for the visible range only (first row is `floor(scroll_top / item_height)`, last is `ceil((scroll_top + height) / item_height)`, elements/uniform_list.rs:474-493), plus `0..1` once to measure the row height (elements/uniform_list.rs:660-672). Give it a definite height (`.size_full()`; `UniformList` is `Styled`, line 257). Keep the rows in the view and build them in `cx.processor(|this, range, window, cx| ...)` (app/context.rs:255), which gives the closure `&mut Self`. `track_scroll(&UniformListScrollHandle)` (line 679) and `handle.scroll_to_item(ix, ScrollStrategy::Bottom)` (`UniformListScrollHandle::scroll_to_item`, near line 146) scroll it from code.
- In tests a dirty window is redrawn on every effect flush (app.rs:2435-2450), so `window.update(cx, |view, _, cx| cx.notify())` then `cx.run_until_parked()` draws the list once. Count the elements the row closure builds in a `#[cfg(test)]` field to test that a frame does not scale with the item count.

Verified by T59 with gpui-pre 0.3.16:

- A key predicate can match any ancestor. A matched action consumes the key before the terminal receives its raw key event (`src/window.rs:7114–7141,7526–7547`). Use `Editor && !EditorPrompt` for file-only shortcuts. Negation checks the entire focus path, including a focused Find field inside the editor (`src/keymap/context.rs:257–297`).

- For rounded gutter dots, count distinct `quad.bounds` of the marker color in `window.painted_quads()`. `Window::insert_quad` records an interior and four masked strips with the same outer bounds for a 7 px dot (`src/window.rs:5441–5521`).

- Input-only prompts have no selected result. Submit nonblank text on Return even when the row count is zero. Keep the row check for search results (`crates/storm-ui/src/picker.rs:219`). Exercise both the prompt and the consuming action in a window test.

Verified by T51 against `gpui-pre` 0.3.16 `src/`

- Use `cx.subscribe_in(&panel, window, callback)` for panel events that need to focus another view or open a prompt. The callback receives the owning window before the context (`app/context.rs:336`). `window.prompt(level, title, detail, &["OK"], cx)` returns a receiver for the selected answer (`window.rs:7642`).

Verified by T64 with gpui-pre 0.3.16

- For editable shortcuts, save the original bindings once. Use `KeyBinding::load` with the original context predicate to validate replacement keys (`src/keymap/binding.rs:51-99,137`). Reject empty sequences first because parsing splits on whitespace. Rebuild the app keymap with `clear_key_bindings` and `bind_keys` (`src/app.rs:2995-3004`), then refresh the menus.

Verified by T59 with gpui-pre 0.3.16

- To check which action a gutter click dispatches in an isolated editor, register `App::on_action` before opening the window. It receives unhandled actions at the end of bubbling (`src/app.rs:3014-3029`). Send mouse down and up at the editor origin plus the local marker position (`src/app/test_context.rs:981-1009`).

Workspace controls with gpui-pre 0.3.16 (T75)

- Use `svg().data(bytes).size(px(16.)).text_color(ink)` for a small inline mask. The element hashes its bytes for the sprite key and requires a text color to paint (`src/elements/svg.rs:56-65,181-194`).
- Keep a separate `ScrollHandle` per pane with `Window::use_keyed_state` (`src/window.rs:5076`). On activation call `scroll_to_item` once. The horizontal scroll region adjusts its offset in prepaint (`src/elements/div.rs:1575,1595,4450-4516`). Repeating that request on every redraw overrides manual scrolling.
- For a headless pointer test, use `debug_selector`, then `VisualTestContext::debug_bounds` and `simulate_click` at the center (`src/app/test_context.rs:1012,1063`). The Linux workflow also captures the native workspace on Xvfb with a synthetic project in both themes.
- A parent with `track_focus` takes focus on mouse down during bubbling (`src/elements/div.rs:2885-2899`). On a child that should preserve keyboard focus, call `window.prevent_default()` in `on_mouse_down` (`src/window.rs:4010`). Stopping the later click alone is too late. Test the next keystroke as well as the selected tab.

Ordered Find controls with gpui-pre 0.3.16 (T81)

- To test field input followed immediately by a button, send `PlatformInput::MouseDown` and `MouseUp` at `debug_bounds(selector).center()` through `Window::dispatch_event` and use `dispatch_keystroke` between clicks. `simulate_event` and `simulate_keystrokes` would park the executor first (`src/app/test_context.rs:651-687,1063,1107-1111`, `src/window.rs:6575-6585,6893-6901`, `src/elements/div.rs:3204-3243`).
- Pass literal keystroke sequences as `&'static str` to test helpers that split them and call `Keystroke::parse`. Its input must be static (`src/platform/keystroke.rs:120`).
- Test clipboard capture with `cx.write_to_clipboard(ClipboardItem::new_string(text))`. Replace the clipboard after dispatching Cmd+V and before replay. The test platform keeps its own item (`src/app.rs:2122`, `src/platform.rs:3334`, `src/platform/test/platform.rs:796-802`).

Find focus through a document wait with gpui-pre 0.3.16 (T83)

- `window.focus(&handle, cx)` updates the focused handle synchronously. Route the next key immediately, even when the field change must wait for layout. For a deferred open, check the last request and `owner.is_focused(window) || owner.contains_focused(window, cx)` before restoring focus (`src/window.rs:514-526,2994-3007`).
- Set up the document with `simulate_keystrokes`, then use `dispatch_keystroke` and direct mouse events for the whole delayed sequence. The simulation helpers run until parked, which would hide an overtaking click (`src/app/test_context.rs:651-687,954-964`).

Memory pressure with gpui-pre 0.3.16 (T65)

- `App::on_memory_warning` returns a subscription (`src/app.rs:2051`, `src/subscription.rs:300`). Keep one shared monitor alive through windows with a folder or document. Store a weak reference in the app global (`src/app.rs:2810,2840`) so closing the last populated window releases the subscription and cancels the native source, even if a launcher remains open.

## Linux build

Linux CI packages for GPUI and the debugger smoke test, kept in sync with `.github/workflows/ci.yml`:

`libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-xcb-dev libfontconfig-dev libfreetype-dev libvulkan-dev libzstd-dev xvfb xauth dbus-daemon dbus-bin openbox xdotool imagemagick mesa-vulkan-drivers`

## Idle window activation

In gpui-pre 0.3.16, `src/window.rs:2453-2470,3596` updates the active bit before invoking activation observers. Subscribe and read it in one window update. Retain the subscription across the sample and latch each loss. Dropping it unregisters the callback (`src/app/context.rs:410`, `src/subscription.rs:300`). Check both the window handle and root entity ID because `replace_root` preserves the handle (`src/window.rs:2934,8388`). In headless tests, activate a second window and drain the executor to deliver loss (`src/platform/test/platform.rs:391`). Count scheduled callbacks with `simulate_next_frame` and check for timers through the test dispatcher (`src/window.rs:3337`, `src/platform/test/dispatcher.rs:60`).

- T94: For mounted text evidence, delegate layout, prepaint and paint to the same `SharedString` element. After paint, read the shaped lines with `TextLayout::text` and intersect the element bounds with `window.content_mask().bounds` (gpui-pre 0.3.16 `src/elements/text.rs:310-358,1045-1055`, `src/window.rs:5049`, `src/geometry.rs:1144`). Arm a new probe after each publication, even when two snapshots have the same message.

## Native row costs (T126)

Trace the platform call after both cache lookups in gpui-pre 0.3.16 `src/text_system/line_layout.rs:895-914`. In gpui-pre-apple 0.3.16 `src/text_system.rs:618-633,664-710`, the auxiliary space sets the tab interval on a style miss. Time it separately from the row [CTLine](https://developer.apple.com/documentation/coretext/ctline) and glyph runs. A glyph request can skip rasterization on an atlas hit and still submit a sprite. Count the callback in `src/window.rs:5639-5679,5731-5760` and use the boolean from `src/scene.rs:225-252` for clipping in disposable GPUI copies only.

## Live scroll native work (T192)

In T139, call `native_patch.extend(root, side)` once after T184 mounts each clean source. Use T126's verified archives and evidence directory. Run `native_patch.preflight(root, binary, mode, temp)` with a fresh temp directory for each of P, M, R and U. The native child checks both levels of cache hits, tabs, clipping and atlas callbacks before the first movement. Require the exact `live_native_delivery` pass.

In gpui-pre 0.3.16, `src/text_system.rs:1123-1147` hashes a local font ID in the atlas key. Keep it out of cross-process identities. Use T130's resolved names, the glyph and placement, and the actual sprite bounds, mask and insertion result (`src/window.rs:5639-5679,5731-5760`). Use the Copy sprite passed to the scene (`src/scene.rs:1063-1074,1128-1160`). Hash its effective HSLA color (`src/color.rs:401-408,637-644`) or emoji opacity bits (`src/window.rs:5660,5670,5746,5756`). Feed the journal and separate per-step counters to `scripts/perf/scroll-live/native_work.py:decode`. Only platform and raster misses open nested T181 phases. Leave their finer measurements out of D14 sums.

## Editor replacements (T177)

Trim both ends on UTF-8 boundaries before converting offsets. Ropey 1.6.1 `src/rope.rs:619-635` maps an interior byte to its containing character. For bounded expansion, compare emitted pieces with regex 1.13.2 `Captures::expand` (`src/regex/string.rs:1933`). Its parser handles escaped dollars, names and numeric references in regex-automata 0.4.19 `src/util/interpolate.rs:94-134,260-325`. Check the final character range and insertion with `Buffer::replacements_fit_history` (`crates/storm-buffer/src/lib.rs:427-444`) to include record overhead.

For full-content checks in mounted tests, compare the rope directly with the expected string. Ropey 1.6.1 implements `PartialEq<String>` through a full slice (`src/rope.rs:2032-2037`), so the assertion needs no copy of the document.

## Prepared scroll frames (T182)

In gpui-pre 0.3.16, canvas prepaint returns the value consumed once by paint (`src/elements/canvas.rs:10-12,54-79`). Capture the accepted job and byte window in that value. Read the host with `Window::bounds` and scale with `scale_factor` (`src/window.rs:3474,3751`). The canvas bounds are local to the window. Vary both host height and scale with `VisualTestContext` (`src/app/test_context.rs:1045-1057`).

The headless text system shapes one glyph per ASCII character and reports empty raster bounds (`src/platform.rs:1719-1824`). Compare successful paint calls using byte index, position and color. The gutter's shaped string is available as `ShapedLine::text` (`src/text_system/line.rs:43-49`). These checks cannot prove GPU presentation.

## Debug navigation

Count navigation events with a live subscription before delivering the paused snapshot (gpui-pre 0.3.16 `src/app.rs:1660-1683`). Use the painted Stack child for the explanation and selector bounds for the click (`src/app/test_context.rs:1012-1026,1063`, `crates/storm-app/src/debug_panel/selection/sources.rs:24-57`). A final tab count alone misses navigation to an already open file.

## Debug controls during a pending refresh

Bind a button to the launch and pause it rendered. Keyboard actions use the panel snapshot. A worker can already be inspecting a different child. GPUI 0.3.16 listeners retain their closure (src/app/context.rs:241) and debug_bounds reads the rendered frame (src/app/test_context.rs:1063). Draw before taking the click position and delay the panel refresh while the worker advances, as in debug_sibling_panel.

## Local History list refresh

With one sender, futures-channel 0.3.34 reserves a single slot for `mpsc::channel(0)` (`src/mpsc/mod.rs:378-385`). Keep that sender unique. Signal with `try_send` after persistence (line 723). After a worker read, use `try_recv` (line 1052) to discard a superseded result, then await `next` when idle (futures-util 0.3.34 `src/stream/stream/mod.rs:273`). GPUI 0.3.16 `AsyncApp::background_spawn` runs the read on the background executor (`src/app/async_context.rs:131-135`).
