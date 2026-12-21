use std::fs;

use futures::channel::oneshot;
use gpui_kit::{TestAppContext, VisualTestContext, WindowHandle};

use super::*;

pub(super) struct Hold {
    fallback: bool,
    ready: oneshot::Sender<Vec<PathBuf>>,
    release: oneshot::Receiver<()>,
}

pub(super) async fn pause(hold: &mut Option<Hold>, fallback: bool, results: &[Destination]) {
    if let Some(hold) = hold.take_if(|hold| hold.fallback == fallback) {
        let paths = results.iter().map(|result| result.path.clone()).collect();
        hold.ready.send(paths).unwrap();
        hold.release.await.unwrap();
    }
}

struct Mounted {
    _dir: tempfile::TempDir,
    root: PathBuf,
    file: PathBuf,
    caret: usize,
    window: WindowHandle<MainWindow>,
    cx: VisualTestContext,
}

impl Mounted {
    async fn new(cx: &mut TestAppContext, source: &str, member: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let file = root.join("main.ts");
        fs::write(&file, source).unwrap();
        for name in ["one.ts", "two.ts"] {
            fs::write(root.join(name), "export function launch() {}").unwrap();
        }
        fs::write(root.join("requests"), "").unwrap();
        cx.update(crate::init);
        let task = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        let caret = source[..source.rfind("launch").unwrap()].chars().count();
        let mut app = Self {
            _dir: dir,
            root,
            file,
            caret,
            window,
            cx: VisualTestContext::from_window(window.into(), cx),
        };
        if member {
            let root = app.root.clone();
            let peer = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/navigation/peer.py");
            app.update(|view, _| view.language.set_test_server(root, peer));
        }
        app.open();
        app
    }

    fn update<T>(&mut self, f: impl FnOnce(&mut MainWindow, &mut Context<MainWindow>) -> T) -> T {
        self.window
            .update(&mut self.cx, |view, _, cx| f(view, cx))
            .unwrap()
    }

    fn open(&mut self) {
        let file = self.file.clone();
        let caret = self.caret;
        self.update(|view, cx| view.open_file(file, cx));
        self.cx.run_until_parked();
        self.update(|view, cx| {
            view.editor()
                .unwrap()
                .update(cx, |editor, cx| editor.select_to(caret, false, cx));
        });
        self.cx.run_until_parked();
    }

    fn reload(&mut self, source: &str) {
        self.update(|view, cx| {
            view.editor().unwrap().update(cx, |editor, cx| {
                let version = editor.buffer().version();
                let point = editor.buffer().offset_to_point(editor.caret());
                assert!(editor.reload_from_disk(Buffer::new(source), cx));
                assert_eq!(editor.buffer().version(), version);
                assert_eq!(editor.buffer().offset_to_point(editor.caret()), point);
            });
        });
        self.cx.run_until_parked();
    }

    fn hold(&mut self, usages: bool, fallback: bool, expected: &[PathBuf]) -> oneshot::Sender<()> {
        let (ready, mut held) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        self.update(|view, _| {
            view.navigation.hold = Some(Hold {
                fallback,
                ready,
                release: wait,
            });
        });
        if usages {
            self.cx.dispatch_action(FindUsages);
        } else {
            self.cx.dispatch_action(GoToDefinition);
        }
        self.cx.run_until_parked();
        assert_eq!(held.try_recv().unwrap().unwrap(), expected);
        release
    }

    fn location(&mut self, path: &Path, caret: usize) {
        self.cx.run_until_parked();
        self.update(|view, cx| {
            assert_eq!(view.tabs().active_path(), Some(path));
            assert_eq!(view.editor().unwrap().read(cx).caret(), caret);
            assert!(view.search.picker().is_none());
        });
    }

    fn reject(&mut self, release: oneshot::Sender<()>) {
        let (back, forward) = self.update(|view, _| {
            let nav = &view.navigation;
            (nav.back.clone(), nav.forward.clone())
        });
        release.send(()).unwrap();
        self.location(&self.file.clone(), self.caret);
        self.update(|view, _| {
            assert!(view.navigation.back == back);
            assert!(view.navigation.forward == forward);
        });
    }
}

