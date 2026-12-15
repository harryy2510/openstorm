//! One input at a time. Only the frame built for that attempt can finish its timer.
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::{App, Entity, Window, WindowHandle};
use storm_editor::{Editor, PaintedView, ViewProbe};

use super::{KEYSTROKES, MainWindow, emit, keystroke};

const STEP: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Type,
    Horizontal,
    Vertical,
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Self::Type => "type",
            Self::Horizontal => "horizontal",
            Self::Vertical => "vertical",
        }
    }

    fn matches(self, old: PaintedView, new: PaintedView) -> bool {
        if old.lines != new.lines {
            return false;
        }
        if self == Self::Type {
            return new.version == old.version + 1
                && new.bytes == old.bytes + 1
                && new.caret == old.caret + 1
                && new.caret_visible
                && new.before_caret == Some('x');
        }
        let (rows, columns) = if self == Self::Horizontal {
            (0, STEP)
        } else {
            (STEP, 0)
        };
        old.version == new.version
            && old.bytes == new.bytes
            && old.caret == new.caret
            && new.row == old.row + rows
            && new.left == old.left + columns
    }
}

struct Driver {
    action: Action,
    wrap: bool,
    initial_bytes: usize,
    last: Option<PaintedView>,
    attempts: usize,
    pending: Option<Instant>,
    samples_us: Vec<u64>,
    missed: usize,
    delayed: bool,
}

impl Driver {
    fn new(action: Action, wrap: bool) -> Self {
        Self {
            action,
            wrap,
            initial_bytes: 0,
            last: None,
            attempts: 0,
            pending: None,
            samples_us: Vec::with_capacity(KEYSTROKES),
            missed: 0,
            delayed: false,
        }
    }

    fn painted(&mut self, attempt: usize, view: PaintedView) {
        if self.attempts != attempt
            || !view.ready
            || view.wrap != self.wrap
            || view.has_breaks != self.wrap
        {
            return;
        }
        if let Some(old) = self.last {
            let Some(start) = self.pending else {
                // A duplicate paint of the same editor state.
                return;
            };
            if !self.action.matches(old, view) {
                return;
            }
            self.samples_us.push(start.elapsed().as_micros() as u64);
            self.pending = None;
        } else {
            if view.row != 0 || view.left != 0 || view.caret != 0 || view.bytes == 0 {
                return;
            }
            self.initial_bytes = view.bytes;
        }
        self.last = Some(view);
    }

