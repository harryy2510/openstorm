use gpui_kit::{Div, ParentElement as _, Styled as _, div, px, rgb};
use std::ops::Range;
use storm_editor::FONT_FAMILY;
use storm_git::{Hunk, TextDiff};

#[cfg(test)]
pub(crate) mod paint;

// Diff rows have no horizontal scrolling. Bound the text sent to GPUI even for a
// minified line near the Git diff byte limit. Keep the untruncated source for diffing.
const MAX_PREVIEW_CHARS: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Context,
    Changed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ending {
    Cr,
    Lf,
    CrLf,
    Unterminated,
}

impl Ending {
    fn split(line: &str) -> (&str, Self) {
        if let Some(text) = line.strip_suffix("\r\n") {
            (text, Self::CrLf)
        } else if let Some(text) = line.strip_suffix('\r') {
            (text, Self::Cr)
        } else if let Some(text) = line.strip_suffix('\n') {
            (text, Self::Lf)
        } else {
            (line, Self::Unterminated)
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Cr => "CR",
            Self::Lf => "LF",
            Self::CrLf => "CRLF",
            Self::Unterminated => "no final newline",
        }
    }
}

pub(crate) struct Side {
    pub number: usize,
    pub text: String,
    ending: Option<Ending>,
}

pub(crate) struct Row {
    pub before: Option<Side>,
    pub after: Option<Side>,
    pub kind: Kind,
}

pub(crate) fn render(row: &Row) -> Div {
    let changed = row.kind == Kind::Changed;
    let old_color = if changed && row.before.is_some() {
        0xdb6969
    } else {
        0x60656e
    };
    let new_color = if changed && row.after.is_some() {
        0x53a66c
    } else {
        0x60656e
    };
    div()
        .h(px(21.))
        .flex()
        .font_family(FONT_FAMILY)
        .child(diff_side(row.before.as_ref(), old_color))
        .child(diff_side(row.after.as_ref(), new_color))
}

fn diff_side(side: Option<&Side>, color: u32) -> Div {
    div()
        .w_1_2()
        .min_w_0()
        .h_full()
        .flex()
        .items_center()
        .overflow_hidden()
        .border_color(rgb(color))
        .border_l(px(3.))
        .children(side.map(|side| {
            let number = side.number.to_string();
            let source = side.text.clone();
            #[cfg(test)]
            let (number, source) = (
                paint::Text::<false>(number.into()),
                paint::Text::<false>(source.into()),
            );
            let number = div()
                .w(px(52.))
                .text_right()
                .flex_none()
                .opacity(0.65)
                .child(number);
            let line = div().flex().items_center().gap_2().child(number);
            let Some(ending) = side.ending else {
                return line.child(source);
            };
            let label = gpui_kit::SharedString::from(ending.label());
            #[cfg(test)]
            let label = paint::Text::<true>(label);
            let tag = div().flex_none().text_xs().whitespace_nowrap();
            // Give the excerpt only the space left after the fixed number and label.
            let excerpt = div()
                .flex()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(source);
            line.flex_1()
                .min_w_0()
                .child(tag.child(label))
                .child(excerpt)
        }))
}

/// Align both versions. Missing lines take up a row so positions never drift
/// after an insertion or deletion.
pub(crate) fn align(diff: TextDiff) -> (Vec<Row>, Option<usize>) {
    let before: Vec<_> = diff.before.as_deref().unwrap_or("").lines().collect();
    let after: Vec<_> = diff.after.as_deref().unwrap_or("").lines().collect();
    align_lines(&before, &after, diff.hunks, false)
}

pub(crate) fn align_history(diff: TextDiff) -> (Vec<Row>, Option<usize>) {
    let before: Vec<_> = TextDiff::snapshot_lines(diff.before.as_deref().unwrap_or("")).collect();
    let after: Vec<_> = TextDiff::snapshot_lines(diff.after.as_deref().unwrap_or("")).collect();
    align_lines(&before, &after, diff.hunks, true)
}

fn align_lines(
    before: &[&str],
    after: &[&str],
    hunks: Vec<Hunk>,
    history: bool,
) -> (Vec<Row>, Option<usize>) {
    let mut rows = Vec::with_capacity(before.len().max(after.len()));
    let mut first_change = None;
    let mut before_end = 0;
    let mut after_end = 0;
    let side = |source: &[&str], number: usize| {
        let line = *source.get(number)?;
        let (text, ending) = if history {
            let (text, ending) = Ending::split(line);
            (text, Some(ending))
        } else {
            (line, None)
        };
        Some(Side {
            number: number + 1,
            text: preview(text),
            ending,
        })
    };
    let mut push = |before_range: Range<usize>, after_range: Range<usize>, kind| {
        if kind == Kind::Changed {
            first_change.get_or_insert(rows.len());
        }
        for offset in 0..before_range.len().max(after_range.len()) {
            let left = before_range.start + offset;
            let right = after_range.start + offset;
            let mut before = before_range
                .contains(&left)
                .then(|| side(before, left))
                .flatten();
            let mut after = after_range
                .contains(&right)
                .then(|| side(after, right))
                .flatten();
            let differing = matches!(
                (&before, &after),
                (Some(a), Some(b)) if kind == Kind::Changed && a.ending != b.ending
            );
            if !differing {
                for side in before.iter_mut().chain(&mut after) {
                    side.ending = None;
                }
            }
            rows.push(Row {
                before,
                after,
                kind,
            });
        }
    };
    for hunk in hunks {
        push(
            before_end..hunk.before.start as usize,
            after_end..hunk.after.start as usize,
            Kind::Context,
        );
        before_end = hunk.before.end as usize;
        after_end = hunk.after.end as usize;
        push(
            hunk.before.start as usize..before_end,
            hunk.after.start as usize..after_end,
            Kind::Changed,
        );
    }
    push(
        before_end..before.len(),
        after_end..after.len(),
        Kind::Context,
    );
    (rows, first_change)
}

