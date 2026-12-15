//! Row breaks over visible source lines. Folds remove lines before numbering.
//! Build on a worker and discard the result on cancellation. Only a bounded
//! patch of an unchanged, unfolded layout may run in the input path.

use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};

use storm_buffer::{Buffer, Rope};

use super::{MAX_ZERO_WIDTH_RUN, TAB_WIDTH, advance};

/// Measure longer rows only on the executor. A one-cell edit on an indexed
/// single-width line changes only the length, even for minified files.
const INLINE_CHARS: usize = 1024;

/// Bounds both inline prefix updates and the number of individually owned
/// row buffers that can be dropped on a resize, cancellation or toggle.
const MAX_SPARSE_LINES: usize = 512;

/// Sparse maps keep strides for long uniform lines. Dense maps share two
/// flat bitmaps across all visible lines, regardless of the number of breaks.
#[derive(Default)]
pub(crate) struct WrapMap {
    lines: Vec<WrappedLine>,
    dense: Option<Dense>,
}

struct WrappedLine {
    source: usize,
    rows: RowBreaks,
    first_row: usize,
}

impl WrapMap {
    pub(crate) fn build(
        rope: &Rope,
        width: usize,
        hidden: &[Range<usize>],
        cancelled: &AtomicBool,
    ) -> Self {
        let width = width.max(1);
        let mut lines = Vec::new();
        let mut extra_rows = 0;
        let mut ranges = hidden.iter().peekable();
        let mut skipped = 0;
        for source in 0..rope.len_lines() {
            if source.is_multiple_of(256) && cancelled.load(Ordering::Relaxed) {
                return Self::default();
            }
            while ranges.next_if(|range| range.end <= source).is_some() {}
            if ranges.peek().is_some_and(|range| range.contains(&source)) {
                skipped += 1;
                continue;
            }
            let line = rope.line(source);
            let source = source - skipped;
            let len = line.len_chars();
            if len <= width / TAB_WIDTH && len <= MAX_ZERO_WIDTH_RUN {
                continue;
            }
            let len = len - usize::from(len > 0 && line.char(len - 1) == '\n');
            let len = len - usize::from(len > 0 && line.char(len - 1) == '\r');
            let rows = RowBreaks::measure(rope, source + skipped, len, width, cancelled);
            let Some(rows) = rows else {
                return Self::default();
            };
            let extra = rows.count() - 1;
            if extra != 0 {
                if lines.len() == MAX_SPARSE_LINES {
                    return Self {
                        lines: Vec::new(),
                        dense: Dense::build(rope, width, hidden, cancelled),
                    };
                }
                lines.push(WrappedLine {
                    source,
                    first_row: source + extra_rows,
                    rows,
                });
                extra_rows += extra;
            }
        }
        Self {
            lines,
            ..Self::default()
        }
    }

    /// Caller verifies a single-line edit, unchanged width and no folds.
    /// False leaves the map untouched and requests a background rebuild.
    pub(crate) fn update_line(
        &mut self,
        buffer: &Buffer,
        line: usize,
        width: usize,
        inserted: Range<usize>,
    ) -> bool {
        let width = width.max(1);
        if self.dense.is_some() {
            return false;
        }
        let index = self.lines.partition_point(|entry| entry.source < line);
        let old_count = usize::from(
            self.lines
                .get(index)
                .is_some_and(|entry| entry.source == line),
        );
        let old_extra = if old_count == 0 {
            0
        } else {
            self.lines[index].rows.count() - 1
        };
        let len = buffer.line_len(line);
        let rows = if len <= INLINE_CHARS {
            RowBreaks::measure(buffer.rope(), line, len, width, &AtomicBool::new(false))
        } else if old_count == 1
            && matches!(self.lines[index].rows.breaks, Breaks::Fixed(_))
            && inserted.len() <= INLINE_CHARS
            && buffer.rope().slice(inserted).chars().all(one_cell)
        {
            Some(RowBreaks {
                len,
                breaks: Breaks::Fixed(width),
            })
        } else {
            return false;
        };
        let rows = rows.filter(|rows| rows.count() > 1);
        let extra = rows.as_ref().map_or(0, |rows| rows.count() - 1);
        let first_row = line + self.prior(index).map_or(0, WrappedLine::extra_through);
        if extra == old_extra {
            if let Some(rows) = rows {
                self.lines[index].rows = rows;
            }
            return true;
        }
        let new_count = usize::from(rows.is_some());
        if new_count > old_count && self.lines.len() == MAX_SPARSE_LINES {
            return false;
        }
        self.lines.splice(
            index..index + old_count,
            rows.map(|rows| WrappedLine {
                source: line,
                rows,
                first_row,
            }),
        );
        for entry in &mut self.lines[index + new_count..] {
            entry.first_row = entry.first_row - old_extra + extra;
        }
        true
    }

