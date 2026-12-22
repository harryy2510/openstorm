use std::os::unix::net::UnixDatagram;

use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;

const DIRTY: &str = "/* 🚀 */ debugger;\nexport const title = 'one';\n";
const EDITED: &str = "/* λ */ debugger;\nexport const title = 'two';\n";

async fn launcher(cx: &mut TestAppContext) -> VisualTestContext {
    let open = cx.update(|cx| crate::open(None, cx));
    cx.run_until_parked();
    VisualTestContext::from_window(open.await.unwrap().into(), cx)
}

fn activate(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
}

async fn project(cx: &mut TestAppContext, server: bool, split: bool) -> (TempDir, Mounted) {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("source.ts");
    fs::write(&path, "").unwrap();
    fs::write(root.join("other.txt"), "").unwrap();
    fs::write(root.join("events"), "").unwrap();
    fs::write(
        root.join(".oxlintrc.json"),
        r#"{"rules":{"no-debugger":"error"}}"#,
    )
    .unwrap();
    let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
    cx.run_until_parked();
    let window = open.await.unwrap();
    let mut app = Mounted {
        root: root.clone(),
        path: path.clone(),
        window,
        cx: VisualTestContext::from_window(window.into(), cx),
    };
    activate(&mut app.cx);
    app.update(|view, cx| {
        if server {
            let peer = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/language/demand.py");
            view.language.set_test_server(root.clone(), peer);
        } else {
            view.language = Default::default();
        }
        view.open_file(root.join("other.txt"), cx);
    });
    app.cx.run_until_parked();
    app.update(|view, cx| view.open_file(path.clone(), cx));
    app.cx.run_until_parked();
    app.edit(DIRTY);
    if split {
        app.cx.dispatch_action(crate::editor_panes::SplitVertically);
        app.cx.run_until_parked();
    }
    app.cx.dispatch_action(ToggleProblems);
    app.cx.run_until_parked();
    app.update(|view, cx| {
        let buffer = view.editors[&path].read(cx).buffer();
        assert!(buffer.is_modified());
        assert_eq!(buffer.rope().to_string(), DIRTY);
    });
    (dir, app)
}

