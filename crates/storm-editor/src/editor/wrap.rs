use std::ops::Range;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::{Context, Task};
use storm_buffer::{Buffer, Point, Rope};

use super::Editor;

use crate::layout::{MAX_ZERO_WIDTH_RUN, TAB_WIDTH, advance};

/// A minified line can be several megabytes. Its row positions must be
/// available without scanning or allocating in proportion to its length.
pub(super) const LONG_LINE_CHARS: usize = 16 * 1024;

/// Keep patching the prefix counts off the input path when many rows follow an edit.
const MAX_INLINE_PREFIX_UPDATES: usize = 512;
/// A very narrow viewport over a large file can produce millions of ordinary wraps.
const MAX_MEASURED_BREAKS: usize = 128 * 1024;

/// Store only source lines which expand to more than one visual row. The
/// prefix counts make both directions independent of the total file size.
#[derive(Default)]
pub(super) struct WrapMap {
    lines: Vec<WrappedLine>,
    soft_wrap: bool,
    measured_breaks: usize,
}

struct WrappedLine {
    source: usize,
    rows: RowBreaks,
    first_row: usize,
}

impl WrapMap {
    fn build(
        rope: &Rope,
        width: usize,
        soft_wrap: bool,
        hidden: &[Range<usize>],
        cancelled: &AtomicBool,
    ) -> Self {
        Self::build_bounded(rope, width, soft_wrap, hidden, cancelled).unwrap_or_else(|| {
            Self::build_bounded(rope, width, false, hidden, cancelled).unwrap_or_default()
        })
    }

    fn build_bounded(
        rope: &Rope,
        width: usize,
        soft_wrap: bool,
        hidden: &[Range<usize>],
        cancelled: &AtomicBool,
    ) -> Option<Self> {
        let mut lines = Vec::new();
        let mut extra_rows = 0;
        let mut measured_breaks = 0;
        let mut hidden = hidden.iter().peekable();
        let mut skipped = 0;
        for (source, line) in rope.lines().enumerate() {
            if source % 256 == 0 && cancelled.load(Ordering::Relaxed) {
                return Some(Self::default());
            }
            while hidden.next_if(|range| range.end <= source).is_some() {}
            if hidden.peek().is_some_and(|range| range.contains(&source)) {
                skipped += 1;
                continue;
            }
            let source = source - skipped;
            let len = line.len_chars();
            // A character is at most TAB_WIDTH display cells. In large-file
            // mode only pathological lines change geometry.
            if len < LONG_LINE_CHARS && (!soft_wrap || len <= width / TAB_WIDTH) {
                continue;
            }
            let len = len - usize::from(len > 0 && line.char(len - 1) == '\n');
            let len = len - usize::from(len > 0 && line.char(len - 1) == '\r');
            // The fast rejection above includes the terminator. Only content
            // counts toward the long-line cutoff, as in update_line.
            if !soft_wrap && len < LONG_LINE_CHARS {
                continue;
            }
            let rows = RowBreaks::for_line(rope, source + skipped, len, width);
            let extra = rows.count() - 1;
            measured_breaks += rows.measured_count();
            if measured_breaks > MAX_MEASURED_BREAKS {
                return None;
            }
            if extra != 0 {
                lines.push(WrappedLine {
                    source,
                    first_row: source + extra_rows,
                    rows,
                });
                extra_rows += extra;
            }
        }
        Some(Self {
            lines,
            soft_wrap,
            measured_breaks,
        })
    }

