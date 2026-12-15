use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::{Context, Task};
use storm_buffer::{Buffer, Point, Rope};

use super::Editor;
use crate::layout::{MAX_ZERO_WIDTH_RUN, TAB_WIDTH, advance};

/// Measure longer rows only on the executor. A one-cell edit on an indexed
/// single-width line changes only the length, even for minified files.
const INLINE_CHARS: usize = 1024;

/// Keep patching the prefix counts off the input path when many rows follow an edit.
const MAX_INLINE_PREFIX_UPDATES: usize = 512;

/// Store only source lines which expand to more than one visual row. The
/// prefix counts make both directions independent of the total file size.
#[derive(Default)]
pub(super) struct WrapMap {
    lines: Vec<WrappedLine>,
}

struct WrappedLine {
    source: usize,
    rows: RowBreaks,
    first_row: usize,
}

impl WrapMap {
    fn build(rope: &Rope, width: usize, hidden: &[Range<usize>], cancelled: &AtomicBool) -> Self {
        let mut lines = Vec::new();
        let mut extra_rows = 0;
        let mut hidden = hidden.iter().peekable();
        let mut skipped = 0;
        for (source, line) in rope.lines().enumerate() {
            if source.is_multiple_of(256) && cancelled.load(Ordering::Relaxed) {
                return Self::default();
            }
            while hidden.next_if(|range| range.end <= source).is_some() {}
            if hidden.peek().is_some_and(|range| range.contains(&source)) {
                skipped += 1;
                continue;
            }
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
                lines.push(WrappedLine {
                    source,
                    first_row: source + extra_rows,
                    rows,
                });
                extra_rows += extra;
            }
        }
        Self { lines }
    }

    fn update_line(
        &mut self,
        buffer: &Buffer,
        line: usize,
        width: usize,
        inserted: Range<usize>,
    ) -> bool {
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
        if extra != old_extra && self.lines.len() - index > MAX_INLINE_PREFIX_UPDATES {
            return false;
        }
        let first_row = line + self.prior(index).map_or(0, WrappedLine::extra_through);
        if extra == old_extra {
            if let Some(rows) = rows {
                self.lines[index].rows = rows;
            }
            return true;
        }
        let new_count = usize::from(rows.is_some());
        if new_count > old_count
            && self.lines.len() == self.lines.capacity()
            && self.lines.len() > MAX_INLINE_PREFIX_UPDATES
        {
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

    pub(super) fn has_breaks(&self) -> bool {
        !self.lines.is_empty()
    }

    pub(super) fn row_count(&self, source_lines: usize) -> usize {
        source_lines + self.lines.last().map_or(0, WrappedLine::extra_through)
    }

    pub(super) fn row_at(&self, source: usize, column: usize) -> usize {
        let index = self.lines.partition_point(|line| line.source < source);
        if let Some(line) = self.lines.get(index).filter(|line| line.source == source) {
            return line.first_row + line.rows.row_containing(column);
        }
        source + self.prior(index).map_or(0, WrappedLine::extra_through)
    }

    /// An unwrapped line has no explicit column range. The caller can use
    /// its existing whole-line path without consulting the index again.
    pub(super) fn source_at(&self, row: usize) -> (usize, Option<Range<usize>>) {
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
    Measured(Vec<Block>),
}

struct Block {
    before: usize,
    starts: u64,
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
        let mut blocks = Vec::with_capacity(len.div_ceil(64));
        let mut cells = 0;
        let mut zero_run = 0;
        let mut before = 0;
        for (column, ch) in slice.chars().take(len).enumerate() {
            if column.is_multiple_of(64) {
                if cancelled.load(Ordering::Relaxed) {
                    return None;
                }
                blocks.push(Block { before, starts: 0 });
            }
            let next = advance(cells, ch);
            zero_run = if next == cells { zero_run + 1 } else { 0 };
            if (next != cells && cells != 0 && next > width) || zero_run > MAX_ZERO_WIDTH_RUN {
                blocks[column / 64].starts |= 1 << (column % 64);
                before += 1;
                cells = advance(0, ch);
                zero_run = usize::from(cells == 0);
            } else {
                cells = next;
            }
        }
        Some(Self {
            len,
            breaks: Breaks::Measured(blocks),
        })
    }

    fn count(&self) -> usize {
        match &self.breaks {
            Breaks::Fixed(stride) => self.len.div_ceil(*stride).max(1),
            Breaks::Measured(blocks) => {
                let block = blocks.last().unwrap();
                1 + block.before + block.starts.count_ones() as usize
            }
        }
    }

    fn row_containing(&self, column: usize) -> usize {
        let column = column.min(self.len.saturating_sub(1));
        match &self.breaks {
            Breaks::Fixed(stride) => column / stride,
            Breaks::Measured(blocks) => {
                let block = &blocks[column / 64];
                let mask = u64::MAX >> (63 - column % 64);
                block.before + (block.starts & mask).count_ones() as usize
            }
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
            Breaks::Measured(blocks) => {
                let index = blocks.partition_point(|block| block.before < row) - 1;
                let block = &blocks[index];
                let mut bits = block.starts;
                for _ in block.before + 1..row {
                    bits &= bits - 1;
                }
                index * 64 + bits.trailing_zeros() as usize
            }
        }
    }

    fn columns(&self, row: usize) -> Range<usize> {
        self.cut(row)..self.cut(row + 1)
    }
}

#[derive(Default)]
pub(super) struct Wrap {
    pub(super) enabled: bool,
    ready: Option<(Geometry, WrapMap)>,
    pending: Option<Pending>,
}

impl Wrap {
    fn pending_reveal(&self) -> bool {
        self.pending.as_ref().is_some_and(|job| job.reveal_caret)
    }

    pub(super) fn set_pending_reveal(&mut self, reveal: bool) {
        if let Some(pending) = &mut self.pending {
            pending.reveal_caret = reveal;
        }
    }
}

struct Geometry {
    source: Rope,
    width: usize,
    enabled: bool,
    folds: u64,
}

impl Geometry {
    fn matches(&self, source: &Rope, width: usize, enabled: bool, folds: u64) -> bool {
        self.source.is_instance(source)
            && self.width == width
            && self.enabled == enabled
            && self.folds == folds
    }
}

struct Pending {
    geometry: Geometry,
    reveal_caret: bool,
    cancel: Arc<AtomicBool>,
    _task: Task<()>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

pub(super) struct Row {
    pub(super) line: usize,
    pub(super) columns: Range<usize>,
    pub(super) last: bool,
}

impl Row {
    pub(super) fn offset(&self, buffer: &Buffer) -> usize {
        buffer.rope().line_to_char(self.line) + self.columns.start
    }

    pub(super) fn chars(&self, buffer: &Buffer) -> impl Iterator<Item = char> + Clone {
        buffer
            .rope()
            .chars_at(self.offset(buffer))
            .take(self.columns.len())
    }

    pub(super) fn offset_at_cell(&self, buffer: &Buffer, cell: f32) -> usize {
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

impl Editor {
    /// Reflow just this view. The document and the other splits are untouched.
    pub fn set_soft_wrap(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.wrap.enabled == enabled {
            return;
        }
        let visible = self.layout().visible_lines();
        let reveal = {
            let buffer = self.buffer.borrow();
            let point = buffer.offset_to_point(self.head);
            self.display_row(&buffer, point)
                .is_some_and(|row| visible.contains(&row))
        };
        self.wrap.enabled = enabled;
        self.goal_column = None;
        self.horizontal = super::horizontal::Horizontal::default();
        self.left = 0;
        self.horizontal_remainder = 0.;
        self.invalidate_find_viewport();
        self.sync_wrap(cx);
        if reveal {
            self.reveal_caret();
        }
        self.sync_horizontal(cx);
        cx.notify();
    }

    /// Whether this view wraps text at the viewport edge.
    pub fn soft_wrap(&self) -> bool {
        self.wrap.enabled
    }

    /// The actual first source column, excluding any queued scroll request.
    pub fn horizontal_column(&self) -> usize {
        self.left
    }

    /// Whether this view has geometry for the current text and viewport.
    pub fn layout_ready(&self) -> bool {
        if !self.wrap.enabled {
            return !self.horizontal.is_indexing();
        }
        self.wrap.pending.is_none()
            && self.wrap.ready.as_ref().is_some_and(|(key, _)| {
                key.matches(
                    self.buffer.borrow().rope(),
                    self.wrap_width(),
                    true,
                    self.folds.generation(),
                )
            })
    }

    fn wrap_width(&self) -> usize {
        let layout =
            crate::layout::Layout::new(self.metrics, self.buffer.borrow().line_count(), 0., 0.);
        ((self.bounds.size.width.as_f32() - layout.text_left()) / self.metrics.cell_width)
            .floor()
            .max(1.) as usize
    }

    pub(super) fn wrap_map(&self, buffer: &Buffer) -> Option<&WrapMap> {
        self.wrap.ready.as_ref().and_then(|(geometry, map)| {
            (geometry.source.is_instance(buffer.rope())
                && geometry.folds == self.folds.generation())
            .then_some(map)
        })
    }

    pub(super) fn row_count(&self, buffer: &Buffer) -> usize {
        let logical = self.folds.count_visible(buffer.line_count());
        self.wrap_map(buffer)
            .map_or(logical, |map| map.row_count(logical))
    }

    pub(super) fn display_row(&self, buffer: &Buffer, point: Point) -> Option<usize> {
        let logical = self.folds.display_line(point.line)?;
        let Some(map) = self.wrap_map(buffer) else {
            return Some(logical);
        };
        Some(map.row_at(logical, point.column))
    }

    pub(super) fn visual_row(&self, buffer: &Buffer, row: usize) -> Row {
        let (logical, columns) = match self.wrap_map(buffer) {
            Some(map) => map.source_at(row),
            None => (row, None),
        };
        let line = if self.folds.has_folds() {
            self.folds.source_line(logical)
        } else {
            logical
        };
        let len = buffer.line_len(line);
        let columns = columns.unwrap_or(0..len);
        let last = columns.end == len;
        Row {
            line,
            columns,
            last,
        }
    }

    pub(super) fn visible_source_lines(
        &self,
        buffer: &Buffer,
        visible: Range<usize>,
    ) -> Vec<Range<usize>> {
        if let Some(map) = self.wrap_map(buffer) {
            if visible.is_empty() {
                return Vec::new();
            }
            let first = map.source_at(visible.start).0;
            let last = map.source_at(visible.end - 1).0;
            return self.folds.visible_source_lines(first..last + 1);
        }
        self.folds.visible_source_lines(visible)
    }

    /// Reflow a local edit before revealing the caret. For a fixed-stride minified line
    /// this reads only the length and the inserted characters.
    pub(super) fn update_wrap_after_edit(
        &mut self,
        old_source: &Rope,
        range: Range<usize>,
        inserted: Range<usize>,
    ) {
        if self.folds.has_folds() {
            return;
        }
        let buffer = self.buffer.borrow();
        let source = buffer.rope();
        let Some((geometry, map)) = self.wrap.ready.as_mut() else {
            return;
        };
        let line = old_source.char_to_line(range.start);
        if !geometry.source.is_instance(old_source)
            || geometry.enabled != self.wrap.enabled
            || geometry.folds != self.folds.generation()
            || source.len_lines() != old_source.len_lines()
            || old_source.char_to_line(range.end) != line
            || source.char_to_line(inserted.start) != line
            || source.char_to_line(inserted.end) != line
        {
            return;
        }
        let row_height = f64::from(self.metrics.line_height);
        let top = (self.scroll_top / row_height).floor() as usize;
        let old_display = top.min(map.row_count(old_source.len_lines()) - 1);
        let (source_line, columns) = map.source_at(old_display);
        let column = columns.map_or(0, |columns| columns.start);
        let anchor = old_source.line_to_char(source_line) + column;
        if !map.update_line(&buffer, line, geometry.width, inserted.clone()) {
            return;
        }
        let mapped = if anchor >= range.end {
            anchor - range.len() + inserted.len()
        } else if anchor > range.start {
            inserted.start
        } else {
            anchor
        };
        let point = buffer.offset_to_point(mapped);
        let row = map.row_at(point.line, point.column);
        self.scroll_top = row as f64 * row_height + self.scroll_top % row_height;
        geometry.source = source.clone();
        self.wrap.pending = None;
    }

    pub(super) fn sync_wrap(&mut self, cx: &mut Context<Self>) {
        let enabled = self.wrap.enabled;
        if !enabled {
            if self.wrap.ready.is_some() {
                let anchor = self.wrap_anchor();
                self.wrap.ready = None;
                self.restore_wrap_anchor(anchor);
                self.invalidate_find_viewport();
            }
            self.wrap.pending = None;
            return;
        }
        let width = self.wrap_width();
        let buffer = self.buffer.borrow();
        let source = buffer.rope();
        let folds = self.folds.generation();
        if self
            .wrap
            .ready
            .as_ref()
            .is_some_and(|(key, _)| key.matches(source, width, enabled, folds))
        {
            self.wrap.pending = None;
            return;
        }
        if self
            .wrap
            .pending
            .as_ref()
            .is_some_and(|work| work.geometry.matches(source, width, enabled, folds))
        {
            return;
        }
        let geometry = Geometry {
            source: source.clone(),
            width,
            enabled,
            folds,
        };
        drop(buffer);
        let source = geometry.source.clone();
        let hidden = self.folds.hidden_ranges();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let work = cx
            .background_executor()
            .spawn(async move { WrapMap::build(&source, width, &hidden, &worker_cancel) });
        let result_key = Geometry {
            source: geometry.source.clone(),
            width,
            enabled,
            folds,
        };
        let task = cx.spawn(async move |entity, cx| {
            let map = work.await;
            let _ = entity.update(cx, |editor, cx| {
                let reveal = editor.wrap.pending_reveal();
                editor.wrap.pending = None;
                if result_key.matches(
                    editor.buffer.borrow().rope(),
                    editor.wrap_width(),
                    editor.wrap.enabled,
                    editor.folds.generation(),
                ) {
                    editor.install_wrap(result_key, map);
                    if reveal {
                        editor.reveal_caret();
                    }
                    cx.notify();
                }
            });
        });
        // A resize can supersede an edit's reflow before it finishes.
        let reveal_caret = self.wrap.pending_reveal();
        self.wrap.pending = Some(Pending {
            geometry,
            reveal_caret,
            cancel,
            _task: task,
        });
    }

    fn install_wrap(&mut self, geometry: Geometry, map: WrapMap) {
        let anchor = self.wrap_anchor();
        self.wrap.ready = Some((geometry, map));
        self.restore_wrap_anchor(anchor);
        self.goal_column = None;
        self.invalidate_find_viewport();
    }

    fn wrap_anchor(&self) -> (Point, f64) {
        let layout = self.layout();
        let buffer = self.buffer.borrow();
        let display = layout.line_at_y(0.);
        let row = self.visual_row(&buffer, display);
        (
            Point::new(row.line, row.columns.start),
            -f64::from(layout.line_y(display)),
        )
    }

    fn restore_wrap_anchor(&mut self, (anchor, offset): (Point, f64)) {
        let buffer = self.buffer.borrow();
        if let Some(row) = self.display_row(&buffer, anchor) {
            self.scroll_top = row as f64 * f64::from(self.metrics.line_height) + offset;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
