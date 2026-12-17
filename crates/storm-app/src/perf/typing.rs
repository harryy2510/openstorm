//! GPUI can redraw a dirty window before delivering the key. A paint is
//! provisional until dispatch confirms which edit the focused editor made.
use std::cell::RefCell;
use std::time::Instant;

use gpui_kit::{App, Entity, Window};
use storm_editor::{Editor, PaintedView};

#[cfg(feature = "type-trace")]
use super::type_trace;
use super::{Driver, injected_delay, keystroke};

struct Endpoint {
    wall: Instant,
    #[cfg(feature = "type-trace")]
    stamp: Option<type_trace::Stamp>,
}

pub(super) struct Key {
    version: u64,
    caret: usize,
    character: char,
    confirmed: bool,
    early: Option<Endpoint>,
}

fn position(editor: &Editor, window: &Window) -> Option<(u64, usize)> {
    editor
        .focus_handle()
        .is_focused(window)
        .then(|| (editor.buffer().version(), editor.caret()))
}

pub(super) fn dispatch(
    driver: &RefCell<Driver>,
    editor: &Entity<Editor>,
    c: char,
    window: &mut Window,
    cx: &mut App,
) {
    driver
        .borrow_mut()
        .expect_key(position(editor.read(cx), window), c);
    let send = move |window: &mut Window, cx: &mut App| {
        std::thread::sleep(injected_delay());
        window.dispatch_keystroke(keystroke(c), cx)
    };
    #[cfg(feature = "type-trace")]
    let handled = type_trace::dispatch(driver, || send(window, cx));
    #[cfg(not(feature = "type-trace"))]
    let handled = {
        driver.borrow_mut().pending = Some(Instant::now());
        send(window, cx)
    };
    driver
        .borrow_mut()
        .confirm_key(handled, position(editor.read(cx), window));
}

impl Driver {
    // Both fixtures start at offset zero before "export". Each scripted
    // ASCII character (including LF) advances one version and one offset.
    pub(super) fn expect_key(&mut self, before: Option<(u64, usize)>, character: char) {
        self.key = before.map(|(version, caret)| Key {
            version: version + 1,
            caret: caret + 1,
            character,
            confirmed: false,
            early: None,
        });
    }

    pub(super) fn confirm_key(&mut self, handled: bool, after: Option<(u64, usize)>) {
        let Some(key) = &mut self.key else { return };
        if !handled || after != Some((key.version, key.caret)) {
            // Keep the timer pending for the normal next-step miss.
            self.key = None;
            return;
        }
        key.confirmed = true;
        if let Some(end) = key.early.take() {
            self.finish_key(end, true);
        }
    }

    pub(super) fn view(&mut self, view: PaintedView, now: impl FnOnce() -> Instant) {
        #[cfg(test)]
        self.views.push(view);
        let Some(key) = &mut self.key else { return };
        if key.early.is_some()
            || !view.ready
            || !view.current
            || !view.focused
            || !view.caret_visible
            || view.version != key.version
            || view.caret != key.caret
            || view.before_caret != Some(key.character)
        {
            return;
        }
        #[cfg(feature = "type-trace")]
        let stamp = self.typing.as_ref().map(type_trace::Trace::stamp);
        #[cfg(feature = "type-trace")]
        let wall = stamp.map_or_else(now, |stamp| stamp.wall);
        #[cfg(not(feature = "type-trace"))]
        let wall = now();
        let end = Endpoint {
            wall,
            #[cfg(feature = "type-trace")]
            stamp,
        };
        if key.confirmed {
            self.finish_key(end, false);
        } else {
            key.early = Some(end);
        }
    }

    fn finish_key(&mut self, end: Endpoint, _before_return: bool) {
        self.key = None;
        let start = self.pending.take().unwrap();
        let elapsed = end.wall.checked_duration_since(start).unwrap();
        #[cfg(feature = "type-trace")]
        if let Some(stamp) = end.stamp {
            self.typing
                .as_mut()
                .unwrap()
                .paint(stamp, elapsed, _before_return);
        }
        let us = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
        self.samples_us.push(us);
    }
}

