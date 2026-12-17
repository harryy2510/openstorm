use std::cell::{Cell, RefCell};
use std::sync::atomic::AtomicUsize;

use super::*;
use crate::Point;
use crate::highlight::{Item, QUERY_WINDOWS};

thread_local! {
    pub(super) static PARSES: Cell<usize> = const { Cell::new(0) };
    pub(super) static VISITS: Cell<usize> = const { Cell::new(0) };
    pub(super) static CAPTURES: RefCell<Vec<Item>> = const { RefCell::new(Vec::new()) };
    static STOP: Cell<Option<&'static Highlights>> = const { Cell::new(None) };
}

static BLOCK_COMPILES: AtomicUsize = AtomicUsize::new(0);
static INLINE_COMPILES: AtomicUsize = AtomicUsize::new(0);

pub(super) fn compiled(source: &str) {
    if source == HIGHLIGHT_QUERY_BLOCK {
        BLOCK_COMPILES.fetch_add(1, Ordering::Relaxed);
    } else if source == HIGHLIGHT_QUERY_INLINE {
        INLINE_COMPILES.fetch_add(1, Ordering::Relaxed);
    }
}

pub(super) fn progress(layer: &Highlights, cancel: &AtomicBool) {
    if STOP.get().is_some_and(|target| std::ptr::eq(layer, target)) {
        cancel.store(true, Ordering::Relaxed);
        STOP.set(None);
    }
}

fn one(range: Range<usize>, kind: TokenKind) -> Vec<HighlightSpan> {
    vec![HighlightSpan { range, kind }]
}

#[test]
fn markdown_queries() {
    let mut doc = MarkdownDocument::new().unwrap();
    let another = MarkdownDocument::new().unwrap();
    for (a, b) in [(&doc.block, &another.block), (&doc.inline, &another.inline)] {
        assert!(std::ptr::eq(a.highlights, b.highlights));
    }
    assert_eq!(BLOCK_COMPILES.load(Ordering::Relaxed), 1);
    assert_eq!(INLINE_COMPILES.load(Ordering::Relaxed), 1);

    // Force an equal-range tie with a later block pattern. Inline pattern
    // numbers start at zero too, so comparing raw indices gets this wrong.
    static CACHE: OnceLock<Result<Highlights, String>> = OnceLock::new();
    let extra = "(inline) @text.literal\n(inline) @text.title";
    doc.block = Layer::new(LANGUAGE.into(), extra, &CACHE).unwrap();
    let text = "# `x`";
    doc.parse(text).unwrap();
    assert_eq!(doc.highlights(text, 3..4), one(3..4, TokenKind::String));
    assert_eq!(
        doc.highlights(text, 2..3),
        one(2..3, TokenKind::Punctuation)
    );
    doc.parse("# abc").unwrap();
    assert_eq!(doc.highlights("# abc", 2..5), one(2..5, TokenKind::Type));
    let ties = CAPTURES.take();
    assert_eq!(ties.len(), 2);
    assert_eq!(ties[0].kind, TokenKind::String);
    assert_eq!(ties[1].kind, TokenKind::Type);
}

fn replace(doc: &mut MarkdownDocument, text: &mut String, from: &str, to: &str) {
    let start = text.find(from).unwrap();
    let end = start + from.len();
    let point = Point::default().advance(&text[..start]);
    doc.edit(&TextEdit::new(start, end, point, point.advance(from), to));
    text.replace_range(start..end, to);
    assert!(doc.highlights(text, 0..text.len()).is_empty());
}

fn same_as_fresh(doc: &MarkdownDocument, text: &str) {
    let mut fresh = MarkdownDocument::new().unwrap();
    fresh.parse(text).unwrap();
    let a = doc.revision.as_ref().unwrap();
    let b = fresh.revision.as_ref().unwrap();
    assert_eq!(a.bounds, b.bounds);
    assert_eq!(a.inline.len(), b.inline.len());
    let left = std::iter::once(&a.block).chain(&a.inline);
    let right = std::iter::once(&b.block).chain(&b.inline);
    for (actual, expected) in left.zip(right) {
        assert_eq!(actual.included_ranges(), expected.included_ranges());
        let root = actual.root_node();
        let other = expected.root_node();
        assert_eq!(root.range(), other.range());
        assert_eq!(root.to_sexp(), other.to_sexp());
    }
    let spans = fresh.highlights(text, 0..text.len());
    assert!(!spans.is_empty());
    assert_eq!(doc.highlights(text, 0..text.len()), spans);
}

