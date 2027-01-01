use std::cell::Cell;

use futures::channel::oneshot;
use gpui_kit::{TestAppContext, VisualTestContext, WindowHandle};

use super::*;

thread_local! {
    static READS: Cell<usize> = const { Cell::new(0) };
    static NEXT: Cell<Option<freshness::Hold>> = const { Cell::new(None) };
}

// Count dispatches on the foreground executor. Only suspend publication,
// after the worker has released the store and returned its actual result.
pub(super) fn start_read() -> Option<freshness::Hold> {
    READS.set(READS.get() + 1);
    NEXT.take()
}

fn hold() -> (oneshot::Receiver<bool>, oneshot::Sender<()>) {
    let (ready, held) = oneshot::channel();
    let (release, wait) = oneshot::channel();
    assert!(NEXT.take().is_none());
    NEXT.set(Some(freshness::Hold {
        ready,
        release: wait,
    }));
    (held, release)
}

struct Mounted {
    cx: VisualTestContext,
    window: WindowHandle<MainWindow>,
    history: Arc<LocalHistory>,
    panel: Entity<HistoryPanel>,
}

impl Mounted {
    async fn open(fixture: &Path, cx: &mut TestAppContext) -> Self {
        READS.set(0);
        let root = fixture.join("project");
        fs::create_dir(&root).unwrap();
        let path = root.join("notes.txt");
        fs::write(&path, b"\xef\xbb\xbftext\r\n").unwrap();
        fs::write(root.join("other.txt"), "other").unwrap();
        let history = Arc::new(LocalHistory::new(&root, &fixture.join("history")));
        let limits = Limits {
            entries: 4,
            ..Limits::default()
        };
        let store = History::open(&history.database, limits).unwrap();
        history.state.lock().unwrap().history = Some(store);
        cx.update(crate::init);
        let task = cx.update(|cx| crate::open(Some(root), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        window
            .update(&mut cx, |view, _, cx| {
                view.local_history = Some(history.clone());
                view.open_file(path, cx);
            })
            .unwrap();
        cx.run_until_parked();
        cx.dispatch_action(ShowLocalHistory);
        cx.run_until_parked();
        let panel = window
            .read_with(&cx, |view, _| {
                view.local_history_panel.as_ref().unwrap().view.clone()
            })
            .unwrap();
        Self {
            cx,
            window,
            history,
            panel,
        }
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.cx.run_until_parked();
    }

    fn act(&mut self, action: HistoryAction) {
        self.panel.update(&mut self.cx, |_, cx| cx.emit(action));
        self.cx.run_until_parked();
    }

    fn other(&mut self) {
        let path = self.history.root.join("other.txt");
        self.window
            .update(&mut self.cx, |view, _, cx| view.open_file(path, cx))
            .unwrap();
        self.cx.run_until_parked();
        self.keys("x cmd-s");
        let disk = fs::read(self.history.root.join("other.txt")).unwrap();
        assert_eq!(disk, b"xother");
    }

    fn rows(&self) -> Vec<Version> {
        self.panel
            .read_with(&self.cx, |panel, _| panel.versions.clone())
    }

    fn stored(&self, expected: &[&[u8]]) -> Vec<Version> {
        self.history
            .with_history(|store| {
                let path = Path::new("notes.txt");
                let versions = store.versions(path, 10)?;
                assert_eq!(versions.len(), expected.len());
                for (version, bytes) in versions.iter().zip(expected) {
                    assert_eq!(store.content(path, version.id)?.as_deref(), Some(*bytes));
                }
                Ok(versions)
            })
            .unwrap()
    }
}

const A: &[u8] = b"\xef\xbb\xbfatext\r\n";
const B: &[u8] = b"\xef\xbb\xbfabtext\r\n";

#[gpui_kit::test]
async fn history_live_saves(cx: &mut TestAppContext) {
    let fixture = crate::tests::temp_project("history-live-saves");
    let mut run = Mounted::open(&fixture, cx).await;
    let path = run.history.root.join("notes.txt");
    assert!(run.rows().is_empty());
    run.cx.dispatch_action(crate::SplitVertically);
    run.cx.run_until_parked();
    run.window
        .read_with(&run.cx, |view, _| {
            let session = view.local_history_panel.as_ref().unwrap();
            assert_ne!(view.editor(), Some(&session.editor));
        })
        .unwrap();
    run.keys("a");
    assert!(run.rows().is_empty());
    run.keys("cmd-s");
    let first = run.stored(&[A]);
    assert_eq!(run.rows(), first);
    run.keys("b cmd-s");
    let both = run.stored(&[B, A]);
    assert_eq!(both[1], first[0]);
    assert!(both[0].id > both[1].id);
    assert_eq!(run.rows(), both);

    run.cx.dispatch_action(crate::NextSplitter);
    run.cx.run_until_parked();
    run.act(HistoryAction::Compare(run.rows()[1].id));
    run.panel.read_with(&run.cx, |panel, _| {
        assert_eq!(panel.rows[0].before.as_ref().unwrap().text, "abtext");
        assert_eq!(panel.rows[0].after.as_ref().unwrap().text, "atext");
    });
    let text = |run: &Mounted| {
        run.window
            .read_with(&run.cx, |view, cx| {
                view.editor().unwrap().read(cx).buffer().rope().to_string()
            })
            .unwrap()
    };
    run.act(HistoryAction::Restore);
    assert_eq!(text(&run), "atext\r\n");
    assert_eq!(fs::read(&path).unwrap(), B);
    run.keys("cmd-z");
    assert_eq!(text(&run), "abtext\r\n");
    assert_eq!(fs::read(&path).unwrap(), B);

    let reads = READS.get();
    run.keys("x backspace cmd-s");
    assert_eq!(run.stored(&[B, A]), both);
    assert_eq!(run.rows(), both);
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    run.keys("x cmd-s");
    run.window
        .read_with(&run.cx, |view, cx| {
            assert!(view.editor().unwrap().read(cx).save_error().is_some());
        })
        .unwrap();
    assert_eq!(run.rows(), both);
    run.other();
    assert_eq!(run.stored(&[B, A]), both);
    assert_eq!(run.rows(), both);
    assert_eq!(READS.get(), reads);
    fs::remove_dir_all(fixture).unwrap();
}

#[gpui_kit::test]
async fn history_list_order(cx: &mut TestAppContext) {
    let fixture = crate::tests::temp_project("history-list-order");
    let (mut opening, release) = hold();
    let mut run = Mounted::open(&fixture, cx).await;
    assert_eq!(opening.try_recv().unwrap(), Some(true));
    run.keys("a cmd-s");
    let first = run.stored(&[A]);
    assert_eq!(READS.get(), 1);
    release.send(()).unwrap();
    run.cx.run_until_parked();
    assert_eq!(run.rows(), first);
    assert_eq!(READS.get(), 2);

    let (mut refresh, release) = hold();
    run.keys("b cmd-s");
    assert_eq!(refresh.try_recv().unwrap(), Some(true));
    run.keys("c cmd-s");
    run.keys("d cmd-s");
    assert_eq!(READS.get(), 3);
    assert_eq!(run.rows(), first);
    run.act(HistoryAction::Compare(first[0].id));
    let comparison = |run: &Mounted| {
        run.panel.read_with(&run.cx, |panel, _| {
            assert_eq!(panel.selected, Some(first[0].id));
            assert_eq!(panel.rows[0].before.as_ref().unwrap().text, "abcdtext");
            assert_eq!(panel.restore.as_ref().unwrap().text, "atext\r\n");
            assert!(panel.status.is_empty());
        });
    };
    comparison(&run);
    let (mut latest, finish) = hold();
    release.send(()).unwrap();
    run.cx.run_until_parked();
    assert_eq!(latest.try_recv().unwrap(), Some(true));
    assert_eq!(run.rows(), first, "superseded result became visible");
    finish.send(()).unwrap();
    run.cx.run_until_parked();
    let c = b"\xef\xbb\xbfabctext\r\n";
    let d = b"\xef\xbb\xbfabcdtext\r\n";
    assert_eq!(run.rows(), run.stored(&[d, c, B, A]));
    comparison(&run);
    run.keys("left right");
    comparison(&run);
    assert_eq!(READS.get(), 4);
    run.keys("e");
    run.panel.read_with(&run.cx, |panel, _| {
        assert!(panel.rows.is_empty());
        assert!(panel.restore.is_none());
        assert!(panel.selected.is_none());
        assert!(panel.status.starts_with("Editor changed"));
    });
    assert_eq!(READS.get(), 4);
    run.keys("cmd-s");
    let e = b"\xef\xbb\xbfabcdetext\r\n";
    assert_eq!(run.rows(), run.stored(&[e, d, c, B]));
    assert_eq!(READS.get(), 5);

    let (mut closing, release) = hold();
    run.keys("f cmd-s");
    assert_eq!(closing.try_recv().unwrap(), Some(true));
    // Keep the old publisher alive so cancellation cannot hide a stale delivery.
    let old = run
        .window
        .update(&mut run.cx, |view, _, _| {
            let session = view.local_history_panel.as_mut().unwrap();
            std::mem::replace(&mut session._list, Task::ready(()))
        })
        .unwrap();
    run.act(HistoryAction::Close);
    run.other();
    run.cx.dispatch_action(ShowLocalHistory);
    run.cx.run_until_parked();
    let other = run
        .history
        .with_history(|store| store.versions(Path::new("other.txt"), 10))
        .unwrap();
    assert_eq!(other.len(), 1);
    let reopened = || {
        run.window
            .read_with(&run.cx, |view, cx| {
                let session = view.local_history_panel.as_ref().unwrap();
                assert_ne!(session.view, run.panel);
                let panel = session.view.read(cx);
                assert_eq!(panel.versions, other);
                assert_eq!(panel.status, "Select a saved version");
            })
            .unwrap();
    };
    reopened();
    release.send(()).unwrap();
    run.cx.run_until_parked();
    reopened();
    assert!(old.is_ready());
    assert!(run.rows().is_empty());
    fs::remove_dir_all(fixture).unwrap();
}
