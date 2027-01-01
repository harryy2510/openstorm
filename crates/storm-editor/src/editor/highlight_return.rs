use std::cell::Cell;

use gpui_kit::{TestAppContext, VisualTestContext};

use super::*;

type Palette = Vec<Vec<(usize, Hsla)>>;

#[derive(Clone, Default)]
pub(super) struct Palettes {
    paints: Rc<RefCell<Vec<Palette>>>,
    pub(super) incremental: Rc<RefCell<Vec<bool>>>,
}

impl Palettes {
    pub(super) fn record(&self, frame: &Frame) {
        let runs = frame
            .lines
            .iter()
            .map(|(_, line, _)| line.colors.clone())
            .collect();
        self.paints.borrow_mut().push(runs);
    }

    fn draw(&self, cx: &mut VisualTestContext) -> Palette {
        self.paints.borrow_mut().clear();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        self.paints.borrow()[0].clone()
    }
}

fn hold_distant(editor: &Entity<Editor>, cx: &mut VisualTestContext) {
    editor.update(cx, |e, cx| {
        e.held = Some(None);
        e.scroll_by(f64::from(e.layout().metrics.line_height) * 3000., cx);
    });
    cx.run_until_parked();
    editor.read_with(cx, |e, _| {
        assert!(e.layout().visible_lines().start > 2900);
        assert!(e.held.as_ref().unwrap().is_some());
        assert!(e.highlighter.as_ref().unwrap().is_running());
    });
}

fn release(e: &mut Editor, cx: &mut Context<Editor>) {
    let output = e.held.take().unwrap().unwrap();
    e.finish_highlight(output, cx);
}

#[gpui_kit::test]
fn scroll_work_highlight_return_trip(cx: &mut TestAppContext) {
    cx.update(crate::init);
    for mode in ["plain", "folded", "wrapped"] {
        let mut text = String::from("function f() {\n");
        text.push_str(&"  // hidden\n".repeat(500));
        text.push_str("}\n");
        text.push_str(&"const value = 42;\n".repeat(9498));
        if mode == "wrapped" {
            text.insert_str(14, &format!(" // {}", "x".repeat(600)));
        }
        let (editor, cx) = tests::open(cx, &text, Some("main.ts".into()));
        cx.run_until_parked();
        if mode == "folded" {
            editor.update(cx, |e, cx| {
                e.set_caret(17, cx);
                e.fold_scope(cx);
            });
        } else if mode == "wrapped" {
            editor.update(cx, |e, cx| e.set_soft_wrap(true, cx));
        }
        cx.run_until_parked();
        let palettes = Palettes::default();
        #[cfg(feature = "scroll-work")]
        let probe = Probe::new(std::time::Instant::now);
        editor.update(cx, |e, _| {
            let buffer = e.buffer.borrow();
            let visible = e.layout().visible_lines();
            let regions = e.visible_source_lines(&buffer, visible.clone());
            assert_eq!(visible.start, 0);
            if mode == "folded" {
                assert_eq!(regions.len(), 2);
                assert!(regions[1].start > 500);
            } else if mode == "wrapped" {
                assert!(regions[0].len() < visible.len());
            }
            e.palettes = Some(palettes.clone());
            #[cfg(feature = "scroll-work")]
            {
                e.work = Some(probe.clone());
                probe.begin(visible);
            }
        });
        let before = palettes.draw(cx);
        assert!(before[0].len() > 1);
        if mode == "folded" {
            assert!(before[2].len() > 1);
        }
        hold_distant(&editor, cx);
        editor.update(cx, |e, cx| e.scroll_by(-1_000_000., cx));
        cx.run_until_parked();
        assert_eq!(palettes.draw(cx), before);

        let notifications = Rc::new(Cell::new(0));
        let seen = notifications.clone();
        let _watch = editor.update(cx, |_, cx| cx.observe_self(move |_, _| seen.set(1)));
        palettes.paints.borrow_mut().clear();
        editor.update(cx, release);
        assert_eq!(notifications.get(), 0);
        for runs in palettes.paints.borrow().iter() {
            assert_eq!(runs, &before);
        }
        // Force the very next canvas paint without letting a follow-up job run.
        assert_eq!(palettes.draw(cx), before);
        assert_eq!(&*palettes.incremental.borrow(), &[false]);
        #[cfg(feature = "scroll-work")]
        assert_eq!(probe.take().jobs, [1, 0]);

        editor.update(cx, |e, cx| {
            let h = e.highlighter.as_ref().unwrap();
            assert!(!h.is_running());
            assert!(h.structure().is_some());
            e.replace(9..10, "g", cx);
            e.sync_highlights(cx);
        });
        assert_eq!(&*palettes.incremental.borrow(), &[false, true]);
        cx.run_until_parked();
        editor.read_with(cx, |e, _| {
            assert_eq!(e.styled_line(0, 40).kind_at(0), Some(TokenKind::Keyword));
            assert!(e.highlighter.as_ref().unwrap().structure().is_some());
        });
    }
}

