//! The incrementally parsed syntax tree of one document.

use std::fmt;
use std::ops::{ControlFlow, Range};
use std::sync::atomic::{AtomicBool, Ordering};

use tree_sitter::{InputEdit, Node, ParseOptions, ParseState, Parser, Tree};

use crate::MarkdownDocument;
use crate::highlight::{HighlightSpan, Highlights};
use crate::language::Language;

/// Why a parse or a query could not run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyntaxError {
    /// The grammar could not be loaded into a parser.
    Language(String),
    /// The bundled highlight query did not compile against the grammar.
    Query(String),
    /// The parse was stopped through its cancel flag. The tree is unchanged.
    Cancelled,
    /// The parser gave no tree.
    ParseFailed,
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SyntaxError::Language(message) => write!(f, "cannot load grammar: {message}"),
            SyntaxError::Query(message) => write!(f, "cannot compile highlight query: {message}"),
            SyntaxError::Cancelled => write!(f, "parse cancelled"),
            SyntaxError::ParseFailed => write!(f, "parser returned no tree"),
        }
    }
}

impl std::error::Error for SyntaxError {}

/// Text the parser reads in chunks, so a rope can be parsed without copying it into one string.
pub trait TextSource {
    /// A slice of the text that starts at `byte`. It may stop early at a chunk boundary and is
    /// empty when `byte` is at or past the end. Chunk boundaries may fall inside a character.
    fn chunk(&self, byte: usize) -> &[u8];
}

impl TextSource for [u8] {
    fn chunk(&self, byte: usize) -> &[u8] {
        self.get(byte..).unwrap_or_default()
    }
}

impl TextSource for str {
    fn chunk(&self, byte: usize) -> &[u8] {
        self.as_bytes().chunk(byte)
    }
}

impl TextSource for String {
    fn chunk(&self, byte: usize) -> &[u8] {
        self.as_bytes().chunk(byte)
    }
}

/// A position as a zero-based row and a column counted in bytes from the start of the row.
/// Rows break on `\n` only, so a CRLF file has the `\r` at the end of each row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Point {
    pub row: usize,
    pub column: usize,
}

impl Point {
    pub const fn new(row: usize, column: usize) -> Point {
        Point { row, column }
    }

    /// The position after `text` is written at this one. Costs the length of `text`.
    pub fn advance(self, text: &str) -> Point {
        match text.rfind('\n') {
            None => Point::new(self.row, self.column + text.len()),
            Some(last) => Point::new(
                self.row + text.bytes().filter(|&byte| byte == b'\n').count(),
                text.len() - last - 1,
            ),
        }
    }
}

/// One replacement in the document: the bytes `start_byte..old_end_byte` of the old text became
/// `new_end_byte - start_byte` new bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextEdit {
    pub start_byte: usize,
    pub old_end_byte: usize,
    pub new_end_byte: usize,
    pub start: Point,
    pub old_end: Point,
    pub new_end: Point,
}

impl TextEdit {
    /// An edit from the old text's start and end positions and the inserted text. The new end
    /// is worked out from `new_text`, so the caller needs no scan of the document, only the
    /// two old positions (a rope gives them in logarithmic time).
    pub fn new(
        start_byte: usize,
        old_end_byte: usize,
        start: Point,
        old_end: Point,
        new_text: &str,
    ) -> TextEdit {
        TextEdit {
            start_byte,
            old_end_byte,
            new_end_byte: start_byte + new_text.len(),
            start,
            old_end,
            new_end: start.advance(new_text),
        }
    }

    pub(crate) fn to_input_edit(self) -> InputEdit {
        let point = |point: Point| tree_sitter::Point::new(point.row, point.column);
        InputEdit {
            start_byte: self.start_byte,
            old_end_byte: self.old_end_byte,
            new_end_byte: self.new_end_byte,
            start_position: point(self.start),
            old_end_position: point(self.old_end),
            new_end_position: point(self.new_end),
        }
    }
}

