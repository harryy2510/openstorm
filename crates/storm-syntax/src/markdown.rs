//! Markdown has a block tree and a second grammar for inline nodes and table cells.

use std::ops::{ControlFlow, Range};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use tree_sitter::{Language, Node, ParseOptions, ParseState, Parser, Query, Tree};
use tree_sitter_md::{HIGHLIGHT_QUERY_BLOCK, HIGHLIGHT_QUERY_INLINE, INLINE_LANGUAGE, LANGUAGE};

use crate::highlight::{Highlights, flatten};
use crate::tree::{merge_ranges, shift_ranges};
use crate::{HighlightSpan, SyntaxError, TextEdit, TextSource, TokenKind};

const MAX_INPUT: usize = 8 * 1024 * 1024;
const MAX_WINDOW: usize = 256 * 1024;

// ATX headings require a line ending in the block grammar. Keep a single
// virtual newline after the document, so even an edit at EOF shifts it.
// The inline parser and all public offsets use the original source.
struct BlockSource<'a, S: ?Sized>(&'a S);

impl<S: TextSource + ?Sized> TextSource for BlockSource<'_, S> {
    fn chunk(&self, byte: usize) -> &[u8] {
        let chunk = self.0.chunk(byte);
        if chunk.is_empty() && (byte == 0 || !self.0.chunk(byte - 1).is_empty()) {
            b"\n"
        } else {
            chunk
        }
    }
}

fn kind(name: &str) -> Option<TokenKind> {
    Some(match name {
        "text.title" => TokenKind::Type,
        "text.emphasis" => TokenKind::Variable,
        "text.strong" => TokenKind::Keyword,
        "text.reference" => TokenKind::Property,
        "text.uri" => TokenKind::StringSpecial,
        "text.literal" => TokenKind::String,
        _ => return TokenKind::from_capture(name),
    })
}

struct Layer {
    parser: Parser,
    highlights: &'static Highlights,
}

impl Layer {
    fn new(
        grammar: Language,
        source: &str,
        cache: &'static OnceLock<Result<Highlights, String>>,
    ) -> Result<Self, SyntaxError> {
        let mut parser = Parser::new();
        parser
            .set_language(&grammar)
            .map_err(|error| SyntaxError::Language(error.to_string()))?;
        let highlights = cache
            .get_or_init(|| {
                #[cfg(test)]
                tests::compiled(source);
                Query::new(&grammar, source)
                    .map(|query| Highlights::from_query(query, kind))
                    .map_err(|error| error.to_string())
            })
            .as_ref()
            .map_err(|error| SyntaxError::Query(error.clone()))?;
        Ok(Self { parser, highlights })
    }

    fn parse<S: TextSource + ?Sized>(
        &mut self,
        text: &S,
        old: Option<&Tree>,
        cancel: &AtomicBool,
    ) -> Result<Tree, SyntaxError> {
        #[cfg(test)]
        tests::PARSES.with(|n| n.set(n.get() + 1));
        let mut check = |_: &ParseState| {
            #[cfg(test)]
            tests::progress(self.highlights, cancel);
            if cancel.load(Ordering::Relaxed) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        };
        let parsed = self.parser.parse_with_options(
            &mut |byte, _| text.chunk(byte),
            old,
            Some(ParseOptions::new().progress_callback(&mut check)),
        );
        if parsed.is_none() {
            self.parser.reset();
        }
        check_cancel(cancel)?;
        parsed.ok_or(SyntaxError::ParseFailed)
    }
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), SyntaxError> {
    if cancel.load(Ordering::Relaxed) {
        Err(SyntaxError::Cancelled)
    } else {
        Ok(())
    }
}

struct Revision {
    block: Tree,
    end: usize,
    inline: Vec<Tree>,
    // Search this compact index without touching any offscreen trees.
    bounds: Vec<Range<usize>>,
}

