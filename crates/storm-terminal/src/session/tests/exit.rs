use std::cell::Cell;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;
use std::rc::Rc;
use std::sync::Arc;

use alacritty_terminal::event::{Event, EventListener};
use gpui_kit::{AppContext as _, Entity, Subscription, TestAppContext};

use super::await_condition;
use crate::Terminal;
use crate::session::TerminalEvents;

struct Tab {
    view: Entity<Terminal>,
    listener: TerminalEvents,
    updates: Rc<Cell<usize>>,
    _observer: Subscription,
}

impl Tab {
    fn open(cx: &mut TestAppContext) -> Self {
        let view = cx.new(|cx| Terminal::new("/".into(), cx));
        cx.run_until_parked();
        let listener = view.read_with(cx, |view, _| {
            assert!(view.status.is_none());
            view.session.as_ref().unwrap().listener.clone()
        });
        let updates = Rc::new(Cell::new(0));
        let count = updates.clone();
        let observer = cx.update(|cx| {
            cx.observe(&view, move |_, _| {
                count.set(count.get() + 1);
            })
        });
        Self {
            view,
            listener,
            updates,
            _observer: observer,
        }
    }

    fn output(&self, n: usize) {
        for _ in 0..n {
            self.listener.send_event(Event::Wakeup);
        }
        assert_eq!(self.listener.0.capacity(), Some(32));
        assert_eq!(self.listener.0.len(), n.min(32));
    }

    fn child_exit(&self) {
        self.listener
            .send_event(Event::ChildExit(ExitStatus::from_raw(37 << 8)));
    }

    fn release(&self, cx: &mut TestAppContext) {
        self.view
            .read_with(cx, |view, _| view.release.try_send(()).unwrap());
        self.drain(cx);
    }

    fn drain(&self, cx: &mut TestAppContext) {
        let before = self.updates.get();
        cx.run_until_parked();
        assert_eq!(self.updates.get(), before + 1);
        assert!(self.listener.0.is_empty());
        cx.run_until_parked();
        assert_eq!(self.updates.get(), before + 1);
    }

    fn finish(self, cx: &mut TestAppContext) {
        // Wake the parked receive here, before dropping the view can make
        // the native PTY reader the last sender on the channel.
        let updates = self.updates.get();
        assert!(self.listener.0.is_empty());
        assert_eq!(self.listener.0.receiver_count(), 1);
        assert!(self.listener.0.close());
        cx.run_until_parked();
        assert_eq!(self.listener.0.receiver_count(), 0);
        assert_eq!(self.updates.get(), updates);
    }

    fn status(&self, cx: &TestAppContext) -> Option<String> {
        self.view
            .read_with(cx, |view, _| view.status.as_ref().map(ToString::to_string))
    }

    fn assert_code(&self, cx: &TestAppContext) {
        let status = self.status(cx);
        let code = status.as_deref().is_some_and(|s| s.contains("37"));
        assert!(code, "expected exit 37, got {status:?}");
    }
}

#[gpui_kit::test]
async fn terminal_exit_burst(cx: &mut TestAppContext) {
    for (n, split) in [(32, false), (31, false), (32, true)] {
        let tab = Tab::open(cx);
        tab.output(n);
        tab.child_exit();
        if split {
            tab.release(cx);
            tab.assert_code(cx);
        }
        tab.listener.send_event(Event::Exit);
        tab.listener.send_event(Event::Wakeup);
        if split {
            tab.drain(cx);
        } else {
            tab.release(cx);
        }
        tab.assert_code(cx);
        tab.finish(cx);
    }
}

#[gpui_kit::test]
async fn terminal_exit_fallback(cx: &mut TestAppContext) {
    let tab = Tab::open(cx);
    tab.output(4096);
    tab.release(cx);
    assert_eq!(tab.status(cx), None);
    for _ in 0..4 {
        tab.output(4096);
        tab.drain(cx);
        assert_eq!(tab.status(cx), None);
    }
    tab.output(32);
    tab.listener.send_event(Event::Exit);
    tab.drain(cx);
    assert_eq!(tab.status(cx).as_deref(), Some("Shell exited"));
    tab.child_exit();
    tab.drain(cx);
    tab.assert_code(cx);
    tab.listener.send_event(Event::Exit);
    tab.drain(cx);
    tab.assert_code(cx);
    tab.finish(cx);
}

#[gpui_kit::test]
async fn terminal_exit_pty(cx: &mut TestAppContext) {
    let tab = Tab::open(cx);
    let closed = Tab::open(cx);
    closed.output(32);
    let old = closed.view.read_with(cx, |view, _| {
        Arc::downgrade(&view.session.as_ref().unwrap().term)
    });
    let listener = closed.listener.clone();
    cx.update(|_| drop(closed));
    cx.run_until_parked();
    assert!(listener.0.is_closed());
    listener.send_event(Event::ChildExit(ExitStatus::from_raw(19 << 8)));
    listener.send_event(Event::Exit);
    await_condition("closed reader release", || old.upgrade().is_none());

    tab.output(32);
    tab.view.read_with(cx, |view, _| {
        let session = view.session.as_ref().unwrap();
        session.write(b"go\n".to_vec());
        await_condition("reader release with open tab", || {
            Arc::strong_count(&session.term) == 1
        });
        let text = view.visible_text().unwrap();
        assert!(text.lines().any(|line| line.trim() == "FINAL"), "{text:?}");
        assert!(view.status.is_none());
    });
    assert_eq!(tab.listener.0.len(), 32);
    tab.release(cx);
    tab.assert_code(cx);

    // Refill in the middle of the first drain. With the reader gone, no
    // echo or native wake can distort the number of foreground updates.
    let events = tab.listener.clone();
    let request = Event::TextAreaSizeRequest(Arc::new(move |size| {
        assert_eq!(size.num_cols, 80);
        for _ in 0..32 {
            events.send_event(Event::Wakeup);
        }
        "80".into()
    }));
    let before = tab.updates.get();
    tab.listener.send_event(request);
    cx.run_until_parked();
    assert_eq!(tab.updates.get(), before + 2);
    assert!(tab.listener.0.is_empty());
    tab.assert_code(cx);
    tab.finish(cx);
}
