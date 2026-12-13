//! Layout math for the editor: a monospace grid of lines below a scroll
//! offset, with a line-number gutter on the left. Coordinates are pixels
//! relative to the editor's top-left corner.
//!
//! A tab advances to the next multiple of `TAB_WIDTH` cells. Every function
//! that walks a line stops once it is past the visible width, so per-frame
//! cost does not grow with line length.

use std::ops::Range;

use storm_buffer::{Buffer, Point};

/// Fewest digits the gutter makes room for, so it does not jump while a
/// small file grows.
const MIN_GUTTER_DIGITS: usize = 3;

/// Cells between tab stops.
pub const TAB_WIDTH: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub line_height: f32,
    pub cell_width: f32,
}

/// The chars of `line` without its line break.
pub fn line_chars(buffer: &Buffer, line: usize) -> impl Iterator<Item = char> + Clone {
    buffer.rope().line(line).chars().take(buffer.line_len(line))
}

/// The display column after `ch` starts at display column `column`.
fn advance(column: usize, ch: char) -> usize {
    if ch == '\t' {
        (column / TAB_WIDTH + 1) * TAB_WIDTH
    } else {
        column + 1
    }
}

/// The display column of the char column `column`, or the first display
/// column at or past `cap` if the walk reaches it earlier.
pub fn display_column(chars: impl Iterator<Item = char>, column: usize, cap: usize) -> usize {
    let mut display = 0;
    for ch in chars.take(column) {
        if display >= cap {
            break;
        }
        display = advance(display, ch);
    }
    display
}

/// The char column whose left edge is nearest to `cell`, a position in
/// display cells: a click on the right half of a char lands after it.
pub fn char_column(chars: impl Iterator<Item = char>, cell: f32) -> usize {
    let mut display = 0;
    let mut column = 0;
    for ch in chars {
        let next = advance(display, ch);
        if cell < (display + next) as f32 / 2. {
            break;
        }
        display = next;
        column += 1;
    }
    column
}

/// The first `max_cells` display cells of a line, with tabs expanded to
/// spaces so the shaped text lines up with the grid.
pub fn clip_line(chars: impl Iterator<Item = char>, max_cells: usize) -> String {
    let mut text = String::new();
    let mut display = 0;
    for ch in chars {
        if display >= max_cells {
            break;
        }
        let next = advance(display, ch);
        if ch == '\t' {
            text.extend(std::iter::repeat_n(' ', next - display));
        } else {
            text.push(ch);
        }
        display = next;
    }
    text
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub metrics: Metrics,
    pub line_count: usize,
    /// Kept in f64: at millions of lines an f32 offset loses whole pixels.
    pub scroll_top: f64,
    pub viewport_height: f32,
}

impl Layout {
    /// A layout with `scroll_top` clamped to the scrollable range.
    pub fn new(metrics: Metrics, line_count: usize, scroll_top: f64, viewport_height: f32) -> Self {
        let mut layout = Self {
            metrics,
            line_count: line_count.max(1),
            scroll_top: 0.,
            viewport_height,
        };
        layout.scroll_top = layout.clamp_scroll(scroll_top);
        layout
    }

    fn line_height(&self) -> f64 {
        f64::from(self.metrics.line_height)
    }

    /// The last line may scroll up to the top of the viewport, as with
    /// IntelliJ's virtual space at the end of a file.
    pub fn max_scroll_top(&self) -> f64 {
        (self.line_count - 1) as f64 * self.line_height()
    }

    pub fn clamp_scroll(&self, scroll_top: f64) -> f64 {
        scroll_top.clamp(0., self.max_scroll_top())
    }

    /// Line numbers right-aligned with one cell of padding on each side.
    pub fn gutter_width(&self) -> f32 {
        let digits = self.line_count.ilog10() as usize + 1;
        (digits.max(MIN_GUTTER_DIGITS) + 2) as f32 * self.metrics.cell_width
    }

    /// Left edge of column 0.
    pub fn text_left(&self) -> f32 {
        self.gutter_width() + self.metrics.cell_width
    }

