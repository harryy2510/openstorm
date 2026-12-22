use std::{
    fs, thread,
    time::{Duration, Instant},
};

use gpui_kit::{TestAppContext, VisualTestContext, WindowHandle, rgb, solid_background};

use super::*;

const FROM: &str = "a.ts";
const TO: &str = "移動.ts";
const OTHER: &str = "other.ts";
const TEXT: &str = "// first\nexport const a = 1;\n// third\nconsole.log(a);\n";

struct Project {
    _dir: tempfile::TempDir,
    root: PathBuf,
    window: WindowHandle<MainWindow>,
    cx: VisualTestContext,
}

impl Project {
    async fn mount(cx: &mut TestAppContext) -> Self {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join(FROM), TEXT).unwrap();
        fs::write(root.join(OTHER), "").unwrap();
        cx.update(crate::init);
        let task = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        let mut project = Self {
            _dir: dir,
            root,
            window,
            cx: VisualTestContext::from_window(window.into(), cx),
        };
        project.open(OTHER);
        project.open(FROM);
        project
    }

    fn update<T>(
        &mut self,
        f: impl FnOnce(&mut MainWindow, &mut Window, &mut Context<MainWindow>) -> T,
    ) -> T {
        self.window.update(&mut self.cx, f).unwrap()
    }

    fn open(&mut self, name: &str) {
        let path = self.root.join(name);
        self.update(|view, _, cx| view.open_file(path.clone(), cx));
        self.cx.run_until_parked();
        let active = self.update(|view, _, _| view.tabs().active_path().unwrap().to_owned());
        assert_eq!(active, path);
    }

    fn toggle(&mut self, line: u32) {
        self.update(|view, _, cx| {
            let path = view.tabs().active_path().unwrap().to_owned();
            view.toggle_line_at(path, line, cx);
        });
    }

    fn preview(&mut self) {
        self.cx.simulate_keystrokes("f6");
        self.update(|view, window, cx| view.build_move_preview(TO, window, cx));
        self.cx.run_until_parked();
        self.update(|view, _, _| assert!(view.has_refactor_preview()));
    }

    fn apply(&mut self) {
        self.preview();
        self.cx.simulate_keystrokes("enter");
        assert_eq!(fs::read_to_string(self.root.join(TO)).unwrap(), TEXT);
        assert!(!self.root.join(FROM).exists());
    }

    fn undo(&mut self) {
        self.cx.simulate_keystrokes("ctrl-cmd-z");
        assert_eq!(fs::read_to_string(self.root.join(FROM)).unwrap(), TEXT);
        assert!(!self.root.join(TO).exists());
    }

    fn selection(&mut self) -> Breakpoints {
        self.update(|view, _, _| view.debug.breakpoints.clone())
    }

    fn gutters(&mut self, name: &str, expected: &[u32]) {
        self.cx.run_until_parked();
        let path = self.root.join(name);
        let top = self.cx.debug_bounds("pane-editor").unwrap().origin.y;
        self.update(|view, window, cx| {
            assert_eq!(view.pane_editors.len(), 2);
            for &pane in view.pane_editors.keys() {
                let editor = view.pane_editor(pane).unwrap().read(cx);
                assert_eq!(editor.path(), Some(path.as_path()));
            }
            let height = view.editor().unwrap().read(cx).layout().metrics.line_height;
            let scale = window.scale_factor();
            let mut dots = Vec::new();
            for quad in window.painted_quads() {
                let bounds = quad.bounds;
                if quad.background == solid_background(rgb(0xe14f55))
                    && bounds.size.width == px(7.).scale(scale)
                    && !dots.contains(&bounds)
                {
                    dots.push(bounds);
                }
            }
            assert_eq!(dots.len(), expected.len() * 2, "{dots:?}");
            for &line in expected {
                let y = top + px((line as f32 - 0.5) * height - 3.5);
                let expected_y = y.scale(scale).as_f32();
                let mut row = dots
                    .iter()
                    .filter(|dot| (dot.origin.y.as_f32() - expected_y).abs() <= 1.);
                let left = row.next().unwrap();
                let right = row.next().unwrap();
                assert_ne!(left.origin.x, right.origin.x);
                assert!(row.next().is_none());
            }
        });
    }

    fn both(&mut self, name: &str) {
        let path = self.root.join(name);
        self.update(|view, _, cx| {
            for pane in view.pane_editors.keys().copied().collect::<Vec<_>>() {
                assert!(view.reopen_document(pane, &path, cx));
            }
        });
        self.cx.run_until_parked();
    }
}

