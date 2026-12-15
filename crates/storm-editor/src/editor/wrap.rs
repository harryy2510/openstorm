use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::{Context, Task};
use storm_buffer::{Buffer, Point, Rope};

use super::{DocumentEdit, Editor, Input};
use crate::layout::wrap::{Row, WrapMap};

#[derive(Default)]
pub(super) struct Wrap {
    pub(super) enabled: bool,
    // Keep the mounted Find controls at their natural width in narrow-row tests.
    #[cfg(test)]
    pub(super) test_width: Option<usize>,
    ready: Option<(Geometry, WrapMap)>,
    // Only the event at the head of the shared queue can wait on this map.
    waiting: bool,
    pending: Option<Pending>,
    // Navigation may open a fold before paint schedules the next reflow.
    reveal_caret: bool,
    // Character offset in the latest delivered revision and pixel displacement.
    shared_anchor: Option<(usize, f64)>,
}

impl Wrap {
    pub(super) fn reset_source(&mut self) {
        self.reveal_caret = false;
        self.shared_anchor = None;
        self.ready = None;
    }

    pub(super) fn manual_scroll(&mut self, delta: f64) {
        self.reveal_caret = false;
        if let Some((_, pixels)) = &mut self.shared_anchor {
            *pixels += delta;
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
    cancel: Arc<AtomicBool>,
    _task: Task<()>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn map_anchor(anchor: usize, range: Range<usize>, inserted: usize) -> usize {
    if anchor >= range.end {
        anchor - range.len() + inserted
    } else {
        anchor.min(range.start)
    }
}

impl Editor {
    pub(super) fn request_wrap_reveal(&mut self) {
        self.wrap.shared_anchor = None;
        self.wrap.reveal_caret = self.wrap.enabled && !self.layout_ready();
    }

    pub(super) fn wrap_caret_visible(&self) -> bool {
        let buffer = self.buffer.borrow();
        let layout = self.layout();
        let caret = buffer.offset_to_point(self.head);
        self.display_row(&buffer, caret)
            .is_some_and(|row| layout.scroll_to_reveal(row) == layout.scroll_top)
    }

    /// The new pane has no row map yet, and its width can differ from ours.
    /// Copy the source location before its temporary layout clamps the scroll.
    pub(super) fn split_wrap(&self) -> Wrap {
        if !self.wrap.enabled {
            return Wrap::default();
        }
        let buffer = self.buffer.borrow();
        let anchor = self.wrap.shared_anchor.unwrap_or_else(|| {
            let (point, pixels) = self.wrap_anchor();
            (buffer.point_to_offset(point), pixels)
        });
        let visible = self.wrap_caret_visible();
        Wrap {
            enabled: true,
            shared_anchor: Some(anchor),
            reveal_caret: self.wrap.reveal_caret || (self.layout_ready() && visible),
            ..Wrap::default()
        }
    }

    /// Reflow just this view. The document and the other splits are untouched.
    pub fn set_soft_wrap(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.should_queue_input() {
            self.queue_input(Input::WrapMode(enabled), cx);
            return;
        }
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
        self.clear_vertical_goals();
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
        #[cfg(test)]
        if let Some(width) = self.wrap.test_width {
            return width;
        }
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

    /// The shared rope may already be several edits ahead of this event. Read
    /// the first anchor from the last installed snapshot and advance it through
    /// each delta before the receiving pane changes its fold coordinates.
    pub(super) fn advance_wrap_anchor(&mut self, edit: DocumentEdit) {
        if let Some((geometry, map)) = self.wrap.ready.take()
            && geometry.folds == self.folds.generation()
        {
            let height = f64::from(self.metrics.line_height);
            let top = (self.scroll_top / height).floor() as usize;
            let visible = self.folds.count_visible(geometry.source.len_lines());
            let (logical, columns) = map.source_at(top.min(map.row_count(visible) - 1));
            let line = self.folds.source_line(logical);
            let offset = geometry.source.line_to_char(line) + columns.map_or(0, |cols| cols.start);
            self.wrap.shared_anchor = Some((offset, self.scroll_top % height));
        }
        if let Some((offset, _)) = &mut self.wrap.shared_anchor {
            *offset = map_anchor(*offset, edit.start..edit.end, edit.inserted);
        }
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
        let width = self.wrap_width();
        let buffer = self.buffer.borrow();
        let source = buffer.rope();
        let Some((geometry, map)) = self.wrap.ready.as_mut() else {
            return;
        };
        let line = old_source.char_to_line(range.start);
        if !geometry.source.is_instance(old_source)
            || geometry.width != width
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
        let mapped = map_anchor(anchor, range, inserted.len());
        let point = buffer.offset_to_point(mapped);
        let row = map.row_at(point.line, point.column);
        self.scroll_top = row as f64 * row_height + self.scroll_top % row_height;
        geometry.source = source.clone();
        self.wrap.pending = None;
    }

    pub(super) fn wait_for_wrap(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.wrap.enabled || self.layout_ready() {
            return false;
        }
        self.sync_wrap(cx);
        self.wrap.waiting = !self.layout_ready();
        self.wrap.waiting
    }

    fn resume_wrap_input(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.wrap.waiting) {
            self.drain_input(cx);
        }
    }

    pub(super) fn sync_wrap(&mut self, cx: &mut Context<Self>) {
        let enabled = self.wrap.enabled;
        if !enabled {
            self.wrap.reveal_caret = false;
            self.wrap.shared_anchor = None;
            if self.wrap.ready.is_some() {
                let anchor = self.wrap_anchor();
                self.wrap.ready = None;
                self.restore_wrap_anchor(anchor);
                self.invalidate_find_viewport();
            }
            self.wrap.pending = None;
            self.resume_wrap_input(cx);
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
            self.wrap.reveal_caret = false;
            drop(buffer);
            self.resume_wrap_input(cx);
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
        let cancelled = cancel.clone();
        let task = cx.spawn(async move |entity, cx| {
            let map = work.await;
            let _ = entity.update(cx, |editor, cx| {
                if cancelled.load(Ordering::Relaxed) {
                    return;
                }
                editor.wrap.pending = None;
                if result_key.matches(
                    editor.buffer.borrow().rope(),
                    editor.wrap_width(),
                    editor.wrap.enabled,
                    editor.folds.generation(),
                ) {
                    editor.install_wrap(result_key, map);
                    if editor.wrap.reveal_caret {
                        editor.reveal_caret();
                    }
                    editor.resume_wrap_input(cx);
                    cx.notify();
                } else if editor.wrap.waiting {
                    editor.sync_wrap(cx);
                }
            });
        });
        self.wrap.pending = Some(Pending {
            geometry,
            cancel,
            _task: task,
        });
    }

    fn install_wrap(&mut self, geometry: Geometry, map: WrapMap) {
        let anchor = if let Some((offset, pixels)) = self.wrap.shared_anchor.take() {
            let buffer = self.buffer.borrow();
            let point = buffer.offset_to_point(offset.min(buffer.len_chars()));
            (point, pixels)
        } else {
            self.wrap_anchor()
        };
        self.wrap.ready = Some((geometry, map));
        self.restore_wrap_anchor(anchor);
        self.clear_vertical_goals();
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
            let top = row as f64 * f64::from(self.metrics.line_height) + offset;
            self.scroll_top = self.layout().clamp_scroll(top);
        }
    }
}
