use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, KeyBinding,
    MouseButton, ParentElement as _, Render, ScrollStrategy, SharedString, Styled as _,
    Subscription, Task, UniformListScrollHandle, Window, actions, div, px, uniform_list,
};
use storm_buffer::Point;
use storm_editor::actions::RunCurrentTest;
use storm_run::{Configuration, RunOutput, RunSession, RunStatus, RunTools, SourceLocation};
use storm_ui::{Slot, Theme};

use crate::{MainWindow, SearchMode};

actions!(openstorm, [ChooseRun, ToggleRun, StopRun, Rerun]);

pub(super) fn key_bindings() -> Vec<KeyBinding> {
    let context = Some(MainWindow::KEY_CONTEXT);
    vec![
        KeyBinding::new("ctrl-alt-r", ChooseRun, context),
        KeyBinding::new("cmd-4", ToggleRun, context),
        KeyBinding::new("cmd-f2", StopRun, context),
        KeyBinding::new("ctrl-r", Rerun, context),
        KeyBinding::new("ctrl-shift-r", RunCurrentTest, context),
    ]
}

#[derive(Clone)]
struct RowTarget {
    run: Arc<()>,
    line: Arc<str>,
}

pub(super) struct RunPanel {
    displayed_run: Arc<()>,
    root: PathBuf,
    #[cfg(test)]
    launches: usize,
    tools: RunTools,
    pending: Option<Arc<()>>,
    #[cfg(test)]
    hold_discovery: Option<futures::channel::oneshot::Receiver<()>>,
    #[cfg(test)]
    hold_click: Option<tests::click::Hold>,
    click: Option<Arc<()>>,
    click_task: Option<Task<()>>,
    cwd: Option<PathBuf>,
    configuration: Option<Configuration>,
    queued: Option<Configuration>,
    session: Option<RunSession>,
    output: Option<RunOutput>,
    status: String,
    task: Option<Task<()>>,
    scroll: UniformListScrollHandle,
}

impl gpui_kit::EventEmitter<SourceLocation> for RunPanel {}

impl RunPanel {
    fn new(root: PathBuf) -> Self {
        let path = std::env::var_os("PATH");
        let node = std::env::var_os("OPENSTORM_NODE");
        Self {
            root,
            #[cfg(test)]
            launches: 0,
            displayed_run: Arc::new(()),
            tools: RunTools::new(path, node),
            pending: None,
            #[cfg(test)]
            hold_discovery: None,
            #[cfg(test)]
            hold_click: None,
            click: None,
            click_task: None,
            cwd: None,
            configuration: None,
            queued: None,
            session: None,
            output: None,
            status: String::new(),
            task: None,
            scroll: UniformListScrollHandle::new(),
        }
    }

