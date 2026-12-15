//! Keep source columns for rope seeks and display phases for tab stops.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::{Context, Task};
use storm_buffer::{Point, Rope, RopeSlice};

use super::{DocumentEdit, Editor};
use crate::layout::{MAX_ZERO_WIDTH_RUN, TAB_WIDTH, advance, display_column_from, window_start};

const BLOCK: usize = 256;
type Index = BTreeMap<usize, Vec<u8>>;

struct Job {
    lines: Vec<Range<usize>>,
    cancel: Arc<AtomicBool>,
    _task: Task<()>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy)]
enum Target {
    Reveal(Point),
    Scroll(usize),
    Keep(usize),
}

#[derive(Default)]
pub(super) struct Horizontal {
    source: Option<Rope>,
    index: Index,
    job: Option<Job>,
    pending: Option<Target>,
    lines: Vec<Range<usize>>,
    cells: usize,
    pub(super) origins: Arc<BTreeMap<usize, usize>>,
}

impl Horizontal {
    #[cfg(test)]
    pub(super) fn is_indexing(&self) -> bool {
        self.job.is_some()
    }

    pub(super) fn has_index(&self) -> bool {
        !self.index.is_empty()
    }

    pub(super) fn advance_index(&mut self, edit: DocumentEdit) {
        // Checkpoints describe the source characters strictly before a boundary.
        // Syntax columns are bytes, so use the captured character column here.
        let line = edit.syntax.start.row;
        self.index.retain(|&row, blocks| {
            if row == line {
                blocks.truncate(edit.column / BLOCK + 1);
            }
            row <= line || (edit.same_rows && row > edit.syntax.old_end.row)
        });
    }

    pub(super) fn finish_edit(&mut self, rope: &Rope) {
        if self.source.is_some() {
            *self = Self {
                source: Some(rope.clone()),
                pending: self.pending,
                index: std::mem::take(&mut self.index),
                ..Self::default()
            };
        }
    }
}

// A tab resets the phase. Otherwise only the widths since the nearest
// checkpoint matter. No checkpoint and no reset means defer the jump.
fn phase(line: RopeSlice<'_>, at: usize, blocks: Option<&[u8]>) -> Option<usize> {
    let checkpoint = blocks.and_then(|values| values.get(at / BLOCK));
    let count = if checkpoint.is_some() {
        at % BLOCK
    } else {
        at.min(BLOCK)
    };
    let mut width = 0;
    let prefix = line.chars_at(at).reversed().inspect(super::count_row_char);
    for ch in prefix.take(count) {
        if ch == '\t' {
            return Some(width % TAB_WIDTH);
        }
        width += advance(0, ch);
    }
    if at > count {
        width += usize::from(*checkpoint?);
    }
    Some(width % TAB_WIDTH)
}

fn build_index(rope: &Rope, lines: Vec<Range<usize>>, cancel: &AtomicBool) -> Option<Index> {
    let mut index = Index::new();
    for row in lines.into_iter().flatten() {
        let line = rope.line(row);
        if line.len_chars() <= BLOCK {
            continue;
        }
        let mut blocks = vec![0];
        let mut column = 0;
        for (i, ch) in line.chars().enumerate() {
            if i.is_multiple_of(BLOCK) && cancel.load(Ordering::Relaxed) {
                return None;
            }
            column = advance(column, ch);
            if (i + 1).is_multiple_of(BLOCK) {
                blocks.push((column % TAB_WIDTH) as u8);
            }
        }
        index.insert(row, blocks);
    }
    Some(index)
}

