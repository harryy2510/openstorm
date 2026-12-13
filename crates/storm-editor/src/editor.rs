use std::ops::Range;
use std::path::{Path, PathBuf};

use gpui_kit::{
    App, Bounds, ContentMask, Context, FocusHandle, Hsla, InteractiveElement as _, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Render,
    ScrollEvent, ShapedLine, SharedString, Styled as _, TextAlign, TextRun, Window,
    WindowAppearance, canvas, div, fill, font, point, px, rgb, size,
};
use storm_buffer::Buffer;

use crate::layout::{Layout, Metrics, clip_line, line_chars};

pub const FONT_FAMILY: &str = "JetBrains Mono";
/// IntelliJ's default editor font size and line spacing.
const FONT_SIZE: f32 = 13.;
const LINE_SPACING: f32 = 1.2;
const CARET_WIDTH: f32 = 2.;

/// Editor colors of the JetBrains light and dark themes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EditorColors {
    pub background: Hsla,
    pub text: Hsla,
    pub line_number: Hsla,
    pub caret_row: Hsla,
    pub selection: Hsla,
    pub caret: Hsla,
}

impl EditorColors {
    pub fn for_appearance(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self {
                background: rgb(0xffffff).into(),
                text: rgb(0x080808).into(),
                line_number: rgb(0xaeb3c2).into(),
                caret_row: rgb(0xf5f8fe).into(),
                selection: rgb(0xa6d2ff).into(),
                caret: rgb(0x000000).into(),
            },
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self {
                background: rgb(0x1e1f22).into(),
                text: rgb(0xbcbec4).into(),
                line_number: rgb(0x4b5059).into(),
                caret_row: rgb(0x26282e).into(),
                selection: rgb(0x214283).into(),
                caret: rgb(0xced0d6).into(),
            },
        }
    }
}

/// A text editor over one buffer: caret, selection and vertical scrolling.
pub struct Editor {
    buffer: Buffer,
    path: Option<PathBuf>,
    anchor: usize,
    head: usize,
    scroll_top: f64,
    selecting: bool,
    bounds: Bounds<Pixels>,
    metrics: Metrics,
    /// Set once the bundled font has been measured.
    measured: bool,
    focus_handle: FocusHandle,
}

impl Editor {
    pub fn new(buffer: Buffer, path: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        Self {
            buffer,
            path,
            anchor: 0,
            head: 0,
            scroll_top: 0.,
            selecting: false,
            bounds: Bounds::default(),
            metrics: Metrics {
                line_height: FONT_SIZE * LINE_SPACING,
                cell_width: FONT_SIZE * 0.6,
            },
            measured: false,
            focus_handle: cx.focus_handle(),
        }
    }