/// A Markdown document owned by a background worker. All offsets are document bytes.
///
/// Call [`Self::edit`] in application order, then [`Self::reparse_cancellable`] on
/// the resulting snapshot. Query as many windows as needed with [`Self::highlights`].
/// Parsing and editing can visit every inline tree. Scrolling only queries visible ones.
pub struct MarkdownDocument {
    block: Layer,
    inline: Layer,
    revision: Option<Revision>,
    edited: Vec<Range<usize>>,
    ready: bool,
}

impl MarkdownDocument {
    /// Load both grammars and lazily share their compiled queries across documents.
    pub fn new() -> Result<Self, SyntaxError> {
        static BLOCK: OnceLock<Result<Highlights, String>> = OnceLock::new();
        static INLINE: OnceLock<Result<Highlights, String>> = OnceLock::new();
        Ok(Self {
            block: Layer::new(LANGUAGE.into(), HIGHLIGHT_QUERY_BLOCK, &BLOCK)?,
            inline: Layer::new(INLINE_LANGUAGE.into(), HIGHLIGHT_QUERY_INLINE, &INLINE)?,
            revision: None,
            edited: Vec::new(),
            ready: false,
        })
    }

    /// Whether a tree is retained, including a tree awaiting reparse.
    pub fn has_tree(&self) -> bool {
        self.revision.is_some()
    }

    pub(crate) fn has_errors(&self) -> bool {
        self.revision.as_ref().is_some_and(|rev| {
            let has_error = |tree: &Tree| tree.root_node().has_error();
            has_error(&rev.block) || rev.inline.iter().any(has_error)
        })
    }

    /// Start a different document, discarding all previous state.
    pub fn parse<S: TextSource + ?Sized>(&mut self, text: &S) -> Result<(), SyntaxError> {
        self.revision = None;
        self.edited.clear();
        self.reparse(text).map(|_| ())
    }

    /// Move both layers into new byte coordinates and hide spans until reparse.
    pub fn edit(&mut self, edit: &TextEdit) {
        if let Some(revision) = &mut self.revision {
            self.ready = false;
            let input = edit.to_input_edit();
            revision.block.edit(&input);
            for tree in &mut revision.inline {
                tree.edit(&input);
            }
            shift_ranges(&mut self.edited, edit);
            self.edited.push(edit.start_byte..edit.new_end_byte);
        }
    }

    /// Return changed ranges in the new text, including edits inside a token.
    pub fn reparse<S: TextSource + ?Sized>(
        &mut self,
        text: &S,
    ) -> Result<Vec<Range<usize>>, SyntaxError> {
        self.reparse_cancellable(text, &AtomicBool::new(false))
    }