#[test]
fn markdown_heading_at_eof() {
    let mut doc = MarkdownDocument::new().unwrap();
    let mut text = "# abc".to_owned();
    let changes = doc.reparse(&text).unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0], 0..5);
    for (from, to) in [("", "\n"), ("\n", "")] {
        assert_eq!(doc.highlights(&text, 2..20), one(2..5, TokenKind::Type));
        let at = 5;
        let point = Point::new(0, at);
        let edit = TextEdit::new(at, text.len(), point, point.advance(from), to);
        doc.edit(&edit);
        text.replace_range(at.., to);
        let changes = doc.reparse(&text).unwrap();
        assert!(changes.iter().all(|range| range.end <= text.len()));
        same_as_fresh(&doc, &text);
    }
    assert_eq!(doc.highlights(&text, 2..20), one(2..5, TokenKind::Type));
}

#[test]
fn markdown_edits() {
    let mut doc = MarkdownDocument::new().unwrap();
    let mut text = "# Title\r\n\r\n`a` *keep* and [go](old) then *end*\r\n\r\nlast\r\n".to_owned();
    let first = doc.reparse(&text).unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0], 0..text.len());
    let prefix = "😀e\u{301}\r\n\r\n";
    replace(&mut doc, &mut text, "", prefix);
    doc.reparse(&text).unwrap();
    same_as_fresh(&doc, &text);
    replace(&mut doc, &mut text, "old", "new");
    let edited = doc.revision.as_ref().unwrap();
    let block = edited.block.clone();
    let inline = edited.inline[2].clone();
    let changes = doc.reparse(&text).unwrap();
    let at = text.find("new").unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0], at..at + 3);
    let rev = doc.revision.as_ref().unwrap();
    let first_paragraph = |tree: &Tree| {
        let section = tree.root_node().named_child(0).unwrap();
        section.named_child(0).unwrap().id()
    };
    assert_eq!(first_paragraph(&block), first_paragraph(&rev.block));
    // A child's ID is its slot in the parent. Check a delimiter inside
    // an unambiguous code span, away from the rebuilt link and its ancestors.
    let delimiter = |tree: &Tree| {
        let root = tree.root_node();
        let code = root.named_child(0).unwrap();
        assert_eq!(code.kind(), "code_span");
        let opening = code.named_child(0).unwrap();
        assert_eq!(opening.kind(), "code_span_delimiter");
        let emphasis = root.named_child(1).unwrap();
        assert_eq!(emphasis.kind(), "emphasis");
        assert_eq!(&text[emphasis.byte_range()], "*keep*");
        opening.id()
    };
    assert_eq!(delimiter(&inline), delimiter(&rev.inline[2]));
    same_as_fresh(&doc, &text);
    for (before, after) in [
        (prefix, ""),
        (" and ", "\r\n\r\n"),
        ("\r\n\r\n[go]", " and [go]"),
        (")", "!"),
        ("!", ")"),
    ] {
        replace(&mut doc, &mut text, before, after);
        let changed = doc.reparse(&text).unwrap();
        same_as_fresh(&doc, &text);
        if matches!(before, ")" | "!") {
            let at = text.find("new").unwrap();
            assert!(changed.iter().any(|r| r.contains(&at)), "{changed:?}");
        }
    }
    replace(&mut doc, &mut text, "new", "next");
    replace(&mut doc, &mut text, "", prefix);
    let changed = doc.reparse(&text).unwrap();
    let at = text.find("next").unwrap();
    assert!(changed.contains(&(at..at + 4)), "{changed:?}");
    same_as_fresh(&doc, &text);
    assert!(doc.reparse(&text).unwrap().is_empty());
}

#[test]
fn markdown_cancel() {
    let mut doc = MarkdownDocument::new().unwrap();
    for target in [doc.block.highlights, doc.inline.highlights] {
        let mut text = "# old\n".to_owned();
        doc.parse(&text).unwrap();
        let long = "*word* [x](url) ".repeat(2048);
        replace(&mut doc, &mut text, "old", &long);
        let cancel = AtomicBool::new(false);
        STOP.set(Some(target));
        let result = doc.reparse_cancellable(&text, &cancel);
        assert!(STOP.get().is_none());
        assert_eq!(result, Err(SyntaxError::Cancelled));
        assert!(doc.has_tree());
        assert!(doc.highlights(&text, 0..8).is_empty());
        cancel.store(false, Ordering::Relaxed);
        let changes = doc.reparse_cancellable(&text, &cancel).unwrap();
        assert!(changes.iter().any(|r| r.contains(&17)));
        same_as_fresh(&doc, &text);
        doc.parse("*other*").unwrap();
        same_as_fresh(&doc, "*other*");
    }
}

