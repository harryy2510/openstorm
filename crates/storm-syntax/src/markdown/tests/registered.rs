use std::path::Path;

use super::*;
use crate::{Language, SyntaxTree};

fn registered() -> SyntaxTree {
    let language = Language::from_path(Path::new("README.MD")).unwrap();
    let tree = SyntaxTree::new(language).unwrap();
    assert_eq!(tree.language(), Language::Markdown);
    tree
}

struct Chunks<'a>(&'a str);

impl TextSource for Chunks<'_> {
    fn chunk(&self, byte: usize) -> &[u8] {
        let bytes = self.0.chunk(byte);
        &bytes[..bytes.len().min(3)]
    }
}

fn edit(tree: &mut SyntaxTree, text: &mut String, before: &str, after: &str) {
    let start = text.find(before).unwrap();
    let end = start + before.len();
    let at = Point::default().advance(&text[..start]);
    tree.edit(&TextEdit::new(start, end, at, at.advance(before), after));
    text.replace_range(start..end, after);
    assert!(tree.highlights(text, 0..text.len()).is_empty());
}

fn check(tree: &SyntaxTree, text: &str) {
    same_as_fresh(tree.markdown(), text);
    let mut fresh = MarkdownDocument::new().unwrap();
    fresh.parse(text).unwrap();
    let spans = tree.highlights(&Chunks(text), 0..text.len());
    assert_eq!(spans, fresh.highlights(text, 0..text.len()));
    assert!(spans.windows(2).all(|w| w[0].range.end <= w[1].range.start));
}

#[test]
fn syntax_edit_equivalence_markdown_edits() {
    let mut tree = registered();
    let mut text = "# Title\r\n\r\n`a` *keep* and [go](old) then *end*\r\n\r\nlast\r\n".to_owned();
    tree.parse(&Chunks(&text)).unwrap();
    let prefix = "😀e\u{301}\r\n\r\n";
    edit(&mut tree, &mut text, "", prefix);
    tree.reparse(&Chunks(&text)).unwrap();
    check(&tree, &text);
    edit(&mut tree, &mut text, "old", "new");
    let old = tree.markdown().revision.as_ref().unwrap();
    let block = old.block.clone();
    let inline = old.inline[2].clone();
    let changed = tree.reparse(&Chunks(&text)).unwrap();
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0], 42..45);
    assert_eq!(&text[42..45], "new");
    let new = tree.markdown().revision.as_ref().unwrap();
    let child_id = |tree: &Tree| {
        let parent = tree.root_node().named_child(0).unwrap();
        parent.named_child(0).unwrap().id()
    };
    assert_eq!(child_id(&block), child_id(&new.block));
    assert_eq!(child_id(&inline), child_id(&new.inline[2]));
    check(&tree, &text);
    for (from, to) in [
        (prefix, ""),
        (" and ", "\r\n\r\n"),
        ("\r\n\r\n[go]", " and [go]"),
        (")", "!"),
        ("!", ")"),
    ] {
        edit(&mut tree, &mut text, from, to);
        let changes = tree.reparse(&Chunks(&text)).unwrap();
        if matches!(from, ")" | "!") {
            let at = text.find("new").unwrap();
            assert!(changes.iter().any(|r| r.contains(&at)));
        }
        check(&tree, &text);
    }
    edit(&mut tree, &mut text, "new", "next");
    edit(&mut tree, &mut text, "", prefix);
    let changes = tree.reparse(&Chunks(&text)).unwrap();
    assert!(changes.contains(&(42..46)));
    check(&tree, &text);

    let source = Chunks("# Hi 😀e\u{301} [x](url) `z`\\*\r\n");
    tree.parse(&source).unwrap();
    let spans = tree.highlights(&source, 5..19);
    let actual: Vec<_> = spans.into_iter().map(|s| (s.range, s.kind)).collect();
    assert_eq!(
        actual,
        [
            (5..13, TokenKind::Type),
            (13..14, TokenKind::Punctuation),
            (14..15, TokenKind::Property),
            (15..17, TokenKind::Punctuation),
            (17..19, TokenKind::StringSpecial),
        ]
    );
}

#[test]
fn markdown_cancel_registered() {
    let mut tree = registered();
    let doc = tree.markdown();
    for target in [doc.block.highlights, doc.inline.highlights] {
        let mut text = "# old\n".to_owned();
        tree.parse(&text).unwrap();
        let long = "*word* [x](url) ".repeat(2048);
        edit(&mut tree, &mut text, "old", &long);
        let flag = AtomicBool::new(false);
        STOP.set(Some(target));
        let result = tree.reparse_cancellable(&text, &flag);
        assert!(STOP.get().is_none());
        assert_eq!(result, Err(SyntaxError::Cancelled));
        assert!(tree.has_tree());
        assert!(tree.highlights(&text, 0..8).is_empty());
        flag.store(false, Ordering::Relaxed);
        let changes = tree.reparse_cancellable(&text, &flag).unwrap();
        assert!(changes.iter().any(|r| r.contains(&17)));
        check(&tree, &text);
        tree.parse("*other*").unwrap();
        check(&tree, "*other*");
    }
}

#[test]
fn markdown_window_registered() {
    let mut tree = registered();
    let paragraph = "# *one* and *two*\n\nAn [offscreen](url) paragraph.\n\n";
    let text = paragraph.repeat(4096);
    assert!(tree.highlights(&text, 0..8).is_empty());
    tree.parse("").unwrap();
    assert!(tree.highlights("", 0..10).is_empty());
    tree.parse(&text).unwrap();
    let parses = PARSES.get();
    assert_eq!(parses, 8194);
    for (count, index) in [4095, 0, 2048, 4094].into_iter().enumerate() {
        let at = paragraph.len() * index;
        let window = at + 4..at + 8;
        let spans = tree.highlights(&text, window.clone());
        let actual: Vec<_> = spans.into_iter().map(|s| (s.range, s.kind)).collect();
        assert_eq!(
            actual,
            [
                (at + 4..at + 6, TokenKind::Variable),
                (at + 6..at + 7, TokenKind::Punctuation),
                (at + 7..at + 8, TokenKind::Type),
            ]
        );
        let queries = QUERY_WINDOWS.take();
        assert_eq!(queries.len(), 2);
        assert_eq!(queries[0], (0, window.clone()));
        assert!(queries[1].0 > 0);
        assert_eq!(queries[1].1, window);
        assert_eq!(VISITS.get(), count + 1);
        assert_eq!(PARSES.get(), parses);
    }
    assert!(tree.highlights(&text, 4..4).is_empty());
    assert!(
        tree.highlights(&text, text.len()..text.len() + 1)
            .is_empty()
    );
    assert!(QUERY_WINDOWS.take().is_empty());
}
