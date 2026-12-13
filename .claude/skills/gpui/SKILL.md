---
name: gpui
description: Verified patterns for building OpenStorm UI with GPUI and gpui-kit at the pinned version. Read before touching storm-app, storm-editor, storm-workspace or any UI crate; add each newly verified pattern.
---

# GPUI in OpenStorm

GPUI changes fast upstream, so blog posts, Zed's own code and older examples are often wrong for our pinned version. Every pattern here was checked against the pinned source.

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

## Linux build

The system packages GPUI needs on Linux, kept in sync with `.github/workflows/ci.yml`:

`libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-xcb-dev libfontconfig-dev libfreetype-dev libvulkan-dev libzstd-dev`
