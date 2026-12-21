use std::{fs, path::Path};

use futures::channel::oneshot;
use gpui_kit::{Global, TestAppContext, VisualTestContext, WindowHandle};

use super::*;

const SOURCE: &str = "const service = 1; /*🚀*/ ser";
const IMPORT: &str = "import { serialize } from './provider';\n";

type Suggestions = (CompletionOrigin, Vec<Candidate>);
type Release = oneshot::Sender<()>;

#[derive(Default)]
pub(super) struct Holds {
    pub(super) suggestions: Option<Hold<Suggestions>>,
    pub(super) resolution: Option<Hold<CompletionItem>>,
}

impl Global for Holds {}

pub(super) struct Hold<T> {
    ready: oneshot::Sender<T>,
    release: oneshot::Receiver<()>,
}

impl<T> Hold<T> {
    fn new() -> (Self, oneshot::Receiver<T>, Release) {
        let (ready, result) = oneshot::channel();
        let (send, release) = oneshot::channel();
        (Self { ready, release }, result, send)
    }

    pub(super) async fn pause(self, value: T) {
        assert!(self.ready.send(value).is_ok());
        self.release.await.unwrap();
    }
}

struct Mounted {
    _dir: tempfile::TempDir,
    file: PathBuf,
    window: WindowHandle<MainWindow>,
    cx: VisualTestContext,
}

impl Mounted {
    async fn new(cx: &mut TestAppContext) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let file = root.join("main.ts");
        fs::write(&file, SOURCE).unwrap();
        fs::write(root.join("resolves"), "").unwrap();
        cx.update(crate::init);
        let task = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        window
            .update(&mut cx, |view, _, cx| {
                let peer = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/completion/peer.py");
                view.language.set_test_server(root, peer);
                view.open_file(file.clone(), cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                view.editor().unwrap().update(cx, |editor, cx| {
                    editor.select_to(SOURCE.chars().count(), false, cx);
                });
            })
            .unwrap();
        cx.run_until_parked();
        // Request from the mirror so closing it must release the editor even
        // while the document owner stays alive in the other pane.
        cx.dispatch_action(crate::SplitVertically);
        cx.run_until_parked();
        Self {
            _dir: dir,
            file,
            window,
            cx,
        }
    }

    fn update<T>(&mut self, f: impl FnOnce(&mut MainWindow, &mut Context<MainWindow>) -> T) -> T {
        self.window
            .update(&mut self.cx, |view, _, cx| f(view, cx))
            .unwrap()
    }

    fn suggestions(&mut self) -> (CompletionOrigin, Vec<Candidate>, Release) {
        let (hold, mut ready, release) = Hold::new();
        self.update(|_, cx| cx.default_global::<Holds>().suggestions = Some(hold));
        self.cx.dispatch_action(CompleteCode);
        self.cx.run_until_parked();
        let (origin, items) = ready.try_recv().unwrap().unwrap();
        assert_eq!(items.len(), 2);
        assert!(matches!(&items[0], Candidate::Server(item, _) if item.data.is_some()));
        assert!(matches!(&items[1], Candidate::Local(name) if name == "service"));
        self.update(|view, cx| assert!(origin.current(view, cx)));
        (origin, items, release)
    }

