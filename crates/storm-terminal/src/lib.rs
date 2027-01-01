//! The native terminal and its PTY session.

mod input;
#[cfg(test)]
mod notice;
mod session;

use std::path::PathBuf;

use alacritty_terminal::event::Event;
use alacritty_terminal::grid::Scroll;
use alacritty_terminal::index::Side;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::point_to_viewport;
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Rgb};
use gpui_kit::{
    App, AppContext as _, Bounds, ClipboardItem, ContentMask, Context, FocusHandle, Focusable,
    Hsla, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render, ScrollEvent,
    SharedString, Styled as _, Task, TextAlign, TextRun, Window, canvas, div, fill, font, point,
    px, rgb, size,
};
use session::{Screen, Session, Size};
use storm_editor::FONT_FAMILY;
use storm_ui::Theme;

const TYPE_SIZE: f32 = 13.;
const ROW_HEIGHT: f32 = 17.;
const INITIAL: Size = Size {
    rows: 24,
    columns: 80,
    cell_width: 8,
    cell_height: 17,
};

/// One terminal tool-window view and its login-shell session.
pub struct Terminal {
    focus: FocusHandle,
    session: Option<Session>,
    status: Option<SharedString>,
    paste_busy: bool,
    key_busy: bool,
    #[cfg(test)]
    notice: notice::Probe,
    bounds: Bounds<Pixels>,
    cell_width: Pixels,
    dimensions: Size,
    screen: Option<Screen>,
    dragging: bool,
    scroll_lines: f32,
    _events: Task<()>,
    #[cfg(test)]
    release: async_channel::Sender<()>,
}