    fn start(&mut self, configuration: Configuration, cx: &mut Context<Self>) {
        #[cfg(test)]
        {
            self.launches += 1;
        }
        // Retire the displayed run immediately, even when its child must stop first.
        self.cancel_click();
        if let Some(session) = &self.session {
            self.queued = Some(configuration);
            session.stop();
            return;
        }
        let root = self.root.clone();
        let selected = configuration.clone();
        self.configuration = Some(configuration);
        self.output = None;
        self.cwd = None;
        self.status = "Starting…".into();
        let tools = self.tools.clone();
        let pending = Arc::downgrade(self.pending.insert(Arc::new(())));
        #[cfg(test)]
        let hold = self.hold_discovery.take();
        let prepare = cx.background_executor().spawn(async move {
            let resolved = selected.resolve(&root, &tools);
            #[cfg(test)]
            if let Some(hold) = hold {
                hold.await.expect("release discovery");
            }
            // Dropping a task cannot interrupt a synchronous filesystem probe.
            // Only the owning panel can keep this particular request live.
            pending.upgrade()?;
            Some(resolved.and_then(|(invocation, path)| {
                let cwd = invocation.cwd.clone();
                RunSession::start_with_path(invocation, path)
                    .map(|session| (cwd, session))
                    .map_err(|error| {
                        std::io::Error::other(format!("Check Run worker resources: {error}"))
                    })
            }))
        });
        self.task = Some(cx.spawn(async move |entity, cx| {
            let Some(result) = prepare.await else { return };
            let (cwd, session) = match result {
                Ok(started) => started,
                Err(error) => {
                    entity
                        .update(cx, |panel, cx| {
                            panel.pending = None;
                            panel.status = error.to_string();
                            cx.notify();
                        })
                        .ok();
                    return;
                }
            };
            let events = session.notifications();
            if entity
                .update(cx, |panel, cx| {
                    panel.pending = None;
                    panel.displayed_run = Arc::new(());
                    panel.cwd = Some(cwd);
                    panel.session = Some(session);
                    panel.refresh(cx);
                })
                .is_err()
            {
                return;
            }
            while events.recv().await.is_ok() {
                if entity.update(cx, |panel, cx| panel.refresh(cx)).is_err() {
                    return;
                }
            }
        }));
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(output) = self.session.as_ref().and_then(|session| {
            session.changes_since(self.output.as_ref().map(|output| output.revision))
        }) else {
            return;
        };
        self.status = match &output.status {
            RunStatus::Running => "Running".into(),
            RunStatus::Exited(Some(code)) => format!("Exit code {code}"),
            RunStatus::Exited(None) => "Terminated by signal".into(),
            RunStatus::Stopped => "Stopped".into(),
            RunStatus::Failed(error) => {
                format!("Check the executable, interpreter and working directory: {error}")
            }
        };
        let finished = output.status != RunStatus::Running;
        if !output.lines.is_empty() {
            self.scroll
                .scroll_to_item(output.lines.len() - 1, ScrollStrategy::Bottom);
        }
        self.output = Some(output);
        if finished {
            self.session = None;
            if let Some(configuration) = self.queued.take() {
                self.start(configuration, cx);
            }
        }
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.queued = None;
        if let Some(session) = &self.session {
            session.stop();
            self.status = "Stopping…".into();
        } else if self.pending.take().is_some() {
            self.task = None;
            self.status = "Stopped".into();
        }
        cx.notify();
    }

    fn rerun(&mut self, cx: &mut Context<Self>) {
        if let Some(configuration) = self.configuration.clone() {
            self.start(configuration, cx);
        }
    }

    fn cancel_click(&mut self) {
        self.click = None;
        self.click_task = None;
    }

    fn row_target(&self, line: Arc<str>) -> RowTarget {
        RowTarget {
            run: self.displayed_run.clone(),
            line,
        }
    }

    fn open_location(&mut self, target: RowTarget, cx: &mut Context<Self>) {
        // GPUI can still dispatch a mouse event to the previous frame.
        if self.queued.is_some() || !Arc::ptr_eq(&target.run, &self.displayed_run) {
            return;
        }
        let Some(cwd) = self.cwd.clone() else { return };
        self.cancel_click();
        let line = target.line;
        let root = self.root.clone();
        let click = Arc::downgrade(self.click.insert(Arc::new(())));
        let worker = click.clone();
        let locate = cx.background_executor().spawn(async move {
            worker.upgrade()?;
            SourceLocation::resolve(&line, &cwd, &root)
        });
        #[cfg(test)]
        let hold = self.hold_click.take();
        self.click_task = Some(cx.spawn(async move |entity, cx| {
            let Some(location) = locate.await else { return };
            #[cfg(test)]
            if let Some(hold) = hold {
                hold.wait(&location).await;
            }
            // Dropping the task cannot interrupt an in-flight filesystem call.
            entity
                .update(cx, |_, cx| {
                    if click.upgrade().is_some() {
                        cx.emit(location);
                    }
                })
                .ok();
        }));
    }
}

