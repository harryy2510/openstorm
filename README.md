# OpenStorm

A native, Rust-only IDE for TypeScript, JavaScript, React and Node, for people who love WebStorm's workflow but not its memory use and fan noise.

Status: pre-alpha. See [SPEC.md](SPEC.md) for the design and [TASKS.md](TASKS.md) for progress.

[Download the Mac Nightly ZIP for Apple silicon](https://github.com/harryy2510/openstorm/releases/download/nightly/OpenStorm-macos-arm64.zip). The [Nightly release notes](https://github.com/harryy2510/openstorm/releases/tag/nightly) name the build commit and explain the first launch.

The code is built by agents under the rules in [CLAUDE.md](CLAUDE.md) (also [AGENTS.md](AGENTS.md)). [docs/HANDOFF.md](docs/HANDOFF.md) has the current state and how to run the loop.

The Mac Nightly bundles the native TypeScript 7 language server. For development, `OPENSTORM_TYPESCRIPT7` can point to a native TypeScript 7 executable. OpenStorm starts the server when a project first opens a TypeScript or JavaScript file. Split views share the same server and unsaved document state.

The Mac Nightly also bundles the JavaScript debug adapter. Install Node.js 24 or newer to launch a saved JavaScript or TypeScript file from **Run → Debug Current File**. With Google Chrome installed, **Run → Debug in Chrome…** starts a separate browser for the URL you enter. Click the left gutter or press Cmd+F8 to toggle a breakpoint. For local builds, run `bash scripts/release/build-js-debug.sh target/js-debug` and set `OPENSTORM_JS_DEBUG` to the absolute path of `target/js-debug/src/flatSessionLauncher.js`. Set `OPENSTORM_NODE` to an absolute Node executable path when it lives outside the usual install directories.

Press Cmd+, to open Preferences. Save the TOML file to apply your theme, monospace font and shortcuts across all windows. The file includes commented examples. Use **OpenStorm → Reload Preferences** after editing it outside the app.

Option+Shift+click adds or removes a caret. Option+Shift+G places a caret at the end of each selected line. Press Esc to return to one caret. Ctrl+M jumps to the matching bracket. Cmd+Minus folds a scope and Cmd+Plus expands it.

OpenStorm is not affiliated with, endorsed by or sponsored by JetBrains s.r.o. WebStorm and IntelliJ IDEA are trademarks of JetBrains s.r.o.
