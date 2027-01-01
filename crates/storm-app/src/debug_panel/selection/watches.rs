use super::*;

impl Mounted {
    pub(super) fn launch_watches(&mut self) {
        let adapter = self.root.join("adapter.py");
        let peer = include_str!("../../../../storm-debug/src/watch_adapter.py");
        fs::write(&adapter, peer).unwrap();
        self.panel.update(&mut self.cx, |panel, _| {
            panel.tools.node = Some("/usr/bin/python3".into());
            panel.adapter = Some(adapter);
        });
        self.cx.dispatch_action(DebugCurrentFile);
    }

    pub(super) fn marker(&mut self, line: &str) {
        self.wait(|s| s.console.back().is_some_and(|last| last.as_ref() == line));
    }

    pub(super) fn release(&self, index: usize) {
        fs::write(self.root.join(format!("reply-{index}")), "").unwrap();
    }

    pub(super) fn add_x(&mut self) {
        self.cx.dispatch_action(AddDebugWatch);
        self.cx.simulate_input("x");
        self.cx.simulate_keystrokes("enter");
    }

    pub(super) fn frame(&mut self) -> Vec<(usize, String)> {
        let probe = self.panel.read_with(&self.cx, |p, _| p.watch_paint.clone());
        self.cx.update(|window, cx| {
            drop(probe.take());
            window.refresh();
            window.draw(cx).clear(cx);
            probe.take()
        })
    }

    pub(super) fn rendered(&mut self, phase: &str, expected: &str) {
        let rows = self.frame();
        println!("watch {phase}: {rows:?}");
        assert_eq!(rows, [(0, expected.to_owned())]);
    }

    fn ordered_rows(&mut self, expected: &[String]) {
        let scroll = self.panel.read_with(&self.cx, |p, _| p.scroll.clone());
        let mut next = 0;
        while next < expected.len() {
            scroll.scroll_to_item_strict(next, ScrollStrategy::Top);
            let rows = self.frame();
            assert!(rows.iter().any(|(index, _)| *index == next), "{rows:?}");
            let first = rows[0].0;
            for (offset, (index, text)) in rows.iter().enumerate() {
                assert_eq!(*index, first + offset);
                assert_eq!(text, &expected[*index]);
            }
            next = first + rows.len();
        }
    }
}

#[gpui_kit::test]
async fn debug_watch_readd(cx: &mut TestAppContext) {
    let mut run = Mounted::open(cx, "").await;
    run.add_x();
    run.launch_watches();
    run.marker("reply-0");
    run.release(0);
    run.wait(|s| s.watches.len() == 1);
    run.add_x(); // reopen Watches after the automatic Stack navigation
    let value = (1, "x = old", "x = rejected");
    let rejection = (2, "x = rejected", "x = fresh");
    for (i, old, new) in [value, rejection] {
        run.rendered("before removal", old);
        let queued = run.panel.read_with(&run.cx, |panel, _| {
            panel.session.as_ref().unwrap().hold_watch_drain(true);
            assert_eq!(panel.state.pause_revision, 1);
            panel.state.clone()
        });
        let remove = run.cx.debug_bounds("remove-watch-0").unwrap().center();
        run.cx.simulate_click(remove, Default::default());
        run.panel.read_with(&run.cx, |panel, _| {
            assert!(panel.watches.is_empty());
        });
        run.add_x();
        let before_drain = "x";
        run.rendered("re-added", before_drain);
        run.panel.update(&mut run.cx, |panel, cx| {
            assert_eq!(panel.watches, ["x"]);
            assert_eq!(panel.watch_revision, queued.watch_revision + 2);
            let view = cx.entity();
            cx.defer(move |cx| view.update(cx, |p, cx| p.apply_snapshot(queued, cx)));
        });
        run.cx.run_until_parked();
        run.rendered("queued refresh", before_drain);
        run.panel.read_with(&run.cx, |panel, _| {
            assert_eq!(panel.state.watches.len(), 1);
            panel.session.as_ref().unwrap().hold_watch_drain(false);
        });
        run.marker(&format!("reply-{i}"));
        run.rendered("pending", "x");
        run.release(i);
        run.wait(|s| s.watches.len() == 1 && s.watch_revision == 1 + 2 * i as u64);
        run.rendered("reply", new);
    }
    run.marker("complete");
    run.stop();
}

