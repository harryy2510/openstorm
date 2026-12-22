use std::{
    fs,
    io::{Read, Write},
    os::unix::net::UnixStream,
    time::Instant,
};

use futures::channel::oneshot::Receiver;
use gpui_kit::{TestAppContext, VisualTestContext, WindowHandle};
use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};
use serde_json::{Value, json};
use storm_lsp::{
    Error,
    lsp_types::{Hover, HoverContents, HoverParams, MarkedString, request::HoverRequest},
};

use super::*;

const PREFIX: &str = "// dirty\r\n/*🚀λ*/ ";
const SOURCE: &str = "// dirty\r\n/*🚀λ*/ value";
type Reply = Receiver<Started<Option<Hover>>>;

fn command(root: &Path, send: u8, expect: u8) {
    exchange(&root.join("control"), send, expect);
}

fn exchange(path: &Path, send: u8, expect: u8) {
    let mut socket = UnixStream::connect(path).unwrap();
    socket.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
    socket.write_all(&[send]).unwrap();
    let mut reply = [0];
    socket.read_exact(&mut reply).unwrap();
    assert_eq!(reply, [expect]);
}

fn exit(root: &Path, pid: u32, pending: bool) {
    command(root, if pending { b'p' } else { b'x' }, b'h');
    observe_exit(pid);
}

fn observe_exit(pid: u32) {
    // Wait for this exact child without consuming its status. The holder's
    // acknowledgement by itself says nothing about whether exit completed.
    let id = WaitId::Pid(Pid::from_raw(pid as i32).unwrap());
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
    let start = Instant::now();
    loop {
        if let Some(status) = waitid(id.clone(), options).unwrap() {
            assert!(status.exited());
            break;
        }
        assert!(start.elapsed() < IO_TIMEOUT);
        std::thread::yield_now();
    }
}

pub(super) struct Probe {
    pub(super) transport_only: bool,
    root: Option<PathBuf>,
}

impl Probe {
    pub(super) fn new(config: &Configuration) -> Self {
        let root = config
            .executable
            .ends_with("held_peer.py")
            .then(|| config.root.clone());
        Self {
            transport_only: root.as_ref().is_some_and(|p| p.join("legacy").exists()),
            root,
        }
    }

    pub(super) fn before_sync(&self, session: &ProjectSession, path: &Path) {
        let Some(root) = &self.root else { return };
        let barrier = root.join("between-opens");
        if path.ends_with("b.ts") && barrier.exists() {
            fs::remove_file(barrier).unwrap();
            let start = Instant::now();
            while !session.is_closed() {
                assert!(start.elapsed() < IO_TIMEOUT);
                std::thread::yield_now();
            }
        }
    }

    pub(super) fn before_dispatch(&self, pid: u32, remaining: usize) {
        let Some(root) = &self.root else { return };
        let socket = root.join(format!("control-{pid}"));
        let pending = root.join("pending").exists();
        if socket.exists() && (!pending || remaining == 1) {
            exchange(&socket, if pending { b'p' } else { b'x' }, b'h');
            observe_exit(pid);
        }
        let trigger = root.join("dispatch");
        if remaining == 1 && trigger.exists() {
            let action = fs::read_to_string(&trigger).unwrap();
            fs::remove_file(trigger).unwrap();
            exit(root, pid, action == "pending");
        }
    }
}

struct Mounted {
    _dir: tempfile::TempDir,
    root: PathBuf,
    window: WindowHandle<MainWindow>,
    cx: VisualTestContext,
    old: u32,
}

