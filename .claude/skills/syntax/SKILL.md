---
name: syntax
description: How OpenStorm uses tree-sitter (storm-syntax) at the pinned versions - incremental reparse, highlight queries, capture precedence and the traps found. Read before touching storm-syntax or wiring highlighting into the editor; add each newly verified pattern.
---

# Syntax highlighting with tree-sitter

Pinned: tree-sitter 0.27.2, tree-sitter-typescript 0.23.2, tree-sitter-javascript 0.25.0, tree-sitter-json 0.24.8, tree-sitter-css 0.25.0. Sources are under `~/.cargo/registry/src/*/<crate>-<version>/`. Paths below are relative to those.

## Verified API (tree-sitter 0.27.2, `binding_rust/lib.rs`)

- Grammar constants are `tree_sitter_language::LanguageFn`; `Language: From<LanguageFn>` (line 727), so `tree_sitter_typescript::LANGUAGE_TSX.into()`.
- `Parser::new` (763), `set_language(&Language)` (778), `reset` (1416). A parse stopped by a callback resumes on the next call unless `reset` runs first (1409-1414).
- `Parser::parse_with_options(&mut |byte, Point| -> impl AsRef<[u8]>, Option<&Tree>, Option<ParseOptions>)` (953). The callback returns a chunk starting at `byte`, empty at the end, so a rope needs no copy. Returns `None` when the progress callback breaks.
- `ParseOptions::new().progress_callback(&mut |&ParseState| ControlFlow<()>)` (216-233). `ControlFlow::Break(())` cancels.
- `Tree::edit(&InputEdit)` (1537). `InputEdit` has byte offsets and `Point { row, column }` for start, old end and new end (120-127). Columns are bytes (3784-3791).
- `Tree::changed_ranges(&new)` (1558) on the edited old tree returns the ranges whose syntax changed.
- `Tree` is `Clone` (cheap `ts_tree_copy`, 1624), and `Parser`, `Tree`, `Query`, `QueryCursor` are `Send + Sync` (4138-4150), so compiled queries live in `static OnceLock`s.
- `QueryCursor::captures(&Query, Node, text_provider)` (3267) returns a `StreamingIterator` (`use tree_sitter::StreamingIterator`) of `(QueryMatch, usize)`; `QueryCaptures::set_byte_range` (3706) limits it to a window. The text provider is any `FnMut(Node) -> impl Iterator<Item: AsRef<[u8]>>` (3732), used for `#match?` and `#eq?`.
- `Query::capture_names()` gives the capture names; `QueryMatch.pattern_index` is public (402).

## Highlight queries

- Constant names differ: `tree_sitter_javascript::HIGHLIGHT_QUERY` and `JSX_HIGHLIGHT_QUERY` (lib.rs 39, 45), `tree_sitter_typescript::HIGHLIGHTS_QUERY` (54), `tree_sitter_json::HIGHLIGHTS_QUERY` (38), `tree_sitter_css::HIGHLIGHTS_QUERY` (36).
- TypeScript's query only adds to JavaScript's, so build TS as JS + TS, TSX as JS + JSX + TS, JavaScript as JS + JSX.
- Precedence, from `tree-sitter-highlight-0.27.2/src/highlight.rs` 1107-1130: for one node the last matching pattern wins. Order of concatenation therefore matters: `(identifier) @variable` is the first JS pattern and everything after overrides it.
- JSON's own query lists `(pair key: ...) @string.special.key` before `(string) @string`, so the string pattern wins and keys are never distinguished. `storm-syntax` appends the key pattern again.
- `tree-sitter-highlight` cannot be incremental: it parses from scratch with no old tree (highlight.rs 603-612). Run the query on your own tree instead.

## Traps

- Edit the old tree before every reparse, in order, with row and byte-column points. A missing or wrong edit gives a wrong tree, not an error.
- Nested captures (a string and its escape sequence) must be flattened into non-overlapping spans before painting; see `flatten` in `storm-syntax/src/highlight.rs`.
- Highlight only the visible byte window. A node that spans the window (a huge template string) is still returned, so clip to the window.
- Rows break on `\n` only, so CRLF keeps `\r` at the end of the row. ropey with `cr_lines` also breaks on a lone `\r`, so rows taken from a rope differ from the parser's in files with lone CR breaks.

## In the editor (storm-editor, T14, D11)

The state lives in `storm-editor/src/highlight.rs` (no GPUI types, so plain tests and the benchmark use it). The pattern:

- The text goes to the parser as a rope clone (`Rope` clone is O(1)) wrapped in `RopeText`, whose `TextSource::chunk(byte)` is `Rope::chunk_at_byte(byte)` (ropey 1.6.1 `rope.rs` 850) sliced from the chunk start. It panics past the end, so check `len_bytes()` first.
- Build the `TextEdit` from the rope before the change: `char_to_byte` (670), `char_to_line` (689), `line_to_byte` (745), then `TextEdit::new`. Costs a few rope lookups per edit.
- One job at a time holds the `SyntaxTree`, the queued edits and the rope clone, and runs on `cx.background_executor().spawn`. The main thread keeps only the spans. Edits that arrive meanwhile queue and go in one follow-up job. Keep an older result's tree for incremental edits only while the edit history is intact.
- When the buffer exceeds 8 MiB, evict the resident tree and reject any returning tree even after shrinking. Tree-sitter 0.27.2 frees the last owner's descendants (binding_rust/lib.rs:1618, src/tree.c:41, src/subtree.c:578). In `editor_highlighter`, move the tree into a detached worker task (gpui-pre 0.3.16 src/executor.rs:120, gpui-pre-scheduler src/executor.rs:610). The deterministic scheduler marks background polls through `is_main_thread()` (src/test_scheduler.rs:411-414).
- Move the spans held with every edit (`shift_spans`), so colors stay on their words until the result arrives.
- Create the `SyntaxTree` inside the first job: `SyntaxTree::new` compiles the query on first use, which is too slow for the main thread.
- Spans are bytes, the editor grid is cells. `style_line` walks the same chars as `layout::clip_line`, tracks the byte offset with `len_utf8`, and emits runs whose lengths are the bytes of the clipped, tab-expanded text, which is what `TextRun::len` counts (gpui-pre `text_system.rs` 1087).
- Ask for spans of the visible lines plus a margin, capped in bytes, and look them up by binary search per line. A scroll outside the covered range starts a job that skips the reparse.

## Markdown in the editor

- For `.md` and `.markdown`, construct `MarkdownDocument` in the same worker that creates a single-grammar tree (`crates/storm-syntax/src/tree.rs:314-321`). Use the two grammars and two queries in tree-sitter-md 0.5.4 `bindings/rust/lib.rs:25-40`. Fences remain literal. Do not query just the block grammar or run injections.
- Forward edits, cancellation and changed ranges through the document. Its virtual final newline belongs to the block parser only. Its inline index uses document bytes. Keep edited trees alive when comparing descendant IDs for reuse (tree-sitter 0.27.2 `binding_rust/lib.rs:1646,1848`). The editor checks one shared byte budget before passing separate folded windows to the two-layer query (`crates/storm-editor/src/highlight.rs:431-485`).

## Measuring

`cargo bench -p storm-syntax` prints one JSON line: `syntax_reparse` with `median_reparse_us` for one keystroke in a 5,000-line file, `full_parse_ms` and `median_highlight_60_lines_us`.

`cargo bench -p storm-editor` prints `editor_highlight`: `median_main_thread_us` (edit record and job request, on the main thread) and `median_edit_to_spans_us` (the whole path through reparse and the spans of 60 lines, on the background executor).

## Partial viewport coverage

Compare source byte windows separately across folds. [Rust ranges](https://doc.rust-lang.org/std/ops/struct.Range.html) overlap only when the larger start is below the smaller end. A distant completion can return its tree without replacing visible colors (`crates/storm-editor/src/highlight.rs:182-186,527-549`). Request any missing regions before waiting for a repaint (`crates/storm-editor/src/editor.rs:1536-1545`).
## HTML and SCSS (T115)

- HTML 0.23.2 uses `LANGUAGE.into()` and `HIGHLIGHTS_QUERY` (`bindings/rust/lib.rs:30,38`). SCSS 1.0.0 returns the runtime's Language from `language()` and exposes `HIGHLIGHTS_QUERY` (`bindings/rust/lib.rs:30,40`).
- SCSS aliases class names and declaration keys, including variables, to `class_name` and `property_name` (`grammar.js:65-89`). The declaration alias covers the whole variable, including the optional namespace (`grammar.js:80-84,245`). Match `^([a-zA-Z_]+[.])?[$]` after properties so both `$ink` and `library.$color` win. Put mixin and function names after the generic identifier in `queries/highlights.scm:54`.
- In SCSS 1.0.0, a qualified value such as `library.$color` can stay one `plain_value` through the dollar sign and name (`src/parser.c:5697-5721`). The bundled query marks it as a string (`queries/highlights.scm:50`). Override only complete qualified variables using the name rules in `grammar.js:245`.
- For incremental reuse, retain a clone of the edited tree and compare the ID of an unaffected descendant before and after the reparse (tree-sitter 0.27.2 `binding_rust/lib.rs:1635-1648,2088`). An unchanged flag alone cannot prove reuse.
- To test stale delivery, await the worker before editing again and only then hand its output to `finish_highlight`. Inspect the visible frame's byte runs for each appearance through `VisualTestContext::update` (gpui-pre 0.3.16 `src/app/test_context.rs:897`, `crates/storm-editor/src/editor.rs:2171,2274-2287`).
