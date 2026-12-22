use super::*;

impl Mounted {
    fn launch_watches(&mut self) {
        let adapter = self.root.join("adapter.py");
        let peer = include_str!("../../../../storm-debug/src/watch_adapter.py");
        fs::write(&adapter, peer).unwrap();
        self.panel.update(&mut self.cx, |panel, _| {
            panel.tools.node = Some("/usr/bin/python3".into());
            panel.adapter = Some(adapter);
        });
        self.cx.dispatch_action(DebugCurrentFile);
    }

    fn marker(&mut self, line: &str) {
        self.wait(|s| s.console.back().is_some_and(|last| last.as_ref() == line));
    }

    fn release(&self, index: usize) {
        fs::write(self.root.join(format!("reply-{index}")), "").unwrap();
    }

    fn add_x(&mut self) {
        self.cx.dispatch_action(AddDebugWatch);
        self.cx.simulate_input("x");
        self.cx.simulate_keystrokes("enter");
    }

    fn rendered(&mut self, selector: &'static str) {
        self.cx.run_until_parked();
        assert!(self.cx.debug_bounds(selector).is_some(), "{selector}");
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
    for (i, old, new) in [
        (1, "watch-0-x = old", "watch-0-x = rejected"),
        (2, "watch-0-x = rejected", "watch-0-x = fresh"),
    ] {
        run.rendered(old);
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
        run.rendered("watch-0-x");
        run.panel.update(&mut run.cx, |panel, cx| {
            assert_eq!(panel.watches, ["x"]);
            assert_eq!(panel.watch_revision, queued.watch_revision + 2);
            // Main 0a5be55, debug_panel.rs:309-334, against the same snapshot.
            let expression = &panel.watches[0];
            let cached = queued.watches.iter().find(|row| &row.name == expression);
            let stale = cached.map_or_else(
                || expression.clone(),
                |row| format!("{expression} = {}", row.value),
            );
            assert_eq!(format!("watch-0-{stale}"), old);
            let view = cx.entity();
            cx.defer(move |cx| view.update(cx, |p, cx| p.apply_snapshot(queued, cx)));
        });
        run.rendered("watch-0-x");
        run.panel.read_with(&run.cx, |panel, _| {
            assert_eq!(panel.state.watches.len(), 1);
            panel.session.as_ref().unwrap().hold_watch_drain(false);
        });
        run.marker(&format!("reply-{i}"));
        run.rendered("watch-0-x");
        run.release(i);
        run.wait(|s| s.watches.len() == 1 && s.watch_revision == 1 + 2 * i as u64);
        run.rendered(new);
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
        if i > 0 {
            run.rendered("watch-0-w0");
        }
    }
    run.rendered("watch-0-w0 = value-0");
    run.rendered("watch-1-w1 = value-1");
    run.stop();
}
