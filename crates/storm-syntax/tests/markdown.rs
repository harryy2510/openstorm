use std::ops::Range;

use storm_syntax::{HighlightSpan, Language, MarkdownDocument, SyntaxTree, TextSource, TokenKind};

struct Chunks(&'static str);

impl TextSource for Chunks {
    fn chunk(&self, byte: usize) -> &[u8] {
        let bytes = self.0.chunk(byte);
        &bytes[..bytes.len().min(7)]
    }
}

fn spans(source: &'static str, expected: &[(Range<usize>, TokenKind)]) {
    let text = Chunks(source);
    let mut doc = MarkdownDocument::new().unwrap();
    doc.parse(&text).unwrap();
    let expected: Vec<_> = expected
        .iter()
        .map(|(range, kind)| HighlightSpan {
            range: range.clone(),
            kind: *kind,
        })
        .collect();
    assert_eq!(doc.highlights(&text, 0..source.len()), expected, "{source}");
    let mut tree = SyntaxTree::new(Language::Markdown).unwrap();
    tree.parse(&text).unwrap();
    assert_eq!(
        tree.highlights(&text, 0..source.len()),
        expected,
        "{source}"
    );
}

#[test]
fn markdown_layers() {
    use TokenKind::*;

    fn assert_send<T: Send>() {}
    assert_send::<MarkdownDocument>();
    spans(
        "# Hi 😀e\u{301} [x](url) `z`\\*\r\n",
        &[
            (0..1, PunctuationSpecial),
            (2..13, Type),
            (13..14, Punctuation),
            (14..15, Property),
            (15..17, Punctuation),
            (17..20, StringSpecial),
            (20..21, Punctuation),
            (21..22, Type),
            (22..23, Punctuation),
            (23..24, String),
            (24..25, Punctuation),
            (25..27, Escape),
        ],
    );
    spans(
        "*a __b__ c*\r\n",
        &[
            (0..1, Punctuation),
            (1..3, Variable),
            (3..5, Punctuation),
            (5..6, Keyword),
            (6..8, Punctuation),
            (8..10, Variable),
            (10..11, Punctuation),
        ],
    );
    spans(
        "| a |\r\n|---|\r\n| *x* |\r\n",
        &[
            (16..17, Punctuation),
            (17..18, Variable),
            (18..19, Punctuation),
        ],
    );
    spans(
        "```ts\r\n*x*\r\n```\r\n",
        &[
            (0..3, Punctuation),
            (3..12, String),
            (12..15, Punctuation),
            (15..17, String),
        ],
    );
}
