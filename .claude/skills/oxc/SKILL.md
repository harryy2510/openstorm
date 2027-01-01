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

Read the override with `var_os` only after project opt-in. Select an absolute file or the directory's `tsgolint`. Check the canonical bundle location and pass the selected path directly to `Command::new`. Keep the native runner's type-aware flag off so it cannot rediscover a different executable.

### Type-aware snapshots

- At the same pin, resolve the document with `ConfigStore::resolve` (`config/config_store.rs:464`). Filter enabled type-aware rules and send their options (`generated/rules_enum.rs:4627,12618,16401`, `options/allow_warn_deny.rs:22`). Use version 2 with `configs[].file_paths` and `source_overrides` keyed by that exact path. Request fixes and suggestions via headless flags (`tsgolint.rs:426-444,660-755`).
- The regular pass records directives (`service/runtime.rs:1115-1125`). Take them from `runner.directives_coordinator()` (`lint_runner.rs:140,352`). Match the rule and both TypeScript aliases at the byte span, falling back to the first label for a zero span (`disable_directives.rs:368`, `tsgolint.rs:1333-1354`). Use the resolved severity. Each group of edits is a single alternative over the snapshot (`tsgolint.rs:948-984`).
- Internal diagnostics always use `PossibleFixes::None` (`tsgolint.rs:599-612`). Only merge fixes and suggestions for enabled, unsuppressed rule diagnostics on the requested file. Check both diagnostic and edit ranges against the UTF-8 snapshot.
- Read a four-byte little-endian payload length and one type byte before the JSON payload (`tsgolint.rs:1362-1435`). Check remaining bytes before slicing. Encode and decode with serde_json 1.0.157 (`src/macros.rs:54`, `src/ser.rs:2213`, `src/de.rs:2787`).
- Use nonblocking pipes (`rustix` 1.1.6, `src/io/ioctl.rs:64`) so stalled stdin or inherited pipe ends cannot prevent shutdown. Kill, [wait](https://doc.rust-lang.org/std/process/struct.Child.html#method.wait) and join the reader before returning. Check the recorded PID after shutdown with `test_kill_process` (`src/pid.rs:43`, `src/process/kill.rs:65`).

On Unix, check the canonical regular file with `rustix::fs::access` and `Access::EXEC_OK` (rustix 1.1.6, `src/fs/abs.rs:244`, `src/backend/libc/fs/types.rs:23`). An execute bit for other users does not grant the owner execution rights. The launch can still fail if permissions change.

In isolated test processes, count selection calls separately from the launch marker. Opt-out should make zero calls and an invalid opt-in should make one without launching anything (`crates/storm-analysis/src/lint.rs:85-121,151-162,345-474`).

Keep the native messages returned by `run_source` before selecting or running tsgolint (pinned `crates/oxc_linter/src/lint_runner.rs:316-335,352`). In OpenStorm, `lint_report` returns the helper error alongside the sorted native findings (`crates/storm-analysis/src/lint.rs:145-216`). The strict `lint_cancellable` API still returns a helper failure as an error.

### Does the paired scroll session exercise lint?

The harness opens a 10,000-line file (`crates/storm-perf/src/main.rs:191-203,513-514`). A file window has no project root or tree (`crates/storm-app/src/lib.rs:489,723`), so `queue_problems` returns before spawning the lint worker (`crates/storm-app/src/problems.rs:209-218,299-301`). To exercise helper selection, open a project with `options.typeAware` set to true (`crates/storm-analysis/src/lint.rs:130-185`).

In each paired artifact, identify the binaries by `idle.revision` and `idle.run_id`. Compare `samples.scroll_frames_over_budget` in `perf-report.json` (PR merge) and `perf-main.json` (baseline). Each session counts frames above 1/120 s plus misses. `metrics.scroll_frames_over_budget` is the mean.

| T91 macOS report | PR merge and counts | Main and counts | Mean rise |
| --- | --- | --- | --- |
| [49709418295](https://github.com/harryy2510/openstorm/actions/runs/49709418295/artifacts/16960336007) | 9518e0e (18, 6, 18) | ea0c34f (5, 7, 3) | 9 |
| [49719728320](https://github.com/harryy2510/openstorm/actions/runs/49719728320/artifacts/16964871453) | 1d2ffd7 (9, 4, 6) | 769efb2 (13, 4, 1) | 0.33 |

A hosted regression must exceed 5%, three frames per session and three standard deviations of counting noise (`crates/storm-perf/src/lib.rs:125-130,258-260,303-308,330-332`). Only the first pair crossed all three. The reports do not establish its cause or certify the reference Mac's zero-drop budget (D15).

### Clean lint snapshots

The default plugins include Unicorn and correctness rules warn by default (pinned `crates/oxc_linter/src/config/plugins.rs:124-128`, `config/config_builder.rs:285-293,546-558`). An empty TypeScript file produces `unicorn(no-empty-file)` (`rules/unicorn/no_empty_file.rs:94-125`). Use a named export for a clean snapshot. Check for zero rows immediately after an edit and check the new snapshot separately after the debounce.

## Cold project index

Build empty edge maps from the shared facts snapshot in path order. Only an incremental replacement needs to remove old reverse edges first (`crates/storm-analysis/src/project.rs:106-111,278-289,332-372`). Preserve each resolved request in source order even when two specifiers have one target.

[Take forwards bounded reads](https://github.com/rust-lang/rust/blob/stable/library/alloc/src/io/util.rs#L235-L305) and uses the [default read_to_end](https://github.com/rust-lang/rust/blob/stable/library/alloc/src/io/read.rs#L846-L931), which can start with a 32-byte probe. Reserve the checked metadata length and still read to EOF or one byte past the 2 MiB limit. Count nonempty reads with a reader that fills each request, then test stale lengths separately (`crates/storm-analysis/src/project.rs:427-496`).

## Deferred source writes

A watcher replacement and two deferred batches can both leave just a Modified event for a new path (storm-workspace/src/watch.rs:117-140 and storm-app/src/analysis_index.rs:89-110 under crates/). Oxc's pinned `crates/oxc_span/src/source_type.rs:591-612` checks the extension only. For unknown sources, share the initial membership walk before reading text (crates/storm-analysis/src/project.rs:194-232,375-396). In ignore 0.4.35, `src/walk.rs:615,900,972,1072` builds the configured walk with dotfiles visible, Git rules outside repositories and directory pruning. Keep saves of indexed files on the direct read path.

## Selection formatting

At the D16 pin, the parser preserves parentheses by default (`crates/oxc_parser/src/lib.rs:302-309`). The printer requires them disabled (`crates/oxc_formatter/src/lib.rs:246-263`). Use fresh parser trees for the original and the proposed splice. Check every diagnostic. Never hand a tree with preserved parentheses to the printer.

Match the exact byte span in `Visit::visit_expression` or `visit_statement`. Call arguments reach the expression visitor (`crates/oxc_ast_visit/src/generated/visit.rs:44-52,315-318,1762-1768`). For an initializer, extract the printed expression with `Span::source_text` (`crates/oxc_span/src/span.rs:481`). Compare the complete trees with `Program::content_eq`. It includes directives, statement structure and grouping but skips comments (`crates/oxc_ast/src/generated/derive_content_eq.rs:14-23,49,700-713`). Decline overlapping comments separately. Bound expression traversal before comparison because the binary walker recursively visits both sides (`crates/oxc_ast_visit/src/generated/visit.rs:1789-1796`).

The pinned parser loops over array suffixes and qualified names (`crates/oxc_parser/src/ts/types.rs:421-452,905-915`). Their visitors recurse through `visit_ts_type` and `visit_ts_type_name` without visiting expressions. Dotted JSX tags recurse through `visit_jsx_member_expression` (`crates/oxc_ast_visit/src/generated/visit.rs:3178-3206,3430,3514-3519,3710-3726`). Share the depth limit across these paths on both trees before comparison.

For `import("m").A.B`, the parser loops over dots (`crates/oxc_parser/src/ts/types.rs:1505-1521`). The walker recurses through `visit_ts_import_type_qualifier` on each left qualifier without visiting `TSTypeName` (`crates/oxc_ast_visit/src/generated/visit.rs:4126-4159`). Count that path toward the same depth limit on both trees.

Oxc recurses during parsing, before any visitor runs (pinned `crates/oxc_parser/src/js/expression.rs:339-369,1361-1399`). Preflight both selection snapshots with the editor grammars. Tree-sitter 0.27.2 polls the progress callback roughly every 100 operations (`src/parser.c:81,1577-1595`). Use `parse_with_options` and an iterative cursor to bound work and depth (`binding_rust/lib.rs:227,953,1544,2236-2291`). The JS 0.25.0 grammar includes JSX (`bindings/rust/lib.rs:31`). TypeScript 0.23.2 has separate TS and TSX grammars (`bindings/rust/lib.rs:36-41`).

Inspect token spans during that walk (`binding_rust/lib.rs:1668,1776-1791,2205`). The JS, TS and TSX hashbang lexers stop at LF (`src/parser.c:5438-5441`, `typescript/src/parser.c:11124-11127`, `tsx/src/parser.c:11725-11728`). Oxc checks the first two bytes and stops at any JS line terminator (`oxc_parser/src/lexer/mod.rs:283-293`, `lexer/comment.rs:334-340`, `oxc_syntax/src/line_terminator.rs:19-32`). Allow the trailing CR of CRLF. Decline embedded CR, LS or PS and displaced hashbangs. Decline HTML comments too. Both scanners consume lone CR (`src/scanner.c:281-287`, `common/scanner.h:265-271`).
## Static Vitest names

At the pinned revision, `TemplateLiteral::single_quasi` returns the cooked JSStr only for a single quasi (`crates/oxc_ast/src/ast_impl/js.rs:675-689`). Use the same character limit as for quoted names. Vitest passes string names through unchanged ([v3.2.4](https://github.com/vitest-dev/vitest/blob/v3.2.4/packages/runner/src/suite.ts#L821-L827)).

Oxc can leave a value reference to a type import unresolved (`crates/oxc_semantic/src/builder.rs:831-853`, `crates/oxc_syntax/src/symbol.rs:141-143,237-239`). Before treating it as a global, check `get_root_binding` and `symbol_flags` (`crates/oxc_semantic/src/scoping.rs:1010,454`) for `is_type_import` (`crates/oxc_syntax/src/symbol.rs:210`).

## Vitest modifier chains

Walk static members through `get_inner_expression` (pinned `crates/oxc_ast/src/ast_impl/js.rs:239-249`) before resolving the binding. Keep every restriction until the imported or global name is known. Vitest v3.2.4 exposes [shuffle on suites](https://github.com/vitest-dev/vitest/blob/v3.2.4/packages/runner/src/suite.ts#L655-L658) and [fails on tests](https://github.com/vitest-dev/vitest/blob/v3.2.4/packages/runner/src/suite.ts#L794-L797). Count both before the marker cutoff because [line selection can match multiple declarations](https://github.com/vitest-dev/vitest/blob/v3.2.4/packages/runner/src/utils/collect.ts#L42-L74).