#[gpui_kit::test]
async fn debug_watch_progress(cx: &mut TestAppContext) {
    let mut run = Mounted::open(cx, "").await;
    fs::write(run.root.join("progress"), "").unwrap();
    let mut names: Vec<_> = (0..15).map(|i| format!("w{i}")).collect();
    names.push("é".repeat(512));
    run.panel.update(&mut run.cx, |panel, cx| {
        panel.add_watch(format!("{}a", names[15]), cx);
        assert!(panel.watches.is_empty());
        assert!(panel.error.is_some());
        for name in &names {
            panel.add_watch(name.clone(), cx);
        }
        assert_eq!(panel.watches, names);
    });
    run.launch_watches();
    run.marker("reply-15");
    run.panel.update(&mut run.cx, |panel, cx| {
        panel.set_tab(Tab::Watches, cx);
        panel.add_watch("seventeenth".into(), cx);
        assert!(panel.error.is_some());
        assert_eq!(panel.watches, names);
    });
    let mut expected = names.clone();
    run.ordered_rows(&expected);
    for i in (0..16).rev() {
        run.release(i);
        if i > 0 {
            run.marker(&format!("reply-{}", i - 1));
        } else {
            run.marker("complete");
        }
        let value = if i >= 14 {
            format!("{}a", i.to_string().repeat(511))
        } else {
            format!("value-{i}")
        };
        expected[i] = format!("{} = {value}", names[i]);
        run.ordered_rows(&expected);
        run.panel.update(&mut run.cx, |panel, cx| {
            assert_eq!(panel.state.watches.len(), 16 - i);
            let revision = panel.watch_revision;
            panel.add_watch(names[i].clone(), cx);
            assert_eq!(panel.watch_revision, revision);
            assert_eq!(panel.row_count(), 16);
            for (index, text) in expected.iter().enumerate() {
                assert_eq!(panel.watch_text(index).as_ref(), Some(text));
            }
        });
        run.ordered_rows(&expected);
    }
    run.stop();
}

#[gpui_kit::test]
async fn debug_sibling_panel(cx: &mut TestAppContext) {
    let mut run = Mounted::open(cx, "").await;
    fs::write(run.root.join("siblings"), "").unwrap();
    run.launch_watches();
    run.marker("show B");
    let b = run.panel.update(&mut run.cx, |panel, _| {
        assert_eq!(panel.state.variables[0].value, "B1");
        panel.hold_refresh = true;
        panel.state.pause_revision
    });
    drop(run.frame());
    let button = run.cx.debug_bounds("debug-Continue").unwrap().center();
    run.cx.simulate_click(button, Default::default());

    // Let the worker return to A before delivering that snapshot to the panel.
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let state = run.panel.read_with(&run.cx, |panel, _| {
            panel.session.as_ref().unwrap().changes_since(None).unwrap()
        });
        if state
            .console
            .back()
            .is_some_and(|s| s.as_ref() == "reply-0")
        {
            assert_eq!(state.status, DebugStatus::Paused);
            assert!(state.pause_revision > b);
            assert_eq!(state.frames[0].name, "A2");
            assert_eq!(state.variables[0].value, "A2");
            break;
        }
        assert!(Instant::now() < deadline, "{state:?}");
        thread::sleep(Duration::from_millis(10));
    }
    run.cx.dispatch_action(DebugStepOver);
    run.cx.simulate_click(button, Default::default());
    run.panel.update(&mut run.cx, |panel, cx| {
        assert_eq!(panel.state.pause_revision, b);
        panel.hold_refresh = false;
        panel.refresh(cx);
    });
    run.release(0);
    run.marker("show A");
    run.panel.read_with(&run.cx, |panel, _| {
        assert_eq!(panel.state.status, DebugStatus::Paused);
        assert_eq!(panel.state.variables[0].value, "A2");
    });
    run.cx.dispatch_action(DebugContinue);
    run.marker("resumed A");
    run.wait(|state| state.status == DebugStatus::Running);
    run.stop();
}
