use std::sync::atomic::Ordering;

use super::*;
use crate::session::{KEY_BYTES, KEY_LIMIT};

const APPLICATION: &[u8] = b"\x1b[?1h";
const NORMAL: &[u8] = b"\x1b[?1l";

impl Tab {
    fn cursor_mode(&self, cx: &VisualTestContext) -> Option<bool> {
        self.view.read_with(cx, |view, _| {
            view.screen
                .as_ref()
                .map(|screen| screen.mode.contains(TermMode::APP_CURSOR))
        })
    }

    fn cursors(&self, cx: &mut VisualTestContext, prefix: &str) {
        for (key, suffix) in [
            ("up", "A"),
            ("down", "B"),
            ("right", "C"),
            ("left", "D"),
            ("home", "H"),
            ("end", "F"),
        ] {
            shortcut(cx, key, key);
            self.sent(&format!("{prefix}{suffix}"));
        }
    }
}

#[gpui_kit::test]
async fn terminal_cursor_before_paint(cx: &mut TestAppContext) {
    let (host, cx) = cx.add_window_view(|_, _| Host(None));
    let tab = Tab::open(cx);
    tab.show(&host, cx);
    tab.output(APPLICATION);
    assert_eq!(tab.cursor_mode(cx), Some(false));
    tab.cursors(cx, "\x1bO");

    assert_eq!(tab.frame(cx), None);
    tab.output(NORMAL);
    assert_eq!(tab.cursor_mode(cx), Some(true));
    tab.cursors(cx, "\x1b[");

    let fresh = Tab::open(cx);
    fresh.output(APPLICATION);
    fresh.locked(|| fresh.show(&host, cx));
    assert_eq!(fresh.cursor_mode(cx), None);
    fresh.cursors(cx, "\x1bO");
    assert!(tab.writes.is_empty());
}

#[gpui_kit::test]
async fn terminal_cursor_busy(cx: &mut TestAppContext) {
    let (host, cx) = cx.add_window_view(|_, _| Host(None));
    let tab = Tab::open(cx);
    let next = Tab::open(cx);
    tab.show(&host, cx);
    let pending = tab
        .view
        .read_with(cx, |view, _| view.session.as_ref().unwrap().pending.clone());
    for (old, change, prefix) in [(false, APPLICATION, "\x1bO"), (true, NORMAL, "\x1b[")] {
        tab.output(change);
        assert_eq!(tab.cursor_mode(cx), Some(old));
        tab.locked(|| {
            for key in ["up", "x", "end"] {
                shortcut(cx, key, key);
            }
            assert!(tab.writes.is_empty());
        });
        await_condition("ordered cursor input", || {
            pending.load(Ordering::Acquire) == 0
        });
        for bytes in [format!("{prefix}A"), "x".into(), format!("{prefix}F")] {
            assert_eq!(tab.writes.try_recv().unwrap(), bytes.as_bytes());
        }
        assert!(tab.writes.is_empty());
        assert_eq!(tab.frame(cx), None);
    }

    assert_eq!(KEY_LIMIT, 64);
    cx.write_to_clipboard(ClipboardItem::new_string(CLIP.into()));
    tab.output(ON);
    let both = Some("Terminal busy. Key not sent. Paste again.");
    tab.locked(|| {
        for _ in 0..KEY_LIMIT {
            shortcut(cx, "home", "home");
        }
        shortcut(cx, "end", "end");
        assert_eq!(pending.load(Ordering::Acquire), KEY_LIMIT);
        let notice = tab.frame(cx);
        assert_eq!(notice.as_deref(), Some("Terminal busy. Key not sent."));
        paste(cx);
        assert_eq!(tab.frame(cx).as_deref(), both);
        assert!(tab.writes.is_empty());
    });
    await_condition("bounded input drain", || {
        pending.load(Ordering::Acquire) == 0
    });
    for _ in 0..KEY_LIMIT {
        assert_eq!(tab.writes.try_recv().unwrap(), b"\x1b[H");
    }
    assert!(tab.writes.is_empty());
    assert_eq!(tab.frame(cx).as_deref(), both);
    paste(cx);
    tab.sent(WRAPPED);
    let notice = tab.frame(cx);
    assert_eq!(notice.as_deref(), Some("Terminal busy. Key not sent."));
    shortcut(cx, "x", "x");
    tab.sent("x");
    assert_eq!(tab.frame(cx), None);

    let reader = Arc::downgrade(&tab.term);
    let writes = tab.writes.clone();
    tab.locked(|| {
        tab.view.read_with(cx, |view, _| {
            let session = view.session.as_ref().unwrap();
            let oversized = crate::input::Key::Bytes(vec![0; KEY_BYTES + 1]);
            assert!(!session.key(oversized));
        });
        shortcut(cx, "left", "left");
        tab.view.update(cx, |view, _| drop(view.session.take()));
        next.show(&host, cx);
        shortcut(cx, "down", "down");
        next.sent("\x1b[B");
    });
    drop(tab);
    await_condition("busy session released", || reader.upgrade().is_none());
    assert!(writes.is_closed() && writes.is_empty());
    assert!(next.writes.is_empty());
}

#[gpui_kit::test]
async fn terminal_cursor_sessions(cx: &mut TestAppContext) {
    let (host, cx) = cx.add_window_view(|_, _| Host(None));
    let a = Tab::open(cx);
    let b = Tab::open(cx);
    cx.write_to_clipboard(ClipboardItem::new_string(CLIP.into()));
    for swap in [false, true, false] {
        for (tab, other, app) in [(&a, &b, !swap), (&b, &a, swap)] {
            tab.show(&host, cx);
            tab.output(if app { APPLICATION } else { NORMAL });
            tab.output(if app { ON } else { OFF });
            tab.output(&b"row\r\n".repeat(600));
            tab.term.lock().scroll_display(Scroll::Top);
            assert!(tab.term.lock().grid().display_offset() > 0);
            shortcut(cx, "right", "right");
            tab.sent(if app { "\x1bOC" } else { "\x1b[C" });
            assert_eq!(tab.term.lock().grid().display_offset(), 0);
            shortcut(cx, "shift-up", "shift-up");
            tab.sent("\x1b[1;2A");
            shortcut(cx, "λ", "λ");
            tab.sent("λ");
            cx.update(|window, cx| {
                assert!(!window.dispatch_keystroke(Keystroke::parse("cmd-up").unwrap(), cx));
            });
            paste(cx);
            tab.sent(if app { WRAPPED } else { PLAIN });
            assert!(other.writes.is_empty());
        }
    }
}
