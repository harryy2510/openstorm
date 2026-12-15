use std::ops::Range;

use gpui_kit::{Context, Task};

use super::{Editor, RowEdit, structure::Location};

struct Fold {
    hidden: Range<usize>,
    hidden_before: usize,
}

#[derive(Default)]
pub(super) struct Folds {
    ranges: Vec<Fold>,
    request: Option<Location>,
    query: Option<Task<()>>,
    generation: u64,
}

impl Folds {
    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    pub(super) fn hidden_ranges(&self) -> Vec<Range<usize>> {
        self.ranges.iter().map(|fold| fold.hidden.clone()).collect()
    }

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
        self.generation = self.generation.wrapping_add(1);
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

    pub(super) fn edit(&mut self, rows: RowEdit) {
        if self.ranges.is_empty() {
            return;
        }
        self.ranges.retain_mut(|fold| {
            // Both anchors and every row between them must survive together.
            if fold.hidden.end < rows.first {
                return true;
            }
            let header = fold.hidden.start - 1;
            if header < rows.first {
                return false;
            }
            let Some(mapped) = rows.map(header) else {
                return false;
            };
            let start = mapped + 1;
            fold.hidden = start..start + fold.hidden.len();
            true
        });
        self.reindex();
    }

    pub(super) fn reset(&mut self) {
        let generation = self.generation.wrapping_add(1);
        *self = Self {
            generation,
            ..Self::default()
        };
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
            self.sync_wrap(cx);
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
                    drop(buffer);
                    editor.prepare_fold_cursors(&hidden);
                    editor.folds.collapse(hidden);
                    editor.sync_wrap(cx);
                    editor.reveal_caret();
                }
                cx.notify();
            });
        }));
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui_kit::{AppContext as _, TestAppContext};
    use storm_buffer::Buffer;

    use super::super::{DocumentChange, Editor};

    #[gpui_kit::test]
    fn queued_crlf_edits_map_both_panes_through_undo_and_redo(cx: &mut TestAppContext) {
        let original = "a\r\nA\nB\nC\nD\nE\nF\nb\rX\nG\nH\nI\n";
        let changed = "a\rx\nA\nB\nC\nD\nE\nF\nb\r\nG\nH\nI\n";
        let reader = cx.new(|cx| Editor::new(Buffer::new(original), None, cx));
        let writer = reader.update(cx, |editor, cx| editor.split(cx));
        for pane in [&reader, &writer] {
            pane.update(cx, |editor, _| {
                // The first closing anchor borders the later edit. Applying
                // the earlier edit first would shift that anchor into it.
                editor.folds.collapse(5..6);
                editor.folds.collapse(10..11);
            });
        }
        let delivered = Rc::new(RefCell::new(Vec::new()));
        let seen = delivered.clone();
        let _subscription = reader.update(cx, |editor, cx| {
            let changes = editor.document_changes.as_ref().unwrap();
            cx.subscribe(changes, move |_, _, event, _| {
                if let DocumentChange::Edit(edit) = event.change {
                    seen.borrow_mut().push(edit.rows);
                }
            })
        });
        writer.update(cx, |editor, cx| {
            let source = editor.buffer().rope().clone();
            let x = original.find('X').unwrap();
            let edits = vec![(2..2, "x".into()), (x..x + 1, String::new())];
            assert!(editor.apply_replacements(&source, edits, cx));
        });
        for group in 1..=3 {
            if group > 1 {
                writer.update(cx, |editor, cx| editor.edit_history(group == 3, cx));
            }
            cx.run_until_parked();
            let undo = group == 2;
            let expected = if undo { original } else { changed };
            let rows = delivered.take();
            assert_eq!(rows.len(), 2);
            // Each group loses a row then gains one. The total alone cannot
            // say what happened to the intervening rows or the two CR seams.
            assert_eq!(rows[0].map(9), Some(8));
            assert_eq!(rows[1].map(8), Some(9));
            assert_eq!(rows[0].map(if undo { 1 } else { 8 }), None);
            assert_eq!(rows[1].map(if undo { 7 } else { 0 }), None);
            for pane in [&reader, &writer] {
                pane.read_with(cx, |editor, _| {
                    let buffer = editor.buffer();
                    let rope = buffer.rope();
                    assert_eq!(rope.to_string(), expected);
                    for marker in ['E', 'H'] {
                        let row = rope.char_to_line(expected.find(marker).unwrap());
                        assert!(editor.folds.begins_after(row - 1));
                        assert_eq!(editor.folds.display_line(row), None);
                        assert!(editor.folds.display_line(row + 1).is_some());
                    }
                });
            }
            reader.read_with(cx, |editor, _| assert_eq!(editor.shared_refreshes, group));
        }
    }
}
