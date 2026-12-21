
#[gpui_kit::test]
fn live_mount_delivery(cx: &mut TestAppContext) {
    use crate::recorder::{Event::*, Outcome::*};
    use std::time::Instant;
    cx.update(crate::init);
    let text = "const value = 42;\n".repeat(10_000);
    let (editor, cx) = super::tests::open(cx, &text, None);
    cx.simulate_resize(size(px(1000.), px(800.)));
    cx.run_until_parked();
    live::install(false, None, || panic!("wall off"), || panic!("cpu off"));
    let gate = live::Gate::arm();
    editor.update(cx, |e, cx| {
        e.configure_scroll_control(None);
        CLEAR_VIEWPORT
        e.highlighter = Some(Highlighter::new(Language::TypeScript));
        cx.notify();
    });
    cx.run_until_parked();
    live::inspect(|v| assert!(matches!(v.as_slice(), [Request(1, 0, 0, _, 0), Start(1)])));
    editor.update(cx, |e, cx| {
        e.edit_buffer(0..0, " ", cx);
    });
    let first = Rc::new(std::cell::Cell::new(None));
    gate.release();
    cx.run_until_parked();
    editor.update(cx, |e, cx| {
        let h = e.highlighter.as_ref().unwrap();
        assert_eq!((h.dropped(), h.cancelled()), (1, 1));
        let expected: Vec<_> = h.spans().iter().map(|s|
            [s.range.start as u32, s.range.end as u32, s.kind as u32]).collect();
        assert!(expected.len() > 10);
        live::inspect(|v| {
            assert!(matches!(v.as_slice(), [
                Request(1, 0, 0, _, 0), Start(1), Cancel(1), Finish(1, false),
                Receive(1, 0, None), Resync(1, 1, Cancelled, yes), Request(2, 1, 0, _, 1),
                Invalidate(1, false), Start(2), Finish(2, true), Receive(2, 1, Some(spans)),
                Resync(2, 1, Accepted, no), Invalidate(2, true)
            ] if yes.get() == Some(&true) && no.get() == Some(&false)
                && spans.as_ref() == expected.as_slice()));
        });
        assert_eq!(live::view()[0], 2);
        live::initial();
        let seen = first.clone();
        e.set_paint_probe(Some(Rc::new(move |_| {
            if live::moving() {
                let stop = Instant::now();
                seen.set(Some(live::view()));
                live::painted(Some(stop));
            }
        })));
        live::dispatch(Instant::now());
        e.scroll_by(f64::from(e.metrics.line_height) * 10., cx);
    });
    cx.run_until_parked();
    let v = first.get().unwrap();
    assert_eq!(v[0], 2);
    assert_eq!(v[4], if std::env::var("REUSE_PATH").unwrap() == "R" { 26 } else { 0 });
    editor.update(cx, |e, cx| {
        e.held = Some(None);
        e.edit_buffer(0..0, " ", cx);
        e.sync_highlights(cx);
    });
    cx.run_until_parked();
    let pending = live::Gate::arm();
    editor.update(cx, |e, cx| {
        let stale = e.held.take().unwrap().unwrap();
        assert!(e.highlighter.as_ref().unwrap().accepts(&stale));
        e.edit_buffer(0..0, " ", cx);
        e.finish_highlight(stale, cx);
        assert_eq!(e.highlighter.as_ref().unwrap().dropped(), 2);
    });
    cx.run_until_parked();
    live::inspect(|v| assert!(matches!(v.as_slice(), [
        .., Request(3, 2, _, _, 0), Start(3), Finish(3, true), Cancel(3),
        Receive(3, 2, Some(_)), Resync(3, 3, Stale, child), Request(4, 3, _, _, 3),
        Invalidate(3, false), Start(4)
    ] if child.get() == Some(&true))));
    assert_eq!(live::view()[0], 2);
    pending.release();
    cx.run_until_parked();
    assert_eq!(live::view()[0], 4);
}
