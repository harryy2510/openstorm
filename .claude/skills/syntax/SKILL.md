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
- Rows break on `\n` only, so CRLF keeps `\r` at the end of the row.

## Measuring

`cargo bench -p storm-syntax` prints one JSON line: `syntax_reparse` with `median_reparse_us` for one keystroke in a 5,000-line file, `full_parse_ms` and `median_highlight_60_lines_us`.
