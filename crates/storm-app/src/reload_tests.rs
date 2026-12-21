use std::fs;

use futures::channel::oneshot;
use gpui_kit::{Keystroke, TestAppContext};

use super::*;

#[derive(Default)]
pub(super) struct Probe {
    pub(super) reads: usize,
    pub(super) unchanged_during_save: usize,
    hold: Option<oneshot::Receiver<()>>,
}

impl Probe {
    pub(super) fn start(&mut self) -> Option<oneshot::Receiver<()>> {
        self.reads += 1;
        self.hold.take()
    }
}

struct File {
    _root: tempfile::TempDir,
    path: PathBuf,
    window: WindowHandle<MainWindow>,
}

impl File {
    async fn split(cx: &mut TestAppContext) -> Self {
        Self::with_text(cx, "a").await
    }

    async fn with_text(cx: &mut TestAppContext, text: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("a.txt");
        fs::write(&path, text).unwrap();
        let task = cx.update(|cx| open(Some(path.clone()), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        cx.dispatch_action(window.into(), SplitVertically);
        Self {
            _root: root,
            path,
            window,
        }
    }

    fn key(&self, cx: &mut TestAppContext, key: &'static str) {
        cx.dispatch_keystroke(self.window.into(), Keystroke::parse(key).unwrap());
    }

    fn change(&self, cx: &mut TestAppContext) {
        let change = FileChange {
            path: self.path.clone(),
            kind: ChangeKind::Modified,
        };
        cx.update(|cx| apply_changes(&[change], cx));
    }

    fn hold_read(&self, cx: &mut TestAppContext) -> oneshot::Sender<()> {
        let (send, receive) = oneshot::channel();
        self.window
            .update(cx, |view, _, _| {
                assert!(view.reload_probe.hold.replace(receive).is_none());
            })
            .unwrap();
        send
    }

    fn reads(&self, cx: &mut TestAppContext) -> usize {
        self.window
            .update(cx, |view, _, _| view.reload_probe.reads)
            .unwrap()
    }

    fn save_error(&self, cx: &mut TestAppContext) -> Option<String> {
        self.window
            .update(cx, |view, _, cx| {
                view.editors[&self.path]
                    .read(cx)
                    .save_error()
                    .map(str::to_owned)
            })
            .unwrap()
    }

    fn saving(&self, cx: &mut TestAppContext) {
        self.window
            .update(cx, |view, _, cx| {
                assert!(view.editors[&self.path].read(cx).is_saving());
            })
            .unwrap();
    }

    fn write_b(&self, cx: &mut TestAppContext) {
        self.key(cx, "b");
        self.key(cx, "cmd-s");
        workers(cx);
        assert_eq!(fs::read(&self.path).unwrap(), b"ba");
        self.saving(cx);
    }

    fn settled(&self, cx: &mut TestAppContext, text: &str, dirty: bool, conflict: bool) -> usize {
        cx.run_until_parked();
        self.window
            .update(cx, |view, _, cx| {
                assert!(!view.reloading.contains_key(&self.path));
                assert!(!view.editors[&self.path].read(cx).is_saving());
                assert_eq!(view.pane_editors.len(), 2);
                for (id, editors) in &view.pane_editors {
                    let tabs = view.panes.tabs(*id).unwrap();
                    let buffer = editors[&self.path].read(cx).buffer();
                    let mut bytes = Vec::new();
                    buffer.write_to(&mut bytes).unwrap();
                    assert_eq!(bytes, text.as_bytes());
                    assert_eq!(buffer.is_modified(), dirty);
                    assert_eq!(tabs.is_modified(&self.path), dirty);
                    assert_eq!(tabs.has_conflict(&self.path), conflict);
                }
                view.reload_probe.reads
            })
            .unwrap()
    }
}

// Complete real disk work without letting foreground delivery run.
fn workers(cx: &TestAppContext) {
    for _ in 0..1000 {
        if !cx.dispatcher.tick(true) {
            return;
        }
    }
    panic!("background work did not settle");
}

#[gpui_kit::test]
async fn reload_after_write(cx: &mut TestAppContext) {
    cx.update(init);
    for disk in ["c", "\u{feff}ba"] {
        let file = File::split(cx).await;
        file.write_b(cx);
        fs::write(&file.path, disk).unwrap();
        file.change(cx);
        assert_eq!(file.settled(cx, disk, false, false), 1);
        assert_eq!(fs::read(&file.path).unwrap(), disk.as_bytes());
    }
}

#[gpui_kit::test]
async fn reload_read_during_save(cx: &mut TestAppContext) {
    cx.update(init);
    let file = File::split(cx).await;
    file.change(cx);
    workers(cx);
    // The unchanged read is ahead of the save in the foreground session.
    file.write_b(cx);
    fs::write(&file.path, "c").unwrap();
    cx.run_until_parked();
    file.window
        .update(cx, |view, _, _| {
            assert_eq!(view.reload_probe.unchanged_during_save, 1);
        })
        .unwrap();
    assert_eq!(file.settled(cx, "c", false, false), 2);
    assert_eq!(fs::read(&file.path).unwrap(), b"c");
}

#[gpui_kit::test]
async fn reload_save_order(cx: &mut TestAppContext) {
    cx.update(init);
    let file = File::split(cx).await;
    file.write_b(cx);
    file.key(cx, "d");
    file.key(cx, "cmd-s");
    for _ in 0..12 {
        file.change(cx);
    }
    assert_eq!(file.settled(cx, "bda", false, false), 1);
    assert_eq!(fs::read(&file.path).unwrap(), b"bda");
}

#[gpui_kit::test]
async fn reload_save_order_superseded(cx: &mut TestAppContext) {
    cx.update(init);
    let file = File::split(cx).await;
    file.write_b(cx);
    file.key(cx, "d");
    file.key(cx, "cmd-s");
    let release = file.hold_read(cx);
    for _ in 0..12 {
        file.change(cx);
    }
    assert_eq!(file.reads(cx), 0);
    cx.run_until_parked();
    assert_eq!(file.reads(cx), 1);
    assert_eq!(fs::read(&file.path).unwrap(), b"bda");
    fs::write(&file.path, "final").unwrap();
    for _ in 0..12 {
        file.change(cx);
    }
    assert_eq!(file.reads(cx), 1);
    release.send(()).unwrap();
    assert_eq!(file.settled(cx, "final", false, false), 2);

    // Replacing with an obsolete read even briefly would discard undo history.
    file.key(cx, "x");
    file.key(cx, "cmd-s");
    cx.run_until_parked();
    let saved = fs::read_to_string(&file.path).unwrap();
    assert_ne!(saved, "final");
    let release = file.hold_read(cx);
    fs::write(&file.path, "stale").unwrap();
    file.change(cx);
    cx.run_until_parked();
    fs::write(&file.path, &saved).unwrap();
    file.change(cx);
    release.send(()).unwrap();
    assert_eq!(file.settled(cx, &saved, false, false), 4);
    file.key(cx, "cmd-z");
    file.settled(cx, "final", true, false);
}

#[gpui_kit::test]
async fn reload_save_errors(cx: &mut TestAppContext) {
    cx.update(init);
    let file = File::split(cx).await;
    file.write_b(cx);
    fs::remove_file(&file.path).unwrap();
    file.change(cx);
    assert_eq!(file.settled(cx, "ba", false, true), 1);
    fs::write(&file.path, [0xff]).unwrap();
    file.change(cx);
    assert_eq!(file.settled(cx, "ba", false, true), 2);
    fs::write(&file.path, "c").unwrap();
    file.change(cx);
    assert_eq!(file.settled(cx, "c", false, false), 3);
}

#[gpui_kit::test]
async fn reload_save_order_crossing_save(cx: &mut TestAppContext) {
    cx.update(init);
    let file = File::split(cx).await;
    file.key(cx, "b");
    fs::write(&file.path, "stale").unwrap();
    let release = file.hold_read(cx);
    file.change(cx);
    cx.run_until_parked();
    assert_eq!(file.reads(cx), 1);
    file.key(cx, "cmd-s");
    cx.run_until_parked();
    assert_eq!(fs::read(&file.path).unwrap(), b"ba");
    // The text version is unchanged but the completed save invalidates the read.
    release.send(()).unwrap();
    assert_eq!(file.settled(cx, "ba", false, false), 2);
    file.key(cx, "cmd-z");
    file.settled(cx, "a", true, false);
}

#[gpui_kit::test]
async fn reload_save_order_reopen(cx: &mut TestAppContext) {
    cx.update(init);
    let file = File::split(cx).await;
    let old = file.hold_read(cx);
    fs::write(&file.path, "stale").unwrap();
    file.change(cx);
    cx.run_until_parked();
    file.window
        .update(cx, |view, _, cx| {
            let path = &file.path;
            let owner = view.editors[path].clone();
            let pane = view.panes.active();
            let keep = path.with_file_name("other.txt");
            view.add_tab(pane, keep, Buffer::new("other"), cx);
            let panes = view.pane_editors.keys().copied().collect::<Vec<_>>();
            for pane in panes {
                view.close_path(pane, path.clone(), cx);
            }
            assert!(!view.reload_sources.contains_key(&owner.entity_id()));
            assert!(!view.reloading.contains_key(path));
            view.add_tab(pane, path.clone(), Buffer::new("new"), cx);
            let current = &view.editors[path];
            assert_ne!(current, &owner);
            assert_eq!(
                current.read(cx).buffer().version(),
                owner.read(cx).buffer().version()
            );
        })
        .unwrap();
    let new = file.hold_read(cx);
    fs::write(&file.path, "fresh").unwrap();
    file.change(cx);
    cx.run_until_parked();
    old.send(()).unwrap();
    cx.run_until_parked();
    file.window
        .update(cx, |view, _, cx| {
            assert!(view.reloading.contains_key(&file.path));
            assert_eq!(view.editors[&file.path].read(cx).buffer().rope(), "new");
        })
        .unwrap();
    new.send(()).unwrap();
    cx.run_until_parked();
    file.window
        .update(cx, |view, _, cx| {
            assert!(!view.reloading.contains_key(&file.path));
            assert_eq!(view.editors[&file.path].read(cx).buffer().rope(), "fresh");
        })
        .unwrap();
}

#[gpui_kit::test]
async fn reload_save_order_dirty_and_pending_splits(cx: &mut TestAppContext) {
    cx.update(init);
    for queued in [false, true] {
        for external in [false, true] {
            let file = File::split(cx).await;
            file.write_b(cx);
            if external {
                fs::write(&file.path, "\u{feff}ba").unwrap();
            }
            if queued {
                let release = file.hold_read(cx);
                file.change(cx);
                cx.run_until_parked();
                assert_eq!(file.reads(cx), 1);
                // Publish before the delayed row resumes, with input already accepted.
                release.send(()).unwrap();
                file.window
                    .update(cx, |view, _, cx| {
                        let split = view.editor().unwrap();
                        split.update(cx, |editor, _| editor.delay_next_row(1));
                    })
                    .unwrap();
                file.key(cx, "shift-down");
            }
            file.key(cx, "d");
            if queued {
                file.window
                    .update(cx, |view, _, cx| {
                        let owner = view.editors[&file.path].read(cx);
                        assert_eq!(owner.buffer().rope(), "ba");
                        assert!(owner.has_unsaved_changes(cx));
                        assert!(!owner.buffer().is_modified());
                        assert!(!owner.is_saving());
                    })
                    .unwrap();
            } else {
                file.change(cx);
            }
            let local = if queued { "bd" } else { "bda" };
            file.settled(cx, local, true, external);
            let disk = if external { "\u{feff}ba" } else { "ba" };
            assert_eq!(fs::read(&file.path).unwrap(), disk.as_bytes());
            file.key(cx, "cmd-z");
            file.settled(cx, "ba", false, external);
            if external {
                let reads = file.reads(cx);
                fs::write(&file.path, "ba").unwrap();
                file.change(cx);
                assert_eq!(file.settled(cx, "ba", false, false), reads + 1);
            }
        }
    }
}

#[gpui_kit::test]
async fn reload_save_order_conflict_clears_on_save(cx: &mut TestAppContext) {
    cx.update(init);
    let file = File::split(cx).await;
    file.key(cx, "b");
    fs::write(&file.path, "external").unwrap();
    file.change(cx);
    file.settled(cx, "ba", true, true);
    file.key(cx, "cmd-s");
    file.settled(cx, "ba", false, false);
    assert_eq!(fs::read(&file.path).unwrap(), b"ba");
}

#[gpui_kit::test]
async fn reload_save_order_large_self_write(cx: &mut TestAppContext) {
    cx.update(init);
    let row = "x".repeat(5 * 1024 * 1024);
    let file = File::with_text(cx, &row).await;
    file.key(cx, "b");
    file.key(cx, "cmd-s");
    workers(cx);
    file.saving(cx);
    file.key(cx, "d");
    file.change(cx);
    let local = format!("bd{row}");
    file.settled(cx, &local, true, false);
    fs::write(&file.path, format!("b{}y", &row[1..])).unwrap();
    file.change(cx);
    file.settled(cx, &local, true, true);
}

#[gpui_kit::test]
async fn reload_save_order_equal_keeps_carets_and_history(cx: &mut TestAppContext) {
    cx.update(init);
    let file = File::split(cx).await;
    file.write_b(cx);
    file.window
        .update(cx, |view, _, cx| {
            let owner = &view.editors[&file.path];
            owner.update(cx, |editor, cx| editor.select_to(2, false, cx));
        })
        .unwrap();
    file.change(cx);
    file.settled(cx, "ba", false, false);
    file.window
        .update(cx, |view, _, cx| {
            assert_eq!(view.editors[&file.path].read(cx).caret(), 2);
            assert_eq!(view.editor().unwrap().read(cx).caret(), 1);
        })
        .unwrap();
    file.key(cx, "cmd-z");
    file.settled(cx, "a", true, false);

    let file = File::with_text(cx, "x\u{feff}a").await;
    file.key(cx, "delete");
    file.window
        .update(cx, |view, _, cx| {
            let owner = &view.editors[&file.path];
            owner.update(cx, |editor, cx| editor.select_to(2, false, cx));
        })
        .unwrap();
    file.key(cx, "cmd-s");
    workers(cx);
    assert_eq!(fs::read(&file.path).unwrap(), "\u{feff}a".as_bytes());
    file.saving(cx);
    file.change(cx);
    assert_eq!(file.settled(cx, "\u{feff}a", false, false), 1);
    file.window
        .update(cx, |view, _, cx| {
            let owner = view.editors[&file.path].read(cx);
            assert!(!owner.buffer().has_bom());
            assert_eq!(owner.buffer().rope(), "\u{feff}a");
            assert_eq!(owner.caret(), 2);
            assert_eq!(view.editor().unwrap().read(cx).caret(), 0);
        })
        .unwrap();
    file.key(cx, "cmd-z");
    file.settled(cx, "x\u{feff}a", true, false);
}

#[gpui_kit::test]
async fn reload_save_errors_failed_write(cx: &mut TestAppContext) {
    cx.update(init);
    let file = File::split(cx).await;
    fs::remove_file(&file.path).unwrap();
    fs::create_dir(&file.path).unwrap();
    file.key(cx, "b");
    file.key(cx, "cmd-s");
    workers(cx);
    file.saving(cx);
    file.change(cx);
    assert_eq!(file.settled(cx, "ba", true, true), 1);
    let failure = file.save_error(cx).unwrap();
    fs::remove_dir(&file.path).unwrap();
    fs::write(&file.path, "external").unwrap();
    file.change(cx);
    assert_eq!(file.settled(cx, "ba", true, true), 2);
    assert_eq!(file.save_error(cx), Some(failure));
    file.key(cx, "cmd-s");
    file.change(cx);
    assert_eq!(file.settled(cx, "ba", false, false), 3);
    assert_eq!(file.save_error(cx), None);
    assert_eq!(fs::read(&file.path).unwrap(), b"ba");
}

#[gpui_kit::test]
async fn reload_save_errors_undo_after_failed_first_save(cx: &mut TestAppContext) {
    cx.update(init);
    let file = File::split(cx).await;
    fs::remove_file(&file.path).unwrap();
    fs::create_dir(&file.path).unwrap();
    file.key(cx, "b");
    file.key(cx, "cmd-s");
    file.change(cx);
    assert_eq!(file.settled(cx, "ba", true, true), 1);
    let failure = file.save_error(cx).unwrap();
    fs::remove_dir(&file.path).unwrap();
    fs::write(&file.path, "ba").unwrap();
    file.change(cx);
    assert_eq!(file.settled(cx, "ba", true, true), 2);
    assert_eq!(file.save_error(cx).unwrap(), failure);
    file.key(cx, "cmd-z");
    assert_eq!(file.settled(cx, "a", false, true), 2);
    assert_eq!(fs::read(&file.path).unwrap(), b"ba");
    assert_eq!(file.save_error(cx).unwrap(), failure);
    fs::write(&file.path, "a").unwrap();
    file.change(cx);
    assert_eq!(file.settled(cx, "a", false, false), 3);
    assert_eq!(file.save_error(cx).unwrap(), failure);
}

#[gpui_kit::test]
async fn reload_save_order_undo_after_accepted_reload(cx: &mut TestAppContext) {
    cx.update(init);
    let file = File::with_text(cx, "x").await;
    let baseline = "\u{feff}a";
    let dirty = "\u{feff}ba";
    fs::write(&file.path, baseline).unwrap();
    file.change(cx);
    assert_eq!(file.settled(cx, baseline, false, false), 1);
    file.key(cx, "b");
    file.change(cx);
    assert_eq!(file.settled(cx, dirty, true, false), 2);
    fs::write(&file.path, "a").unwrap();
    file.change(cx);
    assert_eq!(file.settled(cx, dirty, true, true), 3);
    fs::write(&file.path, baseline).unwrap();
    file.change(cx);
    assert_eq!(file.settled(cx, dirty, true, false), 4);
    fs::write(&file.path, dirty).unwrap();
    file.change(cx);
    assert_eq!(file.settled(cx, dirty, true, true), 5);
    file.key(cx, "cmd-z");
    assert_eq!(file.settled(cx, baseline, false, true), 5);
    assert_eq!(fs::read(&file.path).unwrap(), dirty.as_bytes());
    fs::write(&file.path, baseline).unwrap();
    file.change(cx);
    assert_eq!(file.settled(cx, baseline, false, false), 6);
}