impl Terminal {
    pub fn new(root: PathBuf, cx: &mut Context<Self>) -> Self {
        let text = cx.text_system();
        let face = text.resolve_font(&font(FONT_FAMILY));
        let cell_width = text
            .advance(face, px(TYPE_SIZE), 'M')
            .map_or(px(f32::from(INITIAL.cell_width)), |size| {
                size.width.max(px(1.))
            });
        let headless = cx.is_test();
        let open = cx.background_spawn(async move {
            if headless {
                Session::headless(&root, INITIAL)
            } else {
                Session::login(&root, INITIAL)
            }
        });
        #[cfg(test)]
        let (release, start) = async_channel::bounded(1);
        let events = cx.spawn(async move |entity, cx| {
            let rx = match open.await {
                Ok((session, rx)) => {
                    if entity
                        .update(cx, |view, cx| {
                            view.session = Some(session);
                            view.status = None;
                            cx.notify();
                        })
                        .is_err()
                    {
                        return;
                    }
                    rx
                }
                Err(error) => {
                    let _ = entity.update(cx, |view, cx| {
                        view.status = Some(format!("Could not open terminal: {error}").into());
                        cx.notify();
                    });
                    return;
                }
            };
            // Native PTY threads cannot wake GPUI's deterministic test executor.
            // Headless integration checks the real screen directly from the test thread.
            #[cfg(not(test))]
            if headless {
                return;
            }
            #[cfg(test)]
            if headless && start.recv().await.is_err() {
                return;
            }
            while let Ok(event) = rx.recv().await {
                if entity
                    .update(cx, |view, cx| {
                        view.terminal_event(event);
                        // Drain queued output before the next paint without one layout notification
                        // per received chunk.
                        for _ in 0..31 {
                            let Ok(event) = rx.try_recv() else {
                                break;
                            };
                            view.terminal_event(event);
                        }
                        let exit = view.session.as_ref().and_then(Session::take_exit_message);
                        if let Some(message) = exit {
                            view.status = Some(message.into());
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            focus: cx.focus_handle(),
            session: None,
            status: Some("Starting terminal…".into()),
            paste_busy: false,
            key_busy: false,
            #[cfg(test)]
            notice: notice::Probe::default(),
            bounds: Bounds::default(),
            cell_width,
            dimensions: INITIAL,
            screen: None,
            dragging: false,
            scroll_lines: 0.,
            _events: events,
            #[cfg(test)]
            release,
        }
    }

    /// The current grid text, ordered by viewport row.
    pub fn visible_text(&self) -> Option<String> {
        self.session.as_ref()?.visible_text()
    }

    fn terminal_event(&mut self, event: Event) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        match event {
            Event::PtyWrite(text) => session.write(text.into_bytes()),
            Event::TextAreaSizeRequest(format) => {
                session.write(format(self.dimensions.into()).into_bytes());
            }
            _ => {}
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let key = &event.keystroke;
        let shortcut = if cx.platform_info().is_mac() {
            key.modifiers.platform && !key.modifiers.control && !key.modifiers.alt
        } else {
            key.modifiers.control && key.modifiers.shift && !key.modifiers.alt
        };
        if shortcut && key.key == "c" {
            if let Some(text) = session.selected_text() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                cx.stop_propagation();
            }
        } else if shortcut && key.key == "v" {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                let busy = !session.paste(text);
                if self.paste_busy != busy {
                    self.paste_busy = busy;
                    cx.notify();
                }
            }
            cx.stop_propagation();
        } else if let Some(key) = input::sequence(key) {
            let busy = !session.key(key);
            if self.key_busy != busy {
                self.key_busy = busy;
                cx.notify();
            }
            cx.stop_propagation();
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.dragging = true;
        self.select(event.position, event.modifiers.shift, cx);
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.dragging && event.pressed_button == Some(MouseButton::Left) {
            self.select(event.position, true, cx);
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.dragging {
            self.dragging = false;
            self.select(event.position, true, cx);
        }
    }

    fn select(&mut self, position: Point<Pixels>, extend: bool, cx: &mut Context<Self>) {
        if let Some(session) = self.session.as_ref() {
            let position = position - self.bounds.origin;
            let column = (f32::from(position.x) / f32::from(self.cell_width)).max(0.);
            let row = (f32::from(position.y) / ROW_HEIGHT).max(0.) as usize;
            let side = if column.fract() < 0.5 {
                Side::Left
            } else {
                Side::Right
            };
            session.select(row, column as usize, side, extend);
            cx.notify();
        }
    }

    fn scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        self.scroll_lines += f32::from(event.delta.pixel_delta(px(ROW_HEIGHT)).y) / ROW_HEIGHT;
        let lines = self.scroll_lines.trunc() as i32;
        if lines != 0 {
            session.scroll(Scroll::Delta(lines));
            self.scroll_lines -= lines as f32;
            cx.notify();
        }
        cx.stop_propagation();
    }

    fn prepare(&mut self, bounds: Bounds<Pixels>, window: &Window) {
        self.bounds = bounds;
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let size = Size {
            rows: ((f32::from(bounds.size.height) / ROW_HEIGHT) as u16).clamp(1, 512),
            columns: ((f32::from(bounds.size.width) / f32::from(self.cell_width)) as u16)
                .clamp(2, 1024),
            cell_width: f32::from(self.cell_width).round() as u16,
            cell_height: ROW_HEIGHT as u16,
        };
        if size != self.dimensions {
            if session.resize(size) {
                self.dimensions = size;
            } else {
                window.request_animation_frame();
            }
        }
        if let Some(screen) = session.screen() {
            self.screen = Some(screen);
        } else {
            window.request_animation_frame();
        }
    }

    fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let theme = Theme::effective(window.appearance(), cx);
        let colors = theme.colors();
        let palette = theme.terminal_ansi();
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            window.paint_quad(fill(bounds, colors.surface));
            let Some(screen) = self.screen.as_ref() else {
                return;
            };
            let resolve =
                |color| ansi_color(color, screen, &palette, colors.foreground, colors.surface);
            let cell_size = size(self.cell_width, px(ROW_HEIGHT));
            let origin = |row: usize, column: usize| {
                bounds.origin + point(self.cell_width * column as f32, px(ROW_HEIGHT * row as f32))
            };
            for entry in &screen.cells {
                let Some(position) = point_to_viewport(screen.display_offset, entry.point) else {
                    continue;
                };
                let cell = &entry.cell;
                let cell_origin = origin(position.line, position.column.0);
                let mut foreground = resolve(cell.fg);
                let mut background = resolve(cell.bg);
                if cell.flags.contains(Flags::INVERSE) {
                    std::mem::swap(&mut foreground, &mut background);
                }
                if entry.selected {
                    background = colors.selection;
                }
                if background != colors.surface {
                    window.paint_quad(fill(Bounds::new(cell_origin, cell_size), background));
                }
                if cell.c == ' '
                    || cell
                        .flags
                        .intersects(Flags::HIDDEN | Flags::WIDE_CHAR_SPACER)
                {
                    continue;
                }
                let mut text = cell.c.to_string();
                if let Some(marks) = cell.zerowidth() {
                    text.extend(marks);
                }
                let mut font = font(FONT_FAMILY);
                if cell.flags.contains(Flags::BOLD) {
                    font.weight = gpui_kit::FontWeight::BOLD;
                }
                if cell.flags.contains(Flags::ITALIC) {
                    font.style = gpui_kit::FontStyle::Italic;
                }
                let run = TextRun {
                    len: text.len(),
                    font,
                    color: foreground,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let shaped =
                    window
                        .text_system()
                        .shape_line(text.into(), px(TYPE_SIZE), &[run], None);
                let _ = shaped.paint(
                    cell_origin,
                    cell_size.height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
            if self.focus.is_focused(window)
                && screen.cursor.shape != CursorShape::Hidden
                && let Some(position) =
                    point_to_viewport(screen.display_offset, screen.cursor.point)
            {
                let mut cursor_origin = origin(position.line, position.column.0);
                let mut cursor_size = cell_size;
                let mut color = resolve(Color::Named(NamedColor::Cursor));
                match screen.cursor.shape {
                    CursorShape::Beam => cursor_size.width = px(2.),
                    CursorShape::Underline => {
                        cursor_origin.y += cell_size.height - px(2.);
                        cursor_size.height = px(2.);
                    }
                    CursorShape::Block | CursorShape::HollowBlock => color.a *= 0.45,
                    CursorShape::Hidden => return,
                }
                window.paint_quad(fill(Bounds::new(cursor_origin, cursor_size), color));
            }
        });
    }
}

fn rgb_color(color: Rgb) -> Hsla {
    rgb((u32::from(color.r) << 16) | (u32::from(color.g) << 8) | u32::from(color.b)).into()
}

fn ansi_color(
    color: Color,
    screen: &Screen,
    palette: &[Hsla; 16],
    foreground: Hsla,
    background: Hsla,
) -> Hsla {
    let index = match color {
        Color::Spec(color) => return rgb_color(color),
        Color::Named(color) => color as usize,
        Color::Indexed(index) => usize::from(index),
    };
    if let Some(color) = screen.colors[index] {
        return rgb_color(color);
    }
    match index {
        0..16 => palette[index],
        16..232 => {
            let cube = index - 16;
            let levels = [0, 95, 135, 175, 215, 255];
            rgb_color(Rgb {
                r: levels[cube / 36],
                g: levels[cube / 6 % 6],
                b: levels[cube % 6],
            })
        }
        232..256 => {
            let gray = 8 + (index - 232) as u8 * 10;
            rgb_color(Rgb {
                r: gray,
                g: gray,
                b: gray,
            })
        }
        value if value == NamedColor::Background as usize => background,
        value
            if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&value) =>
        {
            let mut dim = palette[value - NamedColor::DimBlack as usize];
            dim.a *= 0.65;
            dim
        }
        _ => foreground,
    }
}

impl Focusable for Terminal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Terminal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::effective(window.appearance(), cx).colors();
        let retry = match (self.key_busy, self.paste_busy) {
            (true, true) => Some("Terminal busy. Key not sent. Paste again."),
            (true, false) => Some("Terminal busy. Key not sent."),
            (false, true) => Some("Terminal busy. Paste again."),
            (false, false) => None,
        };
        let status = self.status.clone().or_else(|| retry.map(Into::into));
        let prepare = cx.entity();
        let paint = prepare.clone();
        div()
            .key_context("Terminal")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .overflow_hidden()
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_scroll(cx.listener(Self::scroll))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        prepare.update(cx, |this, _| this.prepare(bounds, window))
                    },
                    move |bounds, (), window, cx| {
                        paint.update(cx, |this, cx| this.paint(bounds, window, cx));
                    },
                )
                .size_full(),
            )
            .children(status.map(|status| {
                #[cfg(test)]
                let status = self.notice.child(status);
                div()
                    .absolute()
                    .bottom_0()
                    .right_0()
                    .bg(colors.surface)
                    .text_color(colors.muted)
                    .text_sm()
                    .px_2()
                    .child(status)
            }))
    }
}