fn events(app: &Mounted) -> Vec<Value> {
    fs::read_to_string(app.root.join("events"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn interrupt(
    app: &mut Mounted,
    away: &mut VisualTestContext,
    cx: &mut TestAppContext,
) -> oneshot::Sender<()> {
    let gate = UnixDatagram::bind(app.root.join("diagnostic-ready")).unwrap();
    gate.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    fs::write(app.root.join("hold-diagnostic"), "").unwrap();
    let (read, before_reply) = oneshot::channel();
    let (ready, mut held) = oneshot::channel();
    let (send, release) = oneshot::channel();
    app.update(|view, _| {
        view.problems.before_reply = Some(before_reply);
        view.problems.hold = Some(Hold { ready, release });
    });
    app.advance();
    let mut message = [0];
    assert_eq!(gate.recv(&mut message).unwrap(), 1);
    assert_eq!(message, *b"?");
    let pid = app.update(|view, _| view.language.server_pid().unwrap());
    assert_eq!(
        events(app),
        [
            json!([pid, "launch"]),
            json!([pid, "initialize"]),
            json!([pid, "didOpen", "source.ts", DIRTY]),
            json!([pid, "diagnostic", "source.ts"]),
        ]
    );
    activate(away);
    app.update(|view, _| {
        assert!(!view.runtime.active);
        assert_eq!(view.language.server_pid(), Some(pid));
    });
    cx.update(crate::project_runtime::on_memory_pressure);
    cx.run_until_parked();
    let child = Pid::from_raw(pid.try_into().unwrap()).unwrap();
    assert_eq!(test_kill_process(child), Err(rustix::io::Errno::SRCH));
    assert_eq!(
        &events(app)[4..],
        &[json!([pid, "shutdown"]), json!([pid, "exit"])]
    );
    // The test executor cannot block in request.wait while the peer is held.
    read.send(()).unwrap();
    app.cx.run_until_parked();
    let (_, _, _, source) = held.try_recv().unwrap().unwrap();
    assert_eq!(source.to_string(), DIRTY);
    send
}

fn stable(app: &mut Mounted, away: &mut VisualTestContext) {
    let before = events(app);
    for _ in 0..3 {
        activate(away);
        activate(&mut app.cx);
        app.advance();
        app.update(|view, _| {
            assert!(view.problems.running.is_none());
            assert!(view.problems.pending.is_empty());
            assert!(view.problems.delay.is_none());
        });
    }
    assert_eq!(events(app), before);
    app.cx.update(|window, _| window.remove_window());
    app.cx.run_until_parked();
}

fn recovered(app: &mut Mounted, text: &str, previous: usize) {
    let path = app.path.clone();
    let pid = app.update(|view, cx| {
        let file = &view.problems.files[&path];
        assert_eq!(file.source.to_string(), text);
        let panel = view.problems.panel.as_ref().unwrap().0.read(cx);
        assert_eq!(panel.rows.len(), 2);
        assert!(panel.rows[0].detail.contains("no-debugger"));
        let row = &panel.rows[1];
        assert_eq!(row.detail, "TypeScript 2322");
        assert_eq!(row.message, "controlled type error");
        let target = row.target.clone();
        let offset = text.find("export").unwrap();
        assert_eq!(target.offset, text[..offset].chars().count());
        view.visit_problem(&target, cx);
        assert_eq!(view.editor().unwrap().read(cx).caret(), target.offset);
        view.language.server_pid().unwrap()
    });
    assert_eq!(
        &events(app)[previous..],
        &[
            json!([pid, "launch"]),
            json!([pid, "initialize"]),
            json!([pid, "didOpen", "source.ts", text]),
            json!([pid, "diagnostic", "source.ts"]),
        ]
    );
}

// Observe the sender drop synchronously. A scheduled task would only see
// the token after suspend_project_language had returned.
struct Cancellation {
    stopped: Arc<AtomicBool>,
    observed: AtomicBool,
}

impl std::task::Wake for Cancellation {
    fn wake(self: Arc<Self>) {
        let stopped = self.stopped.load(Ordering::Acquire);
        self.observed.store(stopped, Ordering::Release);
    }
}

async fn queued_recovery(cx: &mut TestAppContext, away: &mut VisualTestContext) {
    let (_dir, mut app) = project(cx, true, true).await;
    let (sync, hold_sync) = oneshot::channel();
    let (read, before_reply) = oneshot::channel();
    let probe = app.update(|view, _| {
        let probe = Arc::new(Cancellation {
            stopped: view.language.problems_stop_token(),
            observed: AtomicBool::new(false),
        });
        view.language.hold_sync = Some(hold_sync);
        view.problems.queued_waker = Some(probe.clone().into());
        view.problems.before_reply = Some(before_reply);
        probe
    });
    app.advance();
    activate(away);
    assert!(!probe.stopped.load(Ordering::Acquire));
    assert!(!probe.observed.load(Ordering::Acquire));
    cx.update(crate::project_runtime::on_memory_pressure);
    assert!(probe.observed.load(Ordering::Acquire));
    read.send(()).unwrap();
    sync.send(()).unwrap();
    app.advance();
    let log = events(&app);
    let pid = &log[0][0];
    assert_eq!(
        log,
        [
            json!([pid, "launch"]),
            json!([pid, "initialize"]),
            json!([pid, "didOpen", "source.ts", DIRTY]),
            json!([pid, "shutdown"]),
            json!([pid, "exit"]),
        ]
    );
    activate(&mut app.cx);
    app.advance();
    app.markers(4);
    recovered(&mut app, DIRTY, log.len());
    stable(&mut app, away);
}

#[gpui_kit::test]
async fn problems_focus_recovery(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut away = launcher(cx).await;
    queued_recovery(cx, &mut away).await;
    for early in [false, true] {
        let (_dir, mut app) = project(cx, true, true).await;
        let release = interrupt(&mut app, &mut away, cx);
        if early {
            activate(&mut app.cx);
            app.advance();
            app.update(|view, _| assert!(view.problems.running.is_some()));
        }
        release.send(()).unwrap();
        app.cx.run_until_parked();
        app.update(|view, cx| {
            let panel = view.problems.panel.as_ref().unwrap().0.read(cx);
            assert_eq!(panel.rows.len(), 1);
            assert!(panel.rows[0].detail.contains("no-debugger"));
        });
        if !early {
            app.advance();
            assert_eq!(events(&app).len(), 6);
            activate(&mut app.cx);
        }
        app.advance();
        app.markers(4);
        recovered(&mut app, DIRTY, 6);
        stable(&mut app, &mut away);
    }
}

async fn full_queue(cx: &mut TestAppContext, away: &mut VisualTestContext) {
    let (_dir, mut app) = project(cx, true, false).await;
    let release = interrupt(&mut app, away, cx);
    let path = app.path.clone();
    let mut expected: VecDeque<_> = (0..48)
        .map(|i| app.root.join(format!("pending-{i}.ts")))
        .collect();
    app.update(|view, _| {
        assert_eq!(view.problems.running.as_ref().unwrap().path, path);
        assert!(view.problems.pending.is_empty());
        view.problems.pending.clone_from(&expected);
    });
    app.advance();
    app.update(|view, _| {
        assert_eq!(view.problems.running.as_ref().unwrap().path, path);
        assert_eq!(view.problems.pending, expected);
    });
    release.send(()).unwrap();
    app.advance();
    expected.pop_front();
    expected.push_back(path);
    app.update(|view, _| {
        assert_eq!(view.problems.pending.len(), 48);
        assert_eq!(view.problems.pending, expected);
        assert!(view.problems.running.is_none());
        assert!(view.problems.delay.is_none());
    });
    assert_eq!(events(&app).len(), 6);
    app.cx.update(|window, _| window.remove_window());
    app.cx.run_until_parked();
}

#[gpui_kit::test]
async fn problems_focus_guards(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut away = launcher(cx).await;
    full_queue(cx, &mut away).await;
    for change in ["edit", "close", "reopen"] {
        let (_dir, mut app) = project(cx, true, false).await;
        let release = interrupt(&mut app, &mut away, cx);
        let path = app.path.clone();
        let version = app.update(|view, cx| {
            let buffer = view.editors[&path].read(cx).buffer();
            buffer.version()
        });
        if change != "edit" {
            app.update(|view, cx| view.close_path(view.panes.active(), path.clone(), cx));
            app.cx.run_until_parked();
            if change == "reopen" {
                app.update(|view, cx| view.open_file(path.clone(), cx));
                app.cx.run_until_parked();
            }
        }
        if change != "close" {
            app.edit(EDITED);
            if change == "reopen" {
                app.update(|view, cx| {
                    assert_eq!(view.editors[&path].read(cx).buffer().version(), version);
                });
            }
        }
        release.send(()).unwrap();
        app.cx.run_until_parked();
        app.clear("inactive delivery");
        app.update(|view, _| assert!(!view.runtime.active));
        assert_eq!(events(&app).len(), 6);
        activate(&mut app.cx);
        app.advance();
        if change == "close" {
            app.clear("closed owner");
            assert_eq!(events(&app).len(), 6);
        } else {
            recovered(&mut app, EDITED, 6);
        }
        stable(&mut app, &mut away);
    }
    for server in [false, true] {
        let (_dir, mut app) = project(cx, server, false).await;
        fs::write(app.root.join("fail-diagnostic"), "").unwrap();
        app.advance();
        app.update(|view, cx| {
            let panel = view.problems.panel.as_ref().unwrap().0.read(cx);
            assert_eq!(panel.rows.len(), 1);
            assert!(panel.rows[0].detail.contains("no-debugger"));
        });
        assert_eq!(events(&app).len(), if server { 4 } else { 0 });
        stable(&mut app, &mut away);
    }
}