/// The syntax tree of one document, kept in step with its edits.
///
/// Per edit, call [`SyntaxTree::edit`] for each change in order, then [`SyntaxTree::reparse`]
/// once with the new text. Markdown uses two layers and can visit every inline tree
/// during an edit. Structural delimiter and fold queries apply to single grammars.
///
/// Nothing here runs on the UI thread. A `SyntaxTree` is `Send`: parse and query it on a
/// background executor, and hand the spans for the visible lines back to the UI.
pub struct SyntaxTree {
    language: Language,
    document: Document,
}

enum Document {
    Single(Single),
    Markdown(Box<MarkdownDocument>),
}

struct Single {
    parser: Parser,
    tree: Option<Tree>,
    /// New-text byte ranges of the edits applied since the last parse.
    edited: Vec<Range<usize>>,
    highlights: &'static Highlights,
}

/// Byte offsets in the parsed revision. `at` is the delimiter at the caret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DelimiterPair {
    pub at: usize,
    pub matching: usize,
}

/// An immutable snapshot of a parsed revision for background structural queries.
#[derive(Clone)]
pub struct SyntaxStructure(Tree);

impl SyntaxStructure {
    /// Finds a structural delimiter immediately at or before the caret.
    pub fn matching_delimiter(&self, caret: usize) -> Option<DelimiterPair> {
        matching_delimiter(self.0.root_node(), caret)
    }

    /// The innermost foldable scope as a range of hidden lines.
    pub fn fold_region(&self, caret: usize) -> Option<Range<usize>> {
        fold_region(self.0.root_node(), caret)
    }
}

fn matching_delimiter(root: Node<'_>, caret: usize) -> Option<DelimiterPair> {
    pair_at(root, caret).or_else(|| pair_at(root, caret.checked_sub(1)?))
}