    pub(crate) fn has_breaks(&self) -> bool {
        self.dense.is_some() || !self.lines.is_empty()
    }

    pub(crate) fn row_count(&self, source_lines: usize) -> usize {
        if let Some(dense) = &self.dense {
            return dense.rows.count;
        }
        source_lines + self.lines.last().map_or(0, WrappedLine::extra_through)
    }

    pub(crate) fn row_at(&self, source: usize, column: usize) -> usize {
        if let Some(dense) = &self.dense {
            let start = dense.lines.select(source);
            let end = dense.lines.select(source + 1) - 1;
            return dense.rows.rank(start + column.min(end - start)) - 1;
        }
        let index = self.lines.partition_point(|line| line.source < source);
        if let Some(line) = self.lines.get(index).filter(|line| line.source == source) {
            return line.first_row + line.rows.row_containing(column);
        }
        source + self.prior(index).map_or(0, WrappedLine::extra_through)
    }

    /// An unwrapped line has no explicit column range. The caller can use
    /// its existing whole-line path without consulting the index again.
    pub(crate) fn source_at(&self, row: usize) -> (usize, Option<Range<usize>>) {
        if let Some(dense) = &self.dense {
            let at = dense.rows.select(row);
            let source = dense.lines.rank(at) - 1;
            let start = dense.lines.select(source);
            let end = dense.lines.select(source + 1) - 1;
            let next = if row + 1 < dense.rows.count {
                end.min(dense.rows.select(row + 1))
            } else {
                end
            };
            let columns = (at != start || next != end).then_some(at - start..next - start);
            return (source, columns);
        }
        let index = self.lines.partition_point(|line| line.first_row <= row);
        let Some(line) = self.prior(index) else {
            return (row, None);
        };
        let local = row - line.first_row;
        if local < line.rows.count() {
            return (line.source, Some(line.rows.columns(local)));
        }
        (row - line.extra_through(), None)
    }

    fn prior(&self, index: usize) -> Option<&WrappedLine> {
        index.checked_sub(1).map(|previous| &self.lines[previous])
    }
}

impl WrappedLine {
    fn extra_through(&self) -> usize {
        self.first_row - self.source + self.rows.count() - 1
    }
}

struct RowBreaks {
    len: usize,
    breaks: Breaks,
}

enum Breaks {
    // All characters contribute exactly one cell, independently of tab phase.
    Fixed(usize),
    // One bit per source column keeps even one-cell viewports bounded.
    Measured(Bitmap),
}

struct Block {
    before: usize,
    starts: u64,
}

/// Positions count visible characters plus one separator per line. A final
/// sentinel in `lines` gives the length even for an empty last line.
struct Dense {
    lines: Bitmap,
    rows: Bitmap,
}

impl Dense {
    fn build(
        rope: &Rope,
        width: usize,
        hidden: &[Range<usize>],
        cancelled: &AtomicBool,
    ) -> Option<Self> {
        let mut lines = Bitmap::default();
        let mut rows = Bitmap::default();
        let mut ranges = hidden.iter().peekable();
        let mut start = 0;
        for source in 0..rope.len_lines() {
            if source.is_multiple_of(256) && cancelled.load(Ordering::Relaxed) {
                return None;
            }
            while ranges.next_if(|range| range.end <= source).is_some() {}
            if ranges.peek().is_some_and(|range| range.contains(&source)) {
                continue;
            }
            let line = rope.line(source);
            let len = line.len_chars();
            let len = len - usize::from(len > 0 && line.char(len - 1) == '\n');
            let len = len - usize::from(len > 0 && line.char(len - 1) == '\r');
            lines.push(start);
            rows.push(start);
            measure_breaks(line.chars().take(len), width, cancelled, |column| {
                rows.push(start + column);
            })?;
            start += len + 1;
        }
        lines.push(start);
        Some(Self { lines, rows })
    }
}

