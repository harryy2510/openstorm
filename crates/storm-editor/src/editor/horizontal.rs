//! Keep source columns for rope seeks and display phases for tab stops.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::{Context, Task};
use storm_buffer::{Point, Rope, RopeSlice};

use super::{DocumentEdit, Editor};
use crate::layout::{MAX_ZERO_WIDTH_RUN, TAB_WIDTH, advance, display_column_from, window_start};

const BLOCK: usize = 128;
type Index = BTreeMap<usize, Blocks>;

// A run without tabs adds a width. A tab absorbs the incoming phase.
#[derive(Clone, Copy, Default)]
struct Phase {
    width: usize,
    reset: bool,
}

impl Phase {
    fn then(self, next: Self) -> Self {
        if next.reset {
            return next;
        }
        Self {
            width: (self.width + next.width) % TAB_WIDTH,
            reset: self.reset,
        }
    }
}

#[derive(Default)]
struct Blocks {
    limit: usize,
    phases: Vec<u8>,
    // Last tab in each block containing one, in original coordinates.
    tabs: Vec<usize>,
    root: Run,
}

// An AVL tree over the current text. Untouched runs share the worker's flat
// checkpoints, so a new index needs just one leaf even for a 100 MiB line.
#[derive(Default)]
struct Run {
    len: usize,
    height: usize,
    phase: Option<Phase>,
    original: Option<usize>,
    children: Option<Box<[Run; 2]>>,
}

impl Run {
    fn changed(len: usize) -> Self {
        if len > BLOCK {
            let mid = len / 2;
            return Self::pair(Self::changed(mid), Self::changed(len - mid));
        }
        Self {
            len,
            ..Self::default()
        }
    }

    fn pair(left: Self, right: Self) -> Self {
        Self {
            len: left.len + right.len,
            height: left.height.max(right.height) + 1,
            phase: left.phase.zip(right.phase).map(|(a, b)| a.then(b)),
            original: None,
            children: Some(Box::new([left, right])),
        }
    }

    // Descend the taller spine and rotate if the joined child grew by one.
    fn join(left: Self, right: Self) -> Self {
        if left.len == 0 {
            return right;
        }
        if right.len == 0 {
            return left;
        }
        if left.height > right.height + 1 {
            let [a, b] = *left.children.unwrap();
            let tail = Self::join(b, right);
            if tail.height <= a.height + 1 {
                return Self::pair(a, tail);
            }
            let [b, c] = *tail.children.unwrap();
            if b.height > c.height {
                let [x, y] = *b.children.unwrap();
                return Self::pair(Self::pair(a, x), Self::pair(y, c));
            }
            return Self::pair(Self::pair(a, b), c);
        }
        if right.height > left.height + 1 {
            let [b, c] = *right.children.unwrap();
            let head = Self::join(left, b);
            if head.height <= c.height + 1 {
                return Self::pair(head, c);
            }
            let [a, b] = *head.children.unwrap();
            if b.height > a.height {
                let [x, y] = *b.children.unwrap();
                return Self::pair(Self::pair(a, x), Self::pair(y, c));
            }
            return Self::pair(a, Self::pair(b, c));
        }
        Self::pair(left, right)
    }

    // Apply coordinates in event order, even when only the final rope exists.
    fn edit(self, index: &Blocks, at: usize, remove: usize, insert: usize) -> Self {
        if remove == self.len {
            return Self::changed(insert);
        }
        if let Some(children) = self.children {
            let [left, right] = *children;
            if at > left.len || (at == left.len && remove != 0) {
                let start = at - left.len;
                return Self::join(left, right.edit(index, start, remove, insert));
            }
            let count = remove.min(left.len - at);
            let left = left.edit(index, at, count, insert);
            let right = if remove > count {
                right.edit(index, 0, remove - count, 0)
            } else {
                right
            };
            return Self::join(left, right);
        }
        let Some(start) = self.original else {
            return Self::changed(self.len - remove + insert);
        };
        let before = at / BLOCK * BLOCK;
        let after = (at + remove).next_multiple_of(BLOCK);
        let left = index.original(start, before);
        let middle = Self::changed(after - before - remove + insert);
        let right = index.original(start + after, self.len - after);
        Self::join(Self::join(left, middle), right)
    }