    /// Top of `line`, relative to the viewport.
    pub fn line_y(&self, line: usize) -> f32 {
        (line as f64 * self.line_height() - self.scroll_top) as f32
    }

    /// Left edge of display column `column`.
    pub fn column_x(&self, column: usize) -> f32 {
        self.text_left() + column as f32 * self.metrics.cell_width
    }

    /// Display cells that can show text in a viewport `width` wide, plus one
    /// so a partly visible cell is included.
    pub fn cells_in(&self, width: f32) -> usize {
        let cells = ((width - self.text_left()) / self.metrics.cell_width).ceil() + 1.;
        cells.max(0.) as usize
    }

    /// Lines that are at least partly inside the viewport.
    pub fn visible_lines(&self) -> Range<usize> {
        let line_height = self.line_height();
        let first = (self.scroll_top / line_height).floor() as usize;
        let end =
            ((self.scroll_top + f64::from(self.viewport_height)) / line_height).ceil() as usize;
        first.min(self.line_count)..end.min(self.line_count)
    }

    /// The line under `y`, clamped to the first and last line.
    pub fn line_at_y(&self, y: f32) -> usize {
        let line = ((f64::from(y) + self.scroll_top) / self.line_height()).floor();
        (line.max(0.) as usize).min(self.line_count - 1)
    }

    /// The buffer offset a click at (`x`, `y`) puts the caret on.
    pub fn hit_test(&self, buffer: &Buffer, x: f32, y: f32) -> usize {
        let line = self.line_at_y(y);
        let cell = (x - self.text_left()) / self.metrics.cell_width;
        let column = char_column(line_chars(buffer, line), cell);
        buffer.point_to_offset(Point::new(line, column))
    }

    /// Left edge of the caret at char column `column` of a line, with tabs
    /// counted. `max_cells` is the visible width from `cells_in`.
    pub fn caret_x(
        &self,
        line: impl Iterator<Item = char>,
        column: usize,
        max_cells: usize,
    ) -> f32 {
        self.column_x(display_column(line, column, max_cells))
    }

    /// The horizontal extent of the selection on one line, or `None` when it
    /// does not cover any of it. `line` yields the line's chars without its
    /// line break, which start at buffer offset `line_start` and are
    /// `line_len` long. A selection that runs past the line break also
    /// covers one cell for the break, so a multi-line selection looks
    /// continuous. A selection that ends exactly at `line_start` does not
    /// touch this line.
    pub fn selection_span(
        &self,
        line: impl Iterator<Item = char> + Clone,
        line_start: usize,
        line_len: usize,
        selection: &Range<usize>,
        max_cells: usize,
    ) -> Option<Range<f32>> {
        let line_end = line_start + line_len;
        if selection.is_empty() || selection.start > line_end || selection.end <= line_start {
            return None;
        }
        let from = selection.start.max(line_start) - line_start;
        let to = selection.end.min(line_end) - line_start;
        let from_cell = display_column(line.clone(), from, max_cells);
        let mut to_cell = display_column(line, to, max_cells);
        if selection.end > line_end {
            to_cell += 1;
        }
        (to_cell > from_cell).then(|| self.column_x(from_cell)..self.column_x(to_cell))
    }