/// Track both the width and earliest fitting base for every incoming
/// phase. Prepending a tab maps all four possibilities to the same tail.
/// A mark is admitted only together with its base.
fn suffix_start(
    line: RopeSlice<'_>,
    column: usize,
    cells: usize,
    blocks: Option<&[u8]>,
    limit: usize,
) -> Option<usize> {
    let mut widths = [0; TAB_WIDTH];
    let mut starts = [column; TAB_WIDTH];
    let mut at = column;
    let walk = cells.saturating_mul(MAX_ZERO_WIDTH_RUN + 1);
    let suffix = line.chars_at(column).reversed().take(walk);
    for ch in suffix.inspect(super::count_row_char) {
        at -= 1;
        let width = advance(0, ch);
        if width == 0 {
            if at == 0 {
                starts.fill(0);
            }
            continue;
        }
        if ch == '\t' {
            let tail = widths[0];
            widths = std::array::from_fn(|phase| TAB_WIDTH - phase + tail);
            starts = [starts[0]; TAB_WIDTH];
        } else {
            widths.rotate_left(width % TAB_WIDTH);
            starts.rotate_left(width % TAB_WIDTH);
            for value in &mut widths {
                *value += width;
            }
        }
        if widths.iter().all(|&width| width > cells) {
            break;
        }
        for (start, width) in starts.iter_mut().zip(widths) {
            if width <= cells {
                *start = at;
            }
        }
    }
    // Every possible tab phase allows this scroll. Resolving the exact end
    // would need a prefix index even when the viewport is near column zero.
    if starts.iter().all(|&start| start >= limit) {
        return Some(limit);
    }
    if starts.iter().all(|&start| start == starts[0]) {
        return Some(starts[0]);
    }
    Some(starts[phase(line, at, blocks)?].min(limit))
}

// A tab-free window is independent of the hidden prefix. Bound the probe
// by the same cells and combining-run limit used for clipping.
fn window_phase(
    line: RopeSlice<'_>,
    left: usize,
    cells: usize,
    blocks: Option<&[u8]>,
) -> Option<usize> {
    if left == 0 || left == line.len_chars() {
        return Some(0);
    }
    if let Some(value) = phase(line, left, blocks) {
        return Some(value);
    }
    let mut width = 0;
    let mut marks = 0;
    for ch in super::row_chars(line, left) {
        if width >= cells {
            break;
        }
        if ch == '\t' {
            return None;
        }
        let next = advance(width, ch);
        if next == width {
            marks += 1;
            if marks > MAX_ZERO_WIDTH_RUN {
                break;
            }
        } else {
            marks = 0;
        }
        width = next;
    }
    Some(0)
}

impl Editor {
    fn full_cells(&self) -> usize {
        let layout = self.layout();
        let width = self.bounds.size.width.as_f32() - layout.text_left() - super::CARET_WIDTH;
        (width / self.metrics.cell_width).floor() as usize
    }

    fn revealed_left(&self, point: Point, cells: usize) -> Option<usize> {
        let column = point.column;
        if cells == 0 || (self.left == 0 && column <= cells / TAB_WIDTH) {
            return Some(self.left);
        }
        let buffer = self.buffer.borrow();
        let line = buffer.rope().line(point.line);
        let blocks = self.horizontal.index.get(&point.line).map(Vec::as_slice);
        let left = window_start(line, self.left);
        if column < self.left {
            return suffix_start(line, column, cells / 4, blocks, usize::MAX);
        }
        if column - left <= cells * (MAX_ZERO_WIDTH_RUN + 1) {
            let phase = window_phase(line, left, cells + 1, blocks)?;
            let chars = line.chars_at(left);
            if display_column_from(chars, column - left, cells + 1, phase) <= cells {
                return Some(self.left);
            }
        }
        suffix_start(line, column, cells, blocks, usize::MAX)
    }

    pub(super) fn clamped_left(&self, to: usize) -> Option<usize> {
        let buffer = self.buffer.borrow();
        let cells = self.full_cells();
        let mut max = Some(0usize);
        for display in self.layout().visible_lines() {
            let row = self.folds.source_line(display);
            let len = buffer.line_len(row);
            if len <= cells / TAB_WIDTH {
                continue;
            }
            let line = buffer.rope().line(row);
            let blocks = self.horizontal.index.get(&row).map(Vec::as_slice);
            let start = suffix_start(line, len, cells, blocks, to);
            if start == Some(to) {
                return start;
            }
            max = max.zip(start).map(|(a, b)| a.max(b));
        }
        max
    }

