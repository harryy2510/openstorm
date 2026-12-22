use std::ops::Range;

use gpui_kit::Context;
use storm_buffer::{Buffer, Point};

use crate::{
    edit::{self, Change},
    motion::Motion,
};

use super::{Editor, move_offset};

const MAX_CURSORS: usize = 1_024;

#[derive(Clone, Copy)]
pub(super) struct Cursor {
    pub(super) anchor: usize,
    pub(super) head: usize,
    goal: Option<usize>,
}

impl Cursor {
    pub(super) fn range(self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    fn new(anchor: usize, head: usize) -> Self {
        Self {
            anchor,
            head,
            goal: None,
        }
    }

    fn shift(&mut self, start: usize, end: usize, inserted: usize) {
        self.anchor = move_offset(self.anchor, start, end, inserted);
        self.head = move_offset(self.head, start, end, inserted);
        self.goal = None;
    }
}

fn overlaps(left: &Range<usize>, right: &Range<usize>) -> bool {
    left.end > right.start || (left.end == right.start && (left.is_empty() || right.is_empty()))
}

fn normalize(cursors: &mut Vec<(Cursor, bool)>) {
    cursors.sort_by_key(|(cursor, _)| (cursor.range().start, cursor.range().end));
    let mut count = 0;
    for read in 0..cursors.len() {
        let (current, primary) = cursors[read];
        if count > 0 {
            let (last, was_primary) = &mut cursors[count - 1];
            let previous = last.range();
            let next = current.range();
            if overlaps(&previous, &next) {
                let end = previous.end.max(next.end);
                let direction = if primary { current } else { *last };
                *last = if direction.anchor <= direction.head {
                    Cursor::new(previous.start, end)
                } else {
                    Cursor::new(end, previous.start)
                };
                *was_primary |= primary;
                continue;
            }
        }
        cursors[count] = (current, primary);
        count += 1;
    }
    cursors.truncate(count);
}

impl Editor {
    pub(super) fn clear_vertical_goals(&mut self) {
        self.goal_column = None;
        for cursor in &mut self.secondary {
            cursor.goal = None;
        }
    }

    fn all_cursors(&self) -> impl Iterator<Item = (Cursor, bool)> + '_ {
        let primary = Cursor {
            anchor: self.anchor,
            head: self.head,
            goal: self.goal_column,
        };
        std::iter::once((primary, true))
            .chain(self.secondary.iter().copied().map(|cursor| (cursor, false)))
    }

    fn install_cursors(&mut self, mut cursors: Vec<(Cursor, bool)>) {
        normalize(&mut cursors);
        self.secondary.clear();
        for (cursor, primary) in cursors {
            if primary {
                self.anchor = cursor.anchor;
                self.head = cursor.head;
                self.goal_column = cursor.goal;
            } else {
                self.secondary.push(cursor);
            }
        }
        self.cancel_moved_format();
    }

    pub(super) fn prepare_fold_cursors(&mut self, hidden: &Range<usize>) {
        let buffer = self.buffer.borrow();
        let start = buffer.point_to_offset(Point::new(hidden.start, 0));
        let end = buffer.point_to_offset(Point::new(hidden.end, 0));
        // Both endpoints are carets. A selection can also span the entire fold.
        let visible = |range: Range<usize>| range.end < start || range.start >= end;
        self.secondary.retain(|cursor| visible(cursor.range()));
        self.selection_history.clear();
        if visible(self.selection()) {
            return;
        }
        if (start..end).contains(&self.head) {
            let line = hidden.start - 1;
            self.head = buffer.point_to_offset(Point::new(line, buffer.line_len(line)));
        }
        self.anchor = self.head;
        self.goal_column = None;
        // The header may already have a caret or selection. Promote it intact.
        if let Some(index) = self.secondary.iter().position(|cursor| {
            let range = cursor.range();
            (range.start..=range.end).contains(&self.head)
        }) {
            let cursor = self.secondary.remove(index);
            self.anchor = cursor.anchor;
            self.head = cursor.head;
            self.goal_column = cursor.goal;
        }
        self.cancel_moved_format();
    }

    pub(super) fn shift_cursors(&mut self, start: usize, end: usize, inserted: usize) {
        if self.secondary.is_empty() {
            self.head = move_offset(self.head, start, end, inserted);
            self.anchor = move_offset(self.anchor, start, end, inserted);
            return;
        }
        // A deletion in another split can move distinct carets to the same offset.
        let cursors = self
            .all_cursors()
            .map(|(mut cursor, primary)| {
                cursor.shift(start, end, inserted);
                (cursor, primary)
            })
            .collect();
        self.install_cursors(cursors);
    }

    pub(super) fn toggle_caret(&mut self, offset: usize, cx: &mut Context<Self>) {
        let within = |cursor: Cursor| {
            let range = cursor.range();
            (range.start..=range.end).contains(&offset)
        };
        if let Some(index) = self.secondary.iter().copied().position(within) {
            self.secondary.remove(index);
        } else if within(Cursor::new(self.anchor, self.head)) {
            if let Some(cursor) = self.secondary.pop() {
                self.anchor = cursor.anchor;
                self.head = cursor.head;
            }
        } else if self.secondary.len() < MAX_CURSORS - 1 {
            let mut cursors: Vec<_> = self
                .all_cursors()
                .map(|(cursor, _)| (cursor, false))
                .collect();
            cursors.push((Cursor::new(offset, offset), true));
            self.install_cursors(cursors);
        }
        self.cancel_moved_format();
        self.selection_history.clear();
        self.goal_column = None;
        self.reveal_caret();
        cx.notify();
    }

