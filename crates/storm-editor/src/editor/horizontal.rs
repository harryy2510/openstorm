//! Unwrapped views keep a source column, so a jump to the end of a
//! minified line needs a rope seek and one screenful of text.

use gpui_kit::Context;
use storm_buffer::{Point, RopeSlice};

use super::Editor;
use crate::layout::{MAX_ZERO_WIDTH_RUN, TAB_WIDTH, advance, display_column, window_start};

/// Count back from the target using the maximum width of each tab. The
/// resulting suffix fits even when the previous tab stop is off screen.
fn suffix_start(line: RopeSlice<'_>, column: usize, cells: usize) -> usize {
    let mut remaining = cells;
    let mut start = column;
    let limit = cells.saturating_mul(MAX_ZERO_WIDTH_RUN + 1);
    for ch in line.chars_at(column).reversed().take(limit) {
        let Some(rest) = remaining.checked_sub(advance(0, ch)) else {
            break;
        };
        start -= 1;
        remaining = rest;
    }
    start
}

impl Editor {
    fn full_cells(&self) -> usize {
        let layout = self.layout();
        let width = self.bounds.size.width.as_f32() - layout.text_left() - super::CARET_WIDTH;
        (width / self.metrics.cell_width).floor() as usize
    }

    pub(super) fn reveal_column(&mut self, point: Point) {
        let cells = self.full_cells();
        if cells == 0 {
            return;
        }
        let column = point.column;
        // A tab is the widest possible character. Skip the walk entirely
        // for typical edits near the left margin.
        if self.left == 0 && column <= cells / TAB_WIDTH {
            return;
        }
        let buffer = self.buffer.borrow();
        let line = buffer.rope().line(point.line);
        let left = window_start(line, self.left);
        if column < self.left {
            self.left = suffix_start(line, column, cells / 4);
        } else if column - left > cells * (MAX_ZERO_WIDTH_RUN + 1)
            || display_column(line.chars_at(left), column - left, cells + 1) > cells
        {
            self.left = suffix_start(line, column, cells);
        }
    }

    pub(super) fn max_left(&self) -> usize {
        let buffer = self.buffer.borrow();
        let cells = self.full_cells();
        self.layout()
            .visible_lines()
            .map(|display| {
                let line = self.folds.source_line(display);
                let len = buffer.line_len(line);
                if len <= cells / TAB_WIDTH {
                    return 0;
                }
                suffix_start(buffer.rope().line(line), len, cells)
            })
            .max()
            .unwrap_or(0)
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
        let left = self.left.saturating_add_signed(columns).min(self.max_left());
        if left != self.left {
            self.left = left;
            cx.notify();
        }
    }
}
