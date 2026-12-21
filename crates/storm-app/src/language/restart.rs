use std::fs;

use futures::channel::oneshot::Receiver;
use gpui_kit::{TestAppContext, VisualTestContext, WindowHandle};
use serde_json::{Value, json};
use storm_lsp::{
    Error,
    lsp_types::{Hover, HoverContents, HoverParams, MarkedString, request::HoverRequest},
};

use super::*;

const PREFIX: &str = "// dirty\r\n/*🚀λ*/ ";
const SOURCE: &str = "// dirty\r\n/*🚀λ*/ value";
type Reply = Receiver<Started<Option<Hover>>>;

struct Mounted {
    _dir: tempfile::TempDir,
    root: PathBuf,
    window: WindowHandle<MainWindow>,
    cx: VisualTestContext,
}

impl Mounted {
    async fn new(cx: &mut TestAppContext) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("mode"), "answer").unwrap();
        cx.update(crate::init);
        let task = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        let mut mounted = Self {
            _dir: dir,
            root: root.clone(),
            window,
            cx: VisualTestContext::from_window(window.into(), cx),
        };
        mounted.update(|view, _| {
            view.language.configuration = Some(Arc::new(Configuration {
                root,
                executable: Path::new(env!("CARGO_MANIFEST_DIR")).join("src/language/peer.py"),
            }));
        });
        mounted.open("b.ts", "");
        mounted.edit("b.ts", "unsaved second");
        mounted.open("a.ts", "");
        mounted.edit("a.ts", SOURCE);
        mounted
    }

    fn update<T>(&mut self, f: impl FnOnce(&mut MainWindow, &mut Context<MainWindow>) -> T) -> T {
        self.window
            .update(&mut self.cx, |view, _, cx| f(view, cx))
            .unwrap()
    }

    fn open(&mut self, name: &str, text: &str) {
        let path = self.root.join(name);
        fs::write(&path, text).unwrap();
        self.update(|view, cx| view.open_file(path, cx));
        self.cx.run_until_parked();
    }

    fn edit(&mut self, name: &str, text: &str) {
        let path = self.root.join(name);
        self.update(|view, cx| {
            view.editors[&path].update(cx, |editor, cx| {
                let rope = editor.buffer().rope().clone();
                let edits = vec![(0..rope.len_chars(), text.to_owned())];
                assert!(editor.apply_replacements(&rope, edits, cx));
            });
        });
        self.cx.run_until_parked();
    }

    fn mode(&self, action: &str) {
        fs::write(self.root.join("mode"), action).unwrap();
    }

    fn events(&self) -> Vec<Value> {
        fs::read_to_string(self.root.join("events"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn hold(&mut self) {
        self.update(|view, _| {
            assert!(view.language.running.is_none());
            view.language.running = Some(Task::ready(()));
        });
    }

    fn release(&mut self) {
        self.update(|view, cx| {
            view.language.running = None;
            view.flush_language(cx);
        });
        self.cx.run_until_parked();
    }

    fn queue(&mut self) -> Reply {
        let path = self.root.join("a.ts");
        self.update(|view, cx| {
            view.request_language::<HoverRequest>(
                path,
                PREFIX.len(),
                |position| HoverParams {
                    text_document_position_params: position,
                    work_done_progress_params: Default::default(),
                },
                cx,
            )
            .unwrap()
        })
    }

    fn hover(&mut self, together: bool) -> Result<Option<Hover>, Error> {
        if together {
            self.hold();
        }
        let mut reply = self.queue();
        if together {
            self.release();
        }
        self.cx.run_until_parked();
        self.update(|view, _| assert!(view.language.running.is_none()));
        let (request, encoding) = reply.try_recv().unwrap().expect("worker returned")?;
        assert_eq!(encoding, PositionEncodingKind::UTF16);
        request.wait(IO_TIMEOUT)
    }

    fn disconnect(&mut self) {
        self.mode("exit");
        assert!(matches!(self.hover(false), Err(Error::Closed)));
        self.mode("answer");
    }

    fn answer(&mut self, together: bool) -> u32 {
        let hover = self.hover(together).expect("fresh hover").unwrap();
        let pid = self.update(|view, _| view.language.server_pid().unwrap());
        let expected = MarkedString::String(format!("answer from {pid}"));
        assert_eq!(hover.contents, HoverContents::Scalar(expected));
        pid
    }

    fn finish(mut self) {
        self.update(|view, cx| view.suspend_project_language(cx));
        self.cx.run_until_parked();
        self.window
            .update(&mut self.cx, |_, window, _| window.remove_window())
            .unwrap();
        self.cx.run_until_parked();
    }
}

#[gpui_kit::test]
async fn language_restart_unchanged(cx: &mut TestAppContext) {
    let mut app = Mounted::new(cx).await;
    app.cx.dispatch_action(crate::editor_panes::SplitVertically);
    app.cx.run_until_parked();
    app.update(|view, _| assert_eq!(view.panes.all_tabs().count(), 2));
    for (index, together) in [false, true].into_iter().enumerate() {
        app.disconnect();
        let before = app.events();
        assert_eq!(before.len(), 2 + index * 3);
        let pid = app.answer(together);
        let events = app.events();
        assert_eq!(events.len(), before.len() + 2);
        assert_eq!(events[before.len()], json!(["init", pid]));
        let hover = events.last().unwrap();
        assert_eq!(hover[0], "hover");
        assert_eq!(hover[1], pid);
        assert_eq!(hover[2], json!({"line": 1, "character": 8}));
        let opens = json!([["a.ts", SOURCE], ["b.ts", "unsaved second"]]);
        assert_eq!(hover[3], opens);
        assert!(hover[4].as_str().unwrap().ends_with("/a.ts"));
        assert_eq!(before.last().unwrap()[2], hover[2]);
    }
    app.finish();
}

#[gpui_kit::test]
async fn language_restart_guards(cx: &mut TestAppContext) {
    let mut app = Mounted::new(cx).await;
    app.open("closed.ts", "close me");
    app.open("large.ts", &"x".repeat(MAX_SOURCE_BYTES + 1));
    app.disconnect();
    // The forced sync owns the failed session. Keep its worker parked
    // while the request queues, another tab closes and the source changes.
    let mut stale = app.queue();
    let closed = app.root.join("closed.ts");
    app.update(|view, cx| {
        assert!(view.language.running.is_some());
        view.close_path(view.panes.active(), closed, cx);
    });
    app.edit("a.ts", "// dirty\r\n/*🚀λ*/ latest");
    assert!(matches!(
        stale.try_recv(),
        Err(_) | Ok(Some(Err(Error::Stale)))
    ));
    app.answer(false);
    let events = app.events();
    assert_eq!(events.len(), 4);
    assert_eq!(
        events[3][3],
        json!([
            ["a.ts", "// dirty\r\n/*🚀λ*/ latest"],
            ["b.ts", "unsaved second"]
        ])
    );

    app.disconnect();
    let mut suspended = app.queue();
    app.update(|view, cx| {
        assert!(view.language.running.is_some());
        view.project_activation_changed(false, cx);
        view.suspend_project_language(cx);
    });
    app.cx.run_until_parked();
    assert!(suspended.try_recv().is_err());
    assert_eq!(app.events().len(), 5);
    app.mode("fail");
    app.update(|view, cx| view.project_activation_changed(true, cx));
    app.cx.run_until_parked();
    assert_eq!(app.events().len(), 6);
    app.mode("fail");
    let mut failed = app.queue();
    app.cx.run_until_parked();
    assert!(failed.try_recv().is_err());
    assert_eq!(app.events().len(), 7);
    app.update(|view, _| {
        assert!(view.language.running.is_none());
        assert!(!view.language.live());
    });

    let pid = app.answer(false);
    assert_eq!(app.events()[8][3], events[3][3]);
    app.mode("error");
    assert!(matches!(
        app.hover(false),
        Err(Error::Remote { code: -32602, .. })
    ));
    app.mode("answer");
    assert_eq!(app.answer(false), pid);
    app.hold();
    let mut oldest = app.queue();
    let queued: Vec<_> = (0..8).map(|_| app.queue()).collect();
    assert!(oldest.try_recv().is_err());
    app.update(|view, _| assert_eq!(view.language.requests.len(), 8));
    drop(queued);
    app.release();
    assert_eq!(app.answer(false), pid);
    assert_eq!(app.events().len(), 12);
    app.finish();
}