    fn position(&mut self, target: Target) {
        let buffer = self.buffer.borrow();
        let rope = buffer.rope();
        let state = &mut self.horizontal;
        if !matches!(&state.source, Some(old) if old.is_instance(rope)) {
            *state = Horizontal::default();
            state.source = Some(rope.clone());
        }
        self.horizontal.pending = Some(target);
        let left = match target {
            Target::Reveal(point) => self.revealed_left(point, self.full_cells()),
            Target::Scroll(0) => Some(0),
            Target::Scroll(to) => self.clamped_left(to),
            Target::Keep(left) => Some(left),
        };
        let Some(left) = left else { return };
        let layout = self.layout();
        let cells = layout.cells_in(self.bounds.size.width.as_f32());
        let lines = if left == 0 {
            Vec::new()
        } else {
            self.folds.visible_source_lines(layout.visible_lines())
        };
        let state = &mut self.horizontal;
        if self.left != left || state.cells != cells || state.lines != lines {
            let mut origins = BTreeMap::new();
            for row in lines.iter().cloned().flatten() {
                let line = rope.line(row);
                let start = window_start(line, left);
                let blocks = state.index.get(&row).map(Vec::as_slice);
                let Some(value) = window_phase(line, start, cells + 1, blocks) else {
                    // Keep the original intent. A shared edit can move a pending caret.
                    return;
                };
                origins.insert(row, value);
            }
            state.origins = Arc::new(origins);
            state.lines = lines;
            state.cells = cells;
            self.left = left;
        }
        state.pending = None;
        state.job = None;
    }

    pub(super) fn reveal_column(&mut self, point: Point) {
        // Ordinary typing at the left margin needs no retained rope root.
        if self.left == 0 {
            let cells = self.full_cells();
            let fits = || {
                let buffer = self.buffer.borrow();
                let line = buffer.rope().line(point.line);
                display_column_from(line.chars(), point.column, cells + 1, 0) <= cells
            };
            if point.column <= cells / TAB_WIDTH || (point.column <= cells && fits()) {
                self.horizontal.pending = None;
                self.horizontal.job = None;
                return;
            }
        }
        self.position(Target::Reveal(point));
    }

    pub(super) fn sync_horizontal(&mut self, cx: &mut Context<Self>) {
        if let Some(source) = &self.horizontal.source
            && !source.is_instance(self.buffer.borrow().rope())
        {
            self.horizontal = Horizontal::default();
        }
        if self.horizontal.pending.is_none() {
            if self.left == 0 {
                return;
            }
            self.position(Target::Keep(self.left));
        }
        if self.horizontal.pending.is_none() {
            return;
        }
        // Keep showing the last exact window while the jump is pending.
        // On a changed viewport or snapshot only the line start is known.
        let layout = self.layout();
        let mut lines = self.folds.visible_source_lines(layout.visible_lines());
        if self.left != 0
            && (self.horizontal.lines != lines
                || self.horizontal.cells != layout.cells_in(self.bounds.size.width.as_f32()))
        {
            self.left = 0;
            self.horizontal.origins = Arc::default();
        }
        if let Some(Target::Reveal(point)) = self.horizontal.pending
            && !lines.iter().any(|range| range.contains(&point.line))
        {
            lines.push(point.line..point.line + 1);
        }
        if let Some(job) = &self.horizontal.job
            && job.lines == lines
        {
            return;
        }
        self.horizontal.job = None;
        let source = self.buffer.borrow().rope().clone();
        let rope = source.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let rows = lines.clone();
        #[cfg(test)]
        {
            self.horizontal_launches += 1;
        }
        let work = cx
            .background_executor()
            .spawn(async move { build_index(&rope, rows, &flag) });
        let task = cx.spawn(async move |entity, cx| {
            let Some(index) = work.await else { return };
            entity
                .update(cx, |editor, cx| {
                    editor.horizontal.job = None;
                    if editor.buffer.borrow().rope().is_instance(&source) {
                        editor.horizontal.index = index;
                        if let Some(target) = editor.horizontal.pending {
                            editor.position(target);
                        }
                    }
                    editor.sync_horizontal(cx);
                    cx.notify();
                })
                .ok();
        });
        self.horizontal.job = Some(Job {
            lines,
            cancel,
            _task: task,
        });
    }