impl Mounted {
    async fn cold(cx: &mut TestAppContext, legacy: bool) -> Self {
        // Keep the control socket within macOS's address length.
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("mode"), "park").unwrap();
        if legacy {
            fs::write(root.join("legacy"), []).unwrap();
        }
        let task = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        let mut app = Self {
            _dir: dir,
            root: root.clone(),
            window,
            cx: VisualTestContext::from_window(window.into(), cx),
            old: 0,
        };
        app.update(|view, _| {
            let peer = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/language/held_peer.py");
            view.language.set_test_server(root, peer);
        });
        for (name, text) in [("b.ts", "unsaved second"), ("a.ts", SOURCE)] {
            let path = app.root.join(name);
            fs::write(&path, "").unwrap();
            app.update(|view, cx| view.open_file(path.clone(), cx));
            app.cx.run_until_parked();
            app.edit(name, text);
            app.cx.run_until_parked();
        }
        app.cx.dispatch_action(crate::editor_panes::SplitVertically);
        app.cx.run_until_parked();
        app.update(|view, _| assert_eq!(view.panes.all_tabs().count(), 2));
        app
    }

    async fn park(cx: &mut TestAppContext, legacy: bool) -> Self {
        let mut app = Self::cold(cx, legacy).await;
        let reply = app.queue("a.ts");
        app.drain();
        app.old = app.answer(reply);
        assert_eq!(app.events().len(), 2);
        app
    }

    fn update<T>(&mut self, f: impl FnOnce(&mut MainWindow, &mut Context<MainWindow>) -> T) -> T {
        self.window
            .update(&mut self.cx, |view, _, cx| f(view, cx))
            .unwrap()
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
    }

    fn events(&self) -> Vec<Value> {
        fs::read_to_string(self.root.join("events"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn queue(&mut self, name: &str) -> Reply {
        let path = self.root.join(name);
        self.update(|view, cx| {
            view.request_language::<HoverRequest>(
                path,
                if name == "a.ts" { PREFIX.len() } else { 0 },
                |position| HoverParams {
                    text_document_position_params: position,
                    work_done_progress_params: Default::default(),
                },
                cx,
            )
            .unwrap()
        })
    }

    fn hold(&mut self) {
        self.update(|view, _| {
            assert!(view.language.running.is_none());
            view.language.running = Some(Task::ready(()));
        });
    }

    fn start(&mut self) {
        self.update(|view, cx| {
            view.language.running = None;
            view.flush_language(cx);
        });
    }

    fn drain(&mut self) {
        let start = Instant::now();
        self.cx.run_until_parked();
        assert!(start.elapsed() < IO_TIMEOUT);
        self.update(|view, _| assert!(view.language.running.is_none()));
    }

    fn answer(&mut self, reply: Reply) -> u32 {
        let hover = dispatched(reply).wait(IO_TIMEOUT).unwrap().unwrap();
        let pid = self.update(|view, _| view.language.server_pid().unwrap());
        let expected = MarkedString::String(format!("answer from {pid}"));
        assert_eq!(hover.contents, HoverContents::Scalar(expected));
        pid
    }

    fn replacement(&mut self, reply: Reply, second: &str, pending: bool) {
        let pid = self.answer(reply);
        assert_ne!(pid, self.old);
        let events = self.events();
        let position = json!({"line": 1, "character": 8});
        assert_eq!(events[0], json!(["init", self.old]));
        assert_eq!(events[1][3], position);
        let offset = if pending { 3 } else { 2 };
        assert_eq!(events.len(), offset + 2);
        if pending {
            let start = json!({"line": 0, "character": 0});
            assert_eq!(events[2], json!(["pending", self.old, start]));
        }
        assert_eq!(events[offset], json!(["init", pid]));
        let opens = json!([["a.ts", SOURCE], ["b.ts", second]]);
        let expected = json!(["hover", pid, "a.ts", position, opens]);
        assert_eq!(events[offset + 1], expected);
        command(&self.root, b'r', b'd');
    }

    fn finish(mut self) {
        self.update(|view, cx| view.suspend_project_language(cx));
        self.drain();
        self.window
            .update(&mut self.cx, |_, window, _| window.remove_window())
            .unwrap();
        self.cx.run_until_parked();
    }
}

fn dispatched(mut reply: Reply) -> DocumentRequest<Option<Hover>> {
    let result = reply.try_recv().unwrap().expect("worker returned");
    let (request, encoding) = result.unwrap();
    assert_eq!(encoding, PositionEncodingKind::UTF16);
    request
}

#[gpui_kit::test]
async fn language_exit_held_pipes(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut app = Mounted::park(cx, false).await;
    exit(&app.root, app.old, false);
    let reply = app.queue("a.ts");
    app.drain();
    app.replacement(reply, "unsaved second", false);
    app.finish();
}

#[gpui_kit::test]
async fn language_exit_before_dispatch(cx: &mut TestAppContext) {
    cx.update(crate::init);
    for pending in [false, true] {
        let mut app = Mounted::park(cx, false).await;
        app.hold();
        let first = pending.then(|| app.queue("b.ts"));
        let reply = app.queue("a.ts");
        let action = if pending { "pending" } else { "exit" };
        fs::write(app.root.join("dispatch"), action).unwrap();
        app.start();
        app.drain();
        if let Some(first) = first {
            let result = dispatched(first).wait(Duration::ZERO);
            assert!(matches!(result, Err(Error::Closed)));
        }
        app.replacement(reply, "unsaved second", pending);
        app.finish();
    }
}

#[gpui_kit::test]
async fn language_exit_transport_only_control(cx: &mut TestAppContext) {
    cx.update(crate::init);
    for late in [false, true] {
        let mut app = Mounted::park(cx, true).await;
        if late {
            fs::write(app.root.join("dispatch"), "exit").unwrap();
        } else {
            exit(&app.root, app.old, false);
        }
        let reply = app.queue("a.ts");
        app.drain();
        let result = dispatched(reply).wait(Duration::ZERO);
        assert!(matches!(result, Err(Error::Timeout)));
        assert_eq!(app.events().len(), 2);
        command(&app.root, b'l', b'd');
        app.finish();
    }
}

#[gpui_kit::test]
async fn language_exit_obsolete(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut app = Mounted::park(cx, false).await;
    app.hold();
    let mut obsolete = app.queue("b.ts");
    fs::write(app.root.join("dispatch"), "exit").unwrap();
    app.start();
    // The first worker already owns the old b.ts request. Change its source
    // and queue another document before the recovery continuation can run.
    app.edit("b.ts", "new second");
    let current = app.queue("a.ts");
    app.drain();
    assert!(obsolete.try_recv().is_err());
    app.replacement(current, "new second", false);
    app.finish();
}

#[gpui_kit::test]
async fn language_exit_suspended(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut app = Mounted::park(cx, false).await;
    exit(&app.root, app.old, false);
    let mut reply = app.queue("a.ts");
    app.update(|view, cx| {
        assert!(view.language.running.is_some());
        view.project_activation_changed(false, cx);
        view.suspend_project_language(cx);
    });
    app.drain();
    cx.background_executor
        .advance_clock(Duration::from_secs(300));
    app.drain();
    assert!(reply.try_recv().is_err());
    assert_eq!(app.events().len(), 2);
    command(&app.root, b'r', b'd');
    app.finish();
}

#[gpui_kit::test]
async fn language_exit_failed_start(cx: &mut TestAppContext) {
    cx.update(crate::init);
    failed_start(Mounted::park(cx, false).await, true);
}

fn failed_start(mut app: Mounted, combined: bool) {
    app.replace("fail");
    let mode = app.root.join("mode");
    if combined {
        app.hold();
    }
    let mut failed = app.queue("a.ts");
    if combined {
        app.start();
    }
    app.drain();
    assert!(failed.try_recv().is_err());
    app.update(|view, _| assert!(!view.language.live()));
    let events = app.events();
    assert_eq!(events.len(), 3);
    assert_eq!(events[2][0], "init");
    command(&app.root, b'r', b'd');

    let fresh = app.queue("a.ts");
    app.drain();
    let pid = app.answer(fresh);
    fs::write(&mode, "error").unwrap();
    let error = app.queue("a.ts");
    app.drain();
    assert!(matches!(
        dispatched(error).wait(IO_TIMEOUT),
        Err(Error::Remote { code: -32602, .. })
    ));
    fs::write(&mode, "answer").unwrap();
    let next = app.queue("a.ts");
    app.drain();
    assert_eq!(app.answer(next), pid);
    app.update(|view, cx| view.suspend_project_language(cx));
    app.drain();
    let events = app.events();
    assert_eq!(events.len(), 9);
    assert_eq!(events[7], json!(["shutdown", pid]));
    assert_eq!(events[8], json!(["exit", pid]));
    app.finish();
}

impl Mounted {
    fn replace(&self, mode: &str) {
        exit(&self.root, self.old, false);
        fs::write(self.root.join("mode"), mode).unwrap();
    }

    fn replacement_pid(&self, index: usize) -> u32 {
        let events = self.events();
        let pid = u32::try_from(events[index][1].as_u64().unwrap()).unwrap();
        assert_ne!(pid, self.old);
        assert_eq!(events[index], json!(["init", pid]));
        let opens = json!([["a.ts", SOURCE], ["b.ts", "unsaved second"]]);
        assert_eq!(events[index + 1], json!(["opens", pid, opens]));
        pid
    }

    fn release(&self, pid: u32) {
        let socket = self.root.join(format!("control-{pid}"));
        exchange(&socket, b'r', b'd');
    }

    fn recovered(&mut self, reply: Reply, index: usize) {
        let pid = self.answer(reply);
        let events = self.events();
        assert_eq!(events.len(), index + 2);
        assert_eq!(events[index], json!(["init", pid]));
        let position = json!({"line": 1, "character": 8});
        let opens = json!([["a.ts", SOURCE], ["b.ts", "unsaved second"]]);
        let expected = json!(["hover", pid, "a.ts", position, opens]);
        assert_eq!(events[index + 1], expected);
    }
}

#[gpui_kit::test]
async fn language_first_sync_disconnect(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut app = Mounted::cold(cx, false).await;
    fs::write(app.root.join("mode"), "first-open").unwrap();
    let barrier = app.root.join("between-opens");
    fs::write(&barrier, []).unwrap();
    let reply = app.queue("a.ts");
    app.drain();
    assert!(!barrier.exists());
    let events = app.events();
    let first = &events[0][1];
    assert_eq!(events[0], json!(["init", first]));
    assert_eq!(events[1], json!(["opens", first, [["a.ts", SOURCE]]]));
    app.recovered(reply, 2);
    assert_ne!(events[2][1], *first);
    app.finish();

    // A focus sync with no waiting caller must retire without a replacement.
    let mut app = Mounted::cold(cx, false).await;
    fs::write(app.root.join("mode"), "first-open").unwrap();
    fs::write(app.root.join("between-opens"), []).unwrap();
    app.update(|view, cx| {
        view.language.sync_on_focus = true;
        view.resume_project_language(cx);
    });
    app.drain();
    app.update(|view, _| assert!(!view.language.has_work()));
    assert_eq!(app.events().len(), 2);
    app.finish();

    let mut app = Mounted::cold(cx, false).await;
    fs::write(app.root.join("mode"), "fail").unwrap();
    let mut failed = app.queue("a.ts");
    app.drain();
    assert!(failed.try_recv().is_err());
    app.update(|view, _| assert!(!view.language.has_work()));
    let events = app.events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0][0], "init");
    app.finish();
}

