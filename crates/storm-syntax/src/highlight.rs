//! Highlight queries and the step that turns query captures into flat spans.
//!
//! The grammars' own `highlights.scm` files are bundled. `tree-sitter-highlight` is not used,
//! because it parses the source again from scratch on every call and cannot take an edited
//! old tree. Here the query runs over the incrementally maintained tree, for one byte window.
//!
//! Precedence follows that crate: when several captures cover the same range, the pattern
//! that comes later in the query wins, and a nested capture wins over the one around it.

use std::cmp::Reverse;
use std::ops::Range;
use std::sync::OnceLock;

use tree_sitter::{Node, Query, QueryCursor, StreamingIterator, Tree};

use crate::language::Language;
use crate::theme::TokenKind;
use crate::tree::{SyntaxError, TextSource};

#[cfg(test)]
thread_local! {
    pub(crate) static QUERY_WINDOWS: std::cell::RefCell<Vec<(usize, Range<usize>)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// A highlighted byte range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HighlightSpan {
    pub range: Range<usize>,
    pub kind: TokenKind,
}

/// The compiled highlight query for one language and what each of its captures means.
pub(crate) struct Highlights {
    query: Query,
    kinds: Vec<Option<TokenKind>>,
}

/// JSON object keys are captured as `@string.special.key` before the generic `(string)
/// @string` pattern, which then wins. Repeating the key pattern last makes keys win.
const JSON_KEYS_LAST: &str = "(pair key: (_) @string.special.key)";

// SCSS aliases variable declarations to property_name and can lex qualified
// references as plain_value. Put the narrower captures after the generic ones.
const SCSS_RULES: &str = r#"
(comment) @comment
(string_value) @string
[(tag_name) (nesting_selector)] @tag
[(class_name) (id_name) (property_name)] @property
(pseudo_class_selector (class_name) @attribute)
((property_name) @variable (#match? @variable "^([a-zA-Z_]+[.])?[$]"))
((plain_value) @variable (#match? @variable "^[a-zA-Z_]+[.][$][a-zA-Z_-][a-zA-Z0-9_-]*$"))
(mixin_statement name: (identifier) @function)
(function_statement name: (identifier) @function)
"#;

fn query_source(language: Language) -> String {
    let parts: Vec<&str> = match language {
        Language::JavaScript => vec![
            tree_sitter_javascript::HIGHLIGHT_QUERY,
            tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
        ],
        // TypeScript's query only adds to JavaScript's, so JavaScript's comes first.
        Language::TypeScript => vec![
            tree_sitter_javascript::HIGHLIGHT_QUERY,
            tree_sitter_typescript::HIGHLIGHTS_QUERY,
        ],
        Language::Tsx => vec![
            tree_sitter_javascript::HIGHLIGHT_QUERY,
            tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
            tree_sitter_typescript::HIGHLIGHTS_QUERY,
        ],
        Language::Json => vec![tree_sitter_json::HIGHLIGHTS_QUERY, JSON_KEYS_LAST],
        Language::Css => vec![tree_sitter_css::HIGHLIGHTS_QUERY],
        Language::Html => vec![tree_sitter_html::HIGHLIGHTS_QUERY],
        Language::Scss => vec![tree_sitter_scss::HIGHLIGHTS_QUERY, SCSS_RULES],
        Language::Markdown => unreachable!("MarkdownDocument owns both queries"),
    };
    parts.join("\n")
}

impl Highlights {
    fn compile(language: Language) -> Result<Highlights, String> {
        let query = Query::new(&language.grammar(), &query_source(language))
            .map_err(|error| format!("{}: {error}", language.name()))?;
        Ok(Self::from_query(query, TokenKind::from_capture))
    }

    pub(crate) fn from_query(query: Query, map: fn(&str) -> Option<TokenKind>) -> Self {
        let kinds = query.capture_names().iter().map(|name| map(name)).collect();
        Highlights { query, kinds }
    }

    pub(crate) fn pattern_count(&self) -> usize {
        self.query.pattern_count()
    }

    /// The compiled query for a language, built once per process and shared.
    pub(crate) fn get(language: Language) -> Result<&'static Highlights, SyntaxError> {
        static TYPESCRIPT: OnceLock<Result<Highlights, String>> = OnceLock::new();
        static TSX: OnceLock<Result<Highlights, String>> = OnceLock::new();
        static JAVASCRIPT: OnceLock<Result<Highlights, String>> = OnceLock::new();
        static JSON: OnceLock<Result<Highlights, String>> = OnceLock::new();
        static CSS: OnceLock<Result<Highlights, String>> = OnceLock::new();
        static HTML: OnceLock<Result<Highlights, String>> = OnceLock::new();
        static SCSS: OnceLock<Result<Highlights, String>> = OnceLock::new();
        let cell = match language {
            Language::TypeScript => &TYPESCRIPT,
            Language::Tsx => &TSX,
            Language::JavaScript => &JAVASCRIPT,
            Language::Json => &JSON,
            Language::Css => &CSS,
            Language::Html => &HTML,
            Language::Scss => &SCSS,
            Language::Markdown => unreachable!("MarkdownDocument owns both queries"),
        };
        cell.get_or_init(|| Highlights::compile(language))
            .as_ref()
            .map_err(|message| SyntaxError::Query(message.clone()))
    }

    /// Flat, ordered, non-overlapping spans that intersect `window`, clipped to it.
    /// The cost follows the window and the tree depth, not the file size.
    pub(crate) fn spans<S: TextSource + ?Sized>(
        &self,
        tree: &Tree,
        text: &S,
        window: Range<usize>,
    ) -> Vec<HighlightSpan> {
        if window.start >= window.end {
            return Vec::new();
        }
        let mut items = Vec::new();
        self.collect(tree, text, window.clone(), 0, &mut items);
        flatten(items, &window)
    }

    pub(crate) fn collect<S: TextSource + ?Sized>(
        &self,
        tree: &Tree,
        text: &S,
        window: Range<usize>,
        pattern_base: usize,
        items: &mut Vec<Item>,
    ) {
        let mut cursor = QueryCursor::new();
        let provider = |node: Node<'_>| NodeChunks {
            text,
            pos: node.start_byte(),
            end: node.end_byte(),
        };
        let mut captures = cursor.captures(&self.query, tree.root_node(), provider);
        #[cfg(test)]
        QUERY_WINDOWS.with(|windows| windows.borrow_mut().push((pattern_base, window.clone())));
        captures.set_byte_range(window);
        while let Some((matched, index)) = captures.next() {
            let capture = matched.captures()[*index];
            let Some(kind) = self.kinds[capture.index as usize] else {
                continue;
            };
            items.push(Item {
                start: capture.node.start_byte(),
                end: capture.node.end_byte(),
                pattern: pattern_base + matched.pattern_index,
                kind,
            });
        }
    }
}

/// The text of a node as chunks, for `#match?` and `#eq?` predicates.
struct NodeChunks<'a, S: TextSource + ?Sized> {
    text: &'a S,
    pos: usize,
    end: usize,
}

impl<'a, S: TextSource + ?Sized> Iterator for NodeChunks<'a, S> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        if self.pos >= self.end {
            return None;
        }
        let text: &'a S = self.text;
        let chunk = text.chunk(self.pos);
        if chunk.is_empty() {
            return None;
        }
        let take = chunk.len().min(self.end - self.pos);
        self.pos += take;
        Some(&chunk[..take])
    }
}

