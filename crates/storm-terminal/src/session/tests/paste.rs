use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Scroll;
use alacritty_terminal::index::Side;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::Processor;
use async_channel::Receiver;
use gpui_kit::{
    AppContext as _, ClipboardItem, Context, Entity, IntoElement, Keystroke, ParentElement as _,
    Render, Styled as _, TestAppContext, VisualTestContext, Window, div,
};

use super::await_condition;
use crate::Terminal;
use crate::session::TerminalEvents;

const ON: &[u8] = b"\x1b[?2004h";
const OFF: &[u8] = b"\x1b[?2004l";
const CLIP: &str = "λ\r\n中\x1b[201~\n🙂";
const WRAPPED: &str = "\x1b[200~λ\r\n中[201~\n🙂\x1b[201~";
const PLAIN: &str = "λ\r中\x1b[201~\r🙂";

struct Host(Option<Entity<Terminal>>);

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(self.0.clone())
    }
}

struct Tab {
    view: Entity<Terminal>,
    term: Arc<FairMutex<Term<TerminalEvents>>>,
    writes: Receiver<Vec<u8>>,
}

impl Tab {
    fn open(cx: &mut VisualTestContext) -> Self {
        let view = cx.new(|cx| Terminal::new("/".into(), cx));
        cx.run_until_parked();
        let (sender, writes) = async_channel::unbounded();
        let term = view.update(cx, |view, _| {
            let session = view.session.as_mut().unwrap();
            session.output.capture.set(sender).unwrap();
            session.term.clone()
        });
        Self { view, term, writes }
    }

    fn show(&self, host: &Entity<Host>, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            host.update(cx, |host, cx| {
                host.0 = Some(self.view.clone());
                cx.notify();
            });
            let focus = self.view.read(cx).focus.clone();
            window.focus(&focus, cx);
        });
        cx.run_until_parked();
    }

    fn output(&self, bytes: &[u8]) {
        let mut parser: Processor = Processor::new();
        parser.advance(&mut *self.term.lock(), bytes);
    }

    fn painted(&self, cx: &VisualTestContext) -> Option<bool> {
        self.view.read_with(cx, |view, _| {
            view.screen
                .as_ref()
                .map(|screen| screen.mode.contains(TermMode::BRACKETED_PASTE))
        })
    }

    fn frame(&self, cx: &mut VisualTestContext) -> Option<String> {
        let probe = self.view.read_with(cx, |view, _| view.notice.clone());
        cx.update(|window, cx| {
            drop(probe.take());
            window.refresh();
            window.draw(cx).clear(cx);
            probe.take()
        })
    }

    fn locked(&self, action: impl FnOnce()) {
        let term = self.term.clone();
        let (ready, held) = mpsc::channel();
        let (release, done) = mpsc::channel();
        thread::scope(|scope| {
            scope.spawn(move || {
                let _guard = term.lock();
                ready.send(()).unwrap();
                done.recv_timeout(Duration::from_secs(8)).unwrap();
            });
            held.recv().unwrap();
            action();
            release.send(()).unwrap();
        });
    }

    fn sent(&self, expected: &str) {
        assert_eq!(self.writes.try_recv().unwrap(), expected.as_bytes());
        assert!(self.writes.is_empty());
    }

    fn close(self, host: &Entity<Host>, cx: &mut VisualTestContext) {
        let reader = Arc::downgrade(&self.term);
        let writes = self.writes.clone();
        host.update(cx, |host, cx| {
            host.0 = None;
            cx.notify();
        });
        cx.update(|_, _| drop(self));
        cx.run_until_parked();
        await_condition("closed reader", || reader.upgrade().is_none());
        assert!(writes.is_closed() && writes.is_empty());
    }
}

fn shortcut(cx: &mut VisualTestContext, mac: &'static str, other: &'static str) {
    cx.update(|window, cx| {
        let key = if cx.platform_info().is_mac() {
            mac
        } else {
            other
        };
        assert!(window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx));
    });
}

fn paste(cx: &mut VisualTestContext) {
    shortcut(cx, "cmd-v", "ctrl-shift-v");
}