#[gpui_kit::test]
async fn language_replacement_exit(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut app = Mounted::park(cx, false).await;
    app.replace("replace");
    // Forced sync takes A first. Its continuation collects the queued hover.
    let reply = app.queue("a.ts");
    app.drain();
    let b = app.replacement_pid(2);
    assert_ne!(app.update(|view, _| view.language.server_pid()), Some(b));
    app.recovered(reply, 4);
    app.release(b);
    command(&app.root, b'r', b'd');
    app.finish();
}

#[gpui_kit::test]
async fn language_replacement_tail(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut app = Mounted::park(cx, false).await;
    app.replace("replace");
    fs::write(app.root.join("pending"), []).unwrap();
    let first = app.queue("b.ts");
    let second = app.queue("a.ts");
    app.drain();
    let b = app.replacement_pid(2);
    let result = dispatched(first).wait(Duration::ZERO);
    assert!(matches!(result, Err(Error::Closed)));
    let position = json!({"line": 0, "character": 0});
    assert_eq!(app.events()[4], json!(["pending", b, position]));
    app.recovered(second, 5);
    app.release(b);
    command(&app.root, b'r', b'd');
    app.finish();

    for change in ["edit", "close", "suspend"] {
        let mut app = Mounted::park(cx, false).await;
        app.replace("replace");
        let mut obsolete = app.queue("a.ts");
        // A's sync already owns its batch. Hold B's completion after exit.
        let (release, hold) = futures::channel::oneshot::channel();
        app.update(|view, _| view.language.hold_sync = Some(hold));
        app.cx.run_until_parked();
        let b = app.replacement_pid(2);
        assert!(obsolete.try_recv().unwrap().is_none());
        let current = if change == "suspend" {
            app.update(|view, cx| {
                view.project_activation_changed(false, cx);
                view.suspend_project_language(cx);
            });
            None
        } else {
            if change == "edit" {
                app.edit("a.ts", "new first");
            } else {
                let path = app.root.join("a.ts");
                app.update(|view, cx| {
                    view.close_path(view.panes.active(), path.clone(), cx);
                    assert!(view.editors.contains_key(&path));
                    view.close_path(view.panes.active(), path.clone(), cx);
                    assert!(!view.editors.contains_key(&path));
                });
            }
            Some(app.queue("b.ts"))
        };
        release.send(()).unwrap();
        app.drain();
        assert!(obsolete.try_recv().is_err());
        if let Some(current) = current {
            let pid = app.answer(current);
            let events = app.events();
            assert_eq!(events.len(), 6);
            assert_eq!(events[4], json!(["init", pid]));
            let opens = if change == "edit" {
                json!([["a.ts", "new first"], ["b.ts", "unsaved second"]])
            } else {
                json!([["b.ts", "unsaved second"]])
            };
            let position = json!({"line": 0, "character": 0});
            assert_eq!(events[5], json!(["hover", pid, "b.ts", position, opens]));
        } else {
            cx.background_executor
                .advance_clock(Duration::from_secs(300));
            app.drain();
            assert_eq!(app.events().len(), 4);
            app.update(|view, _| assert!(!view.language.has_work()));
        }
        app.release(b);
        command(&app.root, b'r', b'd');
        app.finish();
    }
}

