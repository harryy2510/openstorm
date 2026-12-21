use super::*;
use gpui_kit::{Keystroke, TestAppContext};
use std::fs;

#[derive(Default)]
pub(super) struct Probe {
    pub(super) reads: usize,
    pub(super) unchanged_during_save: usize,
}

struct File {
    _root: tempfile::TempDir,
    path: PathBuf,
    window: WindowHandle<MainWindow>,
}

impl File {
    async fn split(cx: &mut TestAppContext) -> Self {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("a.txt");
        fs::write(&path, "a").unwrap();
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