#[derive(Default)]
struct Bitmap {
    blocks: Vec<Block>,
    count: usize,
}

impl Bitmap {
    fn push(&mut self, position: usize) {
        let index = position / 64;
        while self.blocks.len() <= index {
            self.blocks.push(Block {
                before: self.count,
                starts: 0,
            });
        }
        self.blocks[index].starts |= 1 << (position % 64);
        self.count += 1;
    }

    /// Number of starts through this position, inclusive.
    fn rank(&self, position: usize) -> usize {
        let Some(block) = self.blocks.get(position / 64) else {
            return self.count;
        };
        let mask = u64::MAX >> (63 - position % 64);
        block.before + (block.starts & mask).count_ones() as usize
    }

    /// Position of the zero-based nth start.
    fn select(&self, n: usize) -> usize {
        let index = self.blocks.partition_point(|block| block.before <= n) - 1;
        let block = &self.blocks[index];
        let mut bits = block.starts;
        for _ in block.before..n {
            bits &= bits - 1;
        }
        index * 64 + bits.trailing_zeros() as usize
    }
}

fn measure_breaks(
    chars: impl Iterator<Item = char>,
    width: usize,
    cancelled: &AtomicBool,
    mut split: impl FnMut(usize),
) -> Option<()> {
    let mut cells = 0;
    let mut zero_run = 0;
    for (column, ch) in chars.enumerate() {
        if column.is_multiple_of(INLINE_CHARS) && cancelled.load(Ordering::Relaxed) {
            return None;
        }
        let next = advance(cells, ch);
        zero_run = if next == cells { zero_run + 1 } else { 0 };
        if (next != cells && cells != 0 && next > width) || zero_run > MAX_ZERO_WIDTH_RUN {
            split(column);
            cells = advance(0, ch);
            zero_run = usize::from(cells == 0);
        } else {
            cells = next;
        }
    }
    Some(())
}

fn one_cell(ch: char) -> bool {
    advance(0, ch) == 1
}

impl RowBreaks {
    fn measure(
        rope: &Rope,
        line: usize,
        len: usize,
        width: usize,
        cancelled: &AtomicBool,
    ) -> Option<Self> {
        let width = width.max(1);
        let slice = rope.line(line);
        let mut plain = true;
        for (column, ch) in slice.chars().take(len).enumerate() {
            if column.is_multiple_of(INLINE_CHARS) && cancelled.load(Ordering::Relaxed) {
                return None;
            }
            if !one_cell(ch) {
                plain = false;
                break;
            }
        }
        if plain {
            return Some(Self {
                len,
                breaks: Breaks::Fixed(width),
            });
        }
        let mut breaks = Bitmap::default();
        measure_breaks(slice.chars().take(len), width, cancelled, |column| {
            breaks.push(column);
        })?;
        Some(Self {
            len,
            breaks: Breaks::Measured(breaks),
        })
    }

    fn count(&self) -> usize {
        match &self.breaks {
            Breaks::Fixed(stride) => self.len.div_ceil(*stride).max(1),
            Breaks::Measured(breaks) => 1 + breaks.count,
        }
    }

    fn row_containing(&self, column: usize) -> usize {
        let column = column.min(self.len.saturating_sub(1));
        match &self.breaks {
            Breaks::Fixed(stride) => column / stride,
            Breaks::Measured(breaks) => breaks.rank(column),
        }
    }

    fn cut(&self, row: usize) -> usize {
        if row == 0 {
            return 0;
        }
        if row >= self.count() {
            return self.len;
        }
        match &self.breaks {
            Breaks::Fixed(stride) => row * stride,
            Breaks::Measured(breaks) => breaks.select(row - 1),
        }
    }

