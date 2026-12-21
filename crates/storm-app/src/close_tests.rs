use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs;
use std::rc::Rc;

use futures::channel::oneshot;
use gpui_kit::TestAppContext;

use super::*;

type Writes = Rc<RefCell<VecDeque<oneshot::Sender<io::Result<()>>>>>;

struct File {
    _root: tempfile::TempDir,
    path: PathBuf,
    window: WindowHandle<MainWindow>,
    owner: Entity<Editor>,
    original: u64,
    writes: Writes,
}

impl File {
    async fn open(cx: &mut TestAppContext) -> Self {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("a.txt");
        fs::write(&path, "a").unwrap();
        let task = cx.update(|cx| open(Some(path.clone()), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        let writes = Rc::new(RefCell::new(VecDeque::new()));
        let owner = window
            .update(cx, |view, _, _| view.editors[&path].clone())
            .unwrap();
        let queue = writes.clone();
        let original = owner.update(cx, |editor, _| {
            editor.before_write(move || {
                let (send, receive) = oneshot::channel();
                queue.borrow_mut().push_back(send);
                async move { receive.await.unwrap() }
            });
            editor.buffer().version()
        });
        Self {
            _root: root,
            path,
            window,
            owner,
            original,
            writes,
        }
    }

    fn release(&self, cx: &mut TestAppContext, result: io::Result<()>) {
        assert_eq!(self.writes.borrow().len(), 1);
        let write = self.writes.borrow_mut().pop_front().unwrap();
        write.send(result).unwrap();
        cx.run_until_parked();
    }

    fn check(&self, cx: &mut TestAppContext, text: &str, dirty: bool) {
        self.window
            .update(cx, |view, _, cx| {
                let owner = view.editors[&self.path].read(cx);
                assert_eq!(owner.buffer().rope().to_string(), text);
                assert_eq!(owner.has_unsaved_changes(cx), dirty);
                assert_eq!(view.tabs().is_modified(&self.path), dirty);
            })
            .unwrap();
    }
}

#[gpui_kit::test]
async fn undo_during_write(cx: &mut TestAppContext) {
    cx.update(init);
    let file = File::open(cx).await;
    cx.simulate_keystrokes(file.window.into(), "x cmd-s cmd-z");
    file.owner.read_with(cx, |owner, _| {
        assert!(owner.is_saving());
        assert_eq!(owner.buffer().version(), file.original);
        assert!(!owner.buffer().is_modified());
    });
    file.check(cx, "a", true);
    file.release(cx, Ok(()));
    assert_eq!(fs::read(&file.path).unwrap(), b"xa");
    file.check(cx, "a", true);
    cx.simulate_keystrokes(file.window.into(), "shift-cmd-z");
    file.check(cx, "xa", false);
}

#[gpui_kit::test]
async fn undo_close_save(cx: &mut TestAppContext) {
    cx.update(init);
    let file = File::open(cx).await;
    cx.simulate_keystrokes(file.window.into(), "x cmd-s cmd-z cmd-w");
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Save");
    cx.run_until_parked();
    file.release(cx, Ok(()));
    assert_eq!(fs::read(&file.path).unwrap(), b"xa");
    file.check(cx, "a", true);
    file.release(cx, Ok(()));
    assert_eq!(fs::read(&file.path).unwrap(), b"a");
    assert!(cx.windows().is_empty());
}

#[gpui_kit::test]
async fn close_save_superseded(cx: &mut TestAppContext) {
    cx.update(init);
    let file = File::open(cx).await;
    cx.simulate_keystrokes(file.window.into(), "x cmd-w");
    cx.simulate_prompt_answer("Save");
    cx.run_until_parked();
    assert_eq!(file.writes.borrow().len(), 1);
    cx.simulate_keystrokes(file.window.into(), "cmd-z");
    assert_eq!(cx.windows().len(), 1);
    file.check(cx, "a", true);
    file.release(cx, Ok(()));
    assert_eq!(fs::read(&file.path).unwrap(), b"xa");
    file.check(cx, "a", true);
    cx.simulate_keystrokes(file.window.into(), "shift-cmd-z");
    file.check(cx, "xa", false);
}
