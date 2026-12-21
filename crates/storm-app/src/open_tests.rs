use std::fs;

use futures::channel::oneshot;
use gpui_kit::TestAppContext;

use super::*;

#[derive(Default)]
pub(super) struct Probe {
    pub(super) hold: Option<(oneshot::Sender<bool>, oneshot::Receiver<()>)>,
    pub(super) language_syncs: usize,
}

struct Files {
    root: tempfile::TempDir,
    keep: PathBuf,
    window: WindowHandle<MainWindow>,
}

impl Files {
    async fn mount(cx: &mut TestAppContext) -> Self {
        cx.update(init);
        let root = tempfile::tempdir().unwrap();
        let keep = root.path().join("keep.txt");
        fs::write(&keep, "keep").unwrap();
        let task = cx.update(|cx| open(Some(keep.clone()), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        Self { root, keep, window }
    }

    fn file(&self, name: &str) -> PathBuf {
        let path = self.root.path().join(name);
        fs::write(&path, "original").unwrap();
        path
    }

    fn hold(&self, cx: &mut TestAppContext, path: &Path) -> oneshot::Sender<()> {
        let (loaded, mut ready) = oneshot::channel();
        let (send, release) = oneshot::channel();
        self.window
            .update(cx, |view, _, cx| {
                view.open_probe.hold = Some((loaded, release));
                view.open_file_at(path.to_owned(), Some(BufferPoint::new(0, 1)), cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(ready.try_recv().unwrap(), Some(true));
        send
    }

    fn request(&self, cx: &mut TestAppContext, path: &Path, column: usize) {
        self.window
            .update(cx, |view, _, cx| {
                view.open_file_at(path.to_owned(), Some(BufferPoint::new(0, column)), cx);
            })
            .unwrap();
        cx.run_until_parked();
    }

    fn close(&self, cx: &mut TestAppContext, path: &Path) {
        self.window
            .update(cx, |view, _, cx| {
                view.close_path(view.panes.active(), path.to_owned(), cx);
            })
            .unwrap();
        cx.run_until_parked();
    }

    fn release(&self, cx: &mut TestAppContext, send: oneshot::Sender<()>) {
        let before = self
            .window
            .update(cx, |view, _, _| view.open_probe.language_syncs)
            .unwrap();
        send.send(()).unwrap();
        cx.run_until_parked();
        self.window
            .update(cx, |view, _, _| {
                assert_eq!(view.open_probe.language_syncs, before);
                assert!(view.pending_opens.is_empty());
            })
            .unwrap();
    }
}

#[gpui_kit::test]
async fn open_same_path_order(cx: &mut TestAppContext) {
    let files = Files::mount(cx).await;
    let window = files.window;
    let path = files.file("order.ts");
    for case in ["select", "close", "replace"] {
        let old = files.hold(cx, &path);
        files.request(cx, &path, 4);
        let owner = window
            .update(cx, |view, _, cx| {
                assert_eq!(view.tabs().active_path(), Some(path.as_path()));
                assert_eq!(view.editor().unwrap().read(cx).caret(), 4);
                view.editors[&path].downgrade()
            })
            .unwrap();
        if case != "select" {
            files.close(cx, &path);
            assert!(owner.upgrade().is_none());
        }
        if case == "replace" {
            fs::write(&path, "replacement").unwrap();
            files.request(cx, &path, 6);
        }
        let current = window
            .update(cx, |view, _, cx| {
                let editor = view.editor().unwrap();
                (editor.entity_id(), editor.read(cx).buffer().rope().clone())
            })
            .unwrap();
        files.release(cx, old);
        window
            .update(cx, |view, window, cx| {
                let editor = view.editor().unwrap();
                assert_eq!(editor.entity_id(), current.0);
                let editor = editor.read(cx);
                assert!(editor.buffer().rope().is_instance(&current.1));
                assert!(editor.focus_handle().is_focused(window));
                if case == "close" {
                    assert_eq!(view.tabs().active_path(), Some(files.keep.as_path()));
                    assert_eq!(view.tabs().len(), 1);
                    assert!(!view.editors.contains_key(&path));
                    assert!(!view.pane_editors[&view.panes.active()].contains_key(&path));
                } else {
                    assert_eq!(view.tabs().active_path(), Some(path.as_path()));
                    assert_eq!(view.tabs().len(), 2);
                    if case == "replace" {
                        assert_eq!(editor.buffer().rope(), "replacement");
                        assert_eq!(editor.selection(), 6..6);
                    } else {
                        assert_eq!(owner.upgrade().unwrap().entity_id(), current.0);
                        assert_eq!(editor.caret(), 4);
                    }
                }
            })
            .unwrap();
        if case == "select" {
            files.close(cx, &path);
        }
    }
}

#[gpui_kit::test]
async fn open_same_path_splits(cx: &mut TestAppContext) {
    let files = Files::mount(cx).await;
    let window = files.window;
    let path = files.file("shared.ts");
    let (left, right) = window
        .update(cx, |view, window, cx| {
            let left = view.panes.active();
            view.split_right(&SplitVertically, window, cx);
            (left, view.panes.active())
        })
        .unwrap();
    let switch = |cx: &mut TestAppContext| {
        window
            .update(cx, |view, window, cx| {
                view.next_splitter(&NextSplitter, window, cx);
            })
            .unwrap();
        cx.run_until_parked();
    };
    for synchronous in [true, false] {
        let old = files.hold(cx, &path);
        switch(cx);
        files.request(cx, &path, 4);
        switch(cx);
        if synchronous {
            files.request(cx, &path, 6);
            files.release(cx, old);
        } else {
            old.send(()).unwrap();
            cx.run_until_parked();
        }
        window
            .update(cx, |view, _, cx| {
                let a = view.pane_editor(left).unwrap().read(cx);
                let b = view.pane_editor(right).unwrap().read(cx);
                assert_eq!(a.caret(), 4);
                assert_eq!(b.caret(), if synchronous { 6 } else { 1 });
                assert!(std::ptr::eq(&*a.buffer(), &*b.buffer()));
            })
            .unwrap();
        files.close(cx, &path);
        switch(cx);
        files.close(cx, &path);
        switch(cx);
    }

    // An older completion cannot consume the newer request's slot.
    let old = files.hold(cx, &path);
    let current = files.hold(cx, &path);
    old.send(()).unwrap();
    cx.run_until_parked();
    window
        .update(cx, |view, _, _| {
            assert!(!view.editors.contains_key(&path));
            assert_eq!(view.pending_opens[&right].len(), 1);
        })
        .unwrap();
    current.send(()).unwrap();
    cx.run_until_parked();
    window
        .update(cx, |view, _, _| {
            assert!(view.pending_opens.is_empty());
            assert_eq!(view.tabs().active_path(), Some(path.as_path()));
        })
        .unwrap();
    files.close(cx, &path);

    let abandoned = files.hold(cx, &path);
    files.close(cx, &files.keep);
    window
        .update(cx, |view, _, _| assert!(view.pending_opens.is_empty()))
        .unwrap();
    files.release(cx, abandoned);
    window
        .update(cx, |view, _, _| {
            assert!(view.panes.tabs(right).is_none());
            assert!(!view.editors.contains_key(&path));
        })
        .unwrap();

    let missing = files.root.path().join("missing.txt");
    files.request(cx, &missing, 3);
    window
        .update(cx, |view, _, _| {
            assert!(!view.editors.contains_key(&missing));
            assert!(view.pending_opens.is_empty());
        })
        .unwrap();
    fs::write(&missing, "created").unwrap();
    let first = files.hold(cx, &path);
    files.request(cx, &missing, 5);
    first.send(()).unwrap();
    cx.run_until_parked();
    window
        .update(cx, |view, _, cx| {
            assert!(view.pending_opens.is_empty());
            assert_eq!(view.editors[&missing].read(cx).caret(), 5);
            assert_eq!(view.editors[&path].read(cx).caret(), 1);
        })
        .unwrap();
}
