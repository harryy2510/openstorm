//! Incremental reparse, windows, cancellation and worst-case inputs.

use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};

use storm_syntax::{HighlightSpan, Language, Point, SyntaxTree, TextEdit, TokenKind};

fn point_at(text: &str, byte: usize) -> Point {
    let before = &text[..byte];
    let line_start = before.rfind('\n').map_or(0, |index| index + 1);
    Point::new(before.matches('\n').count(), before.len() - line_start)
}

/// Replaces `range` of `text`, records the edit and reparses. Returns the changed ranges.
fn replace(
    tree: &mut SyntaxTree,
    text: &mut String,
    range: Range<usize>,
    new_text: &str,
) -> Vec<Range<usize>> {
    let edit = TextEdit::new(
        range.start,
        range.end,
        point_at(text, range.start),
        point_at(text, range.end),
        new_text,
    );
    text.replace_range(range, new_text);
    tree.edit(&edit);
    tree.reparse(text.as_str()).unwrap()
}

fn fresh_spans(language: Language, text: &str) -> Vec<HighlightSpan> {
    let mut tree = SyntaxTree::new(language).unwrap();
    tree.parse(text).unwrap();
    tree.highlights(text, 0..text.len())
}

fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(index, _)| index + 1))
        .filter(|&start| start < text.len())
        .collect()
}

fn line_end(text: &str, start: usize) -> usize {
    text[start..]
        .find('\n')
        .map_or(text.len(), |index| start + index + 1)
}

fn sample_ts(lines: usize) -> String {
    let mut text = String::new();
    for i in 0..lines {
        if i % 4 == 3 {
            text.push_str(&format!(
                "export function f{i}(a: number, b: string): Promise<void> {{ return g(a + {i}, `x${{b}}`); }}\n"
            ));
        } else {
            text.push_str(&format!(
                "export const value{i}: number = {i}; // caf\u{e9} {i}\n"
            ));
        }
    }
    text
}

#[test]
fn reparse_after_edits_matches_a_fresh_parse() {
    let mut text = sample_ts(300);
    let mut tree = SyntaxTree::new(Language::TypeScript).unwrap();
    tree.parse(text.as_str()).unwrap();
    assert!(!tree.has_errors());

    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    for step in 0..40 {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let starts = line_starts(&text);
        let start = starts[(seed >> 33) as usize % starts.len()];
        let end = line_end(&text, start);
        match (seed >> 20) % 3 {
            // Insert a whole line, with a non-ASCII char in a string.
            0 => {
                let line = format!("const added{step}: string = \"\u{e9}{step}\";\n");
                replace(&mut tree, &mut text, start..start, &line);
            }
            // Delete a whole line.
            1 => {
                replace(&mut tree, &mut text, start..end, "");
            }
            // Change a type keyword inside a line, if it has one.
            _ => {
                if let Some(offset) = text[start..end].find("number") {
                    let at = start + offset;
                    replace(&mut tree, &mut text, at..at + "number".len(), "boolean");
                }
            }
        }
        assert!(!tree.has_errors(), "step {step}");
        assert_eq!(
            tree.highlights(text.as_str(), 0..text.len()),
            fresh_spans(Language::TypeScript, &text),
            "step {step}"
        );
    }
}

#[test]
fn one_keystroke_in_5000_lines_changes_only_that_line() {
    let mut text = sample_ts(5_000);
    let mut tree = SyntaxTree::new(Language::TypeScript).unwrap();
    tree.parse(text.as_str()).unwrap();

    let starts = line_starts(&text);
    let start = starts[2_500];
    let end = line_end(&text, start);
    // Type one char into the identifier `value2500`.
    let at = start + "export const value".len();
    let changed = replace(&mut tree, &mut text, at..at, "x");
    // The line is one byte longer now.
    let end = end + 1;

    assert!(!changed.is_empty());
    for range in &changed {
        assert!(
            range.start >= start && range.end <= end,
            "changed {range:?} outside line {start}..{end}"
        );
    }
    assert_eq!(
        tree.highlights(text.as_str(), start..end),
        fresh_spans(Language::TypeScript, &text)
            .into_iter()
            .filter(|span| span.range.start >= start && span.range.end <= end)
            .collect::<Vec<_>>()
    );
}

#[test]
fn first_parse_reports_the_whole_text_as_changed() {
    let text = "let a = 1;\n";
    let mut tree = SyntaxTree::new(Language::JavaScript).unwrap();
    assert!(!tree.has_tree());
    assert_eq!(tree.reparse(text).unwrap(), vec![0..text.len()]);
    assert!(tree.has_tree());
}

#[test]
fn highlighting_before_the_first_parse_gives_nothing() {
    let tree = SyntaxTree::new(Language::Css).unwrap();
    assert!(tree.highlights("a { }", 0..5).is_empty());
}