    pub fn buffer(&self) -> &Buffer {
        &self.buffer
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    /// The caret offset.
    pub fn caret(&self) -> usize {
        self.head
    }

    /// The selected range, ordered. Empty when nothing is selected.
    pub fn selection(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    pub fn scroll_top(&self) -> f64 {
        self.scroll_top
    }

    pub fn layout(&self) -> Layout {
        Layout::new(
            self.metrics,
            self.buffer.line_count(),
            self.scroll_top,
            self.bounds.size.height.as_f32(),
        )
    }

    /// Moves the caret to `offset`. With `extend`, the selection anchor stays.
    pub fn select_to(&mut self, offset: usize, extend: bool, cx: &mut Context<Self>) {
        let offset = offset.min(self.buffer.len_chars());
        self.head = offset;
        if !extend {
            self.anchor = offset;
        }
        let line = self.buffer.offset_to_point(offset).line;
        self.scroll_top = self.layout().scroll_to_reveal(line);
        cx.notify();
    }

    pub fn scroll_by(&mut self, delta: f64, cx: &mut Context<Self>) {
        let scroll_top = self.layout().clamp_scroll(self.scroll_top + delta);
        if scroll_top != self.scroll_top {
            self.scroll_top = scroll_top;
            cx.notify();
        }
    }

    fn local(&self, position: gpui_kit::Point<Pixels>) -> (f32, f32) {
        let local = position - self.bounds.origin;
        (local.x.as_f32(), local.y.as_f32())
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        let (x, y) = self.local(event.position);
        let offset = self.layout().hit_test(&self.buffer, x, y);
        self.selecting = true;
        self.select_to(offset, event.modifiers.shift, cx);
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selecting || event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let (x, y) = self.local(event.position);
        let offset = self.layout().hit_test(&self.buffer, x, y);
        self.select_to(offset, true, cx);
    }

    fn mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.selecting = false;
    }

    fn scroll_wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(self.metrics.line_height));
        self.scroll_by(-f64::from(delta.y.as_f32()), cx);
    }

    /// Measures the bundled font, once: the font and size never change while
    /// the editor lives, and the bundled font is registered before any
    /// window opens. Falls back to the default metrics when the text system
    /// cannot measure it.
    fn measure(&mut self, window: &Window) {
        if self.measured {
            return;
        }
        self.measured = true;
        let text_system = window.text_system();
        let font_id = text_system.resolve_font(&font(FONT_FAMILY));
        if let Ok(advance) = text_system.advance(font_id, px(FONT_SIZE), 'm') {
            let cell_width = advance.width.as_f32();
            if cell_width > 0. {
                self.metrics.cell_width = cell_width;
            }
        }
    }
}

/// Everything the paint step needs, shaped during prepaint.
struct Frame {
    layout: Layout,
    colors: EditorColors,
    lines: Vec<(usize, ShapedLine, ShapedLine)>,
    selection: Vec<Bounds<Pixels>>,
    caret: Option<Bounds<Pixels>>,
    caret_row: Option<Bounds<Pixels>>,
}

impl Editor {
    fn frame(
        &self,
        origin: gpui_kit::Point<Pixels>,
        colors: EditorColors,
        focused: bool,
        window: &mut Window,
    ) -> Frame {
        let layout = self.layout();
        let line_height = px(layout.metrics.line_height);
        let width = self.bounds.size.width;
        let run = |len: usize, color: Hsla| TextRun {
            len,
            font: font(FONT_FAMILY),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let row = |line: usize| {
            Bounds::new(
                origin + point(px(0.), px(layout.line_y(line))),
                size(width, line_height),
            )
        };
        let rope = self.buffer.rope();
        let selection = self.selection();
        let caret = self.buffer.offset_to_point(self.head);
        // Only the cells that fit on screen are copied, shaped and measured,
        // so the cost of a frame does not grow with line length.
        let max_cells = layout.cells_in(width.as_f32());

        let mut lines = Vec::new();
        let mut selection_rects = Vec::new();
        for line in layout.visible_lines() {
            let start = rope.line_to_char(line);
            let len = self.buffer.line_len(line);
            let text = clip_line(line_chars(&self.buffer, line), max_cells);
            let text_len = text.len();
            let shaped = window.text_system().shape_line(
                SharedString::from(text),
                px(FONT_SIZE),
                &[run(text_len, colors.text)],
                None,
            );
            let number = (line + 1).to_string();
            let number_len = number.len();
            let number = window.text_system().shape_line(
                SharedString::from(number),
                px(FONT_SIZE),
                &[run(number_len, colors.line_number)],
                None,
            );
            lines.push((line, shaped, number));

            if let Some(span) = layout.selection_span(
                line_chars(&self.buffer, line),
                start,
                len,
                &selection,
                max_cells,
            ) {
                selection_rects.push(Bounds::new(
                    origin + point(px(span.start), px(layout.line_y(line))),
                    size(px(span.end - span.start), line_height),
                ));
            }
        }

        let caret_visible = layout.visible_lines().contains(&caret.line);
        Frame {
            layout,
            colors,
            lines,
            selection: selection_rects,
            caret: (focused && caret_visible).then(|| {
                let x = layout.caret_x(
                    line_chars(&self.buffer, caret.line),
                    caret.column,
                    max_cells,
                );
                Bounds::new(
                    origin + point(px(x), px(layout.line_y(caret.line))),
                    size(px(CARET_WIDTH), line_height),
                )
            }),
            caret_row: caret_visible.then(|| row(caret.line)),
        }
    }
}

fn paint(bounds: Bounds<Pixels>, frame: Frame, window: &mut Window, cx: &mut App) {
    let Frame {
        layout,
        colors,
        lines,
        selection,
        caret,
        caret_row,
    } = frame;
    let line_height = px(layout.metrics.line_height);
    // The first line may be only partly visible: keep everything inside the
    // editor's bounds.
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        window.paint_quad(fill(bounds, colors.background));
        if let Some(row) = caret_row {
            window.paint_quad(fill(row, colors.caret_row));
        }
        for rect in selection {
            window.paint_quad(fill(rect, colors.selection));
        }
        let gutter_right = layout.gutter_width() - layout.metrics.cell_width;
        for (line, text, number) in lines {
            let y = px(layout.line_y(line));
            let number_x = px(gutter_right) - number.width();
            report(number.paint(
                bounds.origin + point(number_x, y),
                line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            ));
            report(text.paint(
                bounds.origin + point(px(layout.text_left()), y),
                line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            ));
        }
        if let Some(caret) = caret {
            window.paint_quad(fill(caret, colors.caret));
        }
    });
}