    fn resolve(&mut self) -> Release {
        let (hold, mut ready, release) = Hold::new();
        self.update(|_, cx| cx.default_global::<Holds>().resolution = Some(hold));
        self.cx.simulate_keystrokes("enter");
        let item = ready.try_recv().unwrap().unwrap();
        let edits = item.additional_text_edits.unwrap();
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].new_text, IMPORT);
        self.focused_editor();
        release
    }

    fn release(&mut self, release: Release) {
        release.send(()).unwrap();
        self.cx.run_until_parked();
    }

    fn focused_editor(&mut self) -> EntityId {
        self.window
            .update(&mut self.cx, |view, window, cx| {
                assert!(view.search.picker().is_none());
                let editor = view.editor().unwrap();
                assert!(editor.read(cx).focus_handle().is_focused(window));
                editor.entity_id()
            })
            .unwrap()
    }

    fn picker(&mut self) -> EntityId {
        self.window
            .update(&mut self.cx, |view, window, cx| {
                let picker = view.search.picker().unwrap();
                assert!(picker.read(cx).focus_handle().is_focused(window));
                assert_eq!(picker.read(cx).item_count(), 2);
                assert_eq!(picker.read(cx).selected(), 0);
                picker.entity_id()
            })
            .unwrap()
    }

    fn other(&mut self, origin: &CompletionOrigin) -> EntityId {
        self.cx.run_until_parked();
        let id = self.focused_editor();
        assert_ne!(id, origin.editor);
        self.update(|view, cx| {
            assert_eq!(view.tabs().active_path(), Some(origin.path.as_path()));
            assert_eq!(view.completion_request, origin.generation);
            let editor = view.editor().unwrap().read(cx);
            let caret = origin.prefix.end;
            assert_eq!(editor.selection(), caret..caret);
            assert_eq!(editor.buffer().version(), origin.version);
            assert!(editor.buffer().rope().is_instance(&origin.source));
        });
        id
    }

    fn document(&mut self, count: usize, expected: &str) {
        let file = self.file.clone();
        self.update(|view, cx| {
            assert_eq!(view.pane_editors.len(), count);
            for editors in view.pane_editors.values() {
                let buffer = editors[&file].read(cx).buffer();
                assert_eq!(buffer.rope(), expected);
                assert_eq!(buffer.is_modified(), expected != SOURCE);
                assert_eq!(buffer.can_undo(), expected != SOURCE);
            }
        });
        assert_eq!(fs::read_to_string(&self.file).unwrap(), SOURCE);
    }

    fn reject_acceptance(&mut self, origin: &CompletionOrigin, items: Vec<Candidate>) {
        for item in items {
            self.update(|view, cx| view.accept_completion(origin.clone(), item, cx));
            self.cx.run_until_parked();
        }
    }

    fn stop(&mut self) {
        self.update(|view, cx| view.suspend_project_language(cx));
        self.cx.run_until_parked();
    }
}

#[gpui_kit::test]
async fn completion_split_origin(cx: &mut TestAppContext) {
    let mut app = Mounted::new(cx).await;
    for close in [false, true] {
        let (origin, items, release) = app.suggestions();
        let mirror = app.update(|view, _| view.editor().unwrap().downgrade());
        if close {
            app.cx.dispatch_action(crate::CloseTab);
        } else {
            app.cx.dispatch_action(crate::NextSplitter);
        }
        let other = app.other(&origin);
        assert_eq!(mirror.upgrade().is_none(), close);
        app.release(release);
        assert_eq!(app.focused_editor(), other);
        app.reject_acceptance(&origin, items);
        app.document(if close { 1 } else { 2 }, SOURCE);
        let log = app.file.with_file_name("resolves");
        assert_eq!(fs::read_to_string(log).unwrap(), "");
        if !close {
            app.cx.dispatch_action(crate::NextSplitter);
            app.cx.run_until_parked();
            assert_eq!(app.focused_editor(), origin.editor);
        }
    }

    app.cx.dispatch_action(CompleteCode);
    app.cx.run_until_parked();
    app.picker();
    app.cx.simulate_keystrokes("down enter");
    app.document(1, "const service = 1; /*🚀*/ service");
    app.stop();
}

