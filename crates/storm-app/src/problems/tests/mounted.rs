use std::{env, os::unix::fs::PermissionsExt, process::Command, thread};

use futures::channel::oneshot;
use gpui_kit::WindowHandle;
use rustix::process::{Pid, test_kill_process};

use super::*;

mod focus;

const CALLS: &str = concat!(
    "// eslint-disable-next-line @typescript-eslint/no-floating-promises\n",
    "build();\n",
    "/* 🚀 */ build();\n",
);

const PEER: &str = r#"#!/usr/bin/python3 -I
import json, struct, sys
request = json.load(sys.stdin)
path, = request["configs"][0]["file_paths"]
source = request["source_overrides"][path].encode()
assert any(r["name"] == "no-floating-promises" for r in request["configs"][0]["rules"])
start = 0
while (pos := source.find(b"build()", start)) >= 0:
    start = pos + 7
    payload = json.dumps({
        "kind":0, "rule":"no-floating-promises", "file_path":path,
        "message":{"id":"pending", "description":"pending promise"},
        "range":{"pos":pos,"end":start},
        "fixes":[{"range":{"pos":pos,"end":pos},"text":"void "}]
    }).encode()
    sys.stdout.buffer.write(struct.pack("<IB", len(payload), 1) + payload)
"#;

// Give this one test an absolute override without changing the environment
// of any other project. A sentinel catches a filter that matched no tests.
fn isolated(name: &str) -> Option<PathBuf> {
    if let Some(root) = env::var_os("OPENSTORM_PROBLEMS_TEST") {
        return Some(root.into());
    }
    let root = crate::tests::temp_project(name);
    let mut command = Command::new(env::current_exe().unwrap());
    command
        .arg("--exact")
        .arg(format!("problems::tests::mounted::{name}"))
        .env("OPENSTORM_PROBLEMS_TEST", &root)
        .env("OXLINT_TSGOLINT_PATH", root.join("helper"));
    if name.starts_with("native_typescript_") {
        command.arg("--ignored");
    } else {
        command.env_remove("OPENSTORM_TYPESCRIPT7");
    }
    assert!(command.status().unwrap().success());
    assert!(root.join("finished").exists());
    fs::remove_dir_all(root).unwrap();
    None
}

struct Mounted {
    root: PathBuf,
    path: PathBuf,
    window: WindowHandle<MainWindow>,
    cx: VisualTestContext,
}