#[gpui_kit::test]
async fn language_replacement_limit(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut app = Mounted::park(cx, false).await;
    app.replace("twice");
    let mut failed = app.queue("a.ts");
    app.drain();
    let b = app.replacement_pid(2);
    let c = app.replacement_pid(4);
    assert_ne!(b, c);
    assert!(failed.try_recv().is_err());
    app.update(|view, _| {
        assert!(!view.language.has_work());
        assert!(view.language.requests.is_empty());
        assert!(view.language.pending.is_empty());
    });
    cx.background_executor
        .advance_clock(Duration::from_millis(250));
    app.drain();
    assert_eq!(app.events().len(), 6);
    let next = app.queue("a.ts");
    app.drain();
    app.recovered(next, 6);
    app.release(c);
    app.release(b);
    command(&app.root, b'r', b'd');
    app.finish();

    failed_start(Mounted::park(cx, false).await, false);
}

#[gpui_kit::test]
async fn language_replacement_queue(cx: &mut TestAppContext) {
    cx.update(crate::init);
    for mode in ["replace", "twice"] {
        let mut app = Mounted::park(cx, false).await;
        app.replace(mode);
        let mut oldest = app.queue("b.ts");
        let mut tail = app.queue("b.ts");
        let (release, hold) = futures::channel::oneshot::channel();
        app.update(|view, _| view.language.hold_sync = Some(hold));
        app.cx.run_until_parked();
        let b = app.replacement_pid(2);
        // Merge seven new jobs with two unsent jobs. Only the newest eight
        // fit, and only the old tail has spent its recovery on B.
        let fresh: Vec<_> = (0..7).map(|_| app.queue("a.ts")).collect();
        release.send(()).unwrap();
        app.drain();
        assert!(oldest.try_recv().is_err());
        let index = if mode == "twice" {
            let c = app.replacement_pid(4);
            assert!(tail.try_recv().is_err());
            app.release(c);
            6
        } else {
            app.answer(tail);
            4
        };
        let pid = app.update(|view, _| view.language.server_pid().unwrap());
        for reply in fresh {
            assert_eq!(app.answer(reply), pid);
        }
        let events = app.events();
        assert_eq!(events[index], json!(["init", pid]));
        let names: Vec<_> = events[index + 1..]
            .iter()
            .map(|event| event[2].as_str().unwrap())
            .collect();
        let mut expected = vec!["a.ts"; 7];
        if mode == "replace" {
            expected.insert(0, "b.ts");
        }
        assert_eq!(names, expected);
        app.release(b);
        command(&app.root, b'r', b'd');
        app.finish();
    }
}

