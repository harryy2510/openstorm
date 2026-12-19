use super::*;
use gpui_kit::TestAppContext;

#[gpui_kit::test]
fn scroll_work_counts(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let text = "const value = 42;\n".repeat(300);
    let other = cx.new(|cx| Editor::new(Buffer::new(&text), Some("other.ts".into()), cx));
    let (editor, cx) = super::tests::open(cx, &text, Some("main.ts".into()));
    cx.run_until_parked();
    let probe = Probe::new(std::time::Instant::now);
    let frames = Rc::new(RefCell::new(Vec::new()));
    editor.update(cx, |editor, _| {
        editor.highlighter = Some(Highlighter::new(Language::TypeScript));
        editor.viewport.take();
        editor.held = Some(None);
        editor.work = Some(probe.clone());
        let observer = probe.clone();
        let seen = frames.clone();
        editor.set_paint_probe(Some(Rc::new(move |_| {
            seen.borrow_mut().push(observer.take());
        })));
    });

    for step in 1..=3 {
        let before = editor.read_with(cx, |e, _| e.layout().visible_lines());
        assert!(before.len() > 10);
        frames.borrow_mut().clear();
        probe.begin(before.clone());
        other.update(cx, |e, cx| {
            e.highlighter = Some(Highlighter::new(Language::TypeScript));
            e.sync_highlights(cx);
        });
        editor.update(cx, |e, cx| {
            e.scroll_by(f64::from(e.layout().metrics.line_height) * 10., cx);
            if step == 3 {
                let stale = e.held.take().unwrap().unwrap();
                e.edit_buffer(0..0, " ", cx);
                e.finish_highlight(stale, cx);
                assert_eq!(e.highlighter.as_ref().unwrap().dropped(), 1);
                // Hold the replacement before the executor delivers it.
                e.held = Some(None);
            }
        });
        cx.run_until_parked();
        let after = editor.read_with(cx, |e, _| e.layout().visible_lines());
        assert_eq!(after.start, step * 10);
        let overlap = after.clone().filter(|row| before.contains(row)).count();
        assert_eq!(after.len() - overlap, 10);
        assert!(overlap > 0);
        // Only step two shares the previous revision and syntax window.
        let expected = [10, if step == 2 { 0 } else { overlap }];
        let frames = frames.borrow();
        let work = &frames[0];
        assert_eq!(work.text, expected);
        assert_eq!(work.gutter, expected);
        assert_eq!(work.reused, if step == 2 { overlap } else { 0 });
        assert_eq!(work.jobs, [usize::from(step != 2), 0]);
        assert_eq!(work.gap, [0, 0]);
        for extra in &frames[1..] {
            assert_eq!(extra.reused, 0);
            assert_eq!(extra.jobs, [0, 0]);
            assert_eq!(extra.gap, [0, 0]);
        }
        assert!(work.reads >= 6);
        assert!(editor.read_with(cx, |e, _| e.held.as_ref().unwrap().is_some()));
    }
    let gap = probe.take();
    assert_eq!(gap.jobs, [0, 0]);
    assert_eq!(gap.gap, [0, 0]);
    editor.update(cx, |editor, cx| {
        let output = editor.held.take().unwrap().unwrap();
        editor.finish_highlight(output, cx);
    });
    cx.run_until_parked();
    let frames = frames.borrow();
    assert_eq!(frames.iter().map(|w| w.gap[1]).sum::<usize>(), 1);
    assert_eq!(frames.iter().map(|w| w.gap[0]).sum::<usize>(), 0);
}

#[gpui_kit::test]
fn scroll_work_cached_final_row(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let (editor, cx) = super::tests::open(cx, &"row\n".repeat(10), None);
    cx.run_until_parked();
    let probe = Probe::new(std::time::Instant::now);
    let frames = Rc::new(RefCell::new(Vec::new()));
    editor.update(cx, |e, cx| {
        let before = e.layout().visible_lines();
        assert_eq!(before, 0..11);
        probe.begin(before);
        e.work = Some(probe.clone());
        let seen = frames.clone();
        e.set_paint_probe(Some(Rc::new(move |_| {
            seen.borrow_mut().push(probe.take());
        })));
        e.scroll_by(f64::from(e.layout().metrics.line_height) * 10., cx);
    });
    cx.run_until_parked();
    let after = editor.read_with(cx, |e, _| e.layout().visible_lines());
    assert_eq!(after, 10..11);
    let frames = frames.borrow();
    let work = &frames[0];
    assert_eq!(work.text, [0, 0]);
    assert_eq!(work.gutter, [0, 0]);
    assert_eq!(work.reused, 1);
    assert!(work.reads >= 6);
}