impl Mounted {
    async fn open(root: PathBuf, saved: &str, cx: &mut TestAppContext) -> Self {
        let path = root.join("source.ts");
        fs::write(&path, saved).unwrap();
        fs::write(root.join("other.txt"), "").unwrap();
        fs::write(root.join("tsconfig.json"), r#"{"files":["source.ts"]}"#).unwrap();
        fs::write(
            root.join(".oxlintrc.json"),
            r#"{"options":{"typeAware":true},"rules":{
                "typescript/no-floating-promises":"error","no-debugger":"error"
            }}"#,
        )
        .unwrap();
        cx.executor().allow_parking();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        for file in [root.join("other.txt"), path.clone()] {
            window
                .update(&mut cx, |view, _, cx| view.open_file(file, cx))
                .unwrap();
            cx.run_until_parked();
        }
        cx.dispatch_action(ToggleProblems);
        cx.run_until_parked();
        Self {
            root,
            path,
            window,
            cx,
        }
    }

    fn helper(&self, script: &str) {
        let path = self.root.join("helper");
        fs::write(&path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn update<T>(&mut self, f: impl FnOnce(&mut MainWindow, &mut Context<MainWindow>) -> T) -> T {
        self.window
            .update(&mut self.cx, |view, _, cx| f(view, cx))
            .unwrap()
    }

    fn edit(&mut self, text: &str) {
        self.update(|view, cx| {
            view.editor().unwrap().update(cx, |editor, cx| {
                let rope = editor.buffer().rope().clone();
                let edits = vec![(0..rope.len_chars(), text.to_owned())];
                assert!(editor.apply_replacements(&rope, edits, cx));
            });
        });
        self.cx.run_until_parked();
    }

    fn advance(&mut self) {
        self.cx.executor().advance_clock(DEBOUNCE);
        self.cx.run_until_parked();
    }

    fn markers(&mut self, expected: usize) {
        self.cx.run_until_parked();
        self.cx.update(|window, _| {
            let red = gpui_kit::solid_background(rgb(0xe14f55));
            let width = px(3.).scale(window.scale_factor());
            let markers: Vec<_> = window
                .painted_quads()
                .into_iter()
                .filter(|quad| quad.bounds.size.width == width && quad.background == red)
                .map(|quad| quad.bounds.origin)
                .collect();
            assert_eq!(markers.len(), expected);
            if expected == 4 {
                let origin = markers[0];
                assert_eq!(markers.iter().filter(|p| p.x == origin.x).count(), 2);
                assert_eq!(markers.iter().filter(|p| p.y == origin.y).count(), 2);
            }
            if expected == 2 {
                assert_ne!(markers[0].x, markers[1].x);
                assert_eq!(markers[0].y, markers[1].y);
            }
        });
    }

    fn clear(&mut self, phase: &str) {
        let path = self.path.clone();
        self.update(|view, cx| {
            let panel = view.problems.panel.as_ref().unwrap().0.read(cx);
            assert!(
                panel.rows.is_empty(),
                "{phase}: {} {:#?}",
                panel.status,
                panel
                    .rows
                    .iter()
                    .map(|row| (&row.path, &row.detail, &row.message, row.target.version))
                    .collect::<Vec<_>>()
            );
            assert_eq!(panel.status, "0 in open files");
            assert!(view.problem_fixes(&path, 0..usize::MAX, cx).1.is_empty());
        });
        self.markers(0);
    }

    fn recover(&mut self) {
        // An empty module would itself trigger unicorn/no-empty-file.
        self.edit("export const ready = true;\n");
        self.clear("immediately after the fix");
        self.advance();
        self.clear("after linting the fix");
        let path = self.path.clone();
        self.update(|view, cx| {
            let buffer = view.editors[&path].read(cx).buffer();
            let file = &view.problems.files[&path];
            assert_eq!(file.version, buffer.version());
            assert!(buffer.rope().is_instance(&file.source));
        });
    }

    fn finish(self) {
        fs::write(self.root.join("finished"), "").unwrap();
    }
}

#[gpui_kit::test]
async fn lint_problems(cx: &mut TestAppContext) {
    let Some(root) = isolated("lint_problems") else {
        return;
    };
    let mut app = Mounted::open(root, "", cx).await;
    app.helper(PEER);
    app.cx.dispatch_action(crate::editor_panes::SplitVertically);
    app.cx.run_until_parked();
    app.edit(CALLS);
    app.advance();
    let path = app.path.clone();
    app.update(|view, cx| {
        let panel = view.problems.panel.as_ref().unwrap().0.read(cx);
        assert_eq!(panel.rows.len(), 1, "only the unsuppressed call");
        let row = &panel.rows[0];
        assert_eq!(row.path, "source.ts:3");
        assert_eq!(row.message, "pending promise");
        assert_eq!(
            row.detail,
            "Oxlint typescript(no-floating-promises) · Fix available"
        );
        assert!(row.error);
        let target = row.target.clone();
        let byte = CALLS.rfind("build()").unwrap();
        let start = CALLS[..byte].chars().count();
        assert_eq!(target.offset, start);
        let problem = &view.problems.files[&path].problems[0];
        assert_eq!(problem.range, start..start + 7);
        let fixes = view.problem_fixes(&path, start..start, cx).1;
        assert_eq!(fixes.len(), 1);
        assert_eq!(fixes[0].1.range, byte..byte);
        assert_eq!(fixes[0].1.replacement, "void ");
        view.visit_problem(&target, cx);
        assert_eq!(view.editor().unwrap().read(cx).caret(), start);
    });
    app.markers(2);
    app.recover();
    assert_eq!(fs::read(&path).unwrap(), b"");

    app.edit("");
    app.clear("immediately after deleting all text");
    app.advance();
    app.update(|view, cx| {
        let panel = view.problems.panel.as_ref().unwrap().0.read(cx);
        assert_eq!(panel.rows.len(), 1);
        let row = &panel.rows[0];
        assert_eq!(row.path, "source.ts:1");
        assert_eq!(row.detail, "Oxlint unicorn(no-empty-file)");
        assert!(!row.error);
        let buffer = view.editors[&path].read(cx).buffer();
        assert_eq!(row.target.version, buffer.version());
        assert!(buffer.rope().is_instance(&row.target.source));
        assert_eq!(panel.status, "1 in open files");
        assert!(view.problem_fixes(&path, 0..usize::MAX, cx).1.is_empty());
    });
    app.markers(0);
    app.finish();
}

#[gpui_kit::test]
async fn lint_stale(cx: &mut TestAppContext) {
    let Some(root) = isolated("lint_stale") else {
        return;
    };
    let mut app = Mounted::open(root, CALLS, cx).await;
    let path = app.path.clone();
    for failure in [false, true] {
        for reopen in [true, false] {
            if failure {
                app.helper("#!/bin/sh\n/bin/cat >/dev/null\nexit 23\n");
            } else {
                app.helper(PEER);
            }
            let (ready, mut held) = oneshot::channel();
            let (send, release) = oneshot::channel();
            app.update(|view, _| view.problems.hold = Some(Hold { ready, release }));
            app.advance();
            let (failed, fixes, version, source) = held.try_recv().unwrap().unwrap();
            assert_eq!(failed, failure);
            assert_eq!(fixes, usize::from(!failure));
            if reopen {
                app.update(|view, cx| {
                    view.close_path(view.panes.active(), path.clone(), cx);
                    view.open_file(path.clone(), cx);
                });
                app.cx.run_until_parked();
                app.update(|view, cx| {
                    let buffer = view.editors[&path].read(cx).buffer();
                    assert_eq!(buffer.version(), version);
                    assert!(!buffer.rope().is_instance(&source));
                });
            } else {
                app.edit("");
            }
            send.send(()).unwrap();
            app.cx.run_until_parked();
            app.update(|view, _| {
                assert!(view.problems.running.is_none());
                assert!(!view.problems.files.contains_key(&path));
            });
            app.clear("after releasing stale lint");
            if !reopen {
                app.update(|view, cx| {
                    view.close_path(view.panes.active(), path.clone(), cx);
                    view.open_file(path.clone(), cx);
                });
                app.cx.run_until_parked();
            }
        }
    }
    app.finish();
}

fn pids(root: &Path) -> Vec<Pid> {
    fs::read_to_string(root.join("helper.pids"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| Pid::from_raw(line.parse().ok()?))
        .collect()
}

fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < deadline, "lint worker did not settle");
        thread::sleep(Duration::from_millis(5));
    }
}