#[gpui_kit::test]
async fn debug_move_gutters(cx: &mut TestAppContext) {
    let mut app = Project::mount(cx).await;
    let from = app.root.join(FROM);
    let to = app.root.join(TO);
    app.cx.dispatch_action(crate::SplitVertically);
    app.cx.simulate_keystrokes("down cmd-f8 down down cmd-f8");
    app.gutters(FROM, &[2, 4]);
    let mut expected = Breakpoints::new();
    for i in 0..31 {
        let lines = if i == 0 { 14 } else { 8 };
        let path = app.root.join(format!("extra{i}.ts"));
        expected.insert(path, (1..=lines).collect());
    }
    app.update(|view, _, _| view.debug.breakpoints.extend(expected.clone()));
    assert_eq!(app.selection().len(), MAX_SOURCES);
    let count: usize = app.selection().values().map(BTreeSet::len).sum();
    assert_eq!(count, MAX_BREAKPOINTS);
    app.apply();
    expected.insert(to.clone(), [2, 4].into());
    assert_eq!(app.selection(), expected);
    app.gutters(TO, &[2, 4]);
    app.both(OTHER);
    app.gutters(OTHER, &[]);
    app.both(TO);
    app.gutters(TO, &[2, 4]);
    app.toggle(2);
    app.gutters(TO, &[4]);
    app.undo();
    expected.remove(&to);
    expected.insert(from.clone(), [4].into());
    assert_eq!(app.selection(), expected);
    app.gutters(FROM, &[4]);
    app.update(|view, _, cx| {
        for pane in view.pane_editors.keys().copied().collect::<Vec<_>>() {
            view.close_path(pane, from.clone(), cx);
        }
        assert!(!view.editors.contains_key(&from));
    });
    app.open(FROM);
    app.both(FROM);
    app.gutters(FROM, &[4]);
    assert_eq!(app.selection(), expected);
}

#[gpui_kit::test]
async fn debug_move_collision(cx: &mut TestAppContext) {
    let mut app = Project::mount(cx).await;
    let from = app.root.join(FROM);
    let to = app.closed_destination(&[2, 3]);
    app.toggle(2);
    app.toggle(4);
    let before = Breakpoints::from([(from.clone(), [2, 4].into()), (to.clone(), [2, 3].into())]);
    assert_eq!(app.selection(), before);
    app.preview();
    fs::write(&to, "occupied").unwrap();
    app.cx.simulate_keystrokes("enter");
    assert_eq!(fs::read_to_string(&to).unwrap(), "occupied");
    assert_eq!(app.selection(), before);
    app.cx.simulate_keystrokes("escape");
    fs::remove_file(&to).unwrap();
    app.rollback();
    assert_eq!(app.selection(), before);

    app.cx.dispatch_action(crate::SplitVertically);
    app.apply();
    assert_eq!(app.selection(), Breakpoints::from([(to, [2, 3, 4].into())]));
    app.gutters(TO, &[2, 3, 4]);
    app.toggle(2);
    app.undo();
    assert_eq!(app.selection(), Breakpoints::from([(from, [3, 4].into())]));
    app.gutters(FROM, &[3, 4]);
}

impl Project {
    fn closed_destination(&mut self, lines: &[u32]) -> PathBuf {
        let to = self.root.join(TO);
        fs::write(&to, TEXT).unwrap();
        self.open(TO);
        for &line in lines {
            self.toggle(line);
        }
        self.update(|view, _, cx| view.close_path(view.panes.active(), to.clone(), cx));
        fs::remove_file(&to).unwrap();
        self.open(FROM);
        to
    }

    fn rollback(&mut self) {
        self.preview();
        self.update(|view, window, cx| {
            view.confirm_refactor_preview(window, cx);
            assert!(view.file_move_pending());
            view.dismiss_refactor_preview();
        });
        self.cx.run_until_parked();
        self.update(|view, _, _| assert!(!view.file_move_pending()));
        assert_eq!(fs::read_to_string(self.root.join(FROM)).unwrap(), TEXT);
        assert!(!self.root.join(TO).exists());
        self.cx.simulate_keystrokes("escape");
    }
}

impl Project {
    fn start(&mut self) {
        self.start_with(|_, _| {});
    }

    fn start_with(&mut self, commit: impl FnOnce(&mut MainWindow, &mut Context<MainWindow>)) {
        let adapter = self.root.join("adapter.py");
        fs::write(&adapter, include_str!("move_adapter.py")).unwrap();
        self.update(|view, window, cx| {
            view.debugger(window, cx).update(cx, |panel, _| {
                panel.tools.node = Some("/usr/bin/python3".into());
                panel.adapter = Some(adapter);
            });
            view.debug_current_file(&DebugCurrentFile, window, cx);
            commit(view, cx);
        });
    }