#[test]
fn markdown_window() {
    let mut doc = MarkdownDocument::new().unwrap();
    let paragraph = "# *one* and *two*\n\nAn [offscreen](url) paragraph.\n\n";
    let text = paragraph.repeat(4096);
    assert!(doc.highlights(&text, 0..8).is_empty());
    doc.parse("").unwrap();
    assert!(doc.highlights("", 0..10).is_empty());
    let empty_parses = PARSES.get();
    assert_eq!(empty_parses, 1);
    doc.parse(&text).unwrap();
    let parses = PARSES.get();
    assert_eq!(parses - empty_parses, 8193);
    for (count, index) in [4095, 0, 2048, 4094].into_iter().enumerate() {
        let start = paragraph.len() * index;
        let window = start + 4..start + 8;
        let spans = doc.highlights(&text, window.clone());
        assert_eq!(
            spans,
            [
                HighlightSpan {
                    range: start + 4..start + 6,
                    kind: TokenKind::Variable,
                },
                HighlightSpan {
                    range: start + 6..start + 7,
                    kind: TokenKind::Punctuation,
                },
                HighlightSpan {
                    range: start + 7..start + 8,
                    kind: TokenKind::Type,
                },
            ]
        );
        let queries = QUERY_WINDOWS.take();
        assert_eq!(queries.len(), 2);
        assert_eq!(queries[0], (0, window.clone()));
        assert!(queries[1].0 > 0);
        assert_eq!(queries[1].1, window);
        // Flattening would hide captures from other headings or the second emphasis.
        let inline_base = doc.block.highlights.pattern_count();
        let (block, inline): (Vec<_>, Vec<_>) = CAPTURES
            .take()
            .into_iter()
            .partition(|item| item.pattern < inline_base);
        let raw = |items: Vec<Item>| {
            items
                .into_iter()
                .map(|item| (item.start..item.end, item.kind))
                .collect::<Vec<_>>()
        };
        let heading = (start + 2..start + 17, TokenKind::Type);
        assert_eq!(raw(block), [heading]);
        assert_eq!(
            raw(inline),
            [
                (start + 2..start + 7, TokenKind::Variable),
                (start + 6..start + 7, TokenKind::Punctuation),
            ]
        );
        assert_eq!(VISITS.get(), count + 1);
        assert_eq!(PARSES.get(), parses);
    }
    assert!(doc.highlights(&text, 4..4).is_empty());
    assert!(doc.highlights(&text, text.len()..text.len() + 1).is_empty());
    assert!(QUERY_WINDOWS.take().is_empty());
}

#[test]
fn markdown_limits() {
    const LIMIT: usize = 8 * 1024 * 1024;
    const WINDOW: usize = 256 * 1024;
    let mut doc = MarkdownDocument::new().unwrap();
    let text = format!("# {}", "a".repeat(LIMIT - 2));
    doc.parse(&text).unwrap();
    assert_eq!(PARSES.get(), 2);
    assert!(doc.highlights(&text, 0..WINDOW + 1).is_empty());
    assert!(QUERY_WINDOWS.take().is_empty());
    assert!(doc.has_tree());
    let last = LIMIT - WINDOW..LIMIT;
    let spans = doc.highlights(&text, last.clone());
    assert_eq!(spans, one(last, TokenKind::Type));
    let before = PARSES.get();
    doc.reparse(&(text + "x")).unwrap();
    assert!(!doc.has_tree());
    assert_eq!(PARSES.get(), before);

    struct Giant;
    impl TextSource for Giant {
        fn chunk(&self, byte: usize) -> &[u8] {
            assert_eq!(byte, LIMIT, "only probe the cap on a 100 MiB source");
            let remaining = (100 * 1024 * 1024_usize).saturating_sub(byte);
            &b"x"[..remaining.min(1)]
        }
    }
    assert!(doc.reparse(&Giant).unwrap().is_empty());
    assert!(doc.highlights(&Giant, 0..5).is_empty());
    assert_eq!(PARSES.get(), before);

    let row = 5 * 1024 * 1024;
    let text = format!("{}\n\n*ok*", "x".repeat(row));
    doc.parse(&text).unwrap();
    assert!(doc.highlights(&text, 0..row).is_empty());
    let spans = doc.highlights(&text, row + 3..row + 5);
    assert_eq!(spans, one(row + 3..row + 5, TokenKind::Variable));
}

mod registered;
