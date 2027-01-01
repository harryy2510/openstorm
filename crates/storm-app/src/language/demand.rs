use std::{fs, os::unix::net::UnixDatagram, sync::mpsc};

use gpui_kit::{TestAppContext, VisualTestContext, WindowHandle, px, rgb};
use rustix::process::{Pid, test_kill_process};
use serde_json::{Value, json};
use storm_lsp::lsp_types::{
    Hover, HoverContents, HoverParams, MarkedString, request::HoverRequest,
};

use super::*;

const A: &str = "debugger;\nexport const title = '🚀';\n";
const B: &str = "export const second = 'λ';\n";
const UPDATED: &str = "export const second = 'λ🚀';\n";
type Reply = futures::channel::oneshot::Receiver<Started<Option<Hover>>>;

pub(super) type Completion = Box<dyn FnOnce() + Send>;

// The test executor normally polls background work on the test thread. Move
// only the held batch to a real thread so input can run during initialize.
pub(super) async fn schedule<T: Send + 'static>(
    work: impl Future<Output = T> + Send + 'static,
    done: Option<mpsc::Sender<Completion>>,
) -> T {
    let Some(done) = done else {
        return work.await;
    };
    let (send, receive) = futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let result = futures::executor::block_on(work);
        // Sending wakes the GPUI task, so hand that step back to the test.
        let _ = done.send(Box::new(move || {
            let _ = send.send(result);
        }));
    });
    receive.await.unwrap()
}

struct Project {
    _dir: tempfile::TempDir,
    root: PathBuf,
    window: WindowHandle<MainWindow>,
    cx: VisualTestContext,
}