impl Render for RunPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::effective(window.appearance(), cx).colors();
        let count = self.output.as_ref().map_or(0, |output| output.lines.len());
        let list = uniform_list(
            "run-output",
            count,
            cx.processor(|panel, range: std::ops::Range<usize>, _, cx| {
                panel
                    .output
                    .as_ref()
                    .map(|output| {
                        range
                            .filter_map(|index| output.lines.get(index))
                            .map(|line| {
                                let target = panel.row_target(line.clone());
                                div()
                                    .h(px(20.))
                                    .px_3()
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |panel, _, _, cx| {
                                            panel.open_location(target.clone(), cx);
                                        }),
                                    )
                                    .child(line.to_string())
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h_0()
        .w_full();
        let control = |title| {
            div()
                .px_3()
                .h_full()
                .flex()
                .items_center()
                .cursor_pointer()
                .child(title)
        };
        let choose = control("Run…").on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.dispatch_action(Box::new(ChooseRun), cx);
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(colors.surface)
            .text_color(colors.foreground)
            .text_sm()
            .child(
                div()
                    .h(px(26.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .child(choose)
                    .child(control("Rerun").on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|panel, _, _, cx| panel.rerun(cx)),
                    ))
                    .child(control("Stop").on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|panel, _, _, cx| panel.stop(cx)),
                    ))
                    .child(
                        self.configuration
                            .as_ref()
                            .map_or_else(String::new, |configuration| {
                                format!("{} · {}", configuration.name, self.status)
                            }),
                    ),
            )
            .child(list)
    }
}

impl MainWindow {
    pub(crate) fn perf_run_ready(&self, cx: &Context<Self>) -> bool {
        self.run.as_ref().is_some_and(|(panel, _)| {
            panel.read(cx).output.as_ref().is_some_and(|output| {
                output.status == RunStatus::Running && !output.lines.is_empty()
            })
        })
    }

    pub(crate) fn perf_run_stopped(&self, cx: &Context<Self>) -> bool {
        self.run.as_ref().is_some_and(|(panel, _)| {
            let panel = panel.read(cx);
            panel.session.is_none()
                && panel
                    .output
                    .as_ref()
                    .is_some_and(|output| output.status == RunStatus::Stopped)
        })
    }

    pub(super) fn refresh_test_gutter(&self, path: &Path, cx: &mut Context<Self>) {
        // The index and reload finish independently. Clear existing markers while
        // either is pending and let the last completion publish the new rows.
        let facts = self
            .file_facts(path)
            .filter(|_| !self.reloading.contains_key(path));
        let Some(owner) = self.editors.get(path) else {
            return;
        };
        let buffer = owner.read(cx).buffer();
        if buffer.is_modified() {
            return;
        }
        let source = buffer.rope().clone();
        drop(buffer);
        let mut lines = BTreeMap::new();
        for test in facts.iter().flat_map(|facts| &facts.tests) {
            let byte = test.range.start as usize;
            if byte >= source.len_bytes() || source.get_byte_slice(byte..byte).is_none() {
                continue;
            }
            let line = source.byte_to_line(byte);
            lines
                .entry(line)
                .and_modify(|name| *name = None)
                .or_insert_with(|| {
                    let name = if test.name.trim().is_empty() {
                        format!("Test at line {}", line + 1)
                    } else {
                        test.name.clone()
                    };
                    Some(SharedString::from(name))
                });
        }
        let lines = Arc::new(
            lines
                .into_iter()
                .filter_map(|(line, name)| Some((line, name?)))
                .collect(),
        );
        for editor in std::iter::once(owner).chain(
            self.pane_editors
                .values()
                .filter_map(|editors| editors.get(path))
                .filter(|editor| *editor != owner),
        ) {
            editor.update(cx, |editor, cx| {
                editor.set_test_lines(source.clone(), Arc::clone(&lines), cx)
            });
        }
    }

    pub(super) fn run_current_test(
        &mut self,
        _: &RunCurrentTest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.tabs().active_path().map(Path::to_path_buf) else {
            return;
        };
        let Some((line, name)) = self
            .editor()
            .and_then(|editor| editor.read(cx).test_at_caret())
        else {
            return;
        };
        self.run_test_at(&path, line, name, window, cx);
    }

    pub(super) fn run_test_at(
        &mut self,
        path: &Path,
        line: usize,
        name: SharedString,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.tree.as_ref().map(|tree| tree.root()) else {
            return;
        };
        let Ok(file) = path.strip_prefix(root) else {
            return;
        };
        self.start_run(
            Configuration {
                name: name.to_string(),
                cwd: PathBuf::new(),
                target: storm_run::Target::Vitest {
                    file: file.to_path_buf(),
                    line: line + 1,
                },
                arguments: vec![],
            },
            window,
            cx,
        );
    }

    fn run_panel(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<Entity<RunPanel>> {
        if let Some((panel, _)) = &self.run {
            return Some(panel.clone());
        }
        let root = self.tree.as_ref()?.root().to_path_buf();
        let panel = cx.new(|_| RunPanel::new(root));
        let events: Subscription =
            cx.subscribe(&panel, |view, _, location: &SourceLocation, cx| {
                view.open_file_at(
                    location.path.clone(),
                    Some(Point::new(location.line, location.column)),
                    cx,
                );
            });
        self.dock(window, cx)
            .update(cx, |dock, _| dock.add_panel("run", panel.clone()));
        self.run = Some((panel.clone(), events));
        Some(panel)
    }

    pub(super) fn choose_run(
        &mut self,
        _: &ChooseRun,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tree.is_some() {
            self.open_search(SearchMode::Run, window, cx);
        }
    }

    pub(super) fn toggle_run(
        &mut self,
        _: &ToggleRun,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.run_panel(window, cx).is_some() {
            self.dock(window, cx).update(cx, |dock, cx| {
                if dock.state().panel(Slot::Bottom) == Some("run") {
                    dock.close(Slot::Bottom, cx);
                } else {
                    dock.open(Slot::Bottom, "run", cx);
                }
            });
            cx.notify();
        }
    }

    pub(super) fn start_run(
        &mut self,
        configuration: Configuration,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(panel) = self.run_panel(window, cx) {
            self.dock(window, cx)
                .update(cx, |dock, cx| dock.open(Slot::Bottom, "run", cx));
            panel.update(cx, |panel, cx| panel.start(configuration, cx));
            cx.notify();
        }
    }

    pub(super) fn stop_run(&mut self, _: &StopRun, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((panel, _)) = &self.run {
            panel.update(cx, RunPanel::stop);
        }
    }

    pub(super) fn rerun(&mut self, _: &Rerun, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = self.run.as_ref().map(|(panel, _)| panel.clone()) {
            self.dock(window, cx)
                .update(cx, |dock, cx| dock.open(Slot::Bottom, "run", cx));
            panel.update(cx, RunPanel::rerun);
            cx.notify();
        } else {
            self.choose_run(&ChooseRun, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        os::unix::fs::PermissionsExt as _,
        thread,
        time::{Duration, Instant},
    };

    use gpui_kit::{TestAppContext, VisualTestContext};

    use super::*;

    pub(super) mod click;
    mod discovery;
    mod templates;

    fn isolated(directory: &Path) -> RunTools {
        RunTools {
            path: Some(directory.as_os_str().to_owned()),
            node: None,
            fallback: Vec::new(),
        }
    }

    #[gpui_kit::test]
    async fn busy_git_and_run_leave_editor_responsive_and_release_project_resources(
        cx: &mut TestAppContext,
    ) {
        use crate::{AppWatcher, WatchRequest, git_panel::ToggleGit};
        use storm_workspace::{ChangeKind, FileChange};

        cx.executor().allow_parking();
        let fixture = crate::tests::temp_project("busy-git-and-run");
        let root = fixture.canonicalize().unwrap();
        let path = root.join("main.js");
        let source = "// source line\n".repeat(1_000);
        fs::write(&path, &source).unwrap();
        fs::write(root.join("change.ts"), "before\n").unwrap();
        for arguments in [
            &["init", "-q"][..],
            &["add", "--", "main.js", "change.ts"],
            &[
                "-c",
                "user.name=OpenStorm Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-qm",
                "initial",
            ],
        ] {
            let output = std::process::Command::new("git")
                .args([
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(arguments)
                .current_dir(&root)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .output()
                .unwrap();
            assert!(output.status.success(), "{:?}", output.stderr);
        }
        fs::write(root.join("change.ts"), "after\n").unwrap();
        let tools = root.join("tools");
        fs::create_dir(&tools).unwrap();
        let executable = tools.join("node");
        fs::write(
            &executable,
            r#"#!/bin/sh
i=0
while [ "$i" -lt 2300 ]; do
  printf 'line %s\n' "$i"
  i=$((i + 1))
done
printf '%5000s\n' x
printf 'waiting\n'
while [ ! -e release ]; do /bin/sleep 0.02; done
printf 'survived\n' >escaped
"#,
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let (sender, registrations) = std::sync::mpsc::channel();
        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(AppWatcher(sender));
        });
        let project = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let project = project.await.unwrap();
        let mut visual = VisualTestContext::from_window(project.into(), cx);
        let panel = project
            .update(&mut visual, |view, window, cx| {
                window.activate_window();
                view.open_file(path.clone(), cx);
                view.toggle_git(&ToggleGit, window, cx);
                let panel = view.run_panel(window, cx).unwrap();
                panel.update(cx, |panel, _| panel.tools = isolated(&tools));
                view.start_run(
                    Configuration {
                        name: "Verbose fixture".into(),
                        cwd: PathBuf::new(),
                        target: storm_run::Target::Node {
                            file: "main.js".into(),
                        },
                        arguments: Vec::new(),
                    },
                    window,
                    cx,
                );
                panel.downgrade()
            })
            .unwrap();

        let other = project
            .update(&mut visual, |_, _, cx| crate::open(None, cx))
            .unwrap();
        visual.run_until_parked();
        let other = other.await.unwrap();
        let mut events = Vec::new();
        for index in 0..128 {
            let path = root.join(format!("burst-{index}.js"));
            fs::write(&path, "// external change\n").unwrap();
            events.push(FileChange {
                path,
                kind: ChangeKind::Created,
            });
        }
        project
            .update(&mut visual, |view, _, cx| view.apply_changes(&events, cx))
            .unwrap();
        other
            .update(&mut visual, |_, window, _| window.activate_window())
            .unwrap();
        project
            .update(&mut visual, |_, window, _| window.activate_window())
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            visual.run_until_parked();
            let edited = project
                .update(&mut visual, |view, window, cx| {
                    let Some(editor) = view.editor().cloned() else {
                        return false;
                    };
                    view.focus_active(window, cx);
                    editor.update(cx, |editor, cx| {
                        editor.scroll_by(180., cx);
                        assert!(editor.scroll_top() > 0.);
                    });
                    true
                })
                .unwrap();
            if edited {
                break;
            }
            assert!(Instant::now() < deadline, "editor did not open");
            thread::sleep(Duration::from_millis(5));
        }
        visual.simulate_keystrokes("x");
        visual.executor().advance_clock(Duration::from_millis(300));

        let panel_entity = panel.upgrade().unwrap();
        loop {
            visual.run_until_parked();
            let ready = panel_entity.read_with(&visual, |panel, _| {
                panel.output.as_ref().is_some_and(|output| {
                    output
                        .lines
                        .back()
                        .is_some_and(|line| line.as_ref() == "waiting")
                })
            });
            let refreshed = project
                .update(&mut visual, |view, _, _| {
                    view.git.path_style(&events[127].path).is_some()
                })
                .unwrap();
            if ready && refreshed {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "busy tool windows did not refresh"
            );
            thread::sleep(Duration::from_millis(5));
        }
        project
            .update(&mut visual, |view, _, cx| {
                assert!(view.perf_compare_worktree(Path::new("change.ts"), cx));
            })
            .unwrap();
        loop {
            visual.run_until_parked();
            if project
                .update(&mut visual, |view, _, cx| {
                    view.perf_worktree_diff_ready(cx, "after")
                })
                .unwrap()
            {
                break;
            }
            assert!(Instant::now() < deadline, "tracked diff did not load");
            thread::sleep(Duration::from_millis(5));
        }
        panel_entity.read_with(&visual, |panel, _| {
            let output = panel.output.as_ref().unwrap();
            assert_eq!(output.status, RunStatus::Running);
            assert_eq!(output.lines.len(), 2_000);
            assert_eq!(output.lines[0].as_ref(), "line 302");
            assert_eq!(output.lines[1_998].chars().count(), 4_097);
        });
        drop(panel_entity);
        project
            .update(&mut visual, |view, window, cx| {
                let editor = view.editor().unwrap().read(cx);
                assert_eq!(editor.buffer().rope().char(0), 'x');
                window.remove_window();
            })
            .unwrap();
        visual.run_until_parked();
        assert!(panel.upgrade().is_none());
        let requests: Vec<_> = registrations.try_iter().collect();
        let added = requests
            .iter()
            .any(|request| matches!(request, WatchRequest::Add(path, true) if path == &root));
        let removed = requests
            .iter()
            .any(|request| matches!(request, WatchRequest::Remove(path, true) if path == &root));
        assert!(added && removed, "project watch leaked or never started");
        thread::sleep(Duration::from_millis(100));
        fs::write(root.join("release"), "").unwrap();
        thread::sleep(Duration::from_millis(100));
        assert!(!root.join("escaped").exists());
        fs::remove_dir_all(fixture).unwrap();
    }

    #[gpui_kit::test]
    async fn delayed_test_gutter_runs_only_the_clicked_file_and_line(cx: &mut TestAppContext) {
        run_queued_test(cx, false).await;
    }

    #[gpui_kit::test]
    async fn reflow_keeps_the_clicked_test_in_its_original_file(cx: &mut TestAppContext) {
        run_queued_test(cx, true).await;
    }

    async fn run_queued_test(cx: &mut TestAppContext, wrap: bool) {
        use gpui_kit::{Keystroke, Modifiers, MouseDownEvent, PlatformInput, point};

        use crate::{NextSplitter, SplitVertically};

        cx.executor().allow_parking();
        let project = if wrap {
            "wrapped-vitest"
        } else {
            "pending-vitest"
        };
        let root = crate::tests::temp_project(project);
        let first = root.join("a.test.ts");
        let second = root.join("b.test.ts");
        let source = "// 0123456789\ntest('first', () => {});\ntest('last', () => {});";
        fs::write(&first, source).unwrap();
        fs::write(&second, "test('other', () => {});").unwrap();
        cx.update(crate::init);
        let task = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        window
            .update(cx, |view, _, cx| view.open_file(first.clone(), cx))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        let (left, panel) = loop {
            cx.run_until_parked();
            if let Some(ready) = window
                .update(cx, |view, window, cx| {
                    let left = view.editor()?.clone();
                    let offset = source.find("test").unwrap();
                    left.update(cx, |editor, cx| editor.select_to(offset, false, cx));
                    let marker = left.read(cx).test_at_caret()?;
                    assert_eq!(marker, (1, "first".into()));
                    let panel = view.run_panel(window, cx)?;
                    panel.update(cx, |panel, _| {
                        panel.tools = isolated(&root.join("tools"));
                    });
                    Some((left, panel))
                })
                .unwrap()
            {
                break ready;
            }
            assert!(Instant::now() < deadline, "test marker did not load");
            thread::sleep(Duration::from_millis(10));
        };
        cx.run_until_parked();
        let origin = visual.debug_bounds("pane-editor").unwrap().origin;
        visual.dispatch_action(SplitVertically);
        window
            .update(cx, |view, _, cx| view.open_file(second.clone(), cx))
            .unwrap();
        cx.run_until_parked();
        visual.dispatch_action(NextSplitter);
        let position = left.update(cx, |editor, cx| {
            editor.select_to(0, false, cx);
            let layout = editor.layout();
            origin + point(px(layout.gutter_width() + 1.), px(layout.line_y(1) + 2.))
        });
        visual.simulate_mouse_move(position, None, Modifiers::default());
        left.update(cx, |editor, cx| {
            if wrap {
                editor.set_soft_wrap(true, cx);
                assert!(!editor.layout_ready());
            } else {
                editor.delay_next_row(10);
            }
        });
        cx.dispatch_keystroke(window.into(), Keystroke::parse("down").unwrap());
        visual.update(|window, cx| {
            let click = MouseDownEvent {
                button: MouseButton::Left,
                position,
                click_count: 1,
                ..Default::default()
            };
            window.dispatch_event(PlatformInput::MouseDown(click), cx);
        });
        cx.dispatch_keystroke(window.into(), Keystroke::parse("cmd-down").unwrap());
        window
            .update(cx, |view, window, cx| {
                view.next_splitter(&NextSplitter, window, cx);
                assert_eq!(view.tabs().active_path(), Some(second.as_path()));
                assert!(!left.read(cx).focus_handle().is_focused(window));
                assert_eq!(left.read(cx).caret(), 0);
                assert_eq!(panel.read(cx).launches, 0);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                assert_eq!(view.tabs().active_path(), Some(second.as_path()));
                assert_eq!(left.read(cx).caret(), source.len());
                let panel = panel.read(cx);
                assert_eq!(panel.launches, 1);
                let run = panel.configuration.as_ref().unwrap();
                assert_eq!(run.name, "first");
                assert_eq!(
                    run.target,
                    storm_run::Target::Vitest {
                        file: "a.test.ts".into(),
                        line: 2,
                    }
                );
            })
            .unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn vitest_gutter_runs_the_selected_suite_in_the_run_panel(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let project = crate::tests::temp_project("vitest-gutter");
        let root = project.canonicalize().unwrap();
        let path = root.join("selected.test.ts");
        let source = "import { describe, test } from 'vitest';\ndescribe('selected suite', () => {\n  test('same', () => {});\n});\n";
        fs::write(&path, source).unwrap();
        fs::write(root.join("other.test.ts"), "test('same', () => {});\n").unwrap();
        let runner = root.join("node_modules/vitest");
        fs::create_dir_all(&runner).unwrap();
        fs::write(runner.join("package.json"), r#"{"version":"4.2.0"}"#).unwrap();
        fs::write(runner.join("vitest.mjs"), "").unwrap();
        let tools = root.join("tools");
        fs::create_dir(&tools).unwrap();
        let node = tools.join("node");
        fs::write(&node, "#!/bin/sh\nprintf '%s\\n' \"$2\" \"$3\"\n").unwrap();
        fs::set_permissions(node, fs::Permissions::from_mode(0o700)).unwrap();

        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        window
            .update(&mut cx, |view, _, cx| view.open_file(path.clone(), cx))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        let panel = loop {
            cx.run_until_parked();
            if let Some(panel) = window
                .update(&mut cx, |view, window, cx| {
                    let editor = view.editor()?;
                    let offset = source.find("describe('selected").unwrap();
                    editor.update(cx, |editor, cx| editor.select_to(offset, false, cx));
                    let (line, name) = editor.read(cx).test_at_caret()?;
                    assert_eq!((line, name.as_ref()), (1, "selected suite"));
                    let panel = view.run_panel(window, cx)?;
                    panel.update(cx, |panel, _| panel.tools = isolated(&tools));
                    Some(panel)
                })
                .unwrap()
            {
                break panel;
            }
            assert!(Instant::now() < deadline, "Vitest gutter did not load");
            thread::sleep(Duration::from_millis(10));
        };
        cx.dispatch_action(RunCurrentTest);
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            cx.run_until_parked();
            if panel.read_with(&cx, |panel, _| {
                panel
                    .output
                    .as_ref()
                    .is_some_and(|output| matches!(output.status, RunStatus::Exited(Some(0))))
            }) {
                break;
            }
            assert!(Instant::now() < deadline, "Vitest did not exit");
            thread::sleep(Duration::from_millis(10));
        }
        panel.read_with(&cx, |panel, _| {
            let output = panel.output.as_ref().unwrap();
            assert_eq!(output.lines[0].as_ref(), "run");
            assert_eq!(output.lines[1].as_ref(), format!("{}:2", path.display()));
        });
        fs::remove_dir_all(project).unwrap();
    }

    #[gpui_kit::test]
    async fn run_panels_resolve_literal_argv_stop_child_work_and_stay_per_project(
        cx: &mut TestAppContext,
    ) {
        // The real process worker wakes the UI when its output or status changes.
        cx.executor().allow_parking();
        let fixture = crate::tests::temp_project("run-panels");
        let fixture_path = fixture.canonicalize().unwrap();
        let executable = fixture_path.join("node");
        fs::write(
            &executable,
            r#"#!/bin/sh
printf '%s\n' "$PWD" "$2"
printf 'problem\n' >&2
if [ "$2" = long ]; then
  (while [ ! -e release ]; do /bin/sleep 0.02; done; printf 'survived\n' >escaped) &
fi
printf 'main.js:2:1\n'
if [ "$2" = long ]; then
  wait
fi
exit 7
"#,
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let first = fixture_path.join("first");
        let second = fixture_path.join("second");
        for root in [&first, &second] {
            fs::create_dir(root).unwrap();
            fs::write(root.join("main.js"), "first\nsecond\n").unwrap();
        }
        cx.update(crate::init);
        let first_window = cx.update(|cx| crate::open(Some(first.clone()), cx));
        let second_window = cx.update(|cx| crate::open(Some(second.clone()), cx));
        cx.run_until_parked();
        let first_window = first_window.await.unwrap();
        let second_window = second_window.await.unwrap();
        let mut cx = VisualTestContext::from_window(first_window.into(), cx);
        let launch = |argument: &str| Configuration {
            name: "Fixture".into(),
            cwd: PathBuf::new(),
            target: storm_run::Target::Node {
                file: "main.js".into(),
            },
            arguments: vec![argument.into()],
        };
        let panel = first_window
            .update(&mut cx, |view, window, cx| {
                let panel = view.run_panel(window, cx).unwrap();
                panel.update(cx, |panel, _| panel.tools = isolated(&fixture_path));
                view.start_run(launch("long"), window, cx);
                panel
            })
            .unwrap();
        let other = second_window
            .update(&mut cx, |view, window, cx| {
                let panel = view.run_panel(window, cx).unwrap();
                panel.update(cx, |panel, _| panel.tools = isolated(&fixture_path));
                view.start_run(launch("a b; $HOME"), window, cx);
                panel
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            cx.run_until_parked();
            let ready = panel.read_with(&cx, |panel, _| {
                panel
                    .output
                    .as_ref()
                    .is_some_and(|output| output.lines.len() == 4)
            });
            let exited = other.read_with(&cx, |panel, _| {
                panel
                    .output
                    .as_ref()
                    .is_some_and(|output| output.status == RunStatus::Exited(Some(7)))
            });
            if ready && exited {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "run fixtures did not report their output"
            );
            thread::sleep(Duration::from_millis(5));
        }
        other.read_with(&cx, |panel, _| {
            let output = panel.output.as_ref().unwrap();
            let lines: Vec<_> = output.lines.iter().map(AsRef::as_ref).collect();
            assert_eq!(
                lines,
                [
                    second.to_str().unwrap(),
                    "a b; $HOME",
                    "problem",
                    "main.js:2:1"
                ]
            );
        });
        panel.update(&mut cx, RunPanel::stop);
        let navigation = "main.js:2:1".into();
        panel.update(&mut cx, |panel, cx| {
            panel.open_location(panel.row_target(navigation), cx);
        });
        loop {
            cx.run_until_parked();
            let status = panel.read_with(&cx, |panel, _| {
                panel.output.as_ref().map(|output| output.status.clone())
            });
            let caret = first_window
                .update(&mut cx, |view, _, cx| {
                    view.editor().map(|editor| editor.read(cx).caret())
                })
                .unwrap();
            if status == Some(RunStatus::Stopped) && caret == Some("first\n".len()) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "run status: {status:?}, caret: {caret:?}"
            );
            thread::sleep(Duration::from_millis(5));
        }
        fs::write(first.join("release"), "").unwrap();
        thread::sleep(Duration::from_millis(200));
        assert!(!first.join("escaped").exists());
        fs::remove_dir_all(fixture).unwrap();
    }
}