#[cfg(test)]
pub(super) fn frame(version: u64, caret: usize, c: char) -> PaintedView {
    PaintedView {
        version,
        caret,
        before_caret: Some(c),
        focused: true,
        current: true,
        caret_visible: true,
        ready: true,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::perf::{SNIPPET, Session, Step, attach};
    use gpui_kit::TestAppContext;
    use std::rc::Rc;
    use std::time::Duration;
    use storm_buffer::Buffer;

    #[gpui_kit::test]
    fn d14_focused_paint(cx: &mut TestAppContext) {
        cx.update(storm_editor::init);
        for session in [Session::Type, Session::ToolType] {
            let driver = Rc::new(RefCell::new(Driver::new(session)));
            let (editor, window) = cx.add_window_view(|window, cx| {
                let mut editor = Editor::new(Buffer::new("export"), None, cx);
                window.focus(editor.focus_handle(), cx);
                attach(&mut editor, &driver);
                editor
            });
            window.run_until_parked();
            driver.borrow_mut().highlighted = true;
            driver.borrow_mut().text.truncate(SNIPPET.chars().count());
            let mut prefix = String::new();
            for (i, c) in SNIPPET.chars().enumerate() {
                prefix.push(c);
                let text = format!("{prefix}export");
                assert_eq!(driver.borrow_mut().next(), Step::Type(c));
                window.update(|window, cx| {
                    driver.borrow_mut().views.clear();
                    window.refresh();
                    dispatch(&driver, &editor, c, window, cx);
                    let target = editor.read(cx);
                    assert_eq!(target.buffer().rope().to_string(), text);
                    assert_eq!(target.caret(), i + 1);
                    assert_eq!(target.buffer().version(), i as u64 + 1);
                    let state = driver.borrow();
                    let stale = state.views.first().expect("dirty redraw before delivery");
                    assert_eq!((stale.version, stale.caret), (i as u64, i));
                    assert!(stale.focused && stale.current && stale.caret_visible);
                    assert!(state.pending.is_some());
                    assert_eq!(state.samples_us.len(), i);
                });
                window.run_until_parked();
                let state = driver.borrow();
                let edited = state.views.last().unwrap();
                assert_eq!((edited.version, edited.caret), (i as u64 + 1, i + 1));
                assert_eq!(edited.before_caret, Some(c));
                assert!(edited.focused && edited.current && edited.caret_visible);
                assert!(state.pending.is_none());
                assert_eq!(state.samples_us.len(), i + 1);
            }
            assert_eq!(driver.borrow_mut().next(), Step::Done);
            assert_eq!(driver.borrow().missed, 0);
        }
    }

    #[test]
    fn d14_misses() {
        let start = Instant::now();
        let unexpected: fn() -> Instant = || panic!("ineligible paint stopped the timer");
        let mut driver = Driver::new(Session::Type);
        driver.highlighted = true;
        driver.text = vec!['x'; 4];
        for i in 0..4 {
            assert_eq!(driver.next(), Step::Type('x'));
            let version = i as u64;
            driver.expect_key(Some((version, i)), 'x');
            driver.pending = Some(start);
            let edited = frame(version + 1, i + 1, 'x');
            for invalid in [
                frame(version, i + 1, 'x'),
                frame(version + 2, i + 1, 'x'),
                frame(version + 1, i, 'x'),
                frame(version + 1, i + 1, 'z'),
                PaintedView {
                    current: false,
                    ..edited
                },
                PaintedView {
                    focused: false,
                    ..edited
                },
                PaintedView {
                    caret_visible: false,
                    ..edited
                },
                PaintedView {
                    ready: false,
                    ..edited
                },
            ] {
                driver.view(invalid, unexpected);
            }
            if i == 0 {
                driver.view(edited, || start + Duration::from_nanos(1999));
                driver.view(edited, unexpected);
                assert!(driver.samples_us.is_empty());
            }
            driver.confirm_key(true, Some((version + 1, i + 1)));
            if i == 2 {
                assert_eq!(driver.missed, 1);
                driver.view(frame(version, i, 'x'), unexpected);
                driver.view(edited, || start + Duration::from_nanos(3700));
            }
            if i == 0 || i == 2 {
                driver.view(edited, unexpected);
            }
        }
        assert_eq!(driver.next(), Step::Done);
        driver.view(frame(4, 4, 'x'), unexpected);
        assert_eq!(driver.next(), Step::Done);
        assert_eq!(driver.samples_us, [1, 3]);
        assert_eq!(driver.missed, 2);

        let old = Some((10, 4));
        let new = Some((11, 5));
        for (before, handled, after) in [
            (None, true, new),
            (old, false, new),
            (old, true, None),
            (old, true, old),
            (old, true, Some((12, 5))),
            (old, true, Some((11, 6))),
        ] {
            let mut driver = Driver::new(Session::ToolType);
            driver.highlighted = true;
            driver.text = vec!['x'];
            assert_eq!(driver.next(), Step::Type('x'));
            driver.expect_key(before, 'x');
            driver.pending = Some(start);
            let edited = frame(11, 5, 'x');
            driver.view(edited, || start + Duration::from_micros(4));
            driver.confirm_key(handled, after);
            driver.view(edited, unexpected);
            assert_eq!(driver.next(), Step::Done);
            assert_eq!(driver.missed, 1);
            assert!(driver.samples_us.is_empty());
        }
    }
}