    fn finish(&mut self, line: RopeSlice<'_>, at: usize) -> Phase {
        if let Some(known) = self.phase {
            return known;
        }
        let value = if let Some(children) = &mut self.children {
            let [left, right] = children.as_mut();
            let first = left.finish(line, at);
            first.then(right.finish(line, at + left.len))
        } else {
            let mut phase = Phase::default();
            for ch in super::row_chars(line, at).take(self.len) {
                phase.reset |= ch == '\t';
                phase.width = advance(phase.width, ch);
            }
            phase.width %= TAB_WIDTH;
            phase
        };
        self.phase = Some(value);
        value
    }
}

impl Blocks {
    fn summary(&self, start: usize, len: usize) -> Phase {
        let end = start + len;
        let next = self.tabs.partition_point(|&tab| tab < start);
        let reset = self.tabs.get(next).is_some_and(|&tab| tab < end);
        let before = usize::from(self.phases[start / BLOCK]);
        let after = usize::from(self.phases[end / BLOCK]);
        let base = if reset { 0 } else { before };
        Phase {
            width: (TAB_WIDTH + after - base) % TAB_WIDTH,
            reset,
        }
    }

    fn original(&self, start: usize, len: usize) -> Run {
        Run {
            len,
            phase: Some(self.summary(start, len)),
            original: Some(start),
            ..Run::default()
        }
    }

    fn edit(&mut self, edit: DocumentEdit) {
        let at = edit.column;
        if at >= self.root.len {
            return;
        }
        let root = std::mem::take(&mut self.root);
        let remaining = root.len - at;
        let removed = edit.end - edit.start;
        if edit.rows.same_count()
            && edit.syntax.start.row == edit.syntax.old_end.row
            && edit.syntax.start.row == edit.syntax.new_end.row
            && edit.inserted <= BLOCK
        {
            self.root = root.edit(self, at, removed.min(remaining), edit.inserted);
        } else {
            self.root = root.edit(self, at, remaining, 0);
            self.limit = at;
        }
    }

    fn finish(&mut self, rope: &Rope, row: usize) {
        if self.root.phase.is_some() && self.root.len + BLOCK > self.limit {
            return;
        }
        let line = rope.line(row);
        // Refill only the newly exposed edge of a stationary viewport.
        if self.root.len + BLOCK <= self.limit.min(line.len_chars()) {
            let root = std::mem::take(&mut self.root);
            self.root = Run::join(root, Run::changed(BLOCK));
        }
        self.root.finish(line, 0);
    }

    fn checkpoint(&self, at: usize) -> Option<(usize, usize)> {
        if at >= self.root.len + BLOCK {
            return None;
        }
        let mut run = &self.root;
        let mut start = 0;
        let mut prefix = Phase::default();
        while let Some(children) = &run.children {
            let [left, right] = children.as_ref();
            if at < start + left.len {
                run = left;
            } else {
                start += left.len;
                prefix = prefix.then(left.phase?);
                run = right;
            }
        }
        if at >= start + run.len {
            prefix = prefix.then(run.phase?);
            start += run.len;
        } else if let Some(origin) = run.original {
            let count = (at - start) / BLOCK * BLOCK;
            prefix = prefix.then(self.summary(origin, count));
            start += count;
        }
        Some((start, prefix.width))
    }
}

struct Job {
    lines: Vec<Range<usize>>,
    limit: usize,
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
    pub(super) fn is_indexing(&self) -> bool {
        self.job.is_some()
    }

    pub(super) fn has_index(&self) -> bool {
        !self.index.is_empty()
    }

