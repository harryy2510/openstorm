use std::{cell::Cell, rc::Rc};

use serde_json::json;

use super::*;

const DISK: &str = "disk\n😀target";

fn paused(path: &Path, caller: &Path, reference: u32) -> DebugState {
    let frames = json!([
        {"id": 9, "name": "live", "line": 2, "column": 3,
         "source": {"path": path, "sourceReference": reference}},
        {"id": 4, "name": "caller", "line": 1, "column": 3,
         "source": {"path": caller}}
    ]);
    DebugState {
        status: DebugStatus::Paused,
        pause_revision: 1,
        frames: serde_json::from_value(frames).unwrap(),
        ..DebugState::default()
    }
}

impl Mounted {
    fn navigation_events(&mut self) -> (Rc<Cell<usize>>, Subscription) {
        let events = Rc::new(Cell::new(0));
        let count = events.clone();
        let subscription = self.cx.update(|_, cx| {
            cx.subscribe(&self.panel, move |_, _: &SourceFrame, _| {
                count.set(count.get() + 1);
            })
        });
        (events, subscription)
    }

    fn deliver(&mut self, snapshot: DebugState) {
        self.panel.update(&mut self.cx, |panel, cx| {
            panel.apply_snapshot(snapshot, cx);
        });
        self.cx.run_until_parked();
    }

    fn stack(&mut self) -> Vec<(usize, String)> {
        self.panel.update(&mut self.cx, |panel, cx| {
            panel.set_tab(Tab::Stack, cx);
        });
        let rows = self.frame();
        println!("painted stack {rows:?}");
        assert_eq!(rows.len(), 2);
        rows
    }

    fn press_row(&mut self, selector: &'static str) {
        let point = self.cx.debug_bounds(selector).unwrap().center();
        self.cx.simulate_click(point, Default::default());
        self.cx.run_until_parked();
    }

    fn editor_at(&mut self, path: &Path, tabs: usize, caret: usize, text: &str, dirty: bool) {
        self.window
            .update(&mut self.cx, |view, _, cx| {
                assert!(view.pending_opens.is_empty());
                assert_eq!(view.tabs().active_path(), Some(path));
                assert_eq!(view.tabs().len(), tabs);
                let editor = view.editor().unwrap().read(cx);
                assert_eq!(editor.caret(), caret);
                assert_eq!(editor.buffer().rope(), text);
                assert_eq!(editor.buffer().is_modified(), dirty);
            })
            .unwrap();
    }
}

#[gpui_kit::test]
async fn debug_adapter_source(cx: &mut TestAppContext) {
    let mut run = Mounted::open(cx, "keep").await;
    let keep = run.root.join("debug.cjs");
    let path = run.root.join("disk.js");
    fs::write(&path, DISK).unwrap();
    run.cx.dispatch_action(ShowDebugger);
    let (events, _subscription) = run.navigation_events();
    run.deliver(paused(&path, &keep, 1));
    let rows = run.stack();
    assert_eq!(events.get(), 0, "automatic navigation to adapter source");
    run.editor_at(&keep, 1, 0, "keep", false);
    run.press_row("stack-0");
    assert_eq!(events.get(), 0, "Stack navigation to adapter source");
    run.editor_at(&keep, 1, 0, "keep", false);
    assert!(rows[0].1.starts_with("Adapter source unavailable · live"));
}

#[gpui_kit::test]
async fn debug_adapter_source_dirty(cx: &mut TestAppContext) {
    let mut run = Mounted::open(cx, "keep").await;
    let keep = run.root.join("debug.cjs");
    let path = run.root.join("disk.js");
    fs::write(&path, DISK).unwrap();
    let (events, _subscription) = run.navigation_events();
    run.add_x();
    run.launch_watches();
    run.marker("reply-0");
    for dirty in [false, true] {
        let (active, tabs, caret, text, value) = if dirty {
            run.window
                .update(&mut run.cx, |view, _, cx| {
                    view.open_file_at(path.clone(), None, cx);
                })
                .unwrap();
            run.cx.run_until_parked();
            run.cx.simulate_keystrokes("x");
            run.editor_at(&path, 2, 1, "xdisk\n😀target", true);
            run.release(0);
            run.marker("complete");
            (&path, 2, 1, "xdisk\n😀target", "x = edited")
        } else {
            (&keep, 1, 0, "keep", "x = live")
        };
        assert_eq!(events.get(), 0);
        run.editor_at(active, tabs, caret, text, dirty);
        run.rendered("variables", value);
        let rows = run.stack();
        assert!(rows[0].1.starts_with("Adapter source unavailable · live"));
        assert!(rows[0].1.ends_with("disk.js:2"));
        run.press_row("stack-0");
        assert_eq!(events.get(), 0);
        run.editor_at(active, tabs, caret, text, dirty);
        run.panel.update(&mut run.cx, |panel, cx| {
            panel.set_tab(Tab::Watches, cx);
        });
        run.rendered("watches", value);
    }
    run.stop();
}

#[gpui_kit::test]
async fn debug_disk_frame(cx: &mut TestAppContext) {
    let mut run = Mounted::open(cx, "keep").await;
    let path = run.root.join("disk.js");
    let caller = run.root.join("caller.js");
    fs::write(&path, DISK).unwrap();
    fs::write(&caller, "caller").unwrap();
    run.cx.dispatch_action(ShowDebugger);
    let (events, _subscription) = run.navigation_events();
    run.deliver(paused(&path, &caller, 1));
    run.stack();
    run.press_row("stack-1");
    run.editor_at(&caller, 2, 2, "caller", false);
    assert_eq!(events.get(), 1);
    let mut next = paused(&path, &caller, 0);
    next.pause_revision = 2;
    run.deliver(next.clone());
    run.editor_at(&path, 3, 6, DISK, false);
    assert_eq!(events.get(), 2);
    next.revision += 1;
    run.deliver(next);
    assert_eq!(events.get(), 2);
}
