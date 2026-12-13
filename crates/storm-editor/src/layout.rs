//! Layout math for the editor: a monospace grid of lines below a scroll
//! offset, with a line-number gutter on the left. Coordinates are pixels
//! relative to the editor's top-left corner.

use std::ops::Range;

use storm_buffer::{Buffer, Point};

/// Fewest digits the gutter makes room for, so it does not jump while a
/// small file grows.
const MIN_GUTTER_DIGITS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub line_height: f32,
    pub cell_width: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub metrics: Metrics,
    pub line_count: usize,
    pub scroll_top: f32,
    pub viewport_height: f32,
}

impl Layout {
    /// A layout with `scroll_top` clamped to the scrollable range.
    pub fn new(metrics: Metrics, line_count: usize, scroll_top: f32, viewport_height: f32) -> Self {
        let mut layout = Self {
            metrics,
            line_count: line_count.max(1),
            scroll_top: 0.,
            viewport_height,
        };
        layout.scroll_top = layout.clamp_scroll(scroll_top);
        layout
    }

    /// The last line may scroll up to the top of the viewport, as with
    /// IntelliJ's virtual space at the end of a file.
    pub fn max_scroll_top(&self) -> f32 {
        (self.line_count - 1) as f32 * self.metrics.line_height
    }

    pub fn clamp_scroll(&self, scroll_top: f32) -> f32 {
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

    /// Top of `line`.
    pub fn line_y(&self, line: usize) -> f32 {
        line as f32 * self.metrics.line_height - self.scroll_top
    }

    /// Left edge of `column`.
    pub fn column_x(&self, column: usize) -> f32 {
        self.text_left() + column as f32 * self.metrics.cell_width
    }

    /// Lines that are at least partly inside the viewport.
    pub fn visible_lines(&self) -> Range<usize> {
        let line_height = self.metrics.line_height;
        let first = (self.scroll_top / line_height).floor() as usize;
        let end = ((self.scroll_top + self.viewport_height) / line_height).ceil() as usize;
        first.min(self.line_count)..end.min(self.line_count)
    }

    /// The line under `y`, clamped to the first and last line.
    pub fn line_at_y(&self, y: f32) -> usize {
        let line = ((y + self.scroll_top) / self.metrics.line_height).floor();
        (line.max(0.) as usize).min(self.line_count - 1)
    }

    /// The caret column nearest to `x`: a click on the right half of a cell
    /// lands after it.
    pub fn column_at_x(&self, x: f32) -> usize {
        let column = ((x - self.text_left()) / self.metrics.cell_width).round();
        column.max(0.) as usize
    }

    /// The buffer offset a click at (`x`, `y`) puts the caret on.
    pub fn hit_test(&self, buffer: &Buffer, x: f32, y: f32) -> usize {
        let line = self.line_at_y(y);
        buffer.point_to_offset(Point::new(line, self.column_at_x(x)))
    }

    /// The smallest scroll change that shows all of `line`.
    pub fn scroll_to_reveal(&self, line: usize) -> f32 {
        let top = line as f32 * self.metrics.line_height;
        let bottom = top + self.metrics.line_height;
        let scroll_top = if top < self.scroll_top {
            top
        } else if bottom > self.scroll_top + self.viewport_height {
            bottom - self.viewport_height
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

    #[test]
    fn line_to_y_follows_scroll() {
        let layout = Layout::new(METRICS, 100, 50., 200.);
        assert_eq!(layout.line_y(0), -50.);
        assert_eq!(layout.line_y(3), 10.);
        assert_eq!(layout.visible_lines(), 2..13);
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
        let layout = Layout::new(METRICS, 10, 0., 100.);
        assert_eq!(layout.column_at_x(0.), 0);
        assert_eq!(layout.column_at_x(64.), 0);
        assert_eq!(layout.column_at_x(66.), 1);
        assert_eq!(layout.column_at_x(100.), 4);
    }

    #[test]
    fn click_hits_an_offset() {
        let buffer = Buffer::new("let a;\r\nb\n\nlonger line");
        let layout = Layout::new(METRICS, buffer.line_count(), 0., 100.);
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
    fn reveal_scrolls_the_least() {
        let layout = Layout::new(METRICS, 100, 100., 100.);
        assert_eq!(layout.scroll_to_reveal(6), 100.);
        assert_eq!(layout.scroll_to_reveal(2), 40.);
        assert_eq!(layout.scroll_to_reveal(10), 120.);
        assert_eq!(layout.scroll_to_reveal(99), 1900.);
    }
}