#[gpui_kit::test]
async fn terminal_paste_before_paint(cx: &mut TestAppContext) {
    let (host, cx) = cx.add_window_view(|_, _| Host(None));
    let tab = Tab::open(cx);
    cx.write_to_clipboard(ClipboardItem::new_string(CLIP.into()));
    tab.show(&host, cx);
    assert_eq!(tab.painted(cx), Some(false));
    tab.output(ON);
    assert_eq!(tab.painted(cx), Some(false));
    paste(cx);
    tab.sent(WRAPPED);

    assert_eq!(tab.frame(cx), None);
    assert_eq!(tab.painted(cx), Some(true));
    tab.output(OFF);
    paste(cx);
    tab.sent(PLAIN);

    let fresh = Tab::open(cx);
    fresh.output(ON);
    fresh.locked(|| fresh.show(&host, cx));
    assert_eq!(fresh.painted(cx), None);
    paste(cx);
    fresh.sent(WRAPPED);
    assert!(tab.writes.is_empty());
}

#[gpui_kit::test]
async fn terminal_paste_busy(cx: &mut TestAppContext) {
    let (host, cx) = cx.add_window_view(|_, _| Host(None));
    let tab = Tab::open(cx);
    let other = Tab::open(cx);
    tab.show(&host, cx);
    cx.write_to_clipboard(ClipboardItem::new_string(CLIP.into()));

    for (old, change, expected) in [(false, ON, WRAPPED), (true, OFF, PLAIN)] {
        assert_eq!(tab.painted(cx), Some(old));
        tab.output(change);
        tab.locked(|| {
            paste(cx);
            let notice = tab.frame(cx);
            assert_eq!(notice.as_deref(), Some("Terminal busy. Paste again."));
            assert_eq!(tab.painted(cx), Some(old));
            assert!(tab.writes.is_empty());
        });
        cx.simulate_keystrokes("x");
        tab.sent("x");
        other.show(&host, cx);
        cx.simulate_keystrokes("y");
        other.sent("y");
        tab.show(&host, cx);
        assert!(tab.writes.is_empty());
        paste(cx);
        tab.sent(expected);
        assert_eq!(tab.frame(cx), None);
    }

    tab.locked(|| paste(cx));
    tab.view.read_with(cx, |view, _| {
        let events = &view.session.as_ref().unwrap().listener;
        for _ in 0..32 {
            events.send_event(Event::Wakeup);
        }
        events.send_event(Event::ChildExit(ExitStatus::from_raw(37 << 8)));
        events.send_event(Event::Exit);
        events.0.close();
        view.release.try_send(()).unwrap();
    });
    cx.run_until_parked();
    assert!(tab.frame(cx).unwrap().contains("37"));
    tab.locked(|| paste(cx));
    assert!(tab.frame(cx).unwrap().contains("37"));
    paste(cx);
    tab.sent(PLAIN);
    assert!(tab.frame(cx).unwrap().contains("37"));
    tab.locked(|| paste(cx));
    tab.close(&host, cx);
    other.show(&host, cx);
    assert!(other.writes.is_empty());
}

#[gpui_kit::test]
async fn terminal_paste_sessions(cx: &mut TestAppContext) {
    let (host, cx) = cx.add_window_view(|_, _| Host(None));
    let a = Tab::open(cx);
    let b = Tab::open(cx);
    a.output(ON);
    b.output(OFF);
    let clip = "中\r\nλ\n".repeat(150_000);
    assert!(clip.len() > 0x10_0000);
    let wrapped = format!("\x1b[200~{clip}\x1b[201~");
    let plain = "中\rλ\r".repeat(150_000);
    cx.write_to_clipboard(ClipboardItem::new_string(clip));
    for _ in 0..2 {
        a.show(&host, cx);
        paste(cx);
        a.sent(&wrapped);
        assert!(b.writes.is_empty());
        b.show(&host, cx);
        paste(cx);
        b.sent(&plain);
        assert!(a.writes.is_empty());
    }

    b.output(b"copy");
    b.view.read_with(cx, |view, _| {
        let session = view.session.as_ref().unwrap();
        session.select(0, 0, Side::Left, false);
        session.select(0, 3, Side::Right, true);
    });
    shortcut(cx, "cmd-c", "ctrl-shift-c");
    let copied = cx.read_from_clipboard().unwrap().text().unwrap();
    assert_eq!(copied, "copy");
    b.output(&b"line\r\n".repeat(600));
    b.term.lock().scroll_display(Scroll::Top);
    assert!(b.term.lock().grid().display_offset() > 0);
    paste(cx);
    b.sent("copy");
    assert_eq!(b.term.lock().grid().display_offset(), 0);
    b.close(&host, cx);
    a.show(&host, cx);
    cx.simulate_keystrokes("z");
    a.sent("z");
    a.close(&host, cx);
}

mod cursor;
