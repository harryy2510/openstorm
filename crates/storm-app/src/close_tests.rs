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
        Self::with_source(cx, "a.txt", "a").await
    }

    async fn with_source(cx: &mut TestAppContext, name: &str, text: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(name);
        fs::write(&path, text).unwrap();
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

#[derive(Default)]
pub(super) struct QuitRequests(pub(super) usize);

impl Global for QuitRequests {}

fn quits(cx: &TestAppContext) -> usize {
    cx.read(|cx| cx.try_global::<QuitRequests>().map_or(0, |count| count.0))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Close {
    Tab,
    Window,
    Quit,
}

const CLOSES: [Close; 3] = [Close::Tab, Close::Window, Close::Quit];

impl File {
    fn prompt(&self, cx: &mut TestAppContext, close: Close, answer: &str) {
        match close {
            Close::Tab => cx.simulate_keystrokes(self.window.into(), "cmd-w"),
            Close::Window => cx.dispatch_action(self.window.into(), CloseWindow),
            Close::Quit => cx.simulate_keystrokes(self.window.into(), "cmd-q"),
        }
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer(answer);
        cx.run_until_parked();
    }

    fn remove(&self, cx: &mut TestAppContext) {
        self.window
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
    }

    fn closed(&self, cx: &mut TestAppContext, close: Close, before: usize) {
        assert!(self.writes.borrow().is_empty());
        if close == Close::Quit {
            assert_eq!(quits(cx), before + 1);
            self.remove(cx);
        } else {
            assert_eq!(quits(cx), before);
        }
        assert!(cx.windows().is_empty());
    }
}

#[gpui_kit::test]
async fn undo_during_write_failure(cx: &mut TestAppContext) {
    cx.update(init);
    let file = File::open(cx).await;
    cx.simulate_keystrokes(file.window.into(), "x cmd-s cmd-z");
    file.check(cx, "a", true);
    file.release(cx, Err(io::Error::other("write failed")));
    assert_eq!(fs::read(&file.path).unwrap(), b"a");
    file.owner.read_with(cx, |owner, _| {
        assert_eq!(owner.buffer().version(), file.original);
        assert!(!owner.buffer().is_modified());
        assert_eq!(owner.save_error(), Some("write failed"));
    });
    file.check(cx, "a", false);
    cx.simulate_keystrokes(file.window.into(), "shift-cmd-z");
    file.check(cx, "xa", true);
}

#[gpui_kit::test]
async fn undo_close_save_choices(cx: &mut TestAppContext) {
    cx.update(init);
    for close in CLOSES {
        for answer in ["Save", "Cancel", "Don't Save"] {
            let file = File::open(cx).await;
            let before = quits(cx);
            cx.simulate_keystrokes(file.window.into(), "x cmd-s cmd-z");
            file.prompt(cx, close, answer);
            if answer != "Don't Save" {
                assert_eq!(quits(cx), before);
                file.check(cx, "a", true);
            } else if close == Close::Quit {
                assert_eq!(quits(cx), before + 1);
            } else {
                assert!(cx.windows().is_empty());
            }
            file.release(cx, Ok(()));
            assert_eq!(fs::read(&file.path).unwrap(), b"xa");
            match answer {
                "Save" => {
                    assert_eq!(quits(cx), before);
                    file.check(cx, "a", true);
                    file.release(cx, Ok(()));
                    assert_eq!(fs::read(&file.path).unwrap(), b"a");
                    file.closed(cx, close, before);
                }
                "Cancel" => {
                    file.check(cx, "a", true);
                    assert!(file.writes.borrow().is_empty());
                    assert_eq!(quits(cx), before);
                    file.remove(cx);
                }
                _ => file.closed(cx, close, before),
            }
        }
    }
}

#[gpui_kit::test]
async fn close_save_superseded_by_undo_or_cancel(cx: &mut TestAppContext) {
    cx.update(init);
    for close in CLOSES {
        for cancel in [true, false] {
            let file = File::open(cx).await;
            cx.simulate_keystrokes(file.window.into(), "x");
            file.prompt(cx, close, "Save");
            if cancel {
                file.prompt(cx, close, "Cancel");
            } else {
                cx.simulate_keystrokes(file.window.into(), "cmd-z");
                file.check(cx, "a", true);
            }
            assert_eq!(quits(cx), 0);
            file.release(cx, Ok(()));
            assert_eq!(fs::read(&file.path).unwrap(), b"xa");
            if !cancel {
                file.check(cx, "a", true);
                cx.simulate_keystrokes(file.window.into(), "cmd-s");
                file.release(cx, Ok(()));
                assert_eq!(fs::read(&file.path).unwrap(), b"a");
            }
            file.check(cx, if cancel { "xa" } else { "a" }, false);
            assert_eq!(quits(cx), 0);
            file.remove(cx);
        }
    }
}

#[gpui_kit::test]
async fn close_save_superseded_by_failure(cx: &mut TestAppContext) {
    cx.update(init);
    for close in CLOSES {
        let file = File::open(cx).await;
        let before = quits(cx);
        cx.simulate_keystrokes(file.window.into(), "x cmd-s cmd-z");
        file.prompt(cx, close, "Save");
        file.release(cx, Ok(()));
        file.release(cx, Err(io::Error::other("full")));
        file.check(cx, "a", true);
        assert_eq!(fs::read(&file.path).unwrap(), b"xa");
        file.owner.read_with(cx, |owner, _| {
            assert_eq!(owner.save_error(), Some("full"));
        });
        assert_eq!(quits(cx), before);
        file.prompt(cx, close, "Save");
        file.release(cx, Ok(()));
        assert_eq!(fs::read(&file.path).unwrap(), b"a");
        file.closed(cx, close, before);
    }
}

#[gpui_kit::test]
async fn close_save_superseded_by_split_input(cx: &mut TestAppContext) {
    cx.update(init);
    for close in CLOSES {
        let file = File::open(cx).await;
        cx.simulate_keystrokes(file.window.into(), "x cmd-s cmd-z");
        file.prompt(cx, close, "Save");
        file.release(cx, Ok(()));
        cx.dispatch_action(file.window.into(), SplitVertically);
        cx.simulate_keystrokes(file.window.into(), "y");
        file.release(cx, Ok(()));
        assert_eq!(fs::read(&file.path).unwrap(), b"a");
        file.check(cx, "ya", true);
        cx.simulate_keystrokes(file.window.into(), "cmd-w");
        assert!(!cx.has_pending_prompt());
        file.check(cx, "ya", true);
        cx.dispatch_action(file.window.into(), SaveAll);
        file.release(cx, Ok(()));
        assert_eq!(fs::read(&file.path).unwrap(), b"ya");
        file.check(cx, "ya", false);
        assert_eq!(quits(cx), 0);
        file.remove(cx);
    }
}

#[gpui_kit::test]
async fn undo_close_save_waits_for_both_windows(cx: &mut TestAppContext) {
    cx.update(init);
    let first = File::open(cx).await;
    cx.simulate_keystrokes(first.window.into(), "x cmd-s cmd-z");
    let second = File::open(cx).await;
    cx.simulate_keystrokes(second.window.into(), "y");
    second.prompt(cx, Close::Quit, "Save");
    first.release(cx, Ok(()));
    assert_eq!(fs::read(&first.path).unwrap(), b"xa");
    first.release(cx, Ok(()));
    assert_eq!(fs::read(&first.path).unwrap(), b"a");
    assert_eq!(quits(cx), 0);
    second.release(cx, Ok(()));
    assert_eq!(fs::read(&second.path).unwrap(), b"ya");
    assert_eq!(quits(cx), 1);
}

#[gpui_kit::test]
async fn close_save_superseded_before_follow_up(cx: &mut TestAppContext) {
    cx.update(init);
    for close in CLOSES {
        for cancel in [true, false] {
            let file = File::open(cx).await;
            cx.simulate_keystrokes(file.window.into(), "x cmd-s cmd-z");
            file.prompt(cx, close, "Save");
            if cancel {
                file.prompt(cx, close, "Cancel");
            } else {
                cx.simulate_keystrokes(file.window.into(), "y");
            }
            file.release(cx, Ok(()));
            assert_eq!(fs::read(&file.path).unwrap(), b"xa");
            assert!(file.writes.borrow().is_empty());
            file.check(cx, if cancel { "a" } else { "ya" }, true);
            assert_eq!(quits(cx), 0);
            file.remove(cx);
        }
    }
}

#[gpui_kit::test]
async fn undo_close_save_includes_formatting(cx: &mut TestAppContext) {
    cx.update(init);
    let file = File::with_source(cx, "a.ts", "onst x={a:1};\n").await;
    fs::write(file.path.with_file_name(".prettierrc.json"), "{}").unwrap();
    cx.dispatch_action(file.window.into(), ToggleFormatOnSave);
    cx.simulate_keystrokes(file.window.into(), "c");
    file.prompt(cx, Close::Window, "Save");
    file.check(cx, "const x = { a: 1 };\n", true);
    file.release(cx, Ok(()));
    assert_eq!(fs::read(&file.path).unwrap(), b"const x = { a: 1 };\n");
    file.closed(cx, Close::Window, 0);
}

#[gpui_kit::test]
async fn close_save_superseded_by_reopen(cx: &mut TestAppContext) {
    cx.update(init);
    let file = File::open(cx).await;
    cx.simulate_keystrokes(file.window.into(), "x cmd-w");
    assert!(cx.has_pending_prompt());
    file.window
        .update(cx, |view, _, cx| {
            let pane = view.panes.active();
            let spare = file.path.with_file_name("other.txt");
            view.add_tab(pane, spare, Buffer::new("other"), cx);
            view.close_path(pane, file.path.clone(), cx);
            view.add_tab(pane, file.path.clone(), Buffer::new("a"), cx);
            assert_ne!(view.editors[&file.path].entity_id(), file.owner.entity_id());
        })
        .unwrap();
    cx.run_until_parked();
    cx.simulate_keystrokes(file.window.into(), "y");
    cx.simulate_prompt_answer("Save");
    cx.run_until_parked();
    file.check(cx, "ya", true);
    assert_eq!(fs::read(&file.path).unwrap(), b"a");
}