    /// The smallest scroll change that shows all of `line`.
    pub fn scroll_to_reveal(&self, line: usize) -> f64 {
        let top = line as f64 * self.line_height();
        let bottom = top + self.line_height();
        let viewport = f64::from(self.viewport_height);
        let scroll_top = if top < self.scroll_top {
            top
        } else if bottom > self.scroll_top + viewport {
            bottom - viewport
        } else {
            self.scroll_top
        };
        self.clamp_scroll(scroll_top)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const METRICS: Metrics = Metrics {
        line_height: 20.,
        cell_width: 10.,
    };

    fn layout(buffer: &Buffer) -> Layout {
        Layout::new(METRICS, buffer.line_count(), 0., 100.)
    }

    #[test]
    fn line_to_y_follows_scroll() {
        let layout = Layout::new(METRICS, 100, 50., 200.);
        assert_eq!(layout.line_y(0), -50.);
        assert_eq!(layout.line_y(3), 10.);
        assert_eq!(layout.visible_lines(), 2..13);
    }

    #[test]
    fn line_y_stays_exact_at_three_million_lines() {
        // 59,999,810 is not representable in f32 (spacing 4 above 2^25).
        let layout = Layout::new(METRICS, 3_000_000, 59_999_810., 100.);
        assert_eq!(layout.scroll_top, 59_999_810.);
        assert_eq!(layout.visible_lines(), 2_999_990..2_999_996);
        assert_eq!(layout.line_y(2_999_990), -10.);
        assert_eq!(layout.line_y(2_999_991), 10.);
        assert_eq!(layout.line_y(2_999_995), 90.);
        assert_eq!(layout.line_at_y(0.), 2_999_990);
        assert_eq!(layout.line_at_y(10.), 2_999_991);
        assert_eq!(layout.scroll_to_reveal(2_999_999), 59_999_900.);
        assert_eq!(
            Layout::new(METRICS, 3_000_000, 1e12, 100.).scroll_top,
            59_999_980.
        );
    }

    #[test]
    fn visible_lines_stop_at_the_end() {
        let layout = Layout::new(METRICS, 5, 0., 1000.);
        assert_eq!(layout.visible_lines(), 0..5);
        let layout = Layout::new(METRICS, 5, 80., 1000.);
        assert_eq!(layout.visible_lines(), 4..5);
    }

    #[test]
    fn scroll_is_clamped() {
        assert_eq!(Layout::new(METRICS, 10, -30., 100.).scroll_top, 0.);
        assert_eq!(Layout::new(METRICS, 10, 1e6, 100.).scroll_top, 180.);
        assert_eq!(Layout::new(METRICS, 0, 40., 100.).scroll_top, 0.);
    }

    #[test]
    fn gutter_grows_with_digits() {
        assert_eq!(Layout::new(METRICS, 9, 0., 100.).gutter_width(), 50.);
        assert_eq!(Layout::new(METRICS, 999, 0., 100.).gutter_width(), 50.);
        assert_eq!(Layout::new(METRICS, 1000, 0., 100.).gutter_width(), 60.);
        let layout = Layout::new(METRICS, 10, 0., 100.);
        assert_eq!(layout.text_left(), 60.);
        assert_eq!(layout.column_x(4), 100.);
    }

    #[test]
    fn y_to_line_is_clamped() {
        let layout = Layout::new(METRICS, 10, 30., 100.);
        assert_eq!(layout.line_at_y(-100.), 0);
        assert_eq!(layout.line_at_y(0.), 1);
        assert_eq!(layout.line_at_y(9.), 1);
        assert_eq!(layout.line_at_y(10.), 2);
        assert_eq!(layout.line_at_y(10_000.), 9);
    }

    #[test]
    fn x_to_column_rounds_to_the_nearest_edge() {
        assert_eq!(char_column("abcdef".chars(), -3.), 0);
        assert_eq!(char_column("abcdef".chars(), 0.4), 0);
        assert_eq!(char_column("abcdef".chars(), 0.6), 1);
        assert_eq!(char_column("abcdef".chars(), 4.), 4);
        assert_eq!(char_column("abcdef".chars(), 99.), 6);
        assert_eq!(char_column("".chars(), 5.), 0);
    }

    #[test]
    fn click_hits_an_offset() {
        let buffer = Buffer::new("let a;\r\nb\n\nlonger line");
        let layout = layout(&buffer);
        let x = |column: f32| layout.text_left() + column * METRICS.cell_width;
        assert_eq!(layout.hit_test(&buffer, x(2.), 5.), 2);
        assert_eq!(layout.hit_test(&buffer, x(40.), 5.), 6);
        assert_eq!(layout.hit_test(&buffer, x(0.4), 25.), 8);
        assert_eq!(layout.hit_test(&buffer, x(3.), 45.), 10);
        assert_eq!(layout.hit_test(&buffer, x(6.6), 65.), 18);
        assert_eq!(layout.hit_test(&buffer, x(99.), 999.), buffer.len_chars());
        assert_eq!(layout.hit_test(&buffer, 0., -10.), 0);
    }

    #[test]
    fn tabs_advance_to_the_next_stop() {
        assert_eq!(display_column("\tfoo".chars(), 0, 100), 0);
        assert_eq!(display_column("\tfoo".chars(), 1, 100), 4);
        assert_eq!(display_column("\tfoo".chars(), 4, 100), 7);
        assert_eq!(display_column("ab\tc".chars(), 3, 100), 4);
        assert_eq!(display_column("abcd\tc".chars(), 5, 100), 8);
        assert_eq!(display_column("\t\t".chars(), 2, 100), 8);
        // The walk stops at the cap.
        assert!(display_column("a".repeat(1_000).chars(), 1_000, 10) <= 10);
    }

    #[test]
    fn click_on_the_left_edge_of_a_char_after_a_tab() {
        let buffer = Buffer::new("\tfoo");
        let layout = layout(&buffer);
        let x = |cell: f32| layout.text_left() + cell * METRICS.cell_width;
        // `f` starts at display cell 4.
        assert_eq!(layout.hit_test(&buffer, x(4.), 5.), 1);
        assert_eq!(layout.hit_test(&buffer, x(4.6), 5.), 2);
        // Left half of the tab is before it, right half after it.
        assert_eq!(layout.hit_test(&buffer, x(1.), 5.), 0);
        assert_eq!(layout.hit_test(&buffer, x(3.), 5.), 1);
        assert_eq!(layout.hit_test(&buffer, x(99.), 5.), 4);
    }

    #[test]
    fn caret_and_selection_x_count_tabs() {
        let buffer = Buffer::new("\tfoo\n\t\tbar");
        let layout = layout(&buffer);
        let x = |cell: usize| layout.column_x(cell);
        let line = |l| line_chars(&buffer, l);
        assert_eq!(layout.caret_x(line(0), 0, 100), x(0));
        assert_eq!(layout.caret_x(line(0), 1, 100), x(4));
        assert_eq!(layout.caret_x(line(0), 3, 100), x(6));
        assert_eq!(layout.caret_x(line(1), 2, 100), x(8));
        // "foo" on line 0 spans offsets 1..4.
        assert_eq!(
            layout.selection_span(line(0), 0, 4, &(1..4), 100),
            Some(x(4)..x(7))
        );
        // Selection from after both tabs of line 1 to its end.
        assert_eq!(
            layout.selection_span(line(1), 5, 5, &(7..10), 100),
            Some(x(8)..x(11))
        );
    }

    #[test]
    fn long_lines_are_clipped_before_shaping() {
        let clipped = clip_line("abcdef".chars(), 3);
        assert_eq!(clipped, "abc");
        assert_eq!(clip_line("abc".chars(), 10), "abc");
        assert_eq!(clip_line("".chars(), 10), "");
        assert_eq!(clip_line("\tfoo".chars(), 100), "    foo");
        assert_eq!(clip_line("ab\tc".chars(), 100), "ab  c");
        // A tab that straddles the limit is kept whole, then the walk stops.
        assert_eq!(clip_line("\t\tx".chars(), 2), "    ");
        // Multi-byte chars are cut on char boundaries.
        assert_eq!(clip_line("éééé".chars(), 2), "éé");

        let layout = layout(&Buffer::new(""));
        // 100 px wide: (100 - 60) / 10 = 4 cells after the gutter, plus one.
        assert_eq!(layout.cells_in(100.), 5);
        assert_eq!(layout.cells_in(10.), 0);
    }

    #[test]
    fn a_five_megabyte_line_clips_to_the_viewport() {
        let text = "x".repeat(5 * 1024 * 1024);
        let buffer = Buffer::new(&text);
        let layout = Layout::new(METRICS, buffer.line_count(), 0., 100.);
        let max_cells = layout.cells_in(800.);
        assert_eq!(max_cells, 75);
        let clipped = clip_line(line_chars(&buffer, 0), max_cells);
        assert_eq!(clipped.len(), 75);
        // A caret and a selection at the far end stay off screen without a
        // walk of the whole line.
        let end = buffer.len_chars();
        let caret = layout.caret_x(line_chars(&buffer, 0), end, max_cells);
        assert!(caret >= layout.column_x(75) && caret <= layout.column_x(76));
        let span = layout
            .selection_span(line_chars(&buffer, 0), 0, end, &(0..end), max_cells)
            .expect("selected");
        assert_eq!(span.start, layout.column_x(0));
        assert!(span.end <= layout.column_x(76));
        // A click on screen still lands on the right char.
        assert_eq!(layout.hit_test(&buffer, layout.column_x(7), 5.), 7);
    }

    #[test]
    fn selection_spans_a_multi_line_selection() {
        // Offsets: "abc\n" 0..4, "de\n" 4..7, "fghi" 7..11.
        let buffer = Buffer::new("abc\nde\nfghi");
        let layout = layout(&buffer);
        let x = |cell: usize| layout.column_x(cell);
        let selection = 1..9;
        let span = |line: usize| {
            let start = buffer.rope().line_to_char(line);
            let len = buffer.line_len(line);
            layout.selection_span(line_chars(&buffer, line), start, len, &selection, 100)
        };
        // From column 1 to the end of "abc", plus the break cell.
        assert_eq!(span(0), Some(x(1)..x(4)));
        // The whole of "de" plus its break cell.
        assert_eq!(span(1), Some(x(0)..x(3)));
        // Offset 9 is column 2 of the last line.
        assert_eq!(span(2), Some(x(0)..x(2)));
    }

    #[test]
    fn selection_span_of_an_empty_selection_is_none() {
        let buffer = Buffer::new("abc\ndef");
        let layout = layout(&buffer);
        for at in [0, 2, 3, 4, 7] {
            for line in 0..2 {
                let start = buffer.rope().line_to_char(line);
                let len = buffer.line_len(line);
                assert_eq!(
                    layout.selection_span(line_chars(&buffer, line), start, len, &(at..at), 100),
                    None,
                    "caret at {at}, line {line}"
                );
            }
        }
    }

    #[test]
    fn selection_ending_at_a_line_start_leaves_that_line_alone() {
        let buffer = Buffer::new("abc\ndef");
        let layout = layout(&buffer);
        // 1..4 ends where line 1 starts.
        assert_eq!(
            layout.selection_span(line_chars(&buffer, 1), 4, 3, &(1..4), 100),
            None
        );
        assert_eq!(
            layout.selection_span(line_chars(&buffer, 0), 0, 3, &(1..4), 100),
            Some(layout.column_x(1)..layout.column_x(4))
        );
    }

    #[test]
    fn selection_span_on_a_crlf_line() {
        // "ab\r\ncd": line 0 is offsets 0..2, its break is 2..4, line 1 starts at 4.
        let buffer = Buffer::new("ab\r\ncd");
        let layout = layout(&buffer);
        let line0 = || line_chars(&buffer, 0);
        assert_eq!(buffer.line_len(0), 2);
        // The break is one cell, whatever its length in chars.
        assert_eq!(
            layout.selection_span(line0(), 0, 2, &(1..5), 100),
            Some(layout.column_x(1)..layout.column_x(3))
        );
        // Selecting only the break covers one cell past the text.
        assert_eq!(
            layout.selection_span(line0(), 0, 2, &(2..4), 100),
            Some(layout.column_x(2)..layout.column_x(3))
        );
        assert_eq!(
            layout.selection_span(line_chars(&buffer, 1), 4, 2, &(1..5), 100),
            Some(layout.column_x(0)..layout.column_x(1))
        );
    }

    #[test]
    fn reveal_scrolls_the_least() {
        let layout = Layout::new(METRICS, 100, 100., 100.);
        assert_eq!(layout.scroll_to_reveal(6), 100.);
        assert_eq!(layout.scroll_to_reveal(2), 40.);
        assert_eq!(layout.scroll_to_reveal(10), 120.);
        assert_eq!(layout.scroll_to_reveal(99), 1900.);
    }
}