// Both imports are indexed before the test starts. Only the live binding
// changes, so no watcher or reindex timing is needed to resolve the new jump.
const ONE: &str = "import {launch} from './one'; import './two'; launch();";
const TWO: &str = "import {launch} from './two'; import './one'; launch();";

#[gpui_kit::test]
async fn navigation_reload_origin(cx: &mut TestAppContext) {
    let mut app = Mounted::new(cx, ONE, false).await;
    let one = app.root.join("one.ts");
    let two = app.root.join("two.ts");
    let file = app.file.clone();
    let from = app.caret;
    let to = "export function ".len();
    app.cx.dispatch_action(GoToDefinition);
    app.location(&one, to);
    app.cx.dispatch_action(NavigateBack);
    app.location(&file, from);

    let held = app.hold(false, false, std::slice::from_ref(&one));
    app.reload(TWO);
    app.reject(held);
    app.cx.dispatch_action(GoToDefinition);
    app.location(&two, to);
    app.cx.dispatch_action(NavigateBack);
    app.location(&file, from);
    app.cx.dispatch_action(NavigateForward);
    app.location(&two, to);
    app.cx.dispatch_action(NavigateBack);
    app.location(&file, from);

    let held = app.hold(true, false, std::slice::from_ref(&file));
    app.reload(ONE);
    app.reject(held);

    // Equal text in a newly loaded buffer still has a different origin.
    let held = app.hold(false, false, std::slice::from_ref(&one));
    app.reload(ONE);
    app.reject(held);

    let held = app.hold(false, false, std::slice::from_ref(&one));
    app.cx.dispatch_action(crate::CloseTab);
    app.cx.run_until_parked();
    app.update(|view, _| assert!(!view.editors.contains_key(&file)));
    app.open();
    app.reject(held);

    let held = app.hold(false, false, std::slice::from_ref(&one));
    let before = app.update(|view, _| view.editor().unwrap().entity_id());
    app.cx.dispatch_action(crate::SplitVertically);
    app.cx.run_until_parked();
    app.update(|view, _| assert_ne!(view.editor().unwrap().entity_id(), before));
    app.location(&file, from);
    app.reject(held);

    let held = app.hold(true, false, &[file]);
    app.cx.dispatch_action(GoToDefinition);
    app.location(&one, to);
    app.cx.dispatch_action(NavigateBack);
    app.location(&app.file.clone(), from);
    app.reject(held);
}

#[gpui_kit::test]
async fn navigation_reload_fallback(cx: &mut TestAppContext) {
    let source = "/*🚀*/ ({launch() {}}).launch();";
    let replacement = "/*x*/ ({launch() {}}).launch();";
    let mut app = Mounted::new(cx, source, true).await;
    let file = app.file.clone();
    let requests = app.root.join("requests");
    for usages in [false, true] {
        let held = app.hold(usages, false, &[]);
        app.reload(replacement);
        app.reject(held);
        assert_eq!(fs::read_to_string(&requests).unwrap(), "");
        app.reload(source);
    }

    let prefix = &source[..source.rfind("launch").unwrap()];
    let column = prefix.encode_utf16().count();
    let mut log = String::new();
    for empty in [false, true] {
        if empty {
            fs::write(app.root.join("empty"), "").unwrap();
        }
        for (usages, method) in [(false, "definition"), (true, "references")] {
            let paths = if empty { vec![] } else { vec![file.clone()] };
            let held = app.hold(usages, true, &paths);
            log.push_str(&format!("textDocument/{method} 0 {column}\n"));
            assert_eq!(fs::read_to_string(&requests).unwrap(), log);
            app.reload(replacement);
            app.reject(held);
            app.reload(source);
        }
    }

    fs::remove_file(app.root.join("empty")).unwrap();
    app.cx.dispatch_action(GoToDefinition);
    app.location(&file, "/*🚀*/ ({".chars().count());
    app.update(|view, cx| view.suspend_project_language(cx));
    app.cx.run_until_parked();
}