    fn next(&mut self) -> Option<Action> {
        let last = self.last?;
        if self.pending.is_some() {
            // Count a delayed input just once. Keep its original timer until it really paints.
            if !self.delayed {
                self.missed += 1;
                self.delayed = true;
            }
            return None;
        }
        if self.attempts == KEYSTROKES {
            let action = self.action.name();
            let bytes = self.initial_bytes;
            let wrap = last.wrap;
            let lines = last.lines;
            let attempts = self.attempts;
            let missed = self.missed;
            let samples = &self.samples_us;
            let row = last.row;
            let left = last.left;
            let caret = last.caret;
            emit(&format!(
                r#"{{"event":"large","action":"{action}","bytes":{bytes},"lines":{lines},"wrap":{wrap},"attempts":{attempts},"missed":{missed},"row":{row},"left":{left},"caret":{caret},"samples_us":{samples:?}}}"#
            ));
            emit(r#"{"event":"end"}"#);
            return None;
        }
        self.attempts += 1;
        self.delayed = false;
        self.pending = Some(Instant::now());
        Some(self.action)
    }
}

fn probe(driver: &Rc<RefCell<Driver>>) -> ViewProbe {
    let attempt = driver.borrow().attempts;
    let driver = driver.clone();
    Rc::new(move |view| driver.borrow_mut().painted(attempt, view))
}

fn step(driver: Rc<RefCell<Driver>>, editor: Entity<Editor>, window: &mut Window, cx: &mut App) {
    let action = driver.borrow_mut().next();
    if let Some(action) = action {
        editor.update(cx, |editor, cx| {
            editor.set_view_probe(probe(&driver));
            let metrics = editor.layout().metrics;
            match action {
                Action::Type => {}
                Action::Horizontal => {
                    let pixels = metrics.cell_width * STEP as f32;
                    editor.scroll_horizontal(pixels, cx);
                }
                Action::Vertical => {
                    let pixels = f64::from(metrics.line_height) * STEP as f64;
                    editor.scroll_by(pixels, cx);
                }
            }
        });
        if action == Action::Type {
            window.dispatch_keystroke(keystroke('x'), cx);
        }
    } else if driver.borrow().samples_us.len() == KEYSTROKES {
        return;
    }
    window.on_next_frame(move |window, cx| step(driver, editor, window, cx));
}

pub(super) fn run(handle: WindowHandle<MainWindow>, cx: &mut App) {
    let editor = handle
        .read(cx)
        .ok()
        .and_then(|window| window.editor().cloned());
    let wrap = std::env::var("OPENSTORM_LARGE_WRAP")
        .ok()
        .and_then(|value| value.parse::<bool>().ok());
    let action = [Action::Type, Action::Horizontal, Action::Vertical]
        .into_iter()
        .find(|a| std::env::var("OPENSTORM_LARGE_ACTION").as_deref() == Ok(a.name()));
    let (Some(editor), Some(wrap), Some(action)) = (editor, wrap, action) else {
        emit(r#"{"event":"error","message":"invalid large-file session"}"#);
        return;
    };
    let driver = Rc::new(RefCell::new(Driver::new(action, wrap)));
    editor.update(cx, |editor, cx| {
        editor.set_view_probe(probe(&driver));
        editor.set_soft_wrap(wrap, cx);
        cx.notify();
    });
    handle
        .update(cx, |_, window, _| {
            window.on_next_frame(move |window, cx| step(driver, editor, window, cx));
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn initial() -> PaintedView {
        PaintedView {
            bytes: 5 * 1024 * 1024,
            lines: 1,
            ready: true,
            ..PaintedView::default()
        }
    }

    #[test]
    fn stale_or_stationary_paints_cannot_finish_a_new_scroll() {
        let driver = Rc::new(RefCell::new(Driver::new(Action::Horizontal, false)));
        let old = probe(&driver);
        let mut frame = initial();
        old(frame);
        driver.borrow_mut().next();
        let current = probe(&driver);
        current(frame);
        frame.left = STEP;
        old(frame);
        current(PaintedView { row: 1, ..frame });
        frame.version = 1;
        current(frame);
        frame.version = 0;
        let start = driver.borrow().pending.unwrap();
        for _ in 0..3 {
            assert!(driver.borrow_mut().next().is_none());
            assert_eq!(driver.borrow().pending, Some(start));
        }
        current(frame);
        current(frame);
        assert_eq!(driver.borrow().samples_us.len(), 1);
        assert_eq!(driver.borrow().missed, 1);
        driver.borrow_mut().next();
        frame.left += STEP;
        current(frame);
        assert!(driver.borrow().pending.is_some());
    }

    #[test]
    fn typing_requires_a_ready_wrapped_frame_and_the_inserted_character() {
        let mut driver = Driver::new(Action::Type, true);
        let mut view = initial();
        driver.painted(0, view);
        view.wrap = true;
        driver.painted(0, view);
        assert!(driver.next().is_none());
        view.has_breaks = true;
        driver.painted(0, view);
        assert!(driver.next().is_some());
        driver.painted(1, view);
        view.caret = 1;
        view.caret_visible = true;
        view.version += 1;
        view.bytes += 1;
        driver.painted(1, view);
        view.before_caret = Some('x');
        view.ready = false;
        driver.painted(1, view);
        assert!(driver.samples_us.is_empty());
        view.ready = true;
        driver.painted(1, view);
        assert_eq!(driver.samples_us.len(), 1);
    }

    #[test]
    fn vertical_steps_need_the_full_displacement() {
        let old = initial();
        let mut view = old;
        view.row = STEP - 1;
        assert!(!Action::Vertical.matches(old, view));
        view.row = STEP;
        assert!(Action::Vertical.matches(old, view));
        view.left = 1;
        assert!(!Action::Vertical.matches(old, view));
    }
}