    fn wait(&mut self, ready: impl Fn(&DebugState) -> bool) -> DebugState {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            self.cx.run_until_parked();
            let state = self.update(|view, _, cx| {
                let panel = view.debug.panel.as_ref().unwrap().0.read(cx);
                assert!(panel.error.is_none());
                panel.state.clone()
            });
            if ready(&state) {
                return state;
            }
            assert!(Instant::now() < deadline, "{state:?}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn marker(&mut self, marker: &str) {
        self.wait(|s| s.console.iter().any(|row| row.as_ref() == marker));
    }

    fn records(&mut self, expected: &[&str]) {
        let records = |state: &DebugState| {
            state
                .console
                .iter()
                .filter_map(|row| row.strip_prefix("set ").map(str::to_owned))
                .collect::<Vec<_>>()
        };
        let state = self.wait(|s| records(s).len() >= expected.len());
        assert_eq!(records(&state), expected);
    }

    fn stop(&mut self) {
        self.cx.dispatch_action(StopDebugging);
        self.wait(|s| s.status == DebugStatus::Stopped);
    }
}

#[gpui_kit::test]
async fn debug_move_adapter(cx: &mut TestAppContext) {
    let mut app = Project::mount(cx).await;
    app.toggle(2);
    app.toggle(4);
    app.start();
    app.marker("configured");
    app.records(&["a.ts [2, 4]"]);
    app.rollback();
    // Observe the next acknowledged edit before any real move. A rollback
    // must not have added a clear or a destination request to this trace.
    app.toggle(3);
    app.marker("set a.ts [2, 3, 4]");
    app.records(&["a.ts [2, 4]", "a.ts [2, 3, 4]"]);
    app.toggle(3);
    app.records(&["a.ts [2, 4]", "a.ts [2, 3, 4]", "a.ts [2, 4]"]);
    app.apply();
    app.marker("set 移動.ts [2, 4]");
    app.toggle(2);
    app.marker("set 移動.ts [4]");
    app.undo();
    app.records(&[
        "a.ts [2, 4]",
        "a.ts [2, 3, 4]",
        "a.ts [2, 4]",
        "a.ts []",
        "移動.ts [2, 4]",
        "移動.ts [4]",
        "a.ts [4]",
        "移動.ts []",
    ]);
    app.stop();

    let hold = app.root.join("setBreakpoints");
    app.start();
    app.marker("configured");
    fs::write(&hold, "").unwrap();
    app.toggle(3);
    app.marker("held setBreakpoints");
    app.apply();
    fs::remove_file(hold).unwrap();
    app.records(&["a.ts [4]", "a.ts [3, 4]", "移動.ts [3, 4]", "a.ts []"]);
    app.stop();

    app.start();
    app.marker("configured");
    app.records(&["移動.ts [3, 4]"]);
    fs::write(app.root.join("reject"), "").unwrap();
    app.undo();
    app.marker("rejected");
    app.toggle(3);
    app.records(&[
        "移動.ts [3, 4]",
        "a.ts [3, 4]",
        "移動.ts []",
        "a.ts [4]",
        "移動.ts []",
    ]);
    app.stop();

    let launch = app.root.join("initialize");
    fs::write(&launch, "").unwrap();
    app.start();
    app.marker("held initialize");
    app.apply();
    fs::remove_file(launch).unwrap();
    app.marker("configured");
    app.records(&["移動.ts [4]"]);
    app.stop();
}

#[gpui_kit::test]
async fn debug_move_destination_only(cx: &mut TestAppContext) {
    let mut app = Project::mount(cx).await;
    let to = app.closed_destination(&[3]);
    assert_eq!(app.selection(), Breakpoints::from([(to, [3].into())]));
    app.cx.dispatch_action(crate::SplitVertically);
    app.start();
    app.marker("configured");
    app.apply();
    app.records(&["移動.ts [3]"]);
    app.gutters(TO, &[3]);
    app.undo();
    app.records(&["移動.ts [3]", "a.ts [3]", "移動.ts []"]);
    app.gutters(FROM, &[3]);
    app.stop();
}

#[gpui_kit::test]
async fn debug_move_before_session_install(cx: &mut TestAppContext) {
    let mut app = Project::mount(cx).await;
    app.toggle(2);
    app.open(OTHER);
    let from = app.root.join(FROM);
    let movement = crate::file_move::FileMove::new(&app.root, from, TO).unwrap();
    // Model the completed disk rename before the foreground commit. Launch
    // another program in the same project before the session can be installed.
    movement.rename(None).unwrap();
    let launch = app.root.join("initialize");
    fs::write(&launch, "").unwrap();
    app.start_with(|view, cx| {
        view.move_editor_document(&movement, cx);
        let panel = view.debug.panel.as_ref().unwrap().0.read(cx);
        assert!(panel.session.is_none());
        let pending = panel.pending_breakpoints.as_ref().unwrap();
        assert_eq!(pending, &view.debug.breakpoints);
    });
    app.marker("held initialize");
    fs::remove_file(launch).unwrap();
    app.marker("configured");
    app.records(&["移動.ts [2]"]);
    app.stop();
}