#[gpui_kit::test]
async fn lint_lifecycle(cx: &mut TestAppContext) {
    let Some(root) = isolated("lint_lifecycle") else {
        return;
    };
    let mut app = Mounted::open(root, CALLS, cx).await;
    app.helper("#!/bin/sh\necho $$ >> \"$0.pids\"\nexec /bin/sleep 30\n");
    app.update(|view, _| view.problems.threaded = true);
    app.advance();
    until(|| !pids(&app.root).is_empty());
    let first = pids(&app.root)[0];
    let path = app.path.clone();
    let other = app.root.join("second.ts");
    fs::write(&other, CALLS).unwrap();
    app.update(|view, cx| {
        view.open_file(path.clone(), cx);
        assert!(view.problems.pending.is_empty());
        view.open_file(other.clone(), cx);
    });
    app.cx.run_until_parked();
    app.advance();
    app.update(|view, cx| {
        assert_eq!(view.problems.pending.front(), Some(&other));
        assert!(view.problems.delay.is_none());
        view.close_path(view.panes.active(), other.clone(), cx);
        view.open_file(path.clone(), cx);
    });
    assert!(test_kill_process(first).is_ok());
    assert_eq!(pids(&app.root), [first]);
    app.edit("build();");
    let gone = |pid| test_kill_process(pid) == Err(rustix::io::Errno::SRCH);
    until(|| gone(first));
    until(|| {
        app.advance();
        pids(&app.root).len() == 2
    });
    let second = pids(&app.root)[1];
    app.edit(&" ".repeat(MAX_SOURCE_BYTES + 1));
    until(|| gone(second));
    until(|| {
        app.advance();
        app.update(|view, _| view.problems.running.is_none())
    });
    app.advance();
    app.update(|view, _| assert!(view.problems.pending.is_empty()));
    assert_eq!(pids(&app.root), [first, second]);
    app.edit(CALLS);
    app.advance();
    until(|| pids(&app.root).len() == 3);
    let last = pids(&app.root)[2];
    app.window
        .update(&mut app.cx, |_, window, _| window.remove_window())
        .unwrap();
    app.cx.run_until_parked();
    until(|| gone(last));
    assert_eq!(pids(&app.root), [first, second, last]);
    app.finish();
}

