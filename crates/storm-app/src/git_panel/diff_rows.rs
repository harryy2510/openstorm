use gpui_kit::{Div, ParentElement as _, Styled as _, div, px, rgb};
use std::ops::Range;
use storm_editor::FONT_FAMILY;
use storm_git::{Hunk, TextDiff};

// Diff rows have no horizontal scrolling. Bound the text sent to GPUI even for a
// minified line near the Git diff byte limit. Keep the untruncated source for diffing.
const MAX_PREVIEW_CHARS: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Context,
    Changed,
}

pub(crate) struct Side {
    pub number: usize,
    pub text: String,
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
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(px(52.))
                        .text_right()
                        .flex_none()
                        .opacity(0.65)
                        .child(side.number.to_string()),
                )
                .child(side.text.clone())
        }))
}

/// Align both versions. Missing lines take up a row so positions never drift
/// after an insertion or deletion.
pub(crate) fn align(diff: TextDiff) -> (Vec<Row>, Option<usize>) {
    let before: Vec<_> = diff.before.as_deref().unwrap_or("").lines().collect();
    let after: Vec<_> = diff.after.as_deref().unwrap_or("").lines().collect();
    align_lines(&before, &after, diff.hunks, |_, _| 0)
}

pub(crate) fn align_history(diff: TextDiff) -> (Vec<Row>, Option<usize>) {
    fn lines(text: &str) -> Vec<&str> {
        TextDiff::snapshot_lines(text)
            .map(|line| line.trim_end_matches(['\r', '\n']))
            .collect()
    }
    let before = lines(diff.before.as_deref().unwrap_or(""));
    let after = lines(diff.after.as_deref().unwrap_or(""));
    align_lines(&before, &after, diff.hunks, history_start)
}

// The comparison worker can scan the shared prefix once. Both sides have the
// same UTF-8 boundaries there, even when one ends at the first difference.
fn history_start(left: &str, right: &str) -> usize {
    let fits = |line: &str| line.chars().nth(MAX_PREVIEW_CHARS).is_none();
    if fits(left) && fits(right) {
        return 0;
    }
    let shared: usize = left
        .chars()
        .zip(right.chars())
        .take_while(|(a, b)| a == b)
        .map(|(ch, _)| ch.len_utf8())
        .sum();
    if shared == left.len() && shared == right.len() {
        // A change in the line ending alone has no differing display text.
        return 0;
    }
    // Keep an early difference in place. Otherwise retain four shared scalars.
    let prefix = &left[..shared];
    if prefix.chars().nth(15).is_none() {
        return 0;
    }
    prefix.char_indices().rev().nth(3).map_or(0, |(i, _)| i)
}

fn align_lines(
    before: &[&str],
    after: &[&str],
    hunks: Vec<Hunk>,
    excerpt_start: impl Fn(&str, &str) -> usize,
) -> (Vec<Row>, Option<usize>) {
    let mut rows = Vec::with_capacity(before.len().max(after.len()));
    let mut first_change = None;
    let mut before_end = 0;
    let mut after_end = 0;
    let mut push = |before_range: Range<usize>, after_range: Range<usize>, kind| {
        if kind == Kind::Changed {
            first_change.get_or_insert(rows.len());
        }
        for offset in 0..before_range.len().max(after_range.len()) {
            let left = before_range.start + offset;
            let right = after_range.start + offset;
            let old = before.get(left).filter(|_| before_range.contains(&left));
            let new = after.get(right).filter(|_| after_range.contains(&right));
            let start = match (kind, old, new) {
                (Kind::Changed, Some(a), Some(b)) => excerpt_start(a, b),
                _ => 0,
            };
            let side = |line: &str, number: usize| Side {
                number: number + 1,
                text: preview(line, start),
            };
            rows.push(Row {
                before: old.map(|line| side(line, left)),
                after: new.map(|line| side(line, right)),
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

fn preview(line: &str, start: usize) -> String {
    let line = &line[start..];
    let prefix = if start == 0 { "" } else { "…" };
    let limit = MAX_PREVIEW_CHARS - usize::from(start != 0);
    match line.char_indices().nth(limit) {
        Some((offset, _)) => format!("{prefix}{}…", &line[..offset]),
        None if start == 0 => line.to_owned(),
        None => format!("{prefix}{line}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_excerpt_edges() {
        let prefix = "λ".repeat(511);
        let before = format!("const primary = 1;\nconst standby = 1;\n{prefix}a");
        let after = format!("const primary = 2;\nconst standby = 2;\n{prefix}b");
        let (rows, first) = align_history(TextDiff {
            before: Some(before.clone()),
            after: Some(after.clone()),
            hunks: vec![Hunk {
                before: 0..3,
                after: 0..3,
            }],
        });
        assert_eq!(first, Some(0));
        assert_eq!(rows.len(), 3);
        for (row, (old, new)) in rows.iter().zip(before.lines().zip(after.lines())) {
            assert_eq!(row.before.as_ref().unwrap().text, old);
            assert_eq!(row.after.as_ref().unwrap().text, new);
        }

        let context = "λ".repeat(600);
        let suffix = "z".repeat(600);
        for count in [511, 512, 513] {
            let prefix = "λ".repeat(count);
            let (rows, first) = align_history(TextDiff {
                before: Some(format!("{context}\r\n{prefix}a{suffix}\r{prefix}\n")),
                after: Some(format!("{context}\r\n{prefix}b{suffix}\r{prefix}\tmore\n")),
                hunks: vec![Hunk {
                    before: 1..3,
                    after: 1..3,
                }],
            });
            assert_eq!(first, Some(1));
            assert_eq!(rows.len(), 3);
            let clipped = format!("{}…", "λ".repeat(512));
            assert_eq!(rows[0].before.as_ref().unwrap().text, clipped);
            assert_eq!(rows[0].after.as_ref().unwrap().text, clipped);
            for (side, letter) in [(&rows[1].before, 'a'), (&rows[1].after, 'b')] {
                let text = &side.as_ref().unwrap().text;
                assert!(text.starts_with('…') && text.ends_with('…'));
                assert!(text.chars().take(10).any(|ch| ch == letter));
                assert!(text.chars().count() <= 513);
            }
            let end = &rows[2].before.as_ref().unwrap().text;
            assert!(end.starts_with('…') && end.chars().count() <= 9);
            assert_eq!(rows[2].after.as_ref().unwrap().text, format!("{end}\tmore"));
        }

        let prefix = "x".repeat(520);
        let (rows, first) = align_history(TextDiff {
            before: Some(format!("{prefix}e\u{301}\rold\rkeep")),
            after: Some(format!("{prefix}e\u{300}\rkeep\rnew")),
            hunks: vec![
                Hunk {
                    before: 0..2,
                    after: 0..1,
                },
                Hunk {
                    before: 3..3,
                    after: 2..3,
                },
            ],
        });
        assert_eq!(first, Some(0));
        assert!(rows[0].before.as_ref().unwrap().text.ends_with("e\u{301}"));
        assert!(rows[0].after.as_ref().unwrap().text.ends_with("e\u{300}"));
        assert_eq!(rows[1].before.as_ref().unwrap().text, "old");
        assert!(rows[1].after.is_none());
        assert_eq!(rows[2].after.as_ref().unwrap().number, 2);
        assert!(rows[3].before.is_none());
        assert_eq!(rows[3].after.as_ref().unwrap().text, "new");
    }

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