#[gpui_kit::test]
fn scroll_work_highlight_return_guards(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let text = "const value = 42;\n".repeat(10_000);
    let (editor, cx) = tests::open(cx, &text, Some("main.ts".into()));
    cx.run_until_parked();
    let palettes = Palettes::default();
    editor.update(cx, |e, _| e.palettes = Some(palettes.clone()));
    hold_distant(&editor, cx);
    editor.update(cx, |e, cx| {
        e.scroll_by(f64::from(e.layout().metrics.line_height) * 3000., cx);
        release(e, cx);
        assert!(e.highlighter.as_ref().unwrap().is_running());
    });
    cx.run_until_parked();
    assert_eq!(&*palettes.incremental.borrow(), &[false, false]);
    editor.read_with(cx, |e, _| {
        assert!(e.layout().visible_lines().contains(&6000));
        assert_eq!(e.styled_line(6000, 40).kind_at(0), Some(TokenKind::Keyword));
    });

    editor.update(cx, |e, cx| e.scroll_by(-1_000_000., cx));
    cx.run_until_parked();
    hold_distant(&editor, cx);
    editor.update(cx, |e, cx| {
        e.scroll_by(-1_000_000., cx);
        e.replace(0..0, "x", cx);
        release(e, cx);
        assert_eq!(e.highlighter.as_ref().unwrap().dropped(), 1);
        assert!(e.highlighter.as_ref().unwrap().is_running());
    });
    cx.run_until_parked();
    editor.read_with(cx, |e, _| {
        assert_ne!(e.styled_line(0, 40).kind_at(1), Some(TokenKind::Keyword));
    });
    hold_distant(&editor, cx);
    editor.update(cx, |e, cx| {
        e.edit_history(false, cx);
        release(e, cx);
    });
    cx.run_until_parked();
    editor.read_with(cx, |e, _| {
        assert_eq!(e.styled_line(0, 40).kind_at(0), Some(TokenKind::Keyword));
    });
    hold_distant(&editor, cx);
    editor.update(cx, |e, cx| {
        assert!(e.reload_from_disk(Buffer::new("// replaced\n"), cx));
        release(e, cx);
        assert!(e.highlighter.as_ref().unwrap().spans().is_empty());
    });
    cx.run_until_parked();
    editor.read_with(cx, |e, _| {
        assert_eq!(e.styled_line(0, 40).kind_at(0), Some(TokenKind::Comment));
        assert_eq!(e.highlighter.as_ref().unwrap().dropped(), 3);
    });
}