#[gpui_kit::test]
async fn completion_resolve_order(cx: &mut TestAppContext) {
    let mut app = Mounted::new(cx).await;
    let (origin, _, publish) = app.suggestions();
    app.release(publish);
    let resolve = app.resolve();
    app.cx.dispatch_action(crate::NextSplitter);
    let other = app.other(&origin);
    app.release(resolve);
    assert_eq!(app.focused_editor(), other);
    app.document(2, SOURCE);

    app.cx.dispatch_action(crate::NextSplitter);
    app.cx.run_until_parked();
    assert_eq!(app.focused_editor(), origin.editor);
    let (old, items, publish) = app.suggestions();
    app.release(publish);
    let resolve = app.resolve();
    app.cx.dispatch_action(CompleteCode);
    app.cx.run_until_parked();
    let picker = app.picker();
    app.update(|view, cx| {
        assert_ne!(view.completion_request, old.generation);
        let editor = view.editor().unwrap();
        assert_eq!(editor.entity_id(), old.editor);
        let caret = old.prefix.end;
        assert_eq!(editor.read(cx).selection(), caret..caret);
        assert!(editor.read(cx).buffer().rope().is_instance(&old.source));
    });
    app.reject_acceptance(&old, items);
    app.release(resolve);
    assert_eq!(app.picker(), picker);
    app.document(2, SOURCE);
    let log = app.file.with_file_name("resolves");
    assert_eq!(fs::read_to_string(log).unwrap(), "provider\nprovider\n");

    let current = app.resolve();
    app.release(current);
    app.document(2, &format!("{IMPORT}const service = 1; /*🚀*/ serialize"));
    app.cx.simulate_keystrokes("cmd-z");
    app.document(2, SOURCE);
    app.stop();
}

#[gpui_kit::test]
async fn completion_snapshot_guards(cx: &mut TestAppContext) {
    let mut app = Mounted::new(cx).await;
    let (closed, _, publish) = app.suggestions();
    app.release(publish);
    let resolve = app.resolve();
    let mirror = app.update(|view, _| view.editor().unwrap().downgrade());
    app.cx.dispatch_action(crate::CloseTab);
    let owner = app.other(&closed);
    assert!(mirror.upgrade().is_none());
    app.release(resolve);
    assert_eq!(app.focused_editor(), owner);
    app.document(1, SOURCE);
    app.cx.dispatch_action(crate::SplitVertically);
    app.cx.run_until_parked();

    let (old, _, first) = app.suggestions();
    app.cx.dispatch_action(CompleteCode);
    app.cx.run_until_parked();
    let picker = app.picker();
    app.release(first);
    assert_eq!(app.picker(), picker);
    let resolve = app.resolve();
    app.update(|view, cx| {
        view.editor().unwrap().update(cx, |editor, cx| {
            assert!(editor.reload_from_disk(Buffer::new(SOURCE), cx));
            assert_eq!(editor.buffer().version(), old.version);
            assert!(!editor.buffer().rope().is_instance(&old.source));
            assert_eq!(editor.caret(), old.prefix.end);
        });
    });
    app.release(resolve);
    app.document(2, SOURCE);

    let (origin, _, publish) = app.suggestions();
    app.update(|view, cx| {
        view.editor().unwrap().update(cx, |editor, cx| {
            editor.select_to(origin.prefix.start, false, cx);
            editor.select_to(origin.prefix.end, true, cx);
            assert_eq!(editor.selection(), origin.prefix);
        });
    });
    app.release(publish);
    assert_eq!(app.focused_editor(), origin.editor);
    app.cx.dispatch_action(CompleteCode);
    app.cx.run_until_parked();
    app.update(|view, cx| {
        assert_eq!(view.completion_request, origin.generation);
        view.editor().unwrap().update(cx, |editor, cx| {
            editor.select_to(0, false, cx);
            let huge = Buffer::new(&" ".repeat(MAX_SOURCE_BYTES + 1));
            assert!(editor.reload_from_disk(huge, cx));
        });
    });
    app.cx.run_until_parked();
    app.cx.dispatch_action(CompleteCode);
    app.cx.run_until_parked();
    app.update(|view, cx| {
        assert!(view.editor().unwrap().read(cx).selection().is_empty());
        assert_eq!(view.completion_request, origin.generation);
    });
    assert_eq!(app.focused_editor(), origin.editor);
    app.stop();
}