#[gpui_kit::test]
async fn lint_failure(cx: &mut TestAppContext) {
    let Some(root) = isolated("lint_failure") else {
        return;
    };
    let mut app = Mounted::open(root, "debugger;", cx).await;
    for (script, reason) in [
        ("", "Cannot inspect OXLINT_TSGOLINT_PATH"),
        ("#!/nonexistent/interpreter\n", "Cannot start tsgolint"),
        ("#!/bin/sh\n/bin/cat >/dev/null\nexit 23\n", "23"),
        ("#!/bin/sh\nexec /bin/sleep 30\n", "timed out"),
        (
            "#!/bin/sh\n/bin/cat >/dev/null\necho bad\n",
            "Invalid tsgolint frame",
        ),
    ] {
        if !script.is_empty() {
            app.helper(script);
        }
        app.edit(&format!("debugger; // {reason}"));
        app.advance();
        app.update(|view, cx| {
            let panel = view.problems.panel.as_ref().unwrap().0.read(cx);
            let status = &panel.status;
            assert!(status.contains(reason), "{status}");
            assert!(status.contains("Check") && status.chars().count() <= 240);
            assert!(panel.rows.iter().any(|r| r.detail.contains("no-debugger")));
        });
        app.markers(1);
        app.helper(PEER);
        app.recover();
    }
    app.finish();
}

#[gpui_kit::test]
#[ignore = "requires OPENSTORM_TYPESCRIPT7 pointing to a native TypeScript 7 binary"]
async fn native_typescript_lint_failure(cx: &mut TestAppContext) {
    let Some(root) = isolated("native_typescript_lint_failure") else {
        return;
    };
    let source = "const value: number = 'bad';\nconsole.log(value);\ndebugger;\n";
    let mut app = Mounted::open(root, source, cx).await;
    app.helper("#!/bin/sh\n/bin/cat >/dev/null\nexit 23\n");
    until(|| {
        app.advance();
        app.update(|view, cx| {
            let panel = view.problems.panel.as_ref().unwrap().0.read(cx);
            let has = |code: &str| panel.rows.iter().any(|r| r.detail.contains(code));
            panel.status.contains("23") && has("TypeScript 2322") && has("no-debugger")
        })
    });
    app.finish();
}
