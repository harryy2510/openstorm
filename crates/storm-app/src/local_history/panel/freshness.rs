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
        Self::with_text(fixture, "disk\n", "older\n", cx).await
    }

    async fn with_text(fixture: &Path, disk: &str, saved: &str, cx: &mut TestAppContext) -> Self {
        cx.update(crate::init);
        Self::mount(fixture, disk, saved, cx).await
    }

    async fn mount(fixture: &Path, disk: &str, saved: &str, cx: &mut TestAppContext) -> Self {
        let root = fixture.join("project");
        fs::create_dir(&root).unwrap();
        let path = root.join("notes.txt");
        fs::write(&path, disk).unwrap();
        fs::write(root.join("other.txt"), "other\n").unwrap();
        let history = Arc::new(LocalHistory::new(&root, &fixture.join("history")));
        let (older, newer) = history
            .with_history(|stored| {
                let file = Path::new("notes.txt");
                let older = stored.saved(file, saved.as_bytes())?.unwrap();
                let newer = stored.saved(file, b"newer\n")?.unwrap();
                Ok((older.id, newer.id))
            })
            .unwrap();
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

#[gpui_kit::test]
async fn history_cr_preview(cx: &mut TestAppContext) {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let prefix = "x".repeat(512);
    let current = format!("{prefix}\rλ new\r\nend");
    let saved = format!("{prefix}\rλ old\r\nend");
    let disk = format!("\u{feff}{current}");
    let snapshot = format!("\u{feff}{saved}");
    let mut run = Mounted::with_text(&root, &disk, &snapshot, cx).await;
    run.act(HistoryAction::Compare(run.older));
    run.panel.read_with(&run.cx, |panel, _| {
        let changed = |row: &diff_rows::Row| row.kind == diff_rows::Kind::Changed;
        assert_eq!(panel.rows.iter().position(changed), Some(1));
        assert_eq!(panel.rows.len(), 3);
        for (index, row) in panel.rows.iter().enumerate() {
            assert_eq!(changed(row), index == 1);
            let before = row.before.as_ref().unwrap();
            let after = row.after.as_ref().unwrap();
            assert_eq!((before.number, after.number), (index + 1, index + 1));
            assert_eq!(before.text, [prefix.as_str(), "λ new", "end"][index]);
            assert_eq!(after.text, [prefix.as_str(), "λ old", "end"][index]);
        }
    });
    let check = |run: &Mounted, expected: &str| {
        assert_eq!(run.text(), expected);
        run.editor.read_with(&run.cx, |editor, _| {
            assert!(editor.buffer().has_bom());
        });
        let bytes = fs::read(root.join("project/notes.txt")).unwrap();
        assert_eq!(bytes, disk.as_bytes());
    };
    check(&run, &current);
    run.act(HistoryAction::Restore);
    check(&run, &saved);
    run.cx.simulate_keystrokes("cmd-z");
    check(&run, &current);
}

#[gpui_kit::test]
async fn history_cr_hunks(cx: &mut TestAppContext) {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let current = "a\rold\r\rkept\r\nanchor\nbreak\rend\r";
    let saved = "a\r\rkept\r\nnew\rmore\ranchor\nbreak\nend";
    let mut run = Mounted::with_text(&root, current, saved, cx).await;
    run.act(HistoryAction::Compare(run.older));
    run.panel.read_with(&run.cx, |panel, _| {
        let line = |number, text: &str| Some((number, text.to_owned()));
        let rows: Vec<_> = panel
            .rows
            .iter()
            .map(|row| {
                let info = |side: &diff_rows::Side| (side.number, side.text.clone());
                let left = row.before.as_ref().map(info);
                let right = row.after.as_ref().map(info);
                (left, right, row.kind == diff_rows::Kind::Changed)
            })
            .collect();
        assert_eq!(
            rows,
            [
                (line(1, "a"), line(1, "a"), false),
                (line(2, "old"), None, true),
                (line(3, ""), line(2, ""), false),
                (line(4, "kept"), line(3, "kept"), false),
                (None, line(4, "new"), true),
                (None, line(5, "more"), true),
                (line(5, "anchor"), line(6, "anchor"), false),
                (line(6, "break"), line(7, "break"), true),
                (line(7, "end"), line(8, "end"), true),
            ]
        );
    });
}

#[gpui_kit::test]
async fn history_ending_labels(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let cr = ("kept\rline\r", "CR");
    for other in [
        ("kept\rline\n", "LF"),
        ("kept\rline\r\n", "CRLF"),
        ("kept\rline", "no final newline"),
    ] {
        for ((current, left), (saved, right)) in [(cr, other), (other, cr)] {
            let fixture = tempfile::tempdir().unwrap();
            let root = fixture.path().canonicalize().unwrap();
            let disk = root.join("project/notes.txt");
            let mut run = Mounted::mount(&root, current, saved, cx).await;
            run.act(HistoryAction::Compare(run.older));
            run.panel.read_with(&run.cx, |panel, _| {
                let changed = |row: &diff_rows::Row| row.kind == diff_rows::Kind::Changed;
                assert_eq!(panel.rows.len(), 2);
                assert_eq!(panel.rows.iter().position(changed), Some(1));
                assert_eq!(panel.restore.as_ref().unwrap().text, saved);
                let row = &panel.rows[1];
                assert_eq!(row.before.as_ref().unwrap().text, "line");
                assert_eq!(row.after.as_ref().unwrap().text, "line");
            });
            let mut expected = vec!["1", "kept", "1", "kept"];
            expected.extend(["2", left, "line", "2", right, "line"]);
            assert_eq!(diff_rows::paint::frame(&mut run.cx), expected);
            run.act(HistoryAction::Restore);
            assert_eq!(run.text(), saved);
            assert_eq!(fs::read(&disk).unwrap(), current.as_bytes());
            run.cx.simulate_keystrokes("cmd-z");
            assert_eq!(run.text(), current);
            assert_eq!(fs::read(&disk).unwrap(), current.as_bytes());

            run.act(HistoryAction::Compare(run.older));
            run.cx.dispatch_action(crate::SplitVertically);
            run.cx.run_until_parked();
            run.window
                .read_with(&run.cx, |view, _| {
                    assert_ne!(view.editor(), Some(&run.editor));
                })
                .unwrap();
            assert_eq!(diff_rows::paint::frame(&mut run.cx), expected);
            run.cx.simulate_keystrokes("x");
            let edited = run.text();
            assert_ne!(edited, current);
            run.invalidated();
            assert!(diff_rows::paint::frame(&mut run.cx).is_empty());
            run.act(HistoryAction::Restore);
            assert_eq!(run.text(), edited);
            run.cx.update(|window, _| window.remove_window());
        }
    }
}

#[gpui_kit::test]
async fn history_ending_alignment_long_row(cx: &mut TestAppContext) {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let text = "🦀".repeat(200_000);
    let current = format!("\n{text}\r\n");
    let saved = format!("\r{text}");
    let mut run = Mounted::with_text(&root, &current, &saved, cx).await;
    run.act(HistoryAction::Compare(run.older));
    let excerpt = format!("{}…", "🦀".repeat(512));
    run.panel.read_with(&run.cx, |panel, _| {
        assert_eq!(panel.rows.len(), 2);
        let row = &panel.rows[1];
        assert_eq!(row.before.as_ref().unwrap().text, excerpt);
        assert_eq!(row.after.as_ref().unwrap().text, excerpt);
    });
    let painted = diff_rows::paint::frame(&mut run.cx);
    let mut expected = vec!["1", "LF", "1", "CR"];
    expected.extend(["2", "CRLF", excerpt.as_str()]);
    expected.extend(["2", "no final newline", excerpt.as_str()]);
    assert_eq!(painted, expected);
}

#[gpui_kit::test]
async fn history_long_change(cx: &mut TestAppContext) {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let prefix = "🦀".repeat(200_000);
    let current = format!("header\n{prefix}current\nend");
    let saved = format!("header\n{prefix}saved\nend");
    let mut run = Mounted::with_text(&root, &current, &saved, cx).await;
    run.act(HistoryAction::Compare(run.older));
    run.panel.read_with(&run.cx, |panel, _| {
        let changed = |row: &diff_rows::Row| row.kind == diff_rows::Kind::Changed;
        assert_eq!(panel.rows.iter().position(changed), Some(1));
        assert_eq!(panel.rows.len(), 3);
        let row = &panel.rows[1];
        for (side, word) in [(&row.before, "current"), (&row.after, "saved")] {
            let side = side.as_ref().unwrap();
            assert_eq!(side.number, 2);
            assert!(side.text.starts_with('…'));
            let start: String = side.text.chars().take(16).collect();
            assert!(start.contains(word));
            assert!(side.text.chars().count() <= 513);
        }
    });
    assert_eq!(run.text(), current);
    run.act(HistoryAction::Restore);
    assert_eq!(run.text(), saved);
    run.cx.simulate_keystrokes("cmd-z");
    assert_eq!(run.text(), current);
}