fn preview(line: &str) -> String {
    match line.char_indices().nth(MAX_PREVIEW_CHARS) {
        Some((offset, _)) => format!("{}…", &line[..offset]),
        None => line.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_cr_tokens_match_editor_boundaries_without_changing_git_rows() {
        for text in ["", "\r", "\r\n", "λ\r\r\n\nα", "a\n\rb\r", "x\u{2028}y"] {
            let expected = storm_buffer::RopeSlice::from(text)
                .lines()
                .map(|line| line.as_str().unwrap())
                .filter(|line| !line.is_empty());
            assert!(TextDiff::snapshot_lines(text).eq(expected), "{text:?}");
        }
        let (rows, first) = align(TextDiff {
            before: Some("left\rright\n".into()),
            after: Some("left\rright\n".into()),
            hunks: Vec::new(),
        });
        assert_eq!(first, None);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].before.as_ref().unwrap().text, "left\rright");
    }

    #[test]
    fn history_ending_alignment() {
        use storm_git::compare_text_versions;

        let current = "a\rold\r\rkept\r\nanchor\nbreak\rend\rchange\n";
        let saved = "a\r\rkept\r\nnew\rmore\ranchor\nother\nend\r\nchanged\n";
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let diff = compare_text_versions(current.into(), saved.into(), &cancel).unwrap();
        let storm_git::ContentDiff::Text(diff) = diff else {
            panic!("expected text");
        };
        let (rows, first) = align_history(diff);
        assert_eq!(first, Some(1));
        fn info(side: &Side) -> (usize, &str, Option<&'static str>) {
            (side.number, &side.text, side.ending.map(Ending::label))
        }
        let sides: Vec<_> = rows
            .iter()
            .map(|row| (row.before.as_ref().map(info), row.after.as_ref().map(info)))
            .collect();
        assert_eq!(
            sides,
            [
                (Some((1, "a", None)), Some((1, "a", None))),
                (Some((2, "old", None)), None),
                (Some((3, "", None)), Some((2, "", None))),
                (Some((4, "kept", None)), Some((3, "kept", None))),
                (None, Some((4, "new", None))),
                (None, Some((5, "more", None))),
                (Some((5, "anchor", None)), Some((6, "anchor", None))),
                (
                    Some((6, "break", Some("CR"))),
                    Some((7, "other", Some("LF")))
                ),
                (Some((7, "end", Some("CR"))), Some((8, "end", Some("CRLF")))),
                (Some((8, "change", None)), Some((9, "changed", None))),
            ]
        );
    }

    #[test]
    fn minified_unicode_diff_rows_have_bounded_paint_text() {
        let before = format!("{}before", "🦀".repeat(200_000));
        let after = format!("{}after", "🦀".repeat(200_000));
        let (rows, first) = align(TextDiff {
            before: Some(before),
            after: Some(after),
            hunks: vec![Hunk {
                before: 0..1,
                after: 0..1,
            }],
        });
        assert_eq!(first, Some(0));
        assert!(rows[0].before.as_ref().unwrap().ending.is_none());
        assert!(rows[0].after.as_ref().unwrap().ending.is_none());
        let text = &rows[0].after.as_ref().unwrap().text;
        assert_eq!(text.chars().count(), MAX_PREVIEW_CHARS + 1);
        assert!(text.ends_with('…'));
    }

    #[test]
    fn aligns_insertions_and_deletions_with_independent_line_numbers() {
        let (rows, first) = align(TextDiff {
            before: Some("first\r\nold\r\nkept\r\nend".into()),
            after: Some("first\r\nkept\r\nnew\r\nanother\r\nend".into()),
            hunks: vec![
                Hunk {
                    before: 1..2,
                    after: 1..1,
                },
                Hunk {
                    before: 3..3,
                    after: 2..4,
                },
            ],
        });
        assert_eq!(first, Some(1));
        let sides: Vec<_> = rows
            .iter()
            .map(|row| {
                let info = |side: &Side| (side.number, side.text.clone());
                (row.before.as_ref().map(info), row.after.as_ref().map(info))
            })
            .collect();
        let line = |number, text: &str| Some((number, text.to_owned()));
        assert_eq!(
            sides,
            [
                (line(1, "first"), line(1, "first")),
                (line(2, "old"), None),
                (line(3, "kept"), line(2, "kept")),
                (None, line(3, "new")),
                (None, line(4, "another")),
                (line(4, "end"), line(5, "end")),
            ]
        );
    }
}