/// One capture, before nesting is resolved.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Item {
    pub start: usize,
    pub end: usize,
    pub pattern: usize,
    pub kind: TokenKind,
}

/// Resolves nested and equal-range captures into flat spans, clipped to `window`.
///
/// Outer items sort first (earlier start, then longer), and among equal ranges the later
/// pattern sorts last. A stack of open items then gives each stretch of text the kind of its
/// innermost, latest item.
pub(crate) fn flatten(mut items: Vec<Item>, window: &Range<usize>) -> Vec<HighlightSpan> {
    items.retain(|item| item.start < item.end);
    items.sort_by_key(|item| (item.start, Reverse(item.end), item.pattern));

    let mut out = Vec::new();
    let mut stack: Vec<(usize, TokenKind)> = Vec::new();
    let mut pos = 0;
    for item in items {
        while let Some(&(end, kind)) = stack.last() {
            if end > item.start {
                break;
            }
            push_span(&mut out, pos, end, kind, window);
            pos = pos.max(end);
            stack.pop();
        }
        if let Some(&(_, kind)) = stack.last() {
            push_span(&mut out, pos, item.start, kind, window);
        }
        pos = pos.max(item.start);
        stack.push((item.end, item.kind));
    }
    while let Some((end, kind)) = stack.pop() {
        push_span(&mut out, pos, end, kind, window);
        pos = pos.max(end);
    }
    out
}

fn push_span(
    out: &mut Vec<HighlightSpan>,
    from: usize,
    to: usize,
    kind: TokenKind,
    window: &Range<usize>,
) {
    let from = from.max(window.start);
    let to = to.min(window.end);
    if from >= to {
        return;
    }
    match out.last_mut() {
        Some(last) if last.kind == kind && last.range.end == from => last.range.end = to,
        _ => out.push(HighlightSpan {
            range: from..to,
            kind,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(start: usize, end: usize, pattern: usize, kind: TokenKind) -> Item {
        Item {
            start,
            end,
            pattern,
            kind,
        }
    }

    fn span(range: Range<usize>, kind: TokenKind) -> HighlightSpan {
        HighlightSpan { range, kind }
    }

    #[test]
    fn nested_capture_splits_the_outer_one() {
        let items = vec![
            item(0, 10, 0, TokenKind::String),
            item(3, 5, 1, TokenKind::Escape),
        ];
        assert_eq!(
            flatten(items, &(0..100)),
            vec![
                span(0..3, TokenKind::String),
                span(3..5, TokenKind::Escape),
                span(5..10, TokenKind::String),
            ]
        );
    }

    #[test]
    fn later_pattern_wins_for_the_same_range() {
        let items = vec![
            item(0, 4, 7, TokenKind::Function),
            item(0, 4, 2, TokenKind::Variable),
            item(0, 4, 9, TokenKind::Constructor),
        ];
        assert_eq!(
            flatten(items, &(0..100)),
            vec![span(0..4, TokenKind::Constructor)]
        );
    }

    #[test]
    fn adjacent_spans_of_one_kind_merge_and_gaps_stay_open() {
        let items = vec![
            item(0, 2, 0, TokenKind::Operator),
            item(2, 4, 1, TokenKind::Operator),
            item(6, 8, 2, TokenKind::Number),
        ];
        assert_eq!(
            flatten(items, &(0..100)),
            vec![
                span(0..4, TokenKind::Operator),
                span(6..8, TokenKind::Number)
            ]
        );
    }

    #[test]
    fn spans_are_clipped_to_the_window_and_empty_items_dropped() {
        let items = vec![
            item(0, 20, 0, TokenKind::Comment),
            item(5, 5, 1, TokenKind::Keyword),
            item(30, 40, 2, TokenKind::Number),
        ];
        assert_eq!(
            flatten(items, &(8..12)),
            vec![span(8..12, TokenKind::Comment)]
        );
    }
}