#[test]
fn empty_file_has_no_spans_and_the_first_typing_is_highlighted() {
    let mut text = String::new();
    let mut tree = SyntaxTree::new(Language::TypeScript).unwrap();
    tree.parse(text.as_str()).unwrap();
    assert!(tree.highlights(text.as_str(), 0..0).is_empty());

    replace(&mut tree, &mut text, 0..0, "let x = 1;");
    let kinds: Vec<TokenKind> = tree
        .highlights(text.as_str(), 0..text.len())
        .iter()
        .map(|span| span.kind)
        .collect();
    assert_eq!(
        kinds,
        [
            TokenKind::Keyword,
            TokenKind::Variable,
            TokenKind::Operator,
            TokenKind::Number,
            TokenKind::Punctuation,
        ]
    );
}

#[test]
fn crlf_text_has_exact_spans_and_edits_on_the_second_row_stay_incremental() {
    let mut text = String::from("const a = 1;\r\nconst b = 2;\r\n");
    let mut tree = SyntaxTree::new(Language::JavaScript).unwrap();
    tree.parse(text.as_str()).unwrap();

    let spans = tree.highlights(text.as_str(), 0..text.len());
    let texts_of = |kind: TokenKind| -> Vec<&str> {
        spans
            .iter()
            .filter(|span| span.kind == kind)
            .map(|span| &text[span.range.clone()])
            .collect()
    };
    assert_eq!(texts_of(TokenKind::Keyword), ["const", "const"]);
    assert_eq!(texts_of(TokenKind::Variable), ["a", "b"]);
    assert_eq!(texts_of(TokenKind::Number), ["1", "2"]);

    // "const b = " is 10 bytes into the second row.
    let at = text.find("2;").unwrap();
    assert_eq!(point_at(&text, at), Point::new(1, 10));
    replace(&mut tree, &mut text, at..at + 1, "22");
    assert_eq!(
        tree.highlights(text.as_str(), 0..text.len()),
        fresh_spans(Language::JavaScript, &text)
    );
}

#[test]
fn spans_use_byte_offsets_past_multibyte_chars() {
    let text = "const caf\u{e9} = \"na\u{ef}ve \u{2713}\";\n";
    let mut tree = SyntaxTree::new(Language::TypeScript).unwrap();
    tree.parse(text).unwrap();
    let spans = tree.highlights(text, 0..text.len());
    let variable = spans
        .iter()
        .find(|span| span.kind == TokenKind::Variable)
        .unwrap();
    assert_eq!(&text[variable.range.clone()], "caf\u{e9}");
    let string = spans
        .iter()
        .find(|span| span.kind == TokenKind::String)
        .unwrap();
    assert_eq!(&text[string.range.clone()], "\"na\u{ef}ve \u{2713}\"");
}

#[test]
fn a_window_gives_the_full_result_clipped_to_the_window() {
    let text = sample_ts(40);
    let mut tree = SyntaxTree::new(Language::TypeScript).unwrap();
    tree.parse(text.as_str()).unwrap();
    let full = tree.highlights(text.as_str(), 0..text.len());

    // Start and end inside tokens.
    let window = 1_003..1_377;
    let expected: Vec<HighlightSpan> = full
        .iter()
        .filter_map(|span| {
            let start = span.range.start.max(window.start);
            let end = span.range.end.min(window.end);
            (start < end).then_some(HighlightSpan {
                range: start..end,
                kind: span.kind,
            })
        })
        .collect();
    assert!(expected.len() > 10);
    assert_eq!(tree.highlights(text.as_str(), window), expected);
    assert!(tree.highlights(text.as_str(), 5..5).is_empty());
}

#[test]
fn a_set_cancel_flag_stops_the_parse_and_leaves_the_tree_usable() {
    let text = sample_ts(5_000);
    let mut tree = SyntaxTree::new(Language::TypeScript).unwrap();
    let cancel = AtomicBool::new(true);
    assert_eq!(
        tree.reparse_cancellable(text.as_str(), &cancel),
        Err(storm_syntax::SyntaxError::Cancelled)
    );
    assert!(!tree.has_tree());

    cancel.store(false, Ordering::Relaxed);
    tree.reparse_cancellable(text.as_str(), &cancel).unwrap();
    assert_eq!(
        tree.highlights(text.as_str(), 0..text.len()),
        fresh_spans(Language::TypeScript, &text)
    );
}

#[test]
fn a_window_in_a_5_mb_single_line_stays_small() {
    let mut text = String::from("const v = [");
    while text.len() < 5 * 1024 * 1024 {
        text.push_str("\"aaaaaaaaaaaaaaaaaaaa\",");
    }
    text.push_str("];");
    assert!(!text.contains('\n'));

    let mut tree = SyntaxTree::new(Language::TypeScript).unwrap();
    tree.parse(text.as_str()).unwrap();
    let window = 2_400_000..2_400_200;
    let spans = tree.highlights(text.as_str(), window.clone());
    // About nine strings and their commas.
    assert!((10..=24).contains(&spans.len()), "{} spans", spans.len());
    assert!(
        spans
            .iter()
            .all(|span| { span.range.start >= window.start && span.range.end <= window.end })
    );
    assert!(spans.iter().any(|span| span.kind == TokenKind::String));
}