#[gpui_kit::test]
async fn language_replacement_cancelled(cx: &mut TestAppContext) {
    cx.update(crate::init);
    for cold in [false, true] {
        for sibling in [false, true] {
            let (release, hold) = futures::channel::oneshot::channel();
            let (mut app, mut abandoned) = if cold {
                let mut app = Mounted::cold(cx, false).await;
                fs::write(app.root.join("mode"), "first-open").unwrap();
                fs::write(app.root.join("between-opens"), []).unwrap();
                app.update(|view, _| view.language.hold_sync = Some(hold));
                let reply = app.queue("a.ts");
                (app, reply)
            } else {
                let mut app = Mounted::park(cx, false).await;
                app.replace("replace");
                let reply = app.queue("a.ts");
                // A owns the forced sync. Hold B after both opens.
                app.update(|view, _| view.language.hold_sync = Some(hold));
                (app, reply)
            };
            let live = sibling.then(|| app.queue("a.ts"));
            app.cx.run_until_parked();
            let index = if cold { 2 } else { 4 };
            let events = app.events();
            assert_eq!(events.len(), index);
            let held = if cold {
                assert!(!app.root.join("between-opens").exists());
                let first = &events[0][1];
                assert_eq!(events[1], json!(["opens", first, [["a.ts", SOURCE]]]));
                None
            } else {
                Some(app.replacement_pid(2))
            };
            assert!(abandoned.try_recv().unwrap().is_none());
            drop(abandoned);
            release.send(()).unwrap();
            app.drain();
            if let Some(reply) = live {
                app.recovered(reply, index);
            } else {
                assert_eq!(app.events(), events);
                app.update(|view, _| {
                    assert!(!view.language.has_work());
                    assert!(view.language.requests.is_empty());
                    assert!(view.language.pending.is_empty());
                });
                let fresh = app.queue("a.ts");
                app.drain();
                app.recovered(fresh, index);
            }
            if let Some(pid) = held {
                app.release(pid);
                command(&app.root, b'r', b'd');
            }
            app.finish();
        }
    }
}
