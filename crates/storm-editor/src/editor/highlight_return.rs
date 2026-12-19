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
