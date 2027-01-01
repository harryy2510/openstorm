---
name: release
description: How OpenStorm builds and publishes the nightly macOS release and packages OpenStorm.app. Read before touching .github/workflows/nightly.yml, crates/storm-app/macos or app packaging.
---

# Releasing OpenStorm

## What runs today

- Every push to main runs `.github/workflows/nightly.yml` on macos-latest (Apple silicon). It builds `cargo build --locked --release --bin openstorm`, packages and verifies `OpenStorm.app`, then promotes the verified ZIP to the existing `nightly` prerelease.
- The bundle contains `Contents/MacOS/openstorm`, `Contents/Info.plist` and child executables and scripts under `Contents/Resources`. The plist comes from `crates/storm-app/macos/Info.plist` with `@VERSION@` replaced by the workspace version from `Cargo.toml`. The editor font is embedded in the binary.
- Build the pinned JavaScript adapter with `bash scripts/release/build-js-debug.sh target/js-debug` using Node.js 24.24.0, then set `OPENSTORM_JS_DEBUG_BUNDLE=target/js-debug` for `package-macos.sh`. The app uses that adapter from `Contents/Resources/js-debug`; users provide a Node.js executable.
- Bundle id: `io.github.harryy2510.openstorm`, as in the Info.plist. It is a reverse-DNS name on a domain the owner controls; change it only with a DECISIONS.md entry. Packaging fails if `plutil -extract CFBundleIdentifier raw` on the packaged plist differs from it, so changing it means changing the check in nightly.yml too.
- `package-macos.sh` archives and extracts the bundle with `ditto`, then verifies the extracted copy with `codesign --verify --deep --strict` before writing the output ZIP.
- Check the published commit using `gh api repos/{owner}/{repo}/git/ref/tags/nightly --jq '.object.sha'` and the build SHA in the release notes. The release API at `repos/{owner}/{repo}/releases/tags/nightly` includes the ZIP digest in `.assets[].digest`.

## Packaged Node debugging

