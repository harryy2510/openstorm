---
name: oxc
description: How OpenStorm uses Oxc (oxc_parser, oxc_semantic, oxc_resolver, Oxlint, Oxfmt) at the pinned version. Read before touching storm-analysis or storm-lint-fmt; add each newly verified pattern.
---

# Oxc in OpenStorm

Oxc answers every question that needs syntax, scopes or the import graph, in process, without waiting on the type server. See SPEC.md "Language intelligence" for which feature goes to Oxc and which to the type server.

## Import edits

Use the project resolver on the old importer before relocating it. In `oxc_resolver` 11.24.3, `src/lib.rs:257` resolves from a file and `src/resolution.rs:70` gives the resolved path. For import cleanup, distinguish declaration-level `import type` from inline `type` specifiers. Removing the latter can still leave an [empty module request](https://www.typescriptlang.org/tsconfig/verbatimModuleSyntax.html).

## Rules

- Confirm every API in the pinned source (`cargo fetch`, then `~/.cargo/registry/src/*/oxc_<crate>-<version>`) before using it; Oxc releases often and renames things.
- Pin all `oxc_*` crates to the same git revision in `[workspace.dependencies]` (D16) and upgrade them together in a dedicated PR.
- ASTs live in an arena allocator per parse; keep results you store beyond the parse as owned data (symbols, ranges, paths), never AST references.
- Store ranges as byte offsets into the file text, and convert to line and column through `storm-buffer` only for display.
- Index work runs on background executors and is cancelled when the file changes again.
- `node_modules` is never indexed whole; resolve only the `.d.ts` files imports reach.
- Golden tests run on the pinned fixture repos (`cargo xtask fixtures`) and snapshot symbols, references and renames with insta.

## Pinned version

The formatter and the analysis crates use revision `f6bebcc93578755daa0e9701e19090cefb0fd284` (D16).

## Verified patterns

- Call `Parser::new(&arena, text, source_type).parse()` and retain the parser module record for static import and export requests (`crates/oxc_parser/src/lib.rs:179,336` at the pinned revision). Module requests include side-effect imports and reexports alongside bindings (`crates/oxc_syntax/src/module_record.rs:17`).
- Build semantics with `SemanticBuilder::new().with_build_nodes(true).with_check_syntax_error(true).build(&parsed.program)` to retain declaration and reference nodes (`crates/oxc_semantic/src/builder.rs:240,316`). Use `symbol_span` for the binding name and the declaration node span for the outline (`crates/oxc_semantic/src/scoping.rs:396,404`, `crates/oxc_semantic/src/lib.rs:269,277,296`).
- Oxc's workspace pins the separately published resolver at 11.24.3. Use `Resolver::resolve_dts` before `resolve_file` for TypeScript imports. Use `TsconfigDiscovery::Auto` and extension aliases so an import written as `./widget.js` can resolve to `widget.tsx` (`crates/storm-analysis/src/project.rs`). Clear cached resolution when files or config appear or disappear. Salsa preserves file-local facts for unchanged text, while the project index tracks revision changes through reverse import edges.
- For extraction, walk `ancestors_enumerated` from the expression and use `parent_kind` to reject unbraced control flow (`oxc_semantic/src/node/nodes.rs:97,117`). Only pass an earlier constant in the same scope as a parameter (`oxc_semantic/src/scoping.rs:551`, `oxc_syntax/src/symbol.rs:146`). Keep mutable and outer bindings in lexical scope. Preserve the source span of any explicit contextual type on a whole initializer or return.

## Type-aware lint selection

At the pinned revision, `crates/oxc_linter/src/lint_runner.rs:223-241` constructs the type-aware state only when enabled. Its constructor calls discovery (`tsgolint.rs:64`). Discovery reads `OXLINT_TSGOLINT_PATH` with `var`, so a non-Unicode value falls through to ancestor `node_modules/.bin` and PATH. Directories normally prefer `tsrs-lint` (`tsgolint.rs:1454-1527`).

Read the override with `var_os` only after project opt-in. Select an absolute file or the directory's `tsgolint`. Until supervised execution takes the selected path directly, keep the pinned runner disabled for bundled selections and reject ambiguous explicit directories. [Path::is_dir](https://doc.rust-lang.org/std/path/struct.Path.html#method.is_dir) queries metadata and treats errors as false. Classify the override once with `metadata()`, propagate errors and carry the directory into the ambiguity check. Keep the canonical target checks. Oxc independently rechecks the override and candidates (`tsgolint.rs:1481-1501`).

On Unix, check the canonical regular file with `rustix::fs::access` and `Access::EXEC_OK` (rustix 1.1.6, `src/fs/abs.rs:244`, `src/backend/libc/fs/types.rs:23`). An execute bit for other users does not grant the owner execution rights. The launch can still fail if permissions change.

In isolated test processes, count selection calls separately from the launch marker. Opt-out should make zero calls and an invalid opt-in should make one without launching anything (`crates/storm-analysis/src/lint.rs:94-116,144-156,362-488`).

### Does the paired scroll session exercise lint?

The harness opens a 10,000-line file (`crates/storm-perf/src/main.rs:191-203,513-514`). A file window has no project root or tree (`crates/storm-app/src/lib.rs:489,723`), so `queue_problems` returns before spawning the lint worker (`crates/storm-app/src/problems.rs:209-218,299-301`). To exercise helper selection, open a project with `options.typeAware` set to true (`crates/storm-analysis/src/lint.rs:164-184`).

In each paired artifact, identify the binaries by `idle.revision` and `idle.run_id`. Compare `samples.scroll_frames_over_budget` in `perf-report.json` (PR merge) and `perf-main.json` (baseline). Each session counts frames above 1/120 s plus misses. `metrics.scroll_frames_over_budget` is the mean.

| T91 macOS report | PR merge and counts | Main and counts | Mean rise |
| --- | --- | --- | --- |
| [49709418295](https://github.com/harryy2510/openstorm/actions/runs/49709418295/artifacts/16960336007) | 9518e0e (18, 6, 18) | ea0c34f (5, 7, 3) | 9 |
| [49719728320](https://github.com/harryy2510/openstorm/actions/runs/49719728320/artifacts/16964871453) | 1d2ffd7 (9, 4, 6) | 769efb2 (13, 4, 1) | 0.33 |

A hosted regression must exceed 5%, three frames per session and three standard deviations of counting noise (`crates/storm-perf/src/lib.rs:125-130,258-260,303-308,330-332`). Only the first pair crossed all three. The reports do not establish its cause or certify the reference Mac's zero-drop budget (D15).