    /// Parse from chunks. Cancellation hides results and preserves edits for retry.
    /// Input over 8 MiB drops both trees and returns no ranges.
    pub fn reparse_cancellable<S: TextSource + ?Sized>(
        &mut self,
        text: &S,
        cancel: &AtomicBool,
    ) -> Result<Vec<Range<usize>>, SyntaxError> {
        self.ready = false;
        if !text.chunk(MAX_INPUT).is_empty() {
            self.revision = None;
            self.edited.clear();
            return Ok(Vec::new());
        }
        check_cancel(cancel)?;
        let old = self.revision.as_ref();
        let previous = old.map(|rev| &rev.block);
        let block = self.block.parse(&BlockSource(text), previous, cancel)?;
        let end = block.root_node().end_byte().saturating_sub(1);
        let mut changes = self.edited.clone();
        if let Some(tree) = previous {
            changed(tree, &block, &mut changes);
        } else {
            changes.push(0..end);
        }

        // MarkdownParser 0.5.4 pairs by ordinal. A new paragraph can shift every
        // ordinal after it. Merge the two ordered streams by edited source ranges.
        let mut prior = old
            .into_iter()
            .flat_map(|rev| &rev.inline)
            .map(|tree| (tree.included_ranges(), tree))
            .peekable();
        let mut inline = Vec::new();
        let mut bounds = Vec::new();
        let mut cursor = block.walk();
        'walk: loop {
            check_cancel(cancel)?;
            let node = cursor.node();
            if matches!(node.kind(), "inline" | "pipe_table_cell") {
                let ranges = inline_ranges(node);
                if !ranges.is_empty() {
                    while let Some((before, tree)) = prior.peek() {
                        if before[0].start_byte >= ranges[0].start_byte {
                            break;
                        }
                        changes.push(tree.root_node().byte_range());
                        prior.next();
                    }
                    let matched = prior.next_if(|(before, _)| *before == ranges);
                    let reuse = matched.map(|(_, tree)| tree);
                    self.inline
                        .parser
                        .set_included_ranges(&ranges)
                        .map_err(|_| SyntaxError::ParseFailed)?;
                    let tree = self.inline.parse(text, reuse, cancel)?;
                    if let Some(before) = reuse {
                        changed(before, &tree, &mut changes);
                    } else if old.is_some() {
                        changes.push(node.byte_range());
                    }
                    bounds.push(node.byte_range());
                    inline.push(tree);
                }
            } else if cursor.goto_first_child() {
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    break 'walk;
                }
            }
        }
        drop(cursor);
        for (_, unused) in prior {
            changes.push(unused.root_node().byte_range());
        }
        for range in &mut changes {
            range.start = range.start.min(end);
            range.end = range.end.min(end);
        }
        let changes = merge_ranges(changes);
        check_cancel(cancel)?;
        self.revision = Some(Revision {
            block,
            end,
            inline,
            bounds,
        });
        self.edited.clear();
        self.ready = true;
        Ok(changes)
    }

    /// Sorted disjoint spans clipped to a half-open byte window of the last
    /// successfully parsed snapshot. Pass that same snapshot as `text`.
    /// Empty, stale and over-256 KiB requests return no spans.
    pub fn highlights<S: TextSource + ?Sized>(
        &self,
        text: &S,
        window: Range<usize>,
    ) -> Vec<HighlightSpan> {
        let Some(rev) = &self.revision else {
            return Vec::new();
        };
        if !self.ready || window.is_empty() || window.len() > MAX_WINDOW {
            return Vec::new();
        }
        let end = window.end.min(rev.end);
        if window.start >= end {
            return Vec::new();
        }
        let window = window.start..end;
        let mut items = Vec::new();
        let block = self.block.highlights;
        block.collect(&rev.block, text, window.clone(), 0, &mut items);
        let first = rev.bounds.partition_point(|r| r.end <= window.start);
        let last = rev.bounds.partition_point(|r| r.start < window.end);
        for tree in &rev.inline[first..last] {
            #[cfg(test)]
            tests::VISITS.with(|n| n.set(n.get() + 1));
            let base = block.pattern_count();
            self.inline
                .highlights
                .collect(tree, text, window.clone(), base, &mut items);
        }
        #[cfg(test)]
        tests::CAPTURES.set(items.clone());
        flatten(items, &window)
    }
}

fn changed(before: &Tree, after: &Tree, out: &mut Vec<Range<usize>>) {
    let ranges = before.changed_ranges(after);
    out.extend(ranges.map(|r| r.start_byte..r.end_byte));
}

// Block continuation markers belong to the outer grammar, even inside a
// multiline paragraph. Keep the remaining pieces in document coordinates.
fn inline_ranges(node: Node<'_>) -> Vec<tree_sitter::Range> {
    let mut ranges = Vec::new();
    let mut rest = node.range();
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if child.kind() == "block_continuation" {
            if rest.start_byte < child.start_byte() {
                ranges.push(tree_sitter::Range {
                    end_byte: child.start_byte(),
                    end_point: child.start_position(),
                    ..rest
                });
            }
            rest.start_byte = child.end_byte();
            rest.start_point = child.end_position();
        }
    }
    if rest.start_byte < rest.end_byte {
        ranges.push(rest);
    }
    ranges
}

#[cfg(test)]
mod tests;