    fn update_line(&mut self, buffer: &Buffer, line: usize, width: usize) -> bool {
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
        let rows = (len >= LONG_LINE_CHARS || (self.soft_wrap && len > width / TAB_WIDTH))
            .then(|| RowBreaks::for_line(buffer.rope(), line, len, width))
            .filter(|rows| rows.count() > 1);
        let extra = rows.as_ref().map_or(0, |rows| rows.count() - 1);
        let old_measured = if old_count == 0 {
            0
        } else {
            self.lines[index].rows.measured_count()
        };
        let measured = self.measured_breaks - old_measured
            + rows.as_ref().map_or(0, RowBreaks::measured_count);
        if measured > MAX_MEASURED_BREAKS
            || (extra != old_extra && self.lines.len() - index > MAX_INLINE_PREFIX_UPDATES)
        {
            return false;
        }
        self.measured_breaks = measured;
        let first_row = line + self.prior(index).map_or(0, WrappedLine::extra_through);
        if extra == old_extra {
            if let Some(rows) = rows {
                self.lines[index].rows = rows;
            }
            return true;
        }
        let new_count = usize::from(rows.is_some());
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

    fn long_single_line(buffer: &Buffer, width: usize, soft_wrap: bool) -> Option<Self> {
        if buffer.line_count() != 1 || buffer.line_len(0) < LONG_LINE_CHARS {
            return None;
        }
        let rows = RowBreaks::for_line(buffer.rope(), 0, buffer.line_len(0), width);
        Some(Self {
            lines: vec![WrappedLine {
                source: 0,
                first_row: 0,
                rows,
            }],
            soft_wrap,
            measured_breaks: 0,
        })
    }

    pub(super) fn has_breaks(&self) -> bool {
        !self.lines.is_empty()
    }

    pub(super) fn row_count(&self, source_lines: usize) -> usize {
        source_lines + self.lines.last().map_or(0, WrappedLine::extra_through)
    }

    pub(super) fn row_at(&self, rope: &Rope, source: usize, column: usize) -> usize {
        let index = self.lines.partition_point(|line| line.source < source);
        if let Some(line) = self.lines.get(index).filter(|line| line.source == source) {
            return line.first_row + line.rows.row_containing(rope, column);
        }
        source + self.prior(index).map_or(0, WrappedLine::extra_through)
    }

    /// An unwrapped line has no explicit column range. The caller can use
    /// its existing whole-line path without consulting the index again.
    pub(super) fn source_at(&self, rope: &Rope, row: usize) -> (usize, Option<Range<usize>>) {
        let index = self.lines.partition_point(|line| line.first_row <= row);
        let Some(line) = self.prior(index) else {
            return (row, None);
        };
        let local = row - line.first_row;
        if local < line.rows.count() {
            return (line.source, Some(line.rows.columns(rope, local)));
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

pub(super) struct RowBreaks {
    len: usize,
    breaks: Breaks,
}

enum Breaks {
    Measured(Vec<usize>),
    Fixed {
        line: usize,
        stride: usize,
        count: usize,
    },
}

// Move a fixed cut over the marks on its left-hand base. The inverse lookup
// counts the same marks backwards, including the character at the query.
// Resolve the real source line on the current rope, since edits on previous
// lines can shift offsets without rebuilding this entry.
fn fixed_cut(rope: &Rope, line: usize, column: usize, len: usize) -> usize {
    if column == 0 || column >= len || rope.len_bytes() == rope.len_chars() {
        return column.min(len);
    }
    let marks = rope
        .chars_at(rope.line_to_char(line) + column)
        .take((len - column).min(MAX_ZERO_WIDTH_RUN))
        .take_while(|&ch| advance(0, ch) == 0)
        .count();
    column + marks
}

fn fixed_base(rope: &Rope, line: usize, column: usize) -> usize {
    if column == 0 || rope.len_bytes() == rope.len_chars() {
        return column;
    }
    let marks = rope
        .chars_at(rope.line_to_char(line) + column + 1)
        .reversed()
        .take(column.min(MAX_ZERO_WIDTH_RUN))
        .take_while(|&ch| advance(0, ch) == 0)
        .count();
    column - marks
}

impl RowBreaks {
    fn for_line(rope: &Rope, line: usize, len: usize, width: usize) -> Self {
        let width = width.max(1);
        if len >= LONG_LINE_CHARS {
            // A tab can occupy four cells, and a pathological sequence of
            // combining marks must also fit in the viewport's bounded walk.
            let stride = (width / TAB_WIDTH).clamp(1, MAX_ZERO_WIDTH_RUN);
            return Self {
                len,
                breaks: Breaks::Fixed {
                    line,
                    stride,
                    count: fixed_base(rope, line, len - 1) / stride + 1,
                },
            };
        }

        let mut starts = Vec::new();
        let mut cells = 0;
        let mut zero_run = 0;
        for (column, ch) in rope.line(line).chars().take(len).enumerate() {
            let next = advance(cells, ch);
            if next == cells {
                zero_run += 1;
            } else {
                zero_run = 0;
            }
            if (next != cells && cells != 0 && next > width) || zero_run > MAX_ZERO_WIDTH_RUN {
                starts.push(column);
                cells = advance(0, ch);
                zero_run = usize::from(cells == 0);
            } else {
                cells = next;
            }
        }
        Self {
            len,
            breaks: Breaks::Measured(starts),
        }
    }

    fn measured_count(&self) -> usize {
        match &self.breaks {
            Breaks::Measured(starts) => starts.len(),
            Breaks::Fixed { .. } => 0,
        }
    }

    pub(super) fn count(&self) -> usize {
        match &self.breaks {
            Breaks::Measured(starts) => 1 + starts.len(),
            Breaks::Fixed { count, .. } => *count,
        }
    }

    pub(super) fn row_containing(&self, rope: &Rope, column: usize) -> usize {
        match &self.breaks {
            Breaks::Measured(starts) => starts.partition_point(|start| *start <= column),
            Breaks::Fixed { line, stride, .. } => {
                fixed_base(rope, *line, column.min(self.len - 1)) / stride
            }
        }
    }

    pub(super) fn columns(&self, rope: &Rope, row: usize) -> Range<usize> {
        debug_assert!(row < self.count());
        match &self.breaks {
            Breaks::Measured(starts) => {
                let start = if row == 0 { 0 } else { starts[row - 1] };
                start..starts.get(row).copied().unwrap_or(self.len)
            }
            Breaks::Fixed { line, stride, .. } => {
                let cut = |index| fixed_cut(rope, *line, index * stride, self.len);
                cut(row)..cut(row + 1)
            }
        }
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
        Some(map.row_at(buffer.rope(), logical, point.column))
    }

    pub(super) fn visual_row(&self, buffer: &Buffer, row: usize) -> Row {
        let (logical, columns) = match self.wrap_map(buffer) {
            Some(map) => map.source_at(buffer.rope(), row),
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
            let first = map.source_at(buffer.rope(), visible.start).0;
            let last = map.source_at(buffer.rope(), visible.end - 1).0;
            return self.folds.visible_source_lines(first..last + 1);
        }
        self.folds.visible_source_lines(visible)
    }

    /// Reflow a local edit before revealing the caret. For a fixed-stride minified line
    /// this reads only the length and bounded runs of marks near the queried cuts.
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
        let (source_line, columns) = map.source_at(old_source, old_display);
        let column = columns.map_or(0, |columns| columns.start);
        let anchor = old_source.line_to_char(source_line) + column;
        if !map.update_line(&buffer, line, geometry.width) {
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
        let row = map.row_at(source, point.line, point.column);
        self.scroll_top = row as f64 * row_height + self.scroll_top % row_height;
        geometry.source = source.clone();
        self.wrap.pending = None;
    }

    pub(super) fn sync_wrap(&mut self, cx: &mut Context<Self>) {
        let enabled = self.wrap.enabled;
        if !enabled && self.buffer.borrow().len_chars() < LONG_LINE_CHARS {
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
            || self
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
        let single = WrapMap::long_single_line(&buffer, width, enabled);
        drop(buffer);
        if let Some(map) = single {
            self.wrap.pending = None;
            self.install_wrap(geometry, map);
            return;
        }
        let source = geometry.source.clone();
        let hidden = self.folds.hidden_ranges();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let work = cx
            .background_executor()
            .spawn(async move { WrapMap::build(&source, width, enabled, &hidden, &worker_cancel) });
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
    fn long_line_cutoff_excludes_endings_before_and_after_edits() {
        for ending in ["\n", "\r\n"] {
            for len in [LONG_LINE_CHARS - 1, LONG_LINE_CHARS] {
                let mut buffer = Buffer::new(&format!("{}{ending}", "x".repeat(len)));
                let cancel = AtomicBool::new(false);
                let mut map = WrapMap::build(buffer.rope(), 80, false, &[], &cancel);
                assert_eq!(map.has_breaks(), len == LONG_LINE_CHARS);
                let rows = map.row_count(buffer.line_count());
                buffer.edit(0..1, "y");
                assert!(map.update_line(&buffer, 0, 80));
                assert_eq!(map.row_count(buffer.line_count()), rows);
            }
        }
    }

    #[test]
    fn wrapped_rows_keep_tabs_wide_chars_and_combining_marks_together() {
        let rope = Rope::from_str("a\t界e\u{301}x1\r\n");
        let rows = RowBreaks::for_line(&rope, 0, 7, 4);
        assert_eq!(rows.count(), 3);
        assert_eq!(rows.columns(&rope, 0), 0..2);
        assert_eq!(rows.columns(&rope, 1), 2..6);
        assert_eq!(rows.columns(&rope, 2), 6..7);
        assert_eq!(rows.row_containing(&rope, 2), 1);
        assert_eq!(rows.row_containing(&rope, 7), 2);
    }

    #[test]
    fn a_five_megabyte_line_has_constant_size_row_geometry() {
        let rope = Rope::from_str(&"x".repeat(5 * 1024 * 1024));
        let rows = RowBreaks::for_line(&rope, 0, rope.len_chars(), 120);
        assert!(matches!(rows.breaks, Breaks::Fixed { stride: 30, .. }));
        let last = rows.count() - 1;
        assert_eq!(rows.columns(&rope, last).end, rope.len_chars());
        assert_eq!(
            rows.row_containing(&rope, rope.len_chars() - 1000),
            last - 33
        );
        assert_eq!(rows.row_containing(&rope, rope.len_chars()), last);
    }

    #[test]
    fn visual_rows_map_back_to_buffer_lines_and_wrap_boundaries() {
        let rope = Rope::from_str("short\n123456789\n\n1234567\r\n");
        let map = WrapMap::build(&rope, 5, true, &[], &AtomicBool::new(false));
        assert_eq!(map.row_count(rope.len_lines()), 7);
        assert_eq!(map.source_at(&rope, 1), (1, Some(0..5)));
        assert_eq!(map.source_at(&rope, 2), (1, Some(5..9)));
        assert_eq!(map.source_at(&rope, 3), (2, None));
        assert_eq!(map.source_at(&rope, 5), (3, Some(5..7)));
        assert_eq!(map.source_at(&rope, 6), (4, None));
        assert_eq!(map.row_at(&rope, 1, 4), 1);
        assert_eq!(map.row_at(&rope, 1, 5), 2);
        assert_eq!(map.row_at(&rope, 4, 0), 6);
    }
}