    fn columns(&self, row: usize) -> Range<usize> {
        self.cut(row)..self.cut(row + 1)
    }
}

pub(crate) struct Row {
    pub(crate) line: usize,
    pub(crate) columns: Range<usize>,
    pub(crate) last: bool,
}

impl Row {
    pub(crate) fn offset(&self, buffer: &Buffer) -> usize {
        buffer.rope().line_to_char(self.line) + self.columns.start
    }

    pub(crate) fn chars(&self, buffer: &Buffer) -> impl Iterator<Item = char> + Clone {
        buffer
            .rope()
            .chars_at(self.offset(buffer))
            .take(self.columns.len())
    }

    pub(crate) fn offset_at_cell(&self, buffer: &Buffer, cell: f32) -> usize {
        let column = crate::layout::char_column(self.chars(buffer), cell);
        let start = self.offset(buffer);
        let offset = start + column;
        if self.last || column < self.columns.len() {
            return offset;
        }
        // The shared boundary belongs to the next row. Stay on this one
        // by stepping back over the last base character and all its marks.
        buffer
            .rope()
            .chars_at(offset)
            .reversed()
            .take(column.min(MAX_ZERO_WIDTH_RUN + 1))
            .position(|ch| advance(0, ch) != 0)
            .map_or(start, |back| offset - back - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Count owned buffers released on this thread. A Block has no destructor,
    // so releasing each vector never walks its individual entries.
    const _: () = assert!(!std::mem::needs_drop::<Block>());
    thread_local! {
        static DISPOSED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    impl Drop for Bitmap {
        fn drop(&mut self) {
            DISPOSED.set(DISPOSED.get() + 1);
        }
    }

    #[test]
    fn dense_tabs_use_two_buffers_on_replace_toggle_and_discard() {
        for count in [1024, 16_384] {
            let text = "\tx\n".repeat(count);
            let source = Rope::from_str(&text);
            let build = |width| WrapMap::build(&source, width, &[], &AtomicBool::new(false));
            let mut active = None;
            for width in [4, 3] {
                let map = build(width);
                assert!(map.lines.is_empty());
                let dense = map.dense.as_ref().unwrap();
                let blocks = dense.lines.blocks.capacity() + dense.rows.blocks.capacity();
                assert!(blocks * size_of::<Block>() <= text.len());
                assert_eq!(map.row_count(count + 1), 2 * count + 1);
                for line in [0, count / 2, count - 1] {
                    assert_eq!(map.source_at(line * 2), (line, Some(0..1)));
                    assert_eq!(map.source_at(line * 2 + 1), (line, Some(1..2)));
                    assert_eq!(map.row_at(line, 1), line * 2 + 1);
                }
                assert_eq!(map.source_at(2 * count), (count, None));
                DISPOSED.set(0);
                drop(active.replace(map));
                assert_eq!(DISPOSED.get(), if width == 4 { 0 } else { 2 });
            }
            let stale = build(4);
            DISPOSED.set(0);
            drop(stale);
            assert_eq!(DISPOSED.get(), 2);
            DISPOSED.set(0);
            drop(active);
            assert_eq!(DISPOSED.get(), 2);
        }
    }

    #[test]
    fn narrow_files_keep_wrapping_past_128k_breaks() {
        let rope = Rope::from_str(&"abcdefghi\t\r\n".repeat(20_000));
        let map = WrapMap::build(&rope, 1, &[], &AtomicBool::new(false));
        assert_eq!(map.row_count(rope.len_lines()), 200_001);
        assert_eq!(map.source_at(199_999), (19_999, Some(9..10)));
        assert_eq!(map.row_at(19_999, 9), 199_999);
    }

    #[test]
    fn dense_breaks_round_trip_across_bitmap_blocks() {
        let rope = Rope::from_str(&"界\ta".repeat(200));
        let rows = RowBreaks::measure(&rope, 0, 600, 4, &AtomicBool::new(false)).unwrap();
        for row in 0..rows.count() {
            let columns = rows.columns(row);
            assert!(!columns.is_empty());
            for column in columns {
                assert_eq!(rows.row_containing(column), row);
            }
        }
    }

    #[test]
    fn wrapped_rows_keep_tabs_wide_chars_and_combining_marks_together() {
        let rope = Rope::from_str("a\t界e\u{301}x1\r\n");
        let rows = RowBreaks::measure(&rope, 0, 7, 4, &AtomicBool::new(false)).unwrap();
        assert_eq!(rows.count(), 3);
        assert_eq!(rows.columns(0), 0..2);
        assert_eq!(rows.columns(1), 2..6);
        assert_eq!(rows.columns(2), 6..7);
        assert_eq!(rows.row_containing(2), 1);
        assert_eq!(rows.row_containing(7), 2);
    }

    #[test]
    fn a_five_megabyte_line_has_constant_size_row_geometry() {
        let rope = Rope::from_str(&"x".repeat(5 * 1024 * 1024));
        let cancel = AtomicBool::new(false);
        let rows = RowBreaks::measure(&rope, 0, rope.len_chars(), 120, &cancel).unwrap();
        assert!(matches!(rows.breaks, Breaks::Fixed(120)));
        let last = rows.count() - 1;
        assert_eq!(rows.columns(last).end, rope.len_chars());
        assert_eq!(
            rows.row_containing(rope.len_chars() - 1000),
            (rope.len_chars() - 1000) / 120
        );
        assert_eq!(rows.row_containing(rope.len_chars()), last);
    }

    #[test]
    fn visual_rows_map_back_to_buffer_lines_and_wrap_boundaries() {
        let rope = Rope::from_str("short\n123456789\n\n1234567\r\n");
        let map = WrapMap::build(&rope, 5, &[], &AtomicBool::new(false));
        assert_eq!(map.row_count(rope.len_lines()), 7);
        assert_eq!(map.source_at(1), (1, Some(0..5)));
        assert_eq!(map.source_at(2), (1, Some(5..9)));
        assert_eq!(map.source_at(3), (2, None));
        assert_eq!(map.source_at(5), (3, Some(5..7)));
        assert_eq!(map.source_at(6), (4, None));
        assert_eq!(map.row_at(1, 4), 1);
        assert_eq!(map.row_at(1, 5), 2);
        assert_eq!(map.row_at(4, 0), 6);
    }

    #[test]
    fn folds_number_only_visible_rows_in_both_representations() {
        for count in [3, 1024] {
            let rope = Rope::from_str(&"a\t界e\u{301}x1\r\n".repeat(count + 3));
            let hidden = [1..3, 4..5];
            let map = WrapMap::build(&rope, 4, &hidden, &AtomicBool::new(false));
            assert_eq!(map.row_count(count + 1), 3 * count + 1);
            for source in 0..count {
                let top = source * 3;
                for (i, range) in [0..2, 2..6, 6..7].into_iter().enumerate() {
                    assert_eq!(map.source_at(top + i), (source, Some(range.clone())));
                    for column in range {
                        assert_eq!(map.row_at(source, column), top + i);
                    }
                }
                assert_eq!(map.row_at(source, 7), top + 2);
            }
            assert_eq!(map.source_at(3 * count), (count, None));
        }
    }

    #[test]
    fn hit_testing_keeps_the_last_cluster_on_its_row() {
        let buffer = Buffer::new("x\r\na\t界e\u{301}x1");
        let row = Row {
            line: 1,
            columns: 2..6,
            last: false,
        };
        assert_eq!(row.offset(&buffer), 5);
        assert_eq!(row.chars(&buffer).collect::<String>(), "界e\u{301}x");
        assert_eq!(row.offset_at_cell(&buffer, 0.9), 5);
        assert_eq!(row.offset_at_cell(&buffer, 1.1), 6);
        assert_eq!(row.offset_at_cell(&buffer, 3.), 8);
        assert_eq!(row.offset_at_cell(&buffer, 10.), 8);
        let last = Row {
            line: 1,
            columns: 6..7,
            last: true,
        };
        assert_eq!(last.offset_at_cell(&buffer, 10.), buffer.len_chars());
    }

    #[test]
    fn cancellation_interrupts_a_long_row_and_discards_partial_maps() {
        let cancel = AtomicBool::new(false);
        let mut visited = 0;
        let chars = std::iter::repeat_n('界', 3 * INLINE_CHARS).inspect(|_| {
            visited += 1;
            if visited == 3 {
                cancel.store(true, Ordering::Relaxed);
            }
        });
        let mut cuts = Vec::new();
        assert!(measure_breaks(chars, 2, &cancel, |at| cuts.push(at)).is_none());
        assert_eq!(visited, INLINE_CHARS + 1);
        assert_eq!(cuts.len(), INLINE_CHARS - 1);
        let rope = Rope::from_str(&"a\tb\n".repeat(1024));
        assert!(!WrapMap::build(&rope, 2, &[], &cancel).has_breaks());
        assert!(Dense::build(&rope, 2, &[], &cancel).is_none());
        assert!(RowBreaks::measure(&rope, 0, 3, 2, &cancel).is_none());
    }

    fn check_rebuild(map: &WrapMap, buffer: &Buffer, width: usize) {
        let rebuilt = WrapMap::build(buffer.rope(), width, &[], &AtomicBool::new(false));
        let lines = buffer.line_count();
        assert_eq!(map.row_count(lines), rebuilt.row_count(lines));
        for row in 0..rebuilt.row_count(lines) {
            assert_eq!(map.source_at(row), rebuilt.source_at(row));
        }
        for line in 0..lines {
            for col in 0..=buffer.line_len(line) {
                assert_eq!(map.row_at(line, col), rebuilt.row_at(line, col));
            }
        }
    }

    #[test]
    fn bounded_patches_match_rebuilds_across_bitmap_and_line_boundaries() {
        let mut buffer = Buffer::new("abcd\r\n12345678\r\n\t界\nlast row");
        let mut map = WrapMap::build(buffer.rope(), 4, &[], &AtomicBool::new(false));
        for text in ["\t", &"界a".repeat(68), "ab", "abcde", "", "x\u{301}yz"] {
            let inserted = buffer.edit(0..buffer.line_len(0), text);
            assert!(map.update_line(&buffer, 0, 4, inserted));
            check_rebuild(&map, &buffer, 4);
        }
        let mut buffer = Buffer::new(&"x".repeat(4 * INLINE_CHARS));
        let mut map = WrapMap::build(buffer.rope(), 64, &[], &AtomicBool::new(false));
        for (range, text) in [(63..65, "y"), (127..127, "ab"), (0..256, "")] {
            let inserted = buffer.edit(range, text);
            assert!(map.update_line(&buffer, 0, 64, inserted));
            check_rebuild(&map, &buffer, 64);
        }
        let before = Buffer::new(&buffer.rope().to_string());
        let inserted = buffer.insert(63, "\t");
        assert!(!map.update_line(&buffer, 0, 64, inserted));
        check_rebuild(&map, &before, 64);
    }

    #[test]
    fn crossing_the_sparse_limit_requires_a_rebuild_and_preserves_the_old_map() {
        let text = "\tx\n".repeat(MAX_SPARSE_LINES);
        let mut buffer = Buffer::new(&text);
        let mut map = WrapMap::build(buffer.rope(), 4, &[], &AtomicBool::new(false));
        assert_eq!(map.lines.len(), MAX_SPARSE_LINES);
        let inserted = buffer.insert(text.len(), "\tx");
        assert!(!map.update_line(&buffer, MAX_SPARSE_LINES, 4, inserted));
        check_rebuild(&map, &Buffer::new(&text), 4);
        let mut dense = WrapMap::build(buffer.rope(), 4, &[], &AtomicBool::new(false));
        assert!(dense.dense.is_some());
        let removed = buffer.delete(text.len()..buffer.len_chars());
        assert!(!dense.update_line(&buffer, MAX_SPARSE_LINES, 4, removed));
        check_rebuild(&map, &buffer, 4);
    }
}
