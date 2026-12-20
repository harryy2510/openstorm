use futures::channel::oneshot;
use gpui_kit::{TestAppContext, VisualTestContext, WindowHandle};

use super::*;

pub(super) struct Hold {
    pub(super) ready: oneshot::Sender<bool>,
    pub(super) release: oneshot::Receiver<()>,
}

struct Pending {
    cancel: Arc<AtomicBool>,
    release: oneshot::Sender<()>,
    task: Task<()>,
}

impl Pending {
    fn finish(self, cx: &mut VisualTestContext) {
        assert!(self.cancel.load(Ordering::Acquire));
        self.release.send(()).unwrap();
        cx.run_until_parked();
        assert!(self.task.is_ready());
    }
}

struct Mounted {
    cx: VisualTestContext,
    window: WindowHandle<MainWindow>,
    panel: Entity<HistoryPanel>,
    editor: Entity<Editor>,
    older: u64,
    newer: u64,
}

impl Mounted {
    async fn open(fixture: &Path, cx: &mut TestAppContext) -> Self {
        let root = fixture.join("project");
        fs::create_dir(&root).unwrap();
        let path = root.join("notes.txt");
        fs::write(&path, "disk\n").unwrap();
        fs::write(root.join("other.txt"), "other\n").unwrap();
        let history = Arc::new(LocalHistory::new(&root, &fixture.join("history")));
        let (older, newer) = history
            .with_history(|stored| {
                let file = Path::new("notes.txt");
                let older = stored.saved(file, b"older\n")?.unwrap();
                let newer = stored.saved(file, b"newer\n")?.unwrap();
                Ok((older.id, newer.id))
            })
            .unwrap();
        cx.update(crate::init);
        let task = cx.update(|cx| crate::open(Some(root), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        window
            .update(&mut cx, |view, _, cx| {
                view.local_history = Some(history);
                view.open_file(path, cx);
            })
            .unwrap();
        cx.run_until_parked();
        cx.dispatch_action(ShowLocalHistory);
        cx.run_until_parked();
        let (panel, editor) = window
            .read_with(&cx, |view, cx| {
                let session = view.local_history_panel.as_ref().unwrap();
                assert_eq!(session.view.read(cx).versions.len(), 2);
                (session.view.clone(), session.editor.clone())
            })
            .unwrap();
        Self {
            cx,
            window,
            panel,
            editor,
            older,
            newer,
        }
    }

    fn act(&mut self, action: HistoryAction) {
        self.panel.update(&mut self.cx, |_, cx| cx.emit(action));
        self.cx.run_until_parked();
    }

    fn hold(&mut self, id: u64) -> Pending {
        let (ready, mut held) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        self.window
            .update(&mut self.cx, |view, _, cx| {
                let session = view.local_history_panel.as_mut().unwrap();
                session.hold = Some(Hold {
                    ready,
                    release: wait,
                });
                view.compare_local_history(id, cx);
            })
            .unwrap();
        self.cx.run_until_parked();
        assert_eq!(held.try_recv().unwrap(), Some(id != u64::MAX));
        // Let the real publisher run even if a newer request replaces its task.
        self.window
            .update(&mut self.cx, |view, _, _| {
                let session = view.local_history_panel.as_mut().unwrap();
                Pending {
                    cancel: session.cancel.clone(),
                    release,
                    task: std::mem::replace(&mut session._request, Task::ready(())),
                }
            })
            .unwrap()
    }

    fn invalidated(&self) {
        self.panel.read_with(&self.cx, |panel, _| {
            assert!(panel.rows.is_empty());
            assert!(panel.restore.is_none());
            assert!(panel.selected.is_none());
            assert!(panel.status.starts_with("Editor changed"));
        });
    }

    fn newer_visible(&self) {
        self.panel.read_with(&self.cx, |panel, _| {
            assert_eq!(panel.selected, Some(self.newer));
            assert_eq!(panel.rows[0].after.as_ref().unwrap().text, "newer");
            assert_eq!(panel.restore.as_ref().unwrap().text, "newer\n");
            assert!(panel.status.is_empty());
        });
    }

    fn text(&self) -> String {
        self.editor
            .read_with(&self.cx, |editor, _| editor.buffer().rope().to_string())
    }
}

#[gpui_kit::test]
async fn history_compare_race(cx: &mut TestAppContext) {
    let fixture = crate::tests::temp_project("history-compare-race");
    let mut run = Mounted::open(&fixture, cx).await;
    for id in [run.older, u64::MAX] {
        let pending = run.hold(id);
        run.editor.update(&mut run.cx, |editor, cx| {
            let version = editor.buffer().version();
            let original = editor.buffer().rope().clone();
            assert!(editor.reload_from_disk(Buffer::new("disk\n"), cx));
            assert_eq!(editor.buffer().version(), version);
            assert!(!editor.buffer().rope().is_instance(&original));
        });
        run.cx.run_until_parked();
        run.invalidated();
        pending.finish(&mut run.cx);
        run.invalidated();
    }

    run.cx.dispatch_action(crate::SplitVertically);
    run.cx.run_until_parked();
    run.window
        .read_with(&run.cx, |view, _| {
            assert_ne!(view.editor(), Some(&run.editor));
        })
        .unwrap();
    for id in [run.older, u64::MAX] {
        let pending = run.hold(id);
        let before = run.text();
        run.cx.simulate_keystrokes("x");
        assert_ne!(run.text(), before);
        run.invalidated();
        pending.finish(&mut run.cx);
        run.invalidated();

        let pending = run.hold(id);
        run.act(HistoryAction::Compare(run.newer));
        run.newer_visible();
        pending.finish(&mut run.cx);
        run.newer_visible();
    }
    fs::remove_dir_all(fixture).unwrap();
}

#[gpui_kit::test]
async fn history_compare_current(cx: &mut TestAppContext) {
    let fixture = crate::tests::temp_project("history-compare-current");
    let mut run = Mounted::open(&fixture, cx).await;
    run.act(HistoryAction::Compare(run.newer));
    run.newer_visible();
    run.cx.simulate_keystrokes("right");
    assert_eq!(run.editor.read_with(&run.cx, |editor, _| editor.caret()), 1);
    run.newer_visible();

    let root = fixture.join("project");
    run.window
        .update(&mut run.cx, |view, _, cx| {
            view.open_file(root.join("other.txt"), cx);
        })
        .unwrap();
    run.cx.run_until_parked();
    run.cx.simulate_keystrokes("x");
    run.window
        .update(&mut run.cx, |view, _, cx| {
            assert_eq!(view.editor().unwrap().read(cx).buffer().rope(), "xother\n");
            view.open_file(root.join("notes.txt"), cx);
        })
        .unwrap();
    run.cx.run_until_parked();
    run.newer_visible();
    run.cx.simulate_keystrokes("y");
    assert_eq!(run.text(), "dyisk\n");
    run.invalidated();
    run.act(HistoryAction::Restore);
    assert_eq!(run.text(), "dyisk\n");
    run.act(HistoryAction::Compare(run.newer));
    run.newer_visible();
    run.act(HistoryAction::Restore);
    assert_eq!(run.text(), "newer\n");
    run.cx.simulate_keystrokes("cmd-z");
    assert_eq!(run.text(), "dyisk\n");
    assert_eq!(
        fs::read_to_string(root.join("notes.txt")).unwrap(),
        "disk\n"
    );
    fs::remove_dir_all(fixture).unwrap();
}
