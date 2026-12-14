use std::ops::Range;
use storm_git::TextDiff;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Context,
    Changed,
}

pub(super) struct Side {
    pub number: usize,
    pub text: String,
}

pub(super) struct Row {
    pub before: Option<Side>,
    pub after: Option<Side>,
    pub kind: Kind,
}

/// Align both versions. Missing lines take up a row so positions never drift
/// after an insertion or deletion.
pub(super) fn align(diff: TextDiff) -> (Vec<Row>, Option<usize>) {
    let before: Vec<_> = diff.before.as_deref().unwrap_or("").lines().collect();
    let after: Vec<_> = diff.after.as_deref().unwrap_or("").lines().collect();
    let mut rows = Vec::with_capacity(before.len().max(after.len()));
    let mut first_change = None;
    let mut before_end = 0;
    let mut after_end = 0;
    let side = |source: &[&str], number: usize| {
        source.get(number).map(|line| Side {
            number: number + 1,
            text: (*line).to_owned(),
        })
    };
    let mut push = |before_range: Range<usize>, after_range: Range<usize>, kind| {
        if kind == Kind::Changed {
            first_change.get_or_insert(rows.len());
        }
        for offset in 0..before_range.len().max(after_range.len()) {
            let left = before_range.start + offset;
            let right = after_range.start + offset;
            rows.push(Row {
                before: before_range
                    .contains(&left)
                    .then(|| side(&before, left))
                    .flatten(),
                after: after_range
                    .contains(&right)
                    .then(|| side(&after, right))
                    .flatten(),
                kind,
            });
        }
    };
    for hunk in diff.hunks {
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

#[cfg(test)]
mod tests {
    use super::*;
    use storm_git::Hunk;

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