    pub(super) fn clamp_horizontal(&mut self, cx: &mut Context<Self>) {
        if matches!(self.horizontal.pending, Some(Target::Reveal(_))) {
            // All queued cursor shifts have landed. Retry from the current head.
            self.reveal_caret();
            self.sync_horizontal(cx);
            return;
        }
        // A previous edit may have temporarily moved the window to zero.
        let left = match self.horizontal.pending {
            Some(Target::Scroll(to) | Target::Keep(to)) => to,
            _ => self.left,
        };
        self.horizontal.pending = None;
        if left != 0 {
            self.position(Target::Scroll(left));
        }
        self.sync_horizontal(cx);
    }

    pub(super) fn scroll_horizontal(&mut self, pixels: f32, cx: &mut Context<Self>) {
        if pixels == 0. {
            return;
        }
        self.horizontal_remainder += pixels / self.metrics.cell_width;
        let columns = self.horizontal_remainder.trunc() as isize;
        if columns == 0 {
            return;
        }
        self.horizontal_remainder -= columns as f32;
        let left = match self.horizontal.pending {
            Some(Target::Scroll(to) | Target::Keep(to)) => to,
            _ => self.left,
        };
        self.position(Target::Scroll(left.saturating_add_signed(columns)));
        self.sync_horizontal(cx);
        if left != self.left {
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use storm_buffer::Buffer;

    fn edit(state: &mut Horizontal, buffer: &mut Buffer, range: Range<usize>, text: &str) {
        let syntax = crate::highlight::text_edit(buffer.rope(), range.clone(), text);
        let column = range.start - buffer.rope().line_to_char(syntax.start.row);
        let rows = buffer.line_count();
        let inserted = buffer.edit(range.clone(), text);
        state.advance_index(DocumentEdit {
            start: range.start,
            end: range.end,
            inserted: inserted.len(),
            syntax,
            column,
            same_rows: rows == buffer.line_count(),
        });
        state.finish_edit(buffer.rope());
    }

    #[test]
    fn crlf_edits_discard_changed_and_shifted_rows() {
        let tail = format!("界{}\tY", "x".repeat(BLOCK - 1));
        for (prefix, range, replacement) in [("a\r\n", 2..2, "b"), ("a\rb\n", 2..3, "")] {
            let mut buffer = Buffer::new(&format!("{prefix}{tail}"));
            let row = buffer.line_count() - 1;
            let mut state = Horizontal {
                source: Some(buffer.rope().clone()),
                index: BTreeMap::from([(row, vec![0, 1])]),
                ..Horizontal::default()
            };
            edit(&mut state, &mut buffer, range, replacement);
            assert!(state.index.is_empty());
        }
    }

    #[test]
    fn moving_a_break_invalidates_the_end_row_but_keeps_the_next_phase() {
        let tail = format!("界{}\tY", "x".repeat(BLOCK - 1));
        let mut buffer = Buffer::new(&format!("a\r\n{tail}\r\n{tail}"));
        let mut state = Horizontal {
            source: Some(buffer.rope().clone()),
            index: BTreeMap::from([(1, vec![0, 1]), (2, vec![0, 1])]),
            ..Horizontal::default()
        };
        edit(&mut state, &mut buffer, 1..4, "界\r\nx");
        assert!(!state.index.contains_key(&1));
        let line = buffer.rope().line(2);
        assert_eq!(phase(line, BLOCK, Some(&state.index[&2])), Some(1));
    }

    #[test]
    fn edit_invalidates_later_checkpoints_and_row_origins() {
        let mut buffer = Buffer::new(&"x".repeat(3 * BLOCK));
        let mut state = Horizontal {
            source: Some(buffer.rope().clone()),
            index: BTreeMap::from([(0, vec![0; 4])]),
            origins: Arc::new(BTreeMap::from([(0, 0)])),
            ..Horizontal::default()
        };
        edit(&mut state, &mut buffer, BLOCK..BLOCK + 1, "界");
        assert!(state.origins.is_empty());
        let blocks = &state.index[&0];
        let line = buffer.rope().line(0);
        assert_eq!(phase(line, BLOCK + 1, Some(blocks)), Some(2));
        assert_eq!(phase(line, 2 * BLOCK, Some(blocks)), None);
    }
}