fn scroll_past_margin(editor: &Entity<Editor>, cx: &mut VisualTestContext) {
    editor.update(cx, |e, cx| {
        let layout = e.layout();
        let rows = layout.visible_lines().len().max(20) + 5;
        e.scroll_by(f64::from(layout.metrics.line_height) * rows as f64, cx);
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn scroll_work_partial_delivery(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut text = String::from("function f() {\n");
    text.push_str(&"  const value = 42;\n".repeat(500));
    text.push_str("}\n");
    text.push_str(&"const value = 42;\n".repeat(9498));
    for folded in [false, true] {
        let (editor, cx) = tests::open(cx, &text, Some("main.ts".into()));
        cx.run_until_parked();
        if folded {
            editor.update(cx, |e, cx| {
                e.set_caret(17, cx);
                e.fold_scope(cx);
            });
            cx.run_until_parked();
        }
        let palettes = Palettes::default();
        editor.update(cx, |e, _| {
            assert_eq!(e.folds.has_folds(), folded);
            e.palettes = Some(palettes.clone());
        });
        let fresh = palettes.draw(cx);
        assert!(fresh[0].len() > 1 && fresh[8].len() > 1);

        // Start a little beyond one margin. Its leading edge cuts across the
        // original viewport, leaving the first few rows outside the new window.
        scroll_past_margin(&editor, cx);
        palettes.incremental.borrow_mut().clear();
        hold_distant(&editor, cx);
        editor.update(cx, |e, cx| e.scroll_by(-1_000_000., cx));
        cx.run_until_parked();
        let partial = palettes.draw(cx);
        assert_ne!(partial[0], fresh[0]);
        assert_eq!(partial[8], fresh[8]);
        editor.read_with(cx, |e, _| {
            let visible = e.layout().visible_lines();
            let regions = e.visible_source_lines(&e.buffer(), visible);
            assert_eq!(regions.len(), if folded { 2 } else { 1 });
        });

        let notifications = Rc::new(Cell::new(0));
        let seen = notifications.clone();
        let _watch = editor.update(cx, |_, cx| cx.observe_self(move |_, _| seen.set(1)));
        #[cfg(feature = "scroll-work")]
        let probe = Probe::new(std::time::Instant::now);
        palettes.paints.borrow_mut().clear();
        editor.update(cx, |e, cx| {
            #[cfg(feature = "scroll-work")]
            {
                e.work = Some(probe.clone());
                probe.begin(e.layout().visible_lines());
            }
            release(e, cx);
            assert!(e.highlighter.as_ref().unwrap().is_running());
            e.held = Some(None);
        });
        assert_eq!(notifications.get(), 0);
        assert_eq!(&*palettes.incremental.borrow(), &[false, false]);
        for runs in palettes.paints.borrow().iter() {
            assert_eq!(runs, &partial);
        }
        assert_eq!(palettes.draw(cx), partial);
        cx.run_until_parked();
        assert_eq!(notifications.get(), 0);
        assert_eq!(palettes.draw(cx), partial);
        #[cfg(feature = "scroll-work")]
        assert_eq!(probe.take().jobs, [1, 0]);

        editor.update(cx, release);
        cx.run_until_parked();
        assert_eq!(notifications.get(), 1);
        assert_eq!(palettes.draw(cx), fresh);
        assert_eq!(&*palettes.incremental.borrow(), &[false, false]);
        #[cfg(feature = "scroll-work")]
        assert_eq!(probe.take().gap, [0, 1]);
    }
}

#[gpui_kit::test]
fn scroll_work_pending_structure(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut text = String::from("function f() {\n  return 42;\n}\n");
    text.push_str(&"const value = 42;\n".repeat(9997));
    for partial in [false, true] {
        let (editor, cx) = tests::open(cx, &text, Some("main.ts".into()));
        cx.run_until_parked();
        if partial {
            scroll_past_margin(&editor, cx);
        }
        hold_distant(&editor, cx);
        let open = text.find('{').unwrap();
        let close = text.find('}').unwrap();
        editor.update(cx, |e, cx| {
            e.set_caret(open, cx);
            e.sync_brackets(false, cx);
            e.fold_scope(cx);
        });
        cx.run_until_parked();
        editor.update(cx, |e, cx| {
            assert_eq!(e.bracket_offsets(), None);
            assert!(!e.folds.has_folds());
            release(e, cx);
            assert_eq!(e.highlighter.as_ref().unwrap().is_running(), partial);
        });
        cx.run_until_parked();
        editor.read_with(cx, |e, _| {
            assert_eq!(e.bracket_offsets(), Some([open, close]));
            assert!(e.folds.begins_after(0));
        });
    }
}