impl Project {
    async fn new(cx: &mut TestAppContext) -> Self {
        // Keep Unix socket names short even with a long macOS TMPDIR.
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("events"), "").unwrap();
        fs::write(
            root.join(".oxlintrc.json"),
            r#"{"rules":{"no-debugger":"error"}}"#,
        )
        .unwrap();
        let task = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        let mut project = Self {
            _dir: dir,
            root: root.clone(),
            window,
            cx: VisualTestContext::from_window(window.into(), cx),
        };
        project.update(|view, _| {
            let peer = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/language/demand.py");
            view.language.set_test_server(root, peer);
        });
        project.activate();
        project
    }

    fn update<T>(&mut self, f: impl FnOnce(&mut MainWindow, &mut Context<MainWindow>) -> T) -> T {
        self.window
            .update(&mut self.cx, |view, _, cx| f(view, cx))
            .unwrap()
    }

    fn activate(&mut self) {
        self.cx.update(|window, _| window.activate_window());
        self.cx.run_until_parked();
        self.update(|view, _| assert!(view.runtime.active));
    }

    fn advance(&self, duration: Duration) {
        self.cx.executor().advance_clock(duration);
        self.cx.run_until_parked();
    }

    fn open(&mut self, name: &str, text: &str) {
        let path = self.root.join(name);
        fs::write(&path, text).unwrap();
        self.update(|view, cx| view.open_file(path.clone(), cx));
        self.cx.run_until_parked();
        self.update(|view, _| assert!(view.editors.contains_key(&path)));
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
        self.update(|view, cx| {
            let buffer = view.editors[&path].read(cx).buffer();
            assert!(buffer.is_modified());
            assert_eq!(buffer.rope().to_string(), text);
        });
    }

    fn owners(&mut self) {
        self.open("notes.txt", "stay open");
        self.open("closed.ts", "export {};");
        self.cx.simulate_keystrokes("cmd-w");
        self.cx.run_until_parked();
        let closed = self.root.join("closed.ts");
        self.update(|view, _| assert!(!view.editors.contains_key(&closed)));
        self.open("b.ts", "");
        self.open("a.ts", "");
        self.edit("a.ts", A);
        self.cx
            .dispatch_action(crate::editor_panes::SplitVertically);
        self.cx.run_until_parked();
        self.update(|view, _| assert_eq!(view.panes.all_tabs().count(), 2));
        // Queue b last so automatic diagnostics first run on the split.
        self.edit("b.ts", B);
        self.cold();
    }

    fn events(&self) -> Vec<Value> {
        fs::read_to_string(self.root.join("events"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn cold(&mut self) {
        self.update(|view, _| {
            assert!(!view.language.has_work());
            assert!(view.language.pending.is_empty());
            assert!(view.language.requests.is_empty());
        });
        assert!(self.events().is_empty());
    }

    fn request(&mut self, name: &str) -> Option<Reply> {
        let path = self.root.join(name);
        self.update(|view, cx| {
            view.request_language::<HoverRequest>(
                path,
                0,
                |position| HoverParams {
                    text_document_position_params: position,
                    work_done_progress_params: Default::default(),
                },
                cx,
            )
        })
    }

    fn pid(&mut self) -> u32 {
        self.update(|view, _| {
            assert!(view.language.running.is_none());
            view.language.server_pid().unwrap()
        })
    }

    fn answer(&mut self, name: &str, mut reply: Reply) -> u32 {
        self.cx.run_until_parked();
        let (request, encoding) = reply.try_recv().unwrap().unwrap().unwrap();
        assert_eq!(encoding, PositionEncodingKind::UTF16);
        let hover = request.wait(IO_TIMEOUT).unwrap().unwrap();
        let pid = self.pid();
        let answer = MarkedString::String(format!("{name} from {pid}"));
        assert_eq!(hover.contents, HoverContents::Scalar(answer));
        pid
    }

    fn hover(&mut self, name: &str) -> u32 {
        let reply = self.request(name).unwrap();
        self.answer(name, reply)
    }

    fn stopped(&mut self, pid: u32) {
        self.update(|view, _| {
            assert!(!view.runtime.active);
            assert!(!view.language.has_work());
        });
        reaped(pid);
        let events = self.events();
        assert_eq!(
            &events[events.len() - 2..],
            &[json!([pid, "shutdown"]), json!([pid, "exit"])]
        );
    }

    fn finish(mut self) {
        let pid = self.update(|view, _| view.language.server_pid());
        self.cx.update(|window, _| window.remove_window());
        self.cx.run_until_parked();
        if let Some(pid) = pid {
            reaped(pid);
        }
    }
}

mod pressure;

fn reaped(pid: u32) {
    let pid = Pid::from_raw(pid.try_into().unwrap()).unwrap();
    assert_eq!(test_kill_process(pid), Err(rustix::io::Errno::SRCH));
}

#[gpui_kit::test]
async fn language_lazy_open_control(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut app = Project::new(cx).await;
    app.open("notes.txt", "");
    app.open("a.ts", A);
    // Replay the former sync_language body before the debounce. Even an
    // unmodified tab alone used to start a real child.
    let path = app.root.join("a.ts");
    app.update(|view, cx| {
        view.queue_language_document(&path, false, cx);
        view.flush_language(cx);
    });
    app.cx.run_until_parked();
    let pid = app.pid();
    let changed = listener(&app.root, "changed");
    app.edit("a.ts", B);
    expect(&changed, B.as_bytes());
    app.cx.simulate_keystrokes("cmd-z");
    app.cx.run_until_parked();
    app.update(|view, cx| {
        let buffer = view.editors[&path].read(cx).buffer();
        assert_eq!(buffer.rope().to_string(), A);
        assert_eq!(view.language.versions[&path], buffer.version());
    });
    expect(&changed, A.as_bytes());
    app.cx.simulate_keystrokes("cmd-w");
    app.advance(Duration::from_millis(301));
    assert_eq!(app.pid(), pid);
    app.update(|view, cx| {
        assert!(!view.editors.contains_key(&path));
        view.suspend_project_language(cx);
    });
    app.cx.run_until_parked();
    reaped(pid);
    assert_eq!(
        app.events(),
        vec![
            json!([pid, "launch"]),
            json!([pid, "initialize"]),
            json!([pid, "didOpen", "a.ts", A]),
            json!([pid, "didChange", "a.ts", B]),
            json!([pid, "didChange", "a.ts", A]),
            json!([pid, "didClose", "a.ts"]),
            json!([pid, "shutdown"]),
            json!([pid, "exit"]),
        ]
    );
    app.finish();
}

#[gpui_kit::test]
async fn language_lazy_open(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut other = Project::new(cx).await;
    let mut app = Project::new(cx).await;
    app.open("notes.txt", "");
    let path = app.root.join("a.ts");
    for blur in [false, true] {
        app.open("a.ts", A);
        app.edit("a.ts", B);
        app.cx.simulate_keystrokes("cmd-z");
        app.cx.run_until_parked();
        app.update(|view, cx| {
            assert_eq!(view.editors[&path].read(cx).buffer().rope().to_string(), A);
            let replacement = storm_buffer::Buffer::load(&path).unwrap();
            view.editors[&path].update(cx, |editor, cx| {
                assert!(editor.reload_from_disk(replacement, cx));
            });
        });
        app.cx.run_until_parked();
        if blur {
            other.activate();
            app.update(|view, _| assert!(!view.runtime.active));
            assert!(app.request("a.ts").is_none());
            app.activate();
        }
        app.advance(Duration::from_millis(299));
        app.cold();
        app.cx.simulate_keystrokes("cmd-w");
        app.advance(Duration::from_millis(301));
        app.update(|view, _| {
            assert!(!view.editors.contains_key(&path));
            assert_eq!(view.editors.len(), 1);
        });
        app.cold();
    }
    app.open("huge.ts", &" ".repeat(MAX_SOURCE_BYTES + 1));
    assert!(app.request("huge.ts").is_none());
    let text = " ".repeat(512 * 1024 + 1);
    app.open("medium.ts", &text);
    app.advance(Duration::from_millis(301));
    app.cold();
    let pid = app.hover("medium.ts");
    assert_eq!(
        app.events(),
        vec![
            json!([pid, "launch"]),
            json!([pid, "initialize"]),
            json!([pid, "didOpen", "medium.ts", text]),
            json!([pid, "hover", "medium.ts"]),
        ]
    );
    app.finish();
    other.finish();
}

fn startup(pid: u32, second: &str) -> Vec<Value> {
    vec![
        json!([pid, "launch"]),
        json!([pid, "initialize"]),
        json!([pid, "didOpen", "a.ts", A]),
        json!([pid, "didOpen", "b.ts", second]),
    ]
}

fn listener(root: &Path, name: &str) -> UnixDatagram {
    let socket = UnixDatagram::bind(root.join(name)).unwrap();
    socket.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
    socket
}

fn expect(socket: &UnixDatagram, message: &[u8]) {
    let mut buffer = [0; 128];
    let len = socket.recv(&mut buffer).unwrap();
    assert_eq!(&buffer[..len], message);
}

#[gpui_kit::test]
async fn language_first_demand(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut auto = Project::new(cx).await;
    auto.owners();
    auto.advance(Duration::from_millis(299));
    auto.cold();
    auto.advance(Duration::from_millis(1));
    let pid = auto.pid();
    let mut events = startup(pid, B);
    events.push(json!([pid, "diagnostic", "a.ts"]));
    assert_eq!(auto.events(), events);
    let path = auto.root.join("a.ts");
    auto.update(|view, cx| {
        let (diagnostics, _) = view.problem_fixes(&path, 0..usize::MAX, cx);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].message, "controlled type error");
    });
    auto.cx.update(|window, _| {
        let red = gpui_kit::solid_background(rgb(0xe14f55));
        let width = px(3.).scale(window.scale_factor());
        let marks: Vec<_> = window
            .painted_quads()
            .into_iter()
            .filter(|quad| quad.bounds.size.width == width && quad.background == red)
            .map(|quad| quad.bounds.origin)
            .collect();
        // Native no-debugger on row zero and the type error on row one,
        // both visible in each pane.
        assert_eq!(marks.len(), 4);
        assert_eq!(marks.iter().filter(|p| p.x == marks[0].x).count(), 2);
        assert_eq!(marks.iter().filter(|p| p.y == marks[0].y).count(), 2);
    });
    auto.edit("b.ts", UPDATED);
    assert_eq!(auto.hover("a.ts"), pid);
    events.push(json!([pid, "didChange", "b.ts", UPDATED]));
    events.push(json!([pid, "hover", "a.ts"]));
    assert_eq!(auto.events(), events);

    let mut manual = Project::new(cx).await;
    manual.owners();
    let gate = listener(&manual.root, "ready");
    let (done, finished) = mpsc::channel();
    manual.update(|view, _| view.language.threaded_batch = Some(done));
    let reply = manual.request("a.ts").unwrap();
    manual.cx.run_until_parked();
    expect(&gate, b"?");
    manual.edit("b.ts", UPDATED);
    manual.update(|view, _| assert!(view.language.running.is_some()));
    assert!(matches!(
        finished.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    gate.send_to(b"!", manual.root.join("release")).unwrap();
    let complete = finished.recv_timeout(IO_TIMEOUT).unwrap();
    complete();
    let pid = manual.answer("a.ts", reply);
    let mut events = startup(pid, B);
    events.push(json!([pid, "didChange", "b.ts", UPDATED]));
    events.push(json!([pid, "hover", "a.ts"]));
    assert_eq!(manual.events(), events);
    manual.finish();
    auto.finish();
}

#[gpui_kit::test]
async fn language_focus_demand(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut other = Project::new(cx).await;
    other.open("a.ts", A);
    let focused = other.hover("a.ts");
    let mut app = Project::new(cx).await;
    app.owners();
    let first = app.hover("a.ts");
    app.edit("b.ts", UPDATED);
    assert_eq!(app.hover("b.ts"), first);

    other.activate();
    app.update(|view, _| assert!(!view.runtime.active));
    app.advance(Duration::from_secs(299));
    app.activate();
    assert_eq!(app.pid(), first);
    assert_eq!(app.hover("a.ts"), first);
    other.activate();
    app.advance(Duration::from_secs(299));
    assert_eq!(app.pid(), first);
    app.advance(Duration::from_secs(1));
    app.stopped(first);
    assert_eq!(other.pid(), focused);

    // Observe the two opens independently of requests or the Problems timer.
    let opened = listener(&app.root, "opened");
    let mut prior = first;
    for pressure in [false, true] {
        if pressure {
            other.activate();
            app.advance(Duration::from_secs(1));
            assert_eq!(app.pid(), prior);
            assert_eq!(other.hover("a.ts"), focused);
            cx.update(crate::project_runtime::on_memory_pressure);
            cx.run_until_parked();
            app.stopped(prior);
            assert_eq!(other.hover("a.ts"), focused);
        }
        let before = app.events();
        app.activate();
        let pid = app.pid();
        assert_ne!(pid, prior);
        expect(&opened, b"a.ts");
        expect(&opened, b"b.ts");
        let mut expected = before;
        expected.extend(startup(pid, UPDATED));
        assert_eq!(app.events(), expected);
        assert_eq!(app.hover("a.ts"), pid);
        prior = pid;
    }
    app.finish();
    other.finish();
}

async fn retire_startup(cx: &mut TestAppContext, close: bool, refocus: bool) {
    cx.update(crate::init);
    let mut other = Project::new(cx).await;
    other.open("notes.txt", "");
    let mut app = Project::new(cx).await;
    app.owners();
    let gate = listener(&app.root, "ready");
    let (done, finished) = mpsc::channel();
    app.update(|view, _| view.language.threaded_batch = Some(done));
    let mut obsolete = app.request("a.ts").unwrap();
    app.cx.run_until_parked();
    expect(&gate, b"?");
    let old = u32::try_from(app.events()[0][0].as_u64().unwrap()).unwrap();
    let mut expected = vec![json!([old, "launch"]), json!([old, "initialize"])];
    assert_eq!(app.events(), expected);
    // Only the first peer sees the gate. It cannot receive a release from
    // the replacement, even if the replacement launches too early.
    fs::remove_file(app.root.join("ready")).unwrap();
    app.edit("b.ts", UPDATED);
    other.activate();
    let started = std::time::Instant::now();
    if close {
        app.cx.update(|window, _| window.remove_window());
    } else {
        cx.update(crate::project_runtime::on_memory_pressure);
        assert!(app.request("a.ts").is_none());
    }
    cx.run_until_parked();
    other.cx.simulate_keystrokes("x");
    other.cx.run_until_parked();
    let path = other.root.join("notes.txt");
    other.update(|view, cx| {
        let buffer = view.editors[&path].read(cx).buffer();
        assert_eq!(buffer.rope().to_string(), "x");
    });
    let fresh = refocus.then(|| {
        app.activate();
        app.request("a.ts").unwrap()
    });
    let budget = Duration::from_secs(2);
    let result = finished.recv_timeout(budget.saturating_sub(started.elapsed()));
    let Ok(complete) = result else {
        // Clean up the old implementation only after recording the miss.
        let _ = gate.send_to(b"!", app.root.join("release"));
        if let Ok(complete) = finished.recv_timeout(IO_TIMEOUT) {
            complete();
            cx.run_until_parked();
        }
        panic!("initialize still blocked two seconds after retirement");
    };
    assert!(started.elapsed() < budget);
    reaped(old);
    assert_eq!(app.events(), expected);
    assert!(obsolete.try_recv().is_err());
    complete();
    cx.run_until_parked();
    if let Some(reply) = fresh {
        let new = app.answer("a.ts", reply);
        assert_ne!(new, old);
        expected.extend(startup(new, UPDATED));
        expected.push(json!([new, "hover", "a.ts"]));
    } else if !close {
        app.update(|view, _| {
            assert!(!view.runtime.active);
            assert!(!view.language.has_work());
        });
    }
    assert_eq!(app.events(), expected);
    if !close {
        app.finish();
    }
    other.finish();
}

#[gpui_kit::test]
async fn language_suspend_startup(cx: &mut TestAppContext) {
    retire_startup(cx, false, true).await;
}

#[gpui_kit::test]
async fn language_suspend_startup_inactive(cx: &mut TestAppContext) {
    retire_startup(cx, false, false).await;
}

#[gpui_kit::test]
async fn language_suspend_startup_close(cx: &mut TestAppContext) {
    retire_startup(cx, true, false).await;
}