fn fold_region(root: Node<'_>, caret: usize) -> Option<Range<usize>> {
    let at = root.descendant_for_byte_range(caret, caret)?;
    for node in std::iter::successors(Some(at), Node::parent) {
        if let Some((open, close)) = scoped_delimiters(node) {
            let first_hidden = open.start_position().row + 1;
            let end = close.start_position().row;
            if first_hidden < end {
                return Some(first_hidden..end);
            }
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Delimiter {
    Open(&'static str),
    Close(&'static str),
}

fn delimiter(node: Node<'_>) -> Option<Delimiter> {
    use Delimiter::{Close, Open};
    if node.is_named() || node.is_missing() {
        return None;
    }
    Some(match node.kind() {
        "{" | "${" => Open("}"),
        "[" => Open("]"),
        "(" => Open(")"),
        "}" => Close("}"),
        "]" => Close("]"),
        ")" => Close(")"),
        _ => return None,
    })
}

fn delimiter_byte(node: Node<'_>) -> usize {
    node.end_byte() - 1
}

fn pair_at(root: Node<'_>, byte: usize) -> Option<DelimiterPair> {
    let node = root.descendant_for_byte_range(byte, byte.checked_add(1)?)?;
    let at = delimiter(node)?;
    let parent = node.parent()?;
    if byte != delimiter_byte(node) || parent.is_error() {
        return None;
    }
    if let Some((open, close)) = scoped_delimiters(parent)
        && (node == open || node == close)
    {
        let matching = if node == open { close } else { open };
        return Some(DelimiterPair {
            at: byte,
            matching: delimiter_byte(matching),
        });
    }
    let (other, forward) = match at {
        Delimiter::Open(kind) => (Delimiter::Close(kind), true),
        Delimiter::Close(kind) => (Delimiter::Open(kind), false),
    };
    let siblings = std::iter::successors(Some(node), |sibling| {
        if forward {
            sibling.next_sibling()
        } else {
            sibling.prev_sibling()
        }
    });
    for candidate in siblings.skip(1).take(4_096) {
        match delimiter(candidate) {
            Some(found) if found == other => {
                return Some(DelimiterPair {
                    at: byte,
                    matching: delimiter_byte(candidate),
                });
            }
            // In a valid construct, nested delimiters are inside a child node.
            Some(_) => return None,
            None => {}
        }
    }
    None
}

fn scoped_delimiters(node: Node<'_>) -> Option<(Node<'_>, Node<'_>)> {
    let open = node.child(0)?;
    let close = node.child(node.child_count() - 1)?;
    match (delimiter(open)?, delimiter(close)?) {
        (Delimiter::Open(left), Delimiter::Close(right)) if left == right => Some((open, close)),
        _ => None,
    }
}

/// Moves earlier edited ranges to where `edit` leaves them in the new text.
pub(crate) fn shift_ranges(ranges: &mut [Range<usize>], edit: &TextEdit) {
    let map = |byte: usize, inside: usize| {
        if byte <= edit.start_byte {
            byte
        } else if byte >= edit.old_end_byte {
            byte - edit.old_end_byte + edit.new_end_byte
        } else {
            inside
        }
    };
    for range in ranges {
        let start = map(range.start, edit.start_byte);
        let end = map(range.end, edit.new_end_byte);
        *range = start..end;
    }
}

/// Sorts ranges and joins those that overlap or touch.
pub(crate) fn merge_ranges(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.sort_by_key(|range| (range.start, range.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

impl SyntaxTree {
    /// An empty tree for a language. The first [`reparse`](SyntaxTree::reparse) or
    /// [`parse`](SyntaxTree::parse) fills it.
    pub fn new(language: Language) -> Result<SyntaxTree, SyntaxError> {
        if language == Language::Markdown {
            return Ok(Self {
                language,
                document: Document::Markdown(Box::new(MarkdownDocument::new()?)),
            });
        }
        let highlights = Highlights::get(language)?;
        let mut parser = Parser::new();
        parser
            .set_language(&language.grammar())
            .map_err(|error| SyntaxError::Language(error.to_string()))?;
        Ok(SyntaxTree {
            language,
            document: Document::Single(Single {
                parser,
                tree: None,
                edited: Vec::new(),
                highlights,
            }),
        })
    }

    pub fn language(&self) -> Language {
        self.language
    }

    /// Whether a parse has completed.
    pub fn has_tree(&self) -> bool {
        match &self.document {
            Document::Single(doc) => doc.tree.is_some(),
            Document::Markdown(doc) => doc.has_tree(),
        }
    }

    fn single_tree(&self) -> Option<&Tree> {
        match &self.document {
            Document::Single(doc) => doc.tree.as_ref(),
            Document::Markdown(_) => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn markdown(&self) -> &MarkdownDocument {
        match &self.document {
            Document::Markdown(doc) => doc,
            Document::Single(_) => panic!("expected Markdown"),
        }
    }

    pub fn structure(&self) -> Option<SyntaxStructure> {
        self.single_tree().cloned().map(SyntaxStructure)
    }

    /// Whether the tree has a syntax error somewhere. Highlighting still works.
    pub fn has_errors(&self) -> bool {
        match &self.document {
            Document::Single(doc) => doc.tree.as_ref().is_some_and(|t| t.root_node().has_error()),
            Document::Markdown(doc) => doc.has_errors(),
        }
    }

    /// Finds a structural delimiter immediately at or before the caret. String text,
    /// comments, and regular expressions are never punctuation nodes.
    pub fn matching_delimiter(&self, caret: usize) -> Option<DelimiterPair> {
        matching_delimiter(self.single_tree()?.root_node(), caret)
    }

    /// The innermost foldable scope at `caret` as a range of hidden lines. The
    /// opening and closing lines remain visible and an empty fold is skipped.
    pub fn fold_region(&self, caret: usize) -> Option<Range<usize>> {
        fold_region(self.single_tree()?.root_node(), caret)
    }

    /// Parses `text` from scratch and drops the old tree.
    pub fn parse<S: TextSource + ?Sized>(&mut self, text: &S) -> Result<(), SyntaxError> {
        match &mut self.document {
            Document::Single(doc) => {
                doc.tree = None;
                doc.edited.clear();
                doc.run(text, None).map(|_| ())
            }
            Document::Markdown(doc) => doc.parse(text),
        }
    }

    /// Records an edit in the tree. Call it for every change, in order, before the next
    /// reparse. It does not read the text. Without a tree it does nothing.
    pub fn edit(&mut self, edit: &TextEdit) {
        match &mut self.document {
            Document::Single(doc) => {
                if let Some(tree) = &mut doc.tree {
                    tree.edit(&edit.to_input_edit());
                    shift_ranges(&mut doc.edited, edit);
                    doc.edited.push(edit.start_byte..edit.new_end_byte);
                }
            }
            Document::Markdown(doc) => doc.edit(edit),
        }
    }

    /// Parses the new text, reusing the old tree as edited. Returns the byte ranges (in the new
    /// text) whose syntax changed, which is the whole text after the first parse.
    pub fn reparse<S: TextSource + ?Sized>(
        &mut self,
        text: &S,
    ) -> Result<Vec<Range<usize>>, SyntaxError> {
        match &mut self.document {
            Document::Single(doc) => doc.run(text, None),
            Document::Markdown(doc) => doc.reparse(text),
        }
    }

    /// Like [`reparse`](SyntaxTree::reparse), but stops with [`SyntaxError::Cancelled`] soon
    /// after `cancel` is set. The tree keeps its edits, so a later reparse with the current
    /// text is still incremental.
    pub fn reparse_cancellable<S: TextSource + ?Sized>(
        &mut self,
        text: &S,
        cancel: &AtomicBool,
    ) -> Result<Vec<Range<usize>>, SyntaxError> {
        match &mut self.document {
            Document::Single(doc) => doc.run(text, Some(cancel)),
            Document::Markdown(doc) => doc.reparse_cancellable(text, cancel),
        }
    }

    /// The highlight spans that intersect the byte range `window`, in order, without overlap and
    /// clipped to the window. `text` must be the text the tree was last parsed from.
    /// Returns nothing before the first parse.
    pub fn highlights<S: TextSource + ?Sized>(
        &self,
        text: &S,
        window: Range<usize>,
    ) -> Vec<HighlightSpan> {
        match &self.document {
            Document::Single(doc) => match &doc.tree {
                Some(tree) => doc.highlights.spans(tree, text, window),
                None => Vec::new(),
            },
            Document::Markdown(doc) => doc.highlights(text, window),
        }
    }
}

impl Single {
    fn run<S: TextSource + ?Sized>(
        &mut self,
        text: &S,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<Range<usize>>, SyntaxError> {
        let mut read = move |byte: usize, _: tree_sitter::Point| text.chunk(byte);
        let parsed = match cancel {
            Some(flag) => {
                let mut check = |_: &ParseState| {
                    if flag.load(Ordering::Relaxed) {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    }
                };
                self.parser.parse_with_options(
                    &mut read,
                    self.tree.as_ref(),
                    Some(ParseOptions::new().progress_callback(&mut check)),
                )
            }
            None => self
                .parser
                .parse_with_options(&mut read, self.tree.as_ref(), None),
        };
        let Some(new_tree) = parsed else {
            // A stopped parse would otherwise resume where it left off on the next call.
            self.parser.reset();
            return Err(match cancel {
                Some(flag) if flag.load(Ordering::Relaxed) => SyntaxError::Cancelled,
                _ => SyntaxError::ParseFailed,
            });
        };
        let end = new_tree.root_node().end_byte();
        let changed = match &self.tree {
            Some(old) => {
                // `changed_ranges` reports structural changes only, so a keystroke inside a
                // token reports nothing. The edited ranges are added so the line is redrawn.
                let mut ranges: Vec<Range<usize>> = old
                    .changed_ranges(&new_tree)
                    .map(|range| range.start_byte..range.end_byte)
                    .collect();
                ranges.extend(
                    self.edited
                        .iter()
                        .map(|range| range.start.min(end)..range.end.min(end)),
                );
                merge_ranges(ranges)
            }
            None => std::iter::once(0..end).collect(),
        };
        self.edited.clear();
        self.tree = Some(new_tree);
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delimiters_follow_the_parsed_scope_and_unicode_byte_offsets() {
        let code = "const café = [\"{text}\", /[{}]/, fn(é), /* (ignore) */ { ok: true }];";
        let mut tree = SyntaxTree::new(Language::TypeScript).unwrap();
        tree.parse(code).unwrap();
        let open = code.find('[').unwrap();
        let close = code.rfind(']').unwrap();
        assert_eq!(
            tree.matching_delimiter(open),
            Some(DelimiterPair {
                at: open,
                matching: close
            })
        );
        assert_eq!(
            tree.matching_delimiter(close + 1),
            Some(DelimiterPair {
                at: close,
                matching: open
            })
        );
        for literal in ["{text}", "[{}]", "(ignore)"] {
            let byte = code.find(literal).unwrap();
            assert_eq!(tree.matching_delimiter(byte), None, "{literal}");
        }
        let nested = code.find("(é").unwrap();
        assert_eq!(
            tree.matching_delimiter(nested).unwrap().matching,
            nested + "(é".len()
        );
    }

    #[test]
    fn folds_preserve_the_boundary_lines_of_the_innermost_multiline_scope() {
        let code = "function sample() {\n  const café = [\n    'item',\n    42,\n  ];\n  return café;\n}\n";
        let mut tree = SyntaxTree::new(Language::TypeScript).unwrap();
        tree.parse(code).unwrap();
        assert_eq!(tree.fold_region(code.find("item").unwrap()), Some(2..4));
        assert_eq!(tree.fold_region(code.find("return").unwrap()), Some(1..6));
        assert_eq!(tree.fold_region(0), None);
    }

    #[test]
    fn advance_counts_rows_and_byte_columns() {
        let start = Point::new(3, 4);
        assert_eq!(start.advance(""), start);
        assert_eq!(start.advance("abc"), Point::new(3, 7));
        assert_eq!(start.advance("\u{e9}"), Point::new(3, 6));
        assert_eq!(start.advance("a\nbc"), Point::new(4, 2));
        assert_eq!(start.advance("\n\r\n"), Point::new(5, 0));
        assert_eq!(start.advance("x\r\n"), Point::new(4, 0));
    }

    #[test]
    fn text_edit_works_out_its_new_end() {
        let edit = TextEdit::new(10, 14, Point::new(1, 2), Point::new(1, 6), "a\nbc");
        assert_eq!(edit.new_end_byte, 14);
        assert_eq!(edit.new_end, Point::new(2, 2));
    }

    #[test]
    fn chunks_past_the_end_are_empty() {
        let text = "ab";
        assert_eq!(text.chunk(0), b"ab");
        assert_eq!(text.chunk(2), b"");
        assert_eq!(text.chunk(99), b"");
    }

    #[test]
    fn in_token_edit_reports_its_own_range() {
        let mut tree = SyntaxTree::new(Language::TypeScript).unwrap();
        tree.parse("let abc = 1;\nlet d = 2;\n").unwrap();
        // Insert "x" inside the identifier `abc`: no structural change.
        let edit = TextEdit::new(6, 6, Point::new(0, 6), Point::new(0, 6), "x");
        tree.edit(&edit);
        let changed = tree.reparse("let abxc = 1;\nlet d = 2;\n").unwrap();
        assert!(
            changed.iter().any(|r| r.start <= 6 && r.end >= 7),
            "{changed:?}"
        );
        // A second reparse with no edits reports nothing.
        assert!(
            tree.reparse("let abxc = 1;\nlet d = 2;\n")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn merge_ranges_sorts_and_joins() {
        assert_eq!(merge_ranges(vec![8..9, 0..2, 2..3, 1..2]), vec![0..3, 8..9]);
    }

    #[test]
    fn shift_moves_earlier_ranges_past_a_later_edit() {
        let mut ranges = vec![10..12, 2..3];
        let edit = TextEdit::new(0, 0, Point::new(0, 0), Point::new(0, 0), "abc");
        shift_ranges(&mut ranges, &edit);
        assert_eq!(ranges, vec![13..15, 5..6]);
    }

    #[test]
    fn syntax_tree_can_move_to_a_background_thread() {
        fn assert_send<T: Send>() {}
        assert_send::<SyntaxTree>();
    }
}

#[cfg(test)]
mod syntax_edits {
    use super::*;
    use crate::TokenKind::Comment;

    struct Chunks<'a>(&'a str);

    impl TextSource for Chunks<'_> {
        fn chunk(&self, byte: usize) -> &[u8] {
            let rest = self.0.as_bytes().get(byte..).unwrap_or_default();
            &rest[..rest.len().min(3)]
        }
    }

    fn first_name(tree: &Tree) -> usize {
        tree.root_node()
            .named_descendant_for_byte_range(1, 2)
            .unwrap()
            .id()
    }

    #[test]
    fn syntax_edit_equivalence() {
        for (language, source, delimiter, first, second) in [
            (
                Language::Html,
                "<div></div>\r\n<!--🙂e\u{301}--> <!--ok-->\r\n<p title='blue'>hi</p>",
                ">",
                17..27,
                28..34,
            ),
            (
                Language::Scss,
                ".abc {x:y;}\r\n/*🙂e\u{301}*/ /*ok*/\r\n.p { color: blue; }",
                "}",
                15..24,
                25..29,
            ),
        ] {
            let mut text = source.to_owned();
            let mut tree = SyntaxTree::new(language).unwrap();
            tree.parse(&Chunks(&text)).unwrap();
            assert!(!tree.has_errors());
            let token = text.find("blue").unwrap();
            let end = text.len();
            for (step, (range, replacement)) in [
                (token + 1..token + 2, "r"),
                (end - 1..end, ""),
                (end - 1..end - 1, delimiter),
                (token..token, "é\r\n"),
                (token..token + 4, ""),
            ]
            .into_iter()
            .enumerate()
            {
                let position = |at| Point::new(0, 0).advance(&text[..at]);
                let edit = TextEdit::new(
                    range.start,
                    range.end,
                    position(range.start),
                    position(range.end),
                    replacement,
                );
                tree.edit(&edit);
                let old = tree.single_tree().unwrap().clone();
                assert!(old.root_node().has_changes());
                text.replace_range(range, replacement);
                let chunks = Chunks(&text);
                let changed = tree.reparse(&chunks).unwrap();
                // Keep the old tree alive so a fresh parse cannot recycle its addresses.
                assert_eq!(first_name(&old), first_name(tree.single_tree().unwrap()));
                if step == 0 {
                    assert_eq!(changed.len(), 1);
                    assert_eq!(changed[0], token + 1..token + 2);
                }

                let mut fresh = SyntaxTree::new(language).unwrap();
                fresh.parse(&text).unwrap();
                assert_eq!(tree.has_errors(), fresh.has_errors());
                let spans = tree.highlights(&chunks, 0..text.len());
                assert_eq!(spans, fresh.highlights(&text, 0..text.len()));
                assert!(spans.windows(2).all(|p| p[0].range.end <= p[1].range.start));
                let clipped = tree.highlights(&chunks, first.start..second.end);
                assert_eq!(
                    clipped,
                    [
                        HighlightSpan {
                            range: first.clone(),
                            kind: Comment,
                        },
                        HighlightSpan {
                            range: second.clone(),
                            kind: Comment,
                        },
                    ]
                );
            }
            assert!(!tree.has_errors());
        }
    }
}
