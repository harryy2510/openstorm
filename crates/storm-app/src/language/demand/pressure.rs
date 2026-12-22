use std::cell::Cell;

use gpui_kit::{Entity, Global};

use super::*;
use crate::project_runtime::on_memory_pressure;

struct Evictions {
    backgrounds: [(Entity<MainWindow>, Arc<AtomicBool>); 2],
    count: Cell<usize>,
}

impl Global for Evictions {}

impl MainWindow {
    // Both index implementations call this just before taking the index.
    pub(crate) fn observe_pressure_eviction(&self, cx: &Context<Self>) {
        let Some(probe) = cx.try_global::<Evictions>() else {
            return;
        };
        for (window, token) in &probe.backgrounds {
            let view = if window.entity_id() == cx.entity_id() {
                self
            } else {
                window.read(cx)
            };
            assert!(token.load(Ordering::Acquire));
            assert!(!view.runtime.has_grace_timer());
        }
        probe.count.set(probe.count.get() + 1);
    }
}

impl Project {
    async fn indexed(cx: &mut TestAppContext) -> (Self, u32) {
        let mut app = Self::new(cx).await;
        let root = app.root.clone();
        fs::write(root.join("a.ts"), A).unwrap();
        fs::write(root.join("b.ts"), B).unwrap();
        app.update(|view, cx| view.start_project_index(root, cx));
        app.cx.run_until_parked();
        for name in ["a.ts", "b.ts"] {
            let path = app.root.join(name);
            app.update(|view, cx| view.open_file(path, cx));
            app.cx.run_until_parked();
        }
        app.indexes(true);
        let pid = app.hover("a.ts");
        (app, pid)
    }

    fn indexes(&mut self, present: bool) {
        let root = self.root.clone();
        self.update(|view, _| {
            assert_eq!(view.project_facts().is_some(), present);
            let (_, files) = view.project_find_inputs().unwrap();
            if !present {
                assert!(files.is_empty());
            }
            for name in ["a.ts", "b.ts"] {
                assert_eq!(view.file_facts(&root.join(name)).is_some(), present);
                let path = Path::new(name);
                let found = files.iter().any(|file| file.relative_path() == path);
                assert_eq!(found, present);
            }
        });
    }

    fn background(&mut self) -> (Entity<MainWindow>, Arc<AtomicBool>) {
        self.indexes(true);
        self.update(|view, cx| {
            assert!(!view.runtime.active);
            assert!(view.runtime.has_grace_timer());
            assert!(!view.language.stopped.load(Ordering::Acquire));
            (cx.entity(), Arc::clone(&view.language.stopped))
        })
    }

    fn hold_work(&mut self) -> mpsc::Receiver<Completion> {
        let (done, finished) = mpsc::channel();
        self.update(|view, _| view.language.threaded_batch = Some(done));
        finished
    }
}

#[gpui_kit::test]
async fn pressure_suspend_order(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let task = cx.update(|cx| crate::open(None, cx));
    cx.run_until_parked();
    let launcher = task.await.unwrap();
    for reverse in [false, true] {
        let (mut a, first) = Project::indexed(cx).await;
        let (mut b, second) = Project::indexed(cx).await;
        let (mut focused, live) = Project::indexed(cx).await;
        if reverse {
            b.activate();
            a.activate();
        } else {
            a.activate();
            b.activate();
        }
        // Keep the live session in a batch awaiting foreground delivery.
        let busy = if reverse { &mut a } else { &mut b };
        let finished = busy.hold_work();
        busy.edit("b.ts", UPDATED);
        let deliver = finished.recv_timeout(IO_TIMEOUT).unwrap();
        busy.update(|view, _| {
            assert!(view.language.running.is_some());
            assert!(view.language.server_pid().is_none());
        });
        focused.activate();
        let backgrounds = [a.background(), b.background()];
        cx.update(|cx| {
            cx.set_global(Evictions {
                backgrounds,
                count: Cell::new(0),
            });
            on_memory_pressure(cx);
            assert_eq!(cx.remove_global::<Evictions>().count.get(), 4);
        });
        a.indexes(false);
        b.indexes(false);
        deliver();
        cx.run_until_parked();
        a.stopped(first);
        b.stopped(second);
        a.indexes(false);
        b.indexes(false);
        focused.indexes(true);
        assert_eq!(focused.hover("a.ts"), live);
        launcher
            .update(cx, |view, _, _| {
                assert!(view.is_launcher());
                assert!(!view.runtime.monitors_pressure());
                assert!(!view.runtime.has_grace_timer());
                assert!(!view.language.has_work());
                assert!(!view.language.stopped.load(Ordering::Acquire));
                assert!(view.project_facts().is_none());
                assert!(view.project_find_inputs().is_none());
            })
            .unwrap();
        a.finish();
        b.finish();
        focused.finish();
    }
    launcher
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
async fn pressure_repeat_focus(cx: &mut TestAppContext) {
    cx.update(|cx| {
        crate::init(cx);
        cx.set_quit_mode(gpui_kit::QuitMode::Explicit);
    });
    for close in [false, true] {
        let (mut app, old) = Project::indexed(cx).await;
        app.edit("b.ts", UPDATED);
        assert_eq!(app.hover("b.ts"), old);
        let (mut other, live) = Project::indexed(cx).await;
        let before = app.events();
        let gate = listener(&app.root, "retiring");
        let finished = app.hold_work();
        cx.update(on_memory_pressure);
        cx.run_until_parked();
        expect(&gate, b"?");
        cx.update(on_memory_pressure);
        cx.run_until_parked();
        app.indexes(false);
        let mut expected = before;
        expected.push(json!([old, "shutdown"]));
        assert_eq!(app.events(), expected);

        other.cx.simulate_keystrokes("x");
        let path = other.root.join("b.ts");
        other.update(|view, cx| {
            let text = view.editors[&path].read(cx).buffer().rope().to_string();
            assert_eq!(text, format!("x{B}"));
        });
        assert_eq!(other.pid(), live);
        assert!(matches!(
            finished.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        let opened = listener(&app.root, "opened");
        if close {
            app.cx.update(|window, _| window.remove_window());
            cx.run_until_parked();
        } else {
            app.activate();
            app.indexes(true);
            app.update(|view, _| assert!(view.language.running.is_some()));
        }
        assert_eq!(app.events(), expected);
        gate.send_to(b"!", app.root.join("ack")).unwrap();
        let complete = finished.recv_timeout(IO_TIMEOUT).unwrap();
        reaped(old);
        expected.push(json!([old, "exit"]));
        assert_eq!(app.events(), expected);
        fs::remove_file(app.root.join("retiring")).unwrap();
        complete();
        cx.run_until_parked();
        if close {
            assert_eq!(app.events(), expected);
        } else {
            let replacement = app.pid();
            assert_ne!(replacement, old);
            expect(&opened, b"a.ts");
            expect(&opened, b"b.ts");
            expected.extend(startup(replacement, UPDATED));
            assert_eq!(app.events(), expected);
            app.indexes(true);
            app.finish();
        }
        other.finish();
    }
}