/// Logs a failed text paint instead of dropping it.
fn report(result: gpui_kit::Result<()>) {
    if let Err(error) = result {
        eprintln!("openstorm: could not paint text: {error:#}");
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.measure(window);
        let entity = cx.entity();
        div()
            .key_context("Editor")
            .track_focus(&self.focus_handle)
            .size_full()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_scroll(cx.listener(Self::scroll_wheel))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let colors = EditorColors::for_appearance(window.appearance());
                        entity.update(cx, |editor, _| {
                            editor.bounds = bounds;
                            let focused = editor.focus_handle.is_focused(window);
                            editor.frame(bounds.origin, colors, focused, window)
                        })
                    },
                    paint,
                )
                .size_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{AppContext as _, TestAppContext};

    #[gpui_kit::test]
    fn selection_extends_from_the_anchor(cx: &mut TestAppContext) {
        let editor = cx.new(|cx| Editor::new(Buffer::new("one\ntwo\nthree"), None, cx));
        editor.update(cx, |editor, cx| {
            editor.select_to(5, false, cx);
            assert_eq!(editor.caret(), 5);
            assert!(editor.selection().is_empty());
            editor.select_to(1, true, cx);
            assert_eq!(editor.selection(), 1..5);
            editor.select_to(99, false, cx);
            assert_eq!(editor.caret(), 13);
            assert_eq!(
                editor.buffer().offset_to_point(editor.caret()),
                storm_buffer::Point::new(2, 5)
            );
        });
    }

    #[gpui_kit::test]
    fn scrolling_is_clamped(cx: &mut TestAppContext) {
        let text = "line\n".repeat(50);
        let editor = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
        editor.update(cx, |editor, cx| {
            editor.scroll_by(-100., cx);
            assert_eq!(editor.scroll_top(), 0.);
            editor.scroll_by(1e6, cx);
            assert_eq!(editor.scroll_top(), editor.layout().max_scroll_top());
        });
    }

    #[test]
    fn colors_differ_by_appearance() {
        let light = EditorColors::for_appearance(WindowAppearance::Light);
        let dark = EditorColors::for_appearance(WindowAppearance::VibrantDark);
        assert_ne!(light, dark);
        assert_eq!(
            light,
            EditorColors::for_appearance(WindowAppearance::VibrantLight)
        );
    }
}