    pub(super) fn advance_index(&mut self, edit: DocumentEdit) {
        let remap = |row, blocks: &mut Blocks| {
            if let Some(mapped) = edit.rows.map(row) {
                return Some(mapped);
            }
            if row == edit.syntax.start.row && edit.rows.keeps_prefix(row) {
                blocks.edit(edit);
                return Some(row);
            }
            None
        };
        if edit.rows.same_count() {
            // No rekeying or allocation on ordinary keystrokes.
            let keep = |&row: &usize, blocks: &mut Blocks| remap(row, blocks).is_some();
            self.index.retain(keep);
        } else {
            // Read only old keys. A shift may land on another old row.
            for (row, mut blocks) in std::mem::take(&mut self.index) {
                if let Some(mapped) = remap(row, &mut blocks) {
                    self.index.insert(mapped, blocks);
                }
            }
        }
    }

    pub(super) fn finish_edit(&mut self, rope: &Rope) {
        if self.source.is_some() {
            for (&row, blocks) in &mut self.index {
                blocks.finish(rope, row);
            }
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
fn phase(line: RopeSlice<'_>, at: usize, blocks: Option<&Blocks>) -> Option<usize> {
    let checkpoint = blocks.and_then(|values| values.checkpoint(at));
    let count = checkpoint.map_or(at.min(BLOCK), |(start, _)| at - start);
    let mut width = 0;
    let prefix = line.chars_at(at).reversed().inspect(super::count_row_char);
    for ch in prefix.take(count) {
        if ch == '\t' {
            return Some(width % TAB_WIDTH);
        }
        width += advance(0, ch);
    }
    if at > count {
        width += checkpoint?.1;
    }
    Some(width % TAB_WIDTH)
}

fn build_index(
    rope: &Rope,
    lines: Vec<Range<usize>>,
    limit: usize,
    cancel: &AtomicBool,
) -> Option<Index> {
    let mut index = Index::new();
    for row in lines.into_iter().flatten() {
        let line = rope.line(row);
        if line.len_chars() <= BLOCK {
            continue;
        }
        let mut blocks = Blocks {
            limit: limit.min(line.len_chars()),
            phases: vec![0],
            ..Blocks::default()
        };
        let mut column = 0;
        let mut tab = None;
        for (i, ch) in line.chars().take(limit).enumerate() {
            if i.is_multiple_of(BLOCK) && cancel.load(Ordering::Relaxed) {
                return None;
            }
            column = advance(column, ch);
            if ch == '\t' {
                tab = Some(i);
            }
            if (i + 1).is_multiple_of(BLOCK) {
                blocks.phases.push((column % TAB_WIDTH) as u8);
                if let Some(at) = tab.take() {
                    blocks.tabs.push(at);
                }
            }
        }
        let len = (blocks.phases.len() - 1) * BLOCK;
        blocks.root = blocks.original(0, len);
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
    blocks: Option<&Blocks>,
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
    blocks: Option<&Blocks>,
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
        let blocks = self.horizontal.index.get(&point.line);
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
            let blocks = self.horizontal.index.get(&row);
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
                let blocks = state.index.get(&row);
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
        if self.wrap.enabled {
            return;
        }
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
        if self.wrap.enabled {
            return;
        }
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
        let Some(target) = self.horizontal.pending else {
            return;
        };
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
        if let Target::Reveal(point) = target
            && !lines.iter().any(|range| range.contains(&point.line))
        {
            lines.push(point.line..point.line + 1);
        }
        let limit = match target {
            Target::Reveal(point) => point.column.max(self.left),
            Target::Scroll(to) | Target::Keep(to) => to,
        };
        if let Some(job) = &self.horizontal.job
            && job.lines == lines
            && job.limit >= limit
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
            .spawn(async move { build_index(&rope, rows, limit, &flag) });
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
            limit,
            cancel,
            _task: task,
        });
    }

    pub(super) fn scroll_viewport(&mut self, cx: &mut Context<Self>) {
        if matches!(self.horizontal.pending, Some(Target::Reveal(_))) {
            self.horizontal.pending = None;
            self.horizontal.job = None;
        }
        self.clamp_horizontal(cx);
    }

    pub(super) fn clamp_horizontal(&mut self, cx: &mut Context<Self>) {
        if self.wrap.enabled {
            return;
        }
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

    /// Scroll the unwrapped viewport by a signed pixel delta.
    pub fn scroll_horizontal(&mut self, pixels: f32, cx: &mut Context<Self>) {
        if self.wrap.enabled || pixels == 0. {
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

    fn blocks(phases: Vec<u8>) -> Blocks {
        let len = (phases.len() - 1) * BLOCK;
        let mut blocks = Blocks {
            phases,
            ..Blocks::default()
        };
        blocks.root = blocks.original(0, len);
        blocks
    }

    fn queue(state: &mut Horizontal, buffer: &mut Buffer, range: Range<usize>, text: &str) {
        let syntax = crate::highlight::text_edit(buffer.rope(), range.clone(), text);
        let column = range.start - buffer.rope().line_to_char(syntax.start.row);
        let rows = buffer.line_count();
        let inserted = buffer.edit(range.clone(), text);
        let rope = buffer.rope();
        let edit = DocumentEdit::new(range, inserted.len(), syntax, rows, column, rope);
        state.advance_index(edit);
    }

    fn edit(state: &mut Horizontal, buffer: &mut Buffer, range: Range<usize>, text: &str) {
        queue(state, buffer, range, text);
        state.finish_edit(buffer.rope());
    }

    #[test]
    fn shifted_checkpoints_stop_adjusting_after_the_next_tab() {
        let text = format!("{}\t{}", "x".repeat(2 * BLOCK), "x".repeat(4 * BLOCK));
        let mut buffer = Buffer::new(&text);
        let rows = std::iter::once(0..1).collect();
        let cancel = AtomicBool::new(false);
        let index = build_index(buffer.rope(), rows, 4 * BLOCK, &cancel).unwrap();
        assert_eq!(index[&0].phases.len(), 5);
        let mut state = Horizontal {
            source: Some(buffer.rope().clone()),
            index,
            ..Horizontal::default()
        };
        for (at, key, expected) in [(12, "界", 2), (13, "\t", 0), (14, "a", 1)] {
            edit(&mut state, &mut buffer, at..at, key);
            let line = buffer.rope().line(0);
            let shift = line.len_chars() - text.len();
            let blocks = Some(&state.index[&0]);
            assert_eq!(phase(line, BLOCK + shift, blocks), Some(expected));
            assert_eq!(phase(line, 4 * BLOCK + shift, blocks), Some(3));
        }
    }

    #[test]
    fn adjacent_deletes_and_queued_typing_repair_tab_phases() {
        let prefix = "x".repeat(BLOCK - 2);
        let tail = "x".repeat(3 * BLOCK);
        let mut buffer = Buffer::new(&format!("{prefix}界\u{301}\t{tail}\t{tail}"));
        let rows = std::iter::once(0..1).collect();
        let cancel = AtomicBool::new(false);
        let index = build_index(buffer.rope(), rows, 6 * BLOCK, &cancel).unwrap();
        let mut state = Horizontal {
            source: Some(buffer.rope().clone()),
            index,
            ..Horizontal::default()
        };
        let check = |state: &Horizontal, buffer: &Buffer| {
            let line = buffer.rope().line(0);
            let blocks = &state.index[&0];
            assert_eq!(blocks.phases.len(), 7);
            for at in [BLOCK, 2 * BLOCK - 3, 3 * BLOCK, 5 * BLOCK] {
                let expected = line.chars().take(at).fold(0, advance) % TAB_WIDTH;
                assert_eq!(phase(line, at, Some(blocks)), Some(expected));
            }
        };
        // Remove the tab, the combining mark and its wide base in turn.
        for at in (BLOCK - 2..=BLOCK).rev() {
            edit(&mut state, &mut buffer, at..at + 1, "");
            check(&state, &buffer);
        }
        let at = BLOCK - 2;
        queue(&mut state, &mut buffer, at..at, "界\t");
        queue(&mut state, &mut buffer, at + 1..at + 2, "");
        queue(&mut state, &mut buffer, at + 1..at + 2, "");
        state.finish_edit(buffer.rope());
        check(&state, &buffer);
    }

    #[test]
    fn disjoint_edits_compose_resets_and_keep_the_tree_balanced() {
        fn check(run: &Run) {
            if let Some(children) = &run.children {
                let [left, right] = children.as_ref();
                assert_eq!(run.len, left.len + right.len);
                assert_eq!(run.height, left.height.max(right.height) + 1);
                assert!(left.height.abs_diff(right.height) <= 1);
                check(left);
                check(right);
            } else {
                assert_eq!(run.height, 0);
                assert!(run.original.is_some() || run.len <= BLOCK);
            }
        }

        let unit = format!("{}\t界", "x".repeat(BLOCK - 2));
        let mut buffer = Buffer::new(&unit.repeat(65));
        let rows = std::iter::once(0..1).collect();
        let cancel = AtomicBool::new(false);
        let index = build_index(buffer.rope(), rows, 64 * BLOCK, &cancel).unwrap();
        let mut state = Horizontal {
            source: Some(buffer.rope().clone()),
            index,
            ..Horizontal::default()
        };
        for i in 1..32 {
            let end = (64 - i) * BLOCK - 2;
            queue(&mut state, &mut buffer, end..end + 1, "");
            let start = i * BLOCK + 3;
            let key = ["界", "\t"][i % 2];
            queue(&mut state, &mut buffer, start..start, key);
            state.finish_edit(buffer.rope());
            let blocks = &state.index[&0];
            check(&blocks.root);
            let line = buffer.rope().line(0);
            let mut width = 0;
            for (at, ch) in line.chars().take(64 * BLOCK).enumerate() {
                if at.is_multiple_of(53) {
                    let actual = phase(line, at, Some(blocks));
                    assert_eq!(actual, Some(width % TAB_WIDTH));
                }
                width = advance(width, ch);
            }
        }
    }

    #[test]
    fn forward_deletes_extend_the_last_partial_block_without_a_prefix_scan() {
        let left = 8 * BLOCK - 1;
        let text = format!("{}界\t{}", "x".repeat(left + 1), "x".repeat(6 * BLOCK));
        let mut buffer = Buffer::new(&text);
        let rows = std::iter::once(0..1).collect();
        let cancel = AtomicBool::new(false);
        let index = build_index(buffer.rope(), rows, left, &cancel).unwrap();
        let mut state = Horizontal {
            source: Some(buffer.rope().clone()),
            index,
            ..Horizontal::default()
        };
        for _ in 0..=4 * BLOCK {
            super::super::ROW_VISITS.set(0);
            edit(&mut state, &mut buffer, 12..13, "");
            let line = buffer.rope().line(0);
            let expected = line.chars().take(left).fold(0, advance) % TAB_WIDTH;
            assert_eq!(phase(line, left, state.index.get(&0)), Some(expected));
            assert!(super::super::ROW_VISITS.get() <= 3 * BLOCK);
        }
    }

    #[test]
    fn crlf_edits_discard_changed_and_move_shifted_rows() {
        let tail = format!("界{}\tY", "x".repeat(BLOCK - 1));
        for (prefix, range, replacement) in [("a\r\n", 2..2, "b"), ("a\rb\n", 2..3, "")] {
            let mut buffer = Buffer::new(&format!("{prefix}{tail}"));
            let row = buffer.line_count() - 1;
            let mut state = Horizontal {
                source: Some(buffer.rope().clone()),
                index: BTreeMap::from([(row, blocks(vec![0, 1]))]),
                ..Horizontal::default()
            };
            edit(&mut state, &mut buffer, range, replacement);
            let shifted = buffer.line_count() - 1;
            assert_ne!(shifted, row);
            let blocks = state.index.remove(&shifted).unwrap();
            assert!(state.index.is_empty());
            let line = buffer.rope().line(shifted);
            assert_eq!(phase(line, BLOCK, Some(&blocks)), Some(1));
        }
    }

    #[test]
    fn whole_row_deletion_and_insertion_move_checkpoints_without_collisions() {
        let first = format!("{}\n", "x".repeat(BLOCK));
        let tail = format!("界{}\tY", "x".repeat(BLOCK - 1));
        let mut buffer = Buffer::new(&format!("{first}{tail}"));
        let mut state = Horizontal {
            source: Some(buffer.rope().clone()),
            index: BTreeMap::from([(0, blocks(vec![0, 0])), (1, blocks(vec![0, 1]))]),
            ..Horizontal::default()
        };
        edit(&mut state, &mut buffer, 0..first.len(), "");
        assert_eq!(state.index.len(), 1);
        assert_eq!(state.index[&0].phases, [0, 1]);
        edit(&mut state, &mut buffer, 0..0, &first);
        assert_eq!(state.index.len(), 1);
        assert_eq!(state.index[&1].phases, [0, 1]);
        let line = buffer.rope().line(1);
        assert_eq!(phase(line, BLOCK, state.index.get(&1)), Some(1));

        // An unindexed suffix must not inherit the deleted row's blocks either.
        state.index.clear();
        state.index.insert(0, blocks(vec![0, 0]));
        edit(&mut state, &mut buffer, 0..first.len(), "");
        assert!(state.index.is_empty());
    }

    #[test]
    fn moving_a_break_invalidates_the_end_row_but_keeps_the_next_phase() {
        let tail = format!("界{}\tY", "x".repeat(BLOCK - 1));
        let mut buffer = Buffer::new(&format!("a\r\n{tail}\r\n{tail}"));
        let mut state = Horizontal {
            source: Some(buffer.rope().clone()),
            index: BTreeMap::from([(1, blocks(vec![0, 1])), (2, blocks(vec![0, 1]))]),
            ..Horizontal::default()
        };
        edit(&mut state, &mut buffer, 1..4, "界\r\nx");
        assert!(!state.index.contains_key(&1));
        let line = buffer.rope().line(2);
        assert_eq!(phase(line, BLOCK, Some(&state.index[&2])), Some(1));
    }

    #[test]
    fn short_replacements_repair_checkpoints_and_large_ones_invalidate_them() {
        let mut buffer = Buffer::new(&"x".repeat(3 * BLOCK));
        let mut state = Horizontal {
            source: Some(buffer.rope().clone()),
            index: BTreeMap::from([(0, blocks(vec![0; 4]))]),
            origins: Arc::new(BTreeMap::from([(0, 0)])),
            ..Horizontal::default()
        };
        edit(&mut state, &mut buffer, BLOCK..BLOCK + 1, "界");
        assert!(state.origins.is_empty());
        let blocks = &state.index[&0];
        let line = buffer.rope().line(0);
        assert_eq!(phase(line, BLOCK + 1, Some(blocks)), Some(2));
        assert_eq!(phase(line, 2 * BLOCK, Some(blocks)), Some(1));
        assert_eq!(phase(line, 3 * BLOCK, Some(blocks)), Some(1));

        let replacement = "x".repeat(BLOCK + 1);
        edit(&mut state, &mut buffer, BLOCK..2 * BLOCK + 1, &replacement);
        let blocks = &state.index[&0];
        let line = buffer.rope().line(0);
        assert_eq!(phase(line, BLOCK, Some(blocks)), Some(0));
        assert_eq!(phase(line, 2 * BLOCK, Some(blocks)), None);
    }
}
