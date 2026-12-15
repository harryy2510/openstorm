use std::ops::Range;

use gpui_kit::{Context, Task};
use storm_buffer::Point;
use storm_syntax::TextEdit;

use super::{Editor, structure::Location};

struct Fold {
    hidden: Range<usize>,
    hidden_before: usize,
}

#[derive(Default)]
pub(super) struct Folds {
    ranges: Vec<Fold>,
    request: Option<Location>,
    query: Option<Task<()>>,
}

impl Folds {
    pub(super) fn has_folds(&self) -> bool {
        !self.ranges.is_empty()
    }

    pub(super) fn count_visible(&self, source_lines: usize) -> usize {
        let hidden = self
            .ranges
            .last()
            .map_or(0, |fold| fold.hidden_before + fold.hidden.len());
        source_lines.saturating_sub(hidden)
    }

    pub(super) fn display_line(&self, source: usize) -> Option<usize> {
        let next = self
            .ranges
            .partition_point(|fold| fold.hidden.end <= source);
        if self
            .ranges
            .get(next)
            .is_some_and(|fold| fold.hidden.contains(&source))
        {
            return None;
        }
        let hidden = next.checked_sub(1).map_or(0, |index| {
            self.ranges[index].hidden_before + self.ranges[index].hidden.len()
        });
        Some(source - hidden)
    }

    pub(super) fn source_line(&self, display: usize) -> usize {
        let next = self
            .ranges
            .partition_point(|fold| fold.hidden.start - fold.hidden_before <= display);
        next.checked_sub(1).map_or(display, |index| {
            let fold = &self.ranges[index];
            display + fold.hidden_before + fold.hidden.len()
        })
    }

    pub(super) fn source_range(&self, display: Range<usize>) -> Range<usize> {
        let start = self.source_line(display.start);
        let end = if display.is_empty() {
            start
        } else {
            self.source_line(display.end - 1) + 1
        };
        start..end
    }

    pub(super) fn visible_source_lines(&self, display: Range<usize>) -> Vec<Range<usize>> {
        let source = self.source_range(display);
        let mut lines = Vec::new();
        let mut start = source.start;
        let first = self
            .ranges
            .partition_point(|fold| fold.hidden.end <= source.start);
        for fold in &self.ranges[first..] {
            if fold.hidden.start >= source.end {
                break;
            }
            lines.push(start..fold.hidden.start);
            start = fold.hidden.end;
        }
        lines.push(start..source.end);
        lines
    }

    pub(super) fn begins_after(&self, line: usize) -> bool {
        self.ranges
            .binary_search_by_key(&(line + 1), |fold| fold.hidden.start)
            .is_ok()
    }

    fn reindex(&mut self) {
        let mut hidden_before = 0;
        for fold in &mut self.ranges {
            fold.hidden_before = hidden_before;
            hidden_before += fold.hidden.len();
        }
    }

    fn collapse(&mut self, hidden: Range<usize>) {
        let first = self
            .ranges
            .partition_point(|fold| fold.hidden.end <= hidden.start);
        let last = self
            .ranges
            .partition_point(|fold| fold.hidden.start < hidden.end);
        self.ranges.splice(
            first..last,
            [Fold {
                hidden,
                hidden_before: 0,
            }],
        );
        self.reindex();
    }

    pub(super) fn unfold(&mut self, at: usize, include_anchors: bool) -> bool {
        let next = self.ranges.partition_point(|fold| fold.hidden.end <= at);
        let index = if include_anchors
            && next > 0
            && self.ranges[next - 1].hidden.end == at
            && !self.begins_after(at)
        {
            next - 1
        } else {
            next
        };
        let Some(fold) = self.ranges.get(index) else {
            return false;
        };
        let matches = fold.hidden.contains(&at)
            || (include_anchors && (at + 1 == fold.hidden.start || at == fold.hidden.end));
        if matches {
            self.ranges.remove(index);
            self.reindex();
        }
        matches
    }

    pub(super) fn edit(&mut self, edit: TextEdit) {
        if self.ranges.is_empty() {
            return;
        }
        let from = edit.start.row;
        let to = edit.old_end.row;
        let new = edit.new_end.row;
        self.ranges.retain_mut(|fold| {
            if from > fold.hidden.end {
                return true;
            }
            if to < fold.hidden.start - 1 {
                fold.hidden = (fold.hidden.start - to + new)..(fold.hidden.end - to + new);
                return true;
            }
            false
        });
        self.reindex();
    }

    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }
}

impl Editor {
    pub(super) fn fold_scope(&mut self, cx: &mut Context<Self>) {
        self.folds.request = Some(Location {
            source: self.buffer.borrow().rope().clone(),
            caret: self.head,
        });
        self.sync_fold(cx);
    }

    pub(super) fn unfold_scope(&mut self, cx: &mut Context<Self>) {
        self.folds.request = None;
        self.folds.query = None;
        let line = self.buffer.borrow().offset_to_point(self.head).line;
        if self.folds.unfold(line, true) {
            self.reveal_caret();
            cx.notify();
        }
    }

    pub(super) fn sync_fold(&mut self, cx: &mut Context<Self>) {
        if self.folds.query.is_some() {
            return;
        }
        let Some(location) = &self.folds.request else {
            return;
        };
        if !location.is_current(self.buffer.borrow().rope(), self.head) {
            self.folds.request = None;
            return;
        }
        let Some(tree) = self
            .highlighter
            .as_ref()
            .and_then(|highlighter| highlighter.structure())
        else {
            return;
        };
        let location = self.folds.request.take().expect("a fold was requested");
        let work = cx.background_executor().spawn(async move {
            let hidden = tree.fold_region(location.source.char_to_byte(location.caret));
            (location, hidden)
        });
        self.folds.query = Some(cx.spawn(async move |entity, cx| {
            let (location, hidden) = work.await;
            let _ = entity.update(cx, |editor, cx| {
                editor.folds.query = None;
                let buffer = editor.buffer.borrow();
                if let Some(hidden) = hidden.filter(|_| {
                    editor.folds.request.is_none()
                        && location.is_current(buffer.rope(), editor.head)
                }) {
                    let line = buffer.offset_to_point(editor.head).line;
                    let caret = hidden.contains(&line).then(|| {
                        let anchor = hidden.start - 1;
                        buffer.point_to_offset(Point::new(anchor, buffer.line_len(anchor)))
                    });
                    drop(buffer);
                    editor.folds.collapse(hidden);
                    if let Some(caret) = caret {
                        editor.select_to(caret, false, cx);
                    } else {
                        editor.reveal_caret();
                    }
                }
                cx.notify();
            });
        }));
    }
}