    pub(super) fn carets_on_selected_lines(&mut self, cx: &mut Context<Self>) {
        let buffer = self.buffer.borrow();
        let selection = self.selection();
        if selection.is_empty() {
            return;
        }
        let start = buffer.offset_to_point(selection.start).line;
        let end = buffer.offset_to_point(selection.end);
        let last = end.line - usize::from(end.column == 0 && end.line > start);
        let Some(first_display) = self.folds.display_line(start) else {
            return;
        };
        let mut cursors = Vec::new();
        for display in first_display..self.folds.count_visible(buffer.line_count()) {
            let line = self.folds.source_line(display);
            if line > last || cursors.len() == MAX_CURSORS {
                break;
            }
            let at = buffer.point_to_offset(Point::new(line, buffer.line_len(line)));
            cursors.push((Cursor::new(at, at), false));
        }
        drop(buffer);
        if let Some((_, primary)) = if self.anchor > self.head {
            cursors.first_mut()
        } else {
            cursors.last_mut()
        } {
            *primary = true;
        }
        self.install_cursors(cursors);
        self.selection_history.clear();
        self.reveal_caret();
        cx.notify();
    }

    pub(super) fn move_secondary_cursors(
        &mut self,
        motion: Motion,
        select: bool,
        cx: &mut Context<Self>,
    ) {
        let buffer = self.buffer.borrow();
        let cursors = self
            .all_cursors()
            .map(|(cursor, primary)| {
                let selection = cursor.range();
                let goal = cursor
                    .goal
                    .unwrap_or_else(|| self.vertical_goal(&buffer, cursor.head));
                let head = match motion {
                    Motion::Left if !select && !selection.is_empty() => selection.start,
                    Motion::Right if !select && !selection.is_empty() => selection.end,
                    _ => self.motion_target(cursor.head, goal, motion),
                };
                let anchor = if select { cursor.anchor } else { head };
                let goal = matches!(motion, Motion::Up | Motion::Down).then_some(goal);
                (Cursor { anchor, head, goal }, primary)
            })
            .collect();
        drop(buffer);
        self.install_cursors(cursors);
        self.selection_history.clear();
        for cursor in &self.secondary {
            let line = self.buffer.borrow().offset_to_point(cursor.head).line;
            self.folds.unfold(line, false);
        }
        self.reveal_caret();
        cx.notify();
    }

    pub(super) fn type_at_cursors(&mut self, text: &str, cx: &mut Context<Self>) {
        self.edit_cursors(
            |buffer, cursor| edit::typed(buffer, cursor.anchor, cursor.head, text),
            cx,
        );
    }

    pub(super) fn newline_at_cursors(&mut self, unit: &str, cx: &mut Context<Self>) {
        self.edit_cursors(
            |buffer, cursor| edit::newline(buffer, cursor.anchor, cursor.head, unit),
            cx,
        );
    }

    pub(super) fn delete_at_cursors(
        &mut self,
        step: fn(&Buffer, usize) -> usize,
        cx: &mut Context<Self>,
    ) {
        let buffer = self.buffer.borrow();
        let mut ranges: Vec<_> = self
            .all_cursors()
            .map(|(cursor, primary)| {
                let range = cursor.range();
                let cursor = if range.is_empty() {
                    Cursor::new(cursor.head, step(&buffer, cursor.head))
                } else {
                    cursor
                };
                (cursor, primary)
            })
            .collect();
        drop(buffer);
        normalize(&mut ranges);
        let changes = ranges
            .into_iter()
            .map(|(cursor, primary)| {
                let range = cursor.range();
                (
                    Change {
                        anchor: range.start,
                        head: range.start,
                        range,
                        text: String::new(),
                    },
                    primary,
                )
            })
            .collect();
        self.apply_cursor_changes(changes, cx);
    }

    fn edit_cursors(
        &mut self,
        mut edit: impl FnMut(&Buffer, Cursor) -> Change,
        cx: &mut Context<Self>,
    ) {
        let buffer = self.buffer.borrow();
        let changes = self
            .all_cursors()
            .map(|(cursor, primary)| (edit(&buffer, cursor), primary))
            .collect();
        drop(buffer);
        self.apply_cursor_changes(changes, cx);
    }

    fn apply_cursor_changes(&mut self, mut changes: Vec<(Change, bool)>, cx: &mut Context<Self>) {
        changes.sort_by_key(|(change, _)| (change.range.start, change.range.end));
        self.buffer.borrow_mut().start_group();
        for (change, _) in changes.iter().rev() {
            self.edit_buffer(change.range.clone(), &change.text, cx);
        }
        self.buffer.borrow_mut().end_group();

        let mut removed = 0;
        let mut inserted = 0;
        let cursors = changes
            .into_iter()
            .map(|(change, primary)| {
                let cursor = Cursor::new(
                    change.anchor - removed + inserted,
                    change.head - removed + inserted,
                );
                removed += change.range.len();
                inserted += change.text.chars().count();
                (cursor, primary)
            })
            .collect();
        self.install_cursors(cursors);
        self.after_change(cx);
    }
}