`scripts/release/test-packaged-debug.py:38-55` uses a [Node preload](https://nodejs.org/docs/latest-v24.x/api/cli.html#--require-module) to record the launch from inside the actual process. [Node argv](https://nodejs.org/docs/latest-v24.x/api/process.html#processargv) starts with the resolved executable, then the entry point. Match the app parent PID, exact entry point and both pipes (`crates/storm-debug/src/lib.rs:136-164`). [Node 24 isFIFO](https://nodejs.org/docs/latest-v24.x/api/fs.html#statsisfifo) distinguishes a pipe from a connected Unix socket. Exercise the same preload and check with two pipes, then substitute a socket on stdin, stdout and both separately (`scripts/release/test-packaged-debug.py:112-145`). Compare the target's own PID separately. The pinned js-debug launcher uses the inherited process group (`src/targets/node/subprocessProgramLauncher.ts:46-50`). Reserve group cleanup for failure. Require both PIDs gone before releasing the app from its Stopped checkpoint.

GPUI 0.3.16 draws before returning a window (`src/app.rs:1814`). On macOS, the initial key-window request (`gpui-pre-macos/src/window.rs:1381`) does not guarantee activation when the harness sends start. If inactive, request app and window activation and wait for the observed active bit before dispatch (`src/platform.rs:650`, `src/window.rs:1885-1903,3590-3604` in gpui-pre-macos). Exercise this with a second active window in `packaged_debug_inactive_source`. If group cleanup fails, report it and still [kill and reap the app](https://docs.python.org/3/library/subprocess.html#subprocess.Popen.kill) while propagating the smoke failure (`scripts/release/test-packaged-debug.py:170-208`).

## Rules

- Packaging seals the app with an ad hoc signature. Developer ID signing and notarization require the owner's Apple developer credentials.
- The app must ignore launch arguments that start with `-`: macOS can pass `-psn_...` the first time a quarantined app opens.
- A nightly built from a red main is still published today; after each merge the orchestrator checks both workflows and fixes main first if either fails.
- macOS CI packages the release binary with the same script used by Nightly. Both fail on an invalid workspace version, invalid plist, wrong bundle id or failed signature verification.
- Dock click with no window open: `storm_app::reopen` is registered with `Application::on_reopen` (gpui-pre 0.3.16, `src/app.rs` line 374; it must be called before `run`, which takes `self`).

## Resolving reference inputs

In the approved private Actions retrieval step, use `python3 scripts/reference/inputs/resolve.py "$SHA" "$OUT"` with a full lowercase main commit and a new output directory. Supply `GH_TOKEN` with read access to Actions and Contents for this step alone. The helper uses [paginated gh api](https://cli.github.com/manual/gh_api), the [CI artifact](https://docs.github.com/en/rest/actions/artifacts) and the [release asset](https://docs.github.com/en/rest/releases/assets) by ID. It leaves `macos-binaries.zip`, `OpenStorm-macos-arm64.zip` and `manifest.json` unopened for the separate bundle checks.

`scripts/release/publish-nightly.sh:30-34` can skip a superseded commit successfully. Check the asset creation time against the successful publication step and compare IDs and digests before and after download (`scripts/reference/inputs/resolve.py:78-138`). Replacing the ZIP at the same commit also invalidates the pair.

## Private measurement handoff

Keep `scripts/reference/private.yml.template` inert and follow [the private runbook](../../../docs/REFERENCE.md). GitHub [permits dispatch on other refs](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#workflow_dispatch). Restrict the runner group to the exact workflow and ref before provisioning. The app comes from Nightly only (`scripts/release/package-macos.sh:30-35`). Preserve the verified CI harness separately. Session stderr files can be empty (`crates/storm-perf/src/session.rs:146`). The ordinary run adds `pr/` to the work path (`main.rs:120,432`), and tools adds a timestamp and PID (`tool_workload.rs:95-103`). Collect only the expected files, never the full fixture trees.

## Apple silicon type-aware lint

Keep the [Darwin npm pin](https://registry.npmjs.org/@oxlint-tsgolint%2fdarwin-arm64/7.0.2008) paired with the Linux smoke URL in CI. Update the SHA-512 and the complete [MIT license](https://cdn.jsdelivr.net/npm/@oxlint-tsgolint/darwin-arm64@7.0.2008/LICENSE) together. The installer hashes the compressed bytes before opening them, rejects linked or unexpected members and checks the package manifest and thin arm64 executable header (`scripts/release/bundle-tsgolint.py:13-48`).

Sign `Contents/Resources/tsgolint/tsgolint` before the outer bundle. Check both signatures after extraction, before moving the ZIP into place (`scripts/release/package-macos.sh:33-39`). Mac CI reads the Linux pin independently and inspects the ZIP with `lipo` and `otool` (`scripts/release/test-tsgolint.py:27-64`). For malformed member tests, change the integrity pin only in a disposable copy and pass the fixture as the fourth packaging argument. The third remains the TypeScript archive.

Build the ZIP before the five-project workload. Run archive inspection and rejection cases after all timed workloads on both PRs and main (`.github/workflows/ci.yml:153,265-267`). [Actions applies an implicit success check](https://docs.github.com/en/actions/reference/workflows-and-actions/expressions#status-check-functions) unless the condition includes a status function. Combine `!cancelled()` with the package step's successful outcome so a failed perf gate still exercises the suite. The independent Ubuntu check uses the [runner's Ruby](https://github.com/actions/runner-images/blob/main/images/ubuntu/Ubuntu2404-Readme.md) and its standard YAML loader (`scripts/release/test-tsgolint-workflow.rb:4`).

## Packaged Problems smoke

Run both cases on the ZIP after timed workloads with the same independent package guard as the archive checks. Launch the binary directly in a new session. From the parent, [libproc](https://github.com/apple-oss-distributions/xnu/blob/f6217f891ac0bb64f3d375211650a4c1ff8ca1ea/libsyscall/wrappers/libproc/libproc.c#L88-L97) returns child PID counts, not bytes. Capture [proc_pidpath](https://github.com/apple-oss-distributions/xnu/blob/f6217f891ac0bb64f3d375211650a4c1ff8ca1ea/libsyscall/wrappers/libproc/libproc.c#L264-L286) while each helper runs. Require a distinct observation between acknowledgements for the saved, edited and restored snapshots. Check the original ZIP unchanged and re-sign only the copy without the helper (`scripts/release/test-packaged-lint.py:22-36,54-96,140-155`).

The lint worker uses an absolute `Command::spawn` with piped stdio (`crates/storm-analysis/src/lint/child.rs:39-46`). [Rust on Apple](https://github.com/rust-lang/rust/blob/20ddd0171/library/std/src/sys/process/unix/unix.rs#L449-L477) tries posix_spawn. [Darwin creates the child](https://github.com/apple-oss-distributions/xnu/blob/f6217f891ac0bb64f3d375211650a4c1ff8ca1ea/bsd/kern/kern_exec.c#L4140) before [activating its image](https://github.com/apple-oss-distributions/xnu/blob/f6217f891ac0bb64f3d375211650a4c1ff8ca1ea/bsd/kern/kern_exec.c#L4424). Recheck the exact app image until that PID resolves to a permitted executable. Fail if still unresolved at disappearance or acknowledgement (`scripts/release/lint_children.py:17-52`).

The [7.0.2008 rule](https://github.com/oxc-project/tsgolint/blob/eac99bdcc87d40667bcb68bcd746c99e8943731a/internal/rules/no_floating_promises/no_floating_promises.go#L384-L464) marks the expression, excluding its semicolon, and offers suggestions. Check the exact Problems row against the current rope. GPUI 0.3.16 only exposes `painted_quads` under test support (`src/window.rs:3503`). For the release binary, install a fresh view probe after publication and require the matching revision's gutter paint (`crates/storm-editor/src/editor.rs:2516-2527`). Keep acknowledgement reads off the UI thread with `AsyncApp::background_spawn` (`src/app/async_context.rs:131`).

## Native esbuild for js-debug

The [verified js-debug lock](https://github.com/microsoft/vscode-js-debug/blob/2509223932b4728cba8e46a0934ef6b48302b45c/package-lock.json) lists the host executable as optional. Keep [npm ci](https://docs.npmjs.com/cli/v11/commands/npm-ci/) under `--ignore-scripts`. If the package is absent, install that leaf as required in a disposable project with the same version, URL and SHA-512 (`scripts/release/js-debug-esbuild.mjs:15-38`). [esbuild 0.28.1](https://github.com/evanw/esbuild/blob/v0.28.1/lib/npm/node-platform.ts#L120-L134) checks an override before resolving the executable. Clear it for both the check and Gulp. Resolve from the wrapper and run the binary's own version check before bundling (`scripts/release/build-js-debug.sh:22-25`).
