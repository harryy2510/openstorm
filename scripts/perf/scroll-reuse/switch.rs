    #[gpui_kit::test]
    fn reuse_scroll_switch(cx: &mut TestAppContext) {
        use std::fmt::Write as _;
        cx.update(crate::init);
        let mode = std::env::var("REUSE_PATH").unwrap();
        let reuse = mode == "R";
        let text: String = (0..500).map(|i| format!("const v{i} = {i};\n")).collect();
        let (editor, cx) = open_ts(cx, &text);
        cx.run_until_parked();
        let mut output = String::new();
        let mut snapshot = |cx: &mut VisualTestContext, marked: bool| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let red = gpui_kit::solid_background(rgb(0xe14f55));
                let dots = window.painted_quads().iter().filter(|q| q.background == red)
                    .map(|q| q.bounds).collect::<Vec<_>>();
                assert_eq!(!dots.is_empty(), marked);
                writeln!(output, "{dots:?}").unwrap();
                let e = editor.read(cx);
                let current = e.viewport.borrow();
                let v = current.as_ref().unwrap();
                assert_eq!(v.visible, e.layout().visible_lines());
                for (i, line, number) in v.lines.iter() {
                    let n = &number.as_ref().unwrap().text;
                    assert_eq!(n.as_str(), (i + 1).to_string());
                    writeln!(output, "{i} {} {:?} {}", line.text, line.colors, n.as_str()).unwrap();
                }
                v.lines.clone()
            })
        };
        let mut last = snapshot(cx, false);
        for delta in [10., -10.] {
            editor.update(cx, |e, cx| {
                e.scroll_by(delta * f64::from(e.metrics.line_height), cx);
            });
            let next = snapshot(cx, false);
            assert_eq!(next[0].0, if delta > 0. { 10 } else { 0 });
            let mut overlap = 0;
            for (i, line, number) in next.iter() {
                assert_eq!(line.text, format!("const v{i} = {i};"));
                if let Some((_, old, Some(gutter))) = last.iter().find(|r| r.0 == *i) {
                    overlap += 1;
                    assert_eq!(Rc::ptr_eq(line, old), reuse);
                    assert_eq!(Rc::ptr_eq(number.as_ref().unwrap(), gutter), reuse);
                }
            }
            assert!(overlap > 0);
            assert_eq!(overlap, next.len() - 10);
            last = next;
        }
        editor.update(cx, |e, cx| {
            e.held = Some(None);
            e.insert_text("// ", cx);
            e.sync_highlights(cx);
        });
        let edited = snapshot(cx, false);
        assert!(edited[0].1.text.starts_with("// const"));
        assert!(!Rc::ptr_eq(&last[0].1, &edited[0].1));
        editor.update(cx, |e, cx| {
            let stale = e.held.take().unwrap().unwrap();
            e.insert_text("x", cx);
            let dropped = e.highlighter.as_ref().unwrap().dropped();
            e.finish_highlight(stale, cx);
            assert_eq!(e.highlighter.as_ref().unwrap().dropped(), dropped + 1);
            e.held = Some(None);
        });
        let pending = snapshot(cx, false);
        editor.update(cx, |e, cx| {
            let good = e.held.take().unwrap().unwrap();
            assert!(e.highlighter.as_ref().unwrap().accepts(&good));
            e.finish_highlight(good, cx);
            assert!(e.viewport.borrow().is_none());
        });
        let colored = snapshot(cx, false);
        assert_eq!(pending[0].1.text, colored[0].1.text);
        assert_ne!(pending[0].1.colors, colored[0].1.colors);
        editor.update(cx, |e, cx| e.set_breakpoints(Some(Arc::new(BTreeSet::from([2]))), cx));
        let marked = snapshot(cx, true);
        assert_eq!(Rc::ptr_eq(&colored[1].1, &marked[1].1), reuse);
        editor.update(cx, |e, cx| e.set_breakpoints(None, cx));
        snapshot(cx, false);
        std::fs::write(std::env::var("SWITCH_OUTPUT").unwrap(), output).unwrap();
    }
