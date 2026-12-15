use storm_buffer::Rope;
use storm_syntax::TextEdit;

/// The affected ranges are `first..before - tail` and `first..after - tail`.
/// One side can be empty, e.g. inserting complete rows at column zero.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct RowEdit {
    pub(super) first: usize,
    before: usize,
    after: usize,
    tail: usize,
}

impl RowEdit {
    pub(super) fn new(
        start: usize,
        inserted: usize,
        syntax: TextEdit,
        before: usize,
        rope: &Rope,
    ) -> Self {
        // Joining a CR to an LF at the start of a row also changes the
        // previous row's terminator. Splitting a pair has the inverse effect.
        let mut first = syntax.start.row;
        if first > 0 && syntax.start.column == 0 {
            first = first.min(rope.char_to_line(start));
        }
        // The entire old end row survives only if the untouched suffix
        // starts at a row boundary in *both* versions. Ordinary inline edits
        // need no extra position lookups, even on a multi-megabyte line.
        let end = start + inserted;
        let whole = syntax.old_end.column == 0 && rope.line_to_char(rope.char_to_line(end)) == end;
        let tail = before - syntax.old_end.row - usize::from(!whole);
        Self {
            first,
            before,
            after: rope.len_lines(),
            tail,
        }
    }

    pub(super) fn same_count(self) -> bool {
        self.before == self.after
    }

    /// A changed prefix can only be repaired if it still has a destination.
    /// A deletion through column zero may put an intact suffix here instead.
    pub(super) fn keeps_prefix(self, row: usize) -> bool {
        row == self.first && row < self.after - self.tail
    }

    /// Keep a suffix row's distance from EOF, including an empty final row.
    pub(super) fn map(self, row: usize) -> Option<usize> {
        if row < self.first {
            Some(row)
        } else if (self.before - self.tail..self.before).contains(&row) {
            Some(self.after - (self.before - row))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ops::Range;

    use storm_buffer::Buffer;

    use super::*;
    use crate::highlight::text_edit;

    // Every row in these fixtures is distinct. A fresh lookup by complete
    // row text gives an independent oracle for moving each cached value.
    fn check(text: &str, range: Range<usize>, replacement: &str) {
        let mut buffer = Buffer::new(text);
        let old = buffer.rope().clone();
        let syntax = text_edit(&old, range.clone(), replacement);
        let inserted = buffer.edit(range, replacement);
        let new = buffer.rope();
        let rows = RowEdit::new(inserted.start, inserted.len(), syntax, old.len_lines(), new);
        let mut actual = BTreeMap::new();
        let mut expected = BTreeMap::new();
        for row in 0..old.len_lines() {
            let value = (old.line_to_char(row), old.line(row).to_string());
            for fresh in 0..new.len_lines() {
                if new.line(fresh) == old.line(row) {
                    expected.insert(fresh, value.clone());
                }
            }
            if let Some(mapped) = rows.map(row) {
                assert!(actual.insert(mapped, value).is_none());
            }
        }
        assert_eq!(actual, expected, "{text:?} -> {new:?}");
    }

    #[test]
    fn complete_rows_follow_insert_delete_and_replace() {
        check("é\nabc\ndef\nend\n", 3..3, "\nnew\n");
        check("é\nabc\ndef\nend\n", 2..2, "new\n");
        check("é\nabc\ndef\nend\n", 2..10, "");
        check("é\nabc\ndef\nend\n", 3..8, "Q\nR");
        check("é\nabc\ndef\nend\n", 3..8, "Q");
        check("é\nabc\ndef\nend\n", 2..6, "Q\nR\n");
        check("é\nabc\ndef\nend\n", 2..6, "Q");
        check("", 0..0, "x\n");
        check("abc\n", 0..4, "");
    }

    #[test]
    fn crlf_seams_use_actual_line_counts_in_both_directions() {
        check("é\na\r\nb\nc\n", 4..4, "X");
        check("é\na\rX\nb\nc\n", 4..5, "");
        check("é\na\rb\nc\n", 4..4, "\n");
        check("é\na\r\nb\nc\n", 4..5, "");
        check("é\na\rX\nb\nc\n", 4..5, "\nY");
        check("é\na\r\nb\nc\n", 4..4, "X\r");
    }
}
