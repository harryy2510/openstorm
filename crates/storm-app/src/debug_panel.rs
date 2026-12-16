use std::{
    collections::BTreeSet,
    env, io,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, KeyBinding,
    MouseButton, ParentElement as _, Render, ScrollStrategy, Styled as _, Subscription, Task,
    UniformListScrollHandle, Window, actions, div, px, uniform_list,
};
use storm_debug::{
    Breakpoints, DebugCommand, DebugLaunch, DebugSession, DebugState, DebugStatus, MAX_BREAKPOINTS,
    MAX_SOURCES, MAX_WATCHES, SourceFrame,
};
use storm_editor::{Editor, actions::ToggleBreakpoint};
use storm_lsp::lsp_types::{Position, PositionEncodingKind};
use storm_ui::{Slot, Theme};

use crate::{EditorLocation, MainWindow, SearchMode};

pub(crate) mod packaged;

actions!(
    openstorm,
    [
        DebugCurrentFile,
        DebugChrome,
        ShowDebugger,
        DebugContinue,
        DebugStepOver,
        DebugStepInto,
        DebugStepOut,
        StopDebugging,
        AddDebugWatch
    ]
);

pub(super) fn key_bindings() -> Vec<KeyBinding> {
    let context = Some("Editor && !EditorPrompt");
    vec![
        KeyBinding::new("ctrl-d", DebugCurrentFile, context),
        KeyBinding::new("cmd-5", ShowDebugger, Some(MainWindow::KEY_CONTEXT)),
        KeyBinding::new("cmd-f8", ToggleBreakpoint, context),
        KeyBinding::new("f9", DebugContinue, context),
        KeyBinding::new("f8", DebugStepOver, context),
        KeyBinding::new("f7", DebugStepInto, context),
        KeyBinding::new("shift-f8", DebugStepOut, context),
    ]
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DebugText {
    ChromeUrl,
    Watch,
}

impl DebugText {
    pub(super) fn placeholder(self) -> &'static str {
        match self {
            Self::ChromeUrl => "Enter the URL to open in Chrome",
            Self::Watch => "Enter a watch expression",
        }
    }
}

#[derive(Default)]
pub(super) struct ProjectDebug {
    panel: Option<(Entity<DebugPanel>, Subscription)>,
    breakpoints: Breakpoints,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Variables,
    Watches,
    Stack,
    Console,
}

struct DebugPanel {
    session: Option<DebugSession>,
    state: DebugState,
    watches: Vec<String>,
    error: Option<String>,
    pending_breakpoints: Option<Breakpoints>,
    task: Option<Task<()>>,
    stopping: bool,
    navigated: u64,
    tab: Tab,
    scroll: UniformListScrollHandle,
}

impl gpui_kit::EventEmitter<SourceFrame> for DebugPanel {}

impl DebugPanel {
    fn new() -> Self {
        Self {
            session: None,
            state: DebugState {
                status: DebugStatus::Stopped,
                ..DebugState::default()
            },
            watches: Vec::new(),
            error: None,
            pending_breakpoints: None,
            task: None,
            stopping: false,
            navigated: 0,
            tab: Tab::Variables,
            scroll: UniformListScrollHandle::new(),
        }
    }

    fn start(
        &mut self,
        root: PathBuf,
        launch: DebugLaunch,
        breakpoints: Breakpoints,
        cx: &mut Context<Self>,
    ) {
        if self.task.is_some() {
            self.show_error(
                "Stop the current debug session before starting another.",
                cx,
            );
            return;
        }
        self.state = DebugState::default();
        self.error = None;
        self.pending_breakpoints = None;
        self.navigated = 0;
        self.set_tab(Tab::Console, cx);
        let prepare = cx.background_executor().spawn(async move {
            let (node, adapter) = debugger_executables()?;
            let root = root.canonicalize()?;
            let launch = match launch {
                DebugLaunch::Node { program, arguments } => DebugLaunch::Node {
                    program: program.canonicalize()?,
                    arguments,
                },
                chrome => chrome,
            };
            DebugSession::start(node, adapter, root, launch, breakpoints)
        });
        self.task = Some(cx.spawn(async move |entity, cx| {
            let session = match prepare.await {
                Ok(session) => session,
                Err(error) => {
                    let _ = entity.update(cx, |panel, cx| {
                        panel.state.status = DebugStatus::Failed(error.to_string());
                        panel.task = None;
                        cx.notify();
                    });
                    return;
                }
            };
            let events = session.notifications();
            if entity
                .update(cx, |panel, cx| {
                    panel.session = Some(session);
                    if let Some(breakpoints) = panel.pending_breakpoints.take() {
                        panel.send(DebugCommand::SetBreakpoints(breakpoints), cx);
                    }
                    panel.send(DebugCommand::Watch(panel.watches.clone()), cx);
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
        let Some(state) = self
            .session
            .as_ref()
            .and_then(|session| session.changes_since(Some(self.state.revision)))
        else {
            return;
        };
        let console_grew = state
            .console
            .back()
            .zip(self.state.console.back())
            .is_none_or(|(new, old)| !Arc::ptr_eq(new, old));
        if self.tab == Tab::Console && console_grew && !state.console.is_empty() {
            self.scroll
                .scroll_to_item(state.console.len() - 1, ScrollStrategy::Bottom);
        }
        if self.navigated != state.pause_revision
            && let Some(frame) = state.frames.first()
        {
            self.navigated = state.pause_revision;
            self.set_tab(Tab::Variables, cx);
            cx.emit(frame.clone());
        }
        if matches!(state.status, DebugStatus::Stopped | DebugStatus::Failed(_)) {
            self.session = None;
            self.stopping = false;
            self.task = None;
        }
        self.state = state;
        cx.notify();
    }

    fn send(&mut self, command: DebugCommand, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            self.error = session.send(command).err().map(|error| error.to_string());
            cx.notify();
        } else if self.task.is_some()
            && let DebugCommand::SetBreakpoints(breakpoints) = command
        {
            self.pending_breakpoints = Some(breakpoints);
        }
    }

    fn step(&mut self, command: DebugCommand, cx: &mut Context<Self>) {
        if self.state.status == DebugStatus::Paused && !self.stopping {
            self.send(command, cx);
        }
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            session.stop();
            self.stopping = true;
        } else if self.task.take().is_some() {
            self.state.status = DebugStatus::Stopped;
        }
        self.error = None;
        cx.notify();
    }

    fn show_error(&mut self, error: impl Into<String>, cx: &mut Context<Self>) {
        self.error = Some(error.into());
        cx.notify();
    }

    fn add_watch(&mut self, expression: String, cx: &mut Context<Self>) {
        if self.watches.contains(&expression) {
            self.set_tab(Tab::Watches, cx);
            return;
        }
        if self.watches.len() >= MAX_WATCHES || expression.len() > 1024 {
            self.show_error(
                "Keep watches within 16 expressions of 1,024 bytes each.",
                cx,
            );
            return;
        }
        self.watches.push(expression);
        self.send(DebugCommand::Watch(self.watches.clone()), cx);
        self.set_tab(Tab::Watches, cx);
    }

    fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn row_count(&self) -> usize {
        match self.tab {
            Tab::Variables => self.state.variables.len(),
            Tab::Watches => self.watches.len(),
            Tab::Stack => self.state.frames.len(),
            Tab::Console => self.state.console.len(),
        }
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> Option<gpui_kit::Div> {
        let row = div()
            .h(px(20.))
            .px_3()
            .whitespace_nowrap()
            .overflow_hidden();
        let row = match self.tab {
            Tab::Variables => {
                let value = self.state.variables.get(index)?;
                row.child(format!("{} = {}", value.name, value.value))
            }
            Tab::Watches => {
                let expression = self.watches.get(index)?.clone();
                let value = self
                    .state
                    .watches
                    .iter()
                    .find(|value| value.name == expression);
                row.flex()
                    .gap_2()
                    .items_center()
                    .child(div().cursor_pointer().child("×").on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |panel, _, _, cx| {
                            if index < panel.watches.len() {
                                panel.watches.remove(index);
                                panel.send(DebugCommand::Watch(panel.watches.clone()), cx);
                                cx.notify();
                            }
                        }),
                    ))
                    .child(value.map_or_else(
                        || expression.clone(),
                        |value| format!("{} = {}", expression, value.value),
                    ))
            }
            Tab::Stack => {
                let frame = self.state.frames.get(index)?.clone();
                let label = frame.path().map_or_else(
                    || frame.name.clone(),
                    |path| format!("{} · {}:{}", frame.name, path.display(), frame.line),
                );
                row.child(label).cursor_pointer().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_, _, _, cx| cx.emit(frame.clone())),
                )
            }
            Tab::Console => row.child(self.state.console.get(index)?.to_string()),
        };
        Some(row)
    }
}

impl Render for DebugPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::effective(window.appearance(), cx).colors();
        let status = if self.stopping {
            "Stopping…"
        } else {
            match &self.state.status {
                DebugStatus::Starting => "Starting…",
                DebugStatus::Running => "Running",
                DebugStatus::Paused => "Paused",
                DebugStatus::Stopped => "Stopped",
                DebugStatus::Failed(error) => error,
            }
        };
        let button = |label: &'static str| {
            div()
                .px_2()
                .h_full()
                .flex()
                .items_center()
                .cursor_pointer()
                .child(label)
        };
        let paused = self.state.status == DebugStatus::Paused && !self.stopping;
        let controls = [
            ("Continue", DebugCommand::Resume),
            ("Step Over", DebugCommand::StepOver),
            ("Step Into", DebugCommand::StepInto),
            ("Step Out", DebugCommand::StepOut),
        ]
        .into_iter()
        .map(|(label, command)| {
            if paused {
                button(label).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |panel, _, _, cx| panel.step(command.clone(), cx)),
                )
            } else {
                button(label).text_color(colors.muted)
            }
        })
        .collect::<Vec<_>>();
        let tabs = [
            (Tab::Variables, "Variables"),
            (Tab::Watches, "Watches"),
            (Tab::Stack, "Call Stack"),
            (Tab::Console, "Console"),
        ]
        .into_iter()
        .map(|(tab, name)| {
            let item = button(name).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |panel, _, _, cx| panel.set_tab(tab, cx)),
            );
            if tab == self.tab {
                item.bg(colors.selection)
            } else {
                item
            }
        })
        .collect::<Vec<_>>();
        let rows = uniform_list(
            "debug-rows",
            self.row_count(),
            cx.processor(|panel, range: Range<usize>, _, cx| {
                range.filter_map(|index| panel.row(index, cx)).collect()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h_0()
        .w_full();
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
                    .children(controls)
                    .child(button("Stop").on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|panel, _, _, cx| panel.stop(cx)),
                    ))
                    .child(
                        div()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(self.error.as_deref().unwrap_or(status).to_owned()),
                    ),
            )
            .child(
                div()
                    .h(px(24.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .children(tabs)
                    .children((self.tab == Tab::Watches).then(|| {
                        button("Add Watch…").on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.dispatch_action(Box::new(AddDebugWatch), cx);
                        })
                    })),
            )
            .child(rows)
    }
}

fn debugger_executables() -> io::Result<(PathBuf, PathBuf)> {
    let node = env::var_os("OPENSTORM_NODE")
        .map(PathBuf::from)
        .or_else(|| {
            let search_path = env::var_os("PATH").unwrap_or_default();
            storm_run::path_executable("node", &search_path)
        });
    #[cfg(target_os = "macos")]
    let node = node.or_else(|| {
        storm_run::path_executable(
            "node",
            std::ffi::OsStr::new("/opt/homebrew/bin:/usr/local/bin"),
        )
    });
    let node = node.ok_or_else(|| io::Error::other("Install Node.js or set OPENSTORM_NODE."))?;
    let adapter = env::var_os("OPENSTORM_JS_DEBUG").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let adapter = adapter.or_else(|| {
        Some(
            env::current_exe()
                .ok()?
                .parent()?
                .parent()?
                .join("Resources/js-debug/src/flatSessionLauncher.js"),
        )
    });
    let adapter = adapter.filter(|path| path.is_file()).ok_or_else(|| {
        io::Error::other("Set OPENSTORM_JS_DEBUG to the js-debug flatSessionLauncher.js file.")
    })?;
    // Version-manager shims select Node from their executable name.
    Ok((node, adapter.canonicalize()?))
}

impl MainWindow {
    fn debug_root(&self) -> Option<PathBuf> {
        self.tree
            .as_ref()
            .map(|tree| tree.root().to_path_buf())
            .or_else(|| self.tabs().active_path()?.parent().map(Path::to_path_buf))
    }

    fn debugger(&mut self, window: &Window, cx: &mut Context<Self>) -> Entity<DebugPanel> {
        if let Some((panel, _)) = &self.debug.panel {
            return panel.clone();
        }
        let panel = cx.new(|_| DebugPanel::new());
        let events = cx.subscribe(&panel, |view, _, frame: &SourceFrame, cx| {
            if let Some(path) = frame.path().filter(|path| path.is_absolute())
                && let Some(line) = frame.line.checked_sub(1)
            {
                let position = Position::new(line, frame.column.saturating_sub(1));
                view.open_file_at_location(
                    path.to_path_buf(),
                    Some(EditorLocation::Protocol(
                        position,
                        PositionEncodingKind::UTF16,
                    )),
                    cx,
                );
            }
        });
        self.dock(window, cx)
            .update(cx, |dock, _| dock.add_panel("debug", panel.clone()));
        self.debug.panel = Some((panel.clone(), events));
        panel
    }

    fn show_debug_panel(&mut self, window: &Window, cx: &mut Context<Self>) -> Entity<DebugPanel> {
        let panel = self.debugger(window, cx);
        self.dock(window, cx)
            .update(cx, |dock, cx| dock.open(Slot::Bottom, "debug", cx));
        cx.notify();
        panel
    }

    pub(super) fn show_debugger(
        &mut self,
        _: &ShowDebugger,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.debug_root().is_some() {
            self.show_debug_panel(window, cx);
        }
    }

    pub(super) fn debug_current_file(
        &mut self,
        _: &DebugCurrentFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.tabs().active_path().map(Path::to_path_buf) else {
            return;
        };
        let Some(root) = self.debug_root() else {
            return;
        };
        let panel = self.show_debug_panel(window, cx);
        if !path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                matches!(
                    extension.to_ascii_lowercase().as_str(),
                    "js" | "mjs" | "cjs" | "ts" | "mts" | "cts"
                )
            })
        {
            panel.update(cx, |panel, cx| {
                panel.show_error(
                    "Open a JavaScript or TypeScript file that Node.js can run.",
                    cx,
                )
            });
            return;
        }
        if self
            .editor()
            .is_some_and(|editor| editor.read(cx).buffer().is_modified())
        {
            panel.update(cx, |panel, cx| {
                panel.show_error("Save the current file before debugging.", cx)
            });
            return;
        }
        let launch = DebugLaunch::Node {
            program: path,
            arguments: Vec::new(),
        };
        panel.update(cx, |panel, cx| {
            panel.start(root, launch, self.debug.breakpoints.clone(), cx)
        });
    }

    pub(super) fn debug_chrome(
        &mut self,
        _: &DebugChrome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.debug_root().is_some() {
            self.open_search(SearchMode::DebugText(DebugText::ChromeUrl), window, cx);
        }
    }

    pub(super) fn add_debug_watch(
        &mut self,
        _: &AddDebugWatch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.debug_root().is_some() {
            self.open_search(SearchMode::DebugText(DebugText::Watch), window, cx);
        }
    }

    pub(super) fn confirm_debug_text(
        &mut self,
        kind: DebugText,
        text: String,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.debug_root() else {
            return;
        };
        let panel = self.show_debug_panel(window, cx);
        panel.update(cx, |panel, cx| match kind {
            DebugText::Watch => panel.add_watch(text, cx),
            DebugText::ChromeUrl => {
                let url = url::Url::parse(&text).ok().filter(|url| {
                    matches!(url.scheme(), "http" | "https")
                        && url.has_host()
                        && url.username().is_empty()
                        && url.password().is_none()
                });
                if let Some(url) = url {
                    let launch = DebugLaunch::Chrome {
                        url: url.into(),
                        executable: env::var_os("OPENSTORM_CHROME").map(PathBuf::from),
                        arguments: Vec::new(),
                    };
                    panel.start(root, launch, self.debug.breakpoints.clone(), cx);
                } else {
                    panel.show_error("Enter an HTTP or HTTPS URL.", cx);
                }
            }
        });
    }

    pub(super) fn toggle_breakpoint(
        &mut self,
        _: &ToggleBreakpoint,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.editor().map(|editor| editor.read(cx)) else {
            return;
        };
        if !editor.supports_breakpoints() {
            return;
        }
        let Some(path) = editor.path().map(Path::to_path_buf) else {
            return;
        };
        let Ok(line) = u32::try_from(editor.buffer().offset_to_point(editor.caret()).line + 1)
        else {
            return;
        };
        self.toggle_line_at(path, line, cx);
    }

    pub(super) fn toggle_line_at(&mut self, path: PathBuf, line: u32, cx: &mut Context<Self>) {
        let breakpoints = &mut self.debug.breakpoints;
        if breakpoints
            .get_mut(&path)
            .is_some_and(|lines| lines.remove(&line))
        {
            if breakpoints.get(&path).is_some_and(BTreeSet::is_empty) {
                breakpoints.remove(&path);
            }
        } else if breakpoints.values().map(BTreeSet::len).sum::<usize>() < MAX_BREAKPOINTS
            && (breakpoints.len() < MAX_SOURCES || breakpoints.contains_key(&path))
        {
            breakpoints.entry(path.clone()).or_default().insert(line);
        } else {
            return;
        }
        self.debug_gutter(&path, cx);
        if let Some((panel, _)) = &self.debug.panel {
            let breakpoints = self.debug.breakpoints.clone();
            panel.update(cx, |panel, cx| {
                panel.send(DebugCommand::SetBreakpoints(breakpoints), cx);
            });
        }
    }

    pub(super) fn debug_gutter(&self, path: &Path, cx: &mut Context<Self>) {
        let Some(owner) = self.editors.get(path) else {
            return;
        };
        let lines = self.debug.breakpoints.get(path).cloned().map(Arc::new);
        for editor in std::iter::once(owner).chain(
            self.pane_editors
                .values()
                .filter_map(|editors| editors.get(path))
                .filter(|editor| *editor != owner),
        ) {
            editor.update(cx, |editor: &mut Editor, cx| {
                editor.set_breakpoints(lines.clone(), cx)
            });
        }
    }

    pub(super) fn stop_debugging(
        &mut self,
        _: &StopDebugging,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((panel, _)) = &self.debug.panel {
            panel.update(cx, DebugPanel::stop);
        }
    }

    pub(super) fn debug_step(&mut self, command: DebugCommand, cx: &mut Context<Self>) {
        if let Some((panel, _)) = &self.debug.panel {
            panel.update(cx, |panel, cx| panel.step(command, cx));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs, thread,
        time::{Duration, Instant},
    };

    use gpui_kit::{TestAppContext, VisualTestContext};

    use super::*;

    #[gpui_kit::test]
    async fn queued_breakpoint_survives_motion_and_a_pane_switch(cx: &mut TestAppContext) {
        queued_breakpoint(cx, false).await;
    }

    #[gpui_kit::test]
    async fn wrapped_breakpoint_survives_motion_and_a_pane_switch(cx: &mut TestAppContext) {
        queued_breakpoint(cx, true).await;
    }

    async fn queued_breakpoint(cx: &mut TestAppContext, wrap: bool) {
        use std::cell::Cell;
        use std::rc::Rc;

        use gpui_kit::{Keystroke, Modifiers, MouseDownEvent, PlatformInput, point};
        use storm_editor::BreakpointRequested;

        use crate::tests::{queue_delayed_replacement, temp_project};
        use crate::{NextSplitter, SplitVertically, init, open};

        let project = if wrap {
            "wrapped-breakpoint"
        } else {
            "pending-breakpoint"
        };
        let root = temp_project(project);
        let path = root.join("a.ts");
        std::fs::write(&path, "0123456789\nsecond\nthird").unwrap();
        cx.update(init);
        let task = cx.update(|cx| open(Some(path.clone()), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        let origin = visual.debug_bounds("pane-editor").unwrap().origin;
        cx.dispatch_action(window.into(), SplitVertically);
        cx.dispatch_action(window.into(), NextSplitter);
        let left = window
            .update(cx, |view, _, _| view.editor().unwrap().clone())
            .unwrap();
        let toggles = Rc::new(Cell::new(0));
        let count = toggles.clone();
        let _subscription = cx.update(|cx| {
            cx.subscribe(&left, move |_, event: &BreakpointRequested, _| {
                assert_eq!(event.0, 2);
                count.set(count.get() + 1);
            })
        });
        let y = left.read_with(cx, |editor, _| editor.layout().line_y(1) + 2.);
        let position = origin + point(px(8.), px(y));
        visual.simulate_mouse_move(position, None, Modifiers::default());
        if wrap {
            // Shift+Left excludes the newline at the start of the second row.
            for key in ["alt-z", "shift-down", "shift-left", "b"] {
                cx.dispatch_keystroke(window.into(), Keystroke::parse(key).unwrap());
            }
            assert!(!left.read_with(cx, |editor, _| editor.layout_ready()));
        } else {
            queue_delayed_replacement(window, cx);
        }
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
                assert_ne!(view.editor().unwrap(), &left);
                assert!(!left.read(cx).focus_handle().is_focused(window));
                assert!(!left.read(cx).buffer().is_modified());
                assert!(view.debug.breakpoints.is_empty());
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, window, cx| {
                let editor = left.read(cx);
                assert_eq!(editor.buffer().rope().to_string(), "b\nsecond\nthird");
                assert_eq!(editor.buffer().offset_to_point(editor.caret()).line, 2);
                assert!(!editor.focus_handle().is_focused(window));
                assert_eq!(toggles.get(), 1);
                assert_eq!(view.debug.breakpoints.len(), 1);
                assert_eq!(view.debug.breakpoints[&path], BTreeSet::from([2]));
            })
            .unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    #[ignore = "requires the pinned js-debug stdio bundle and a local Node debugger socket"]
    async fn js_debug_ui_launches_and_steps_at_a_gutter_breakpoint(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().canonicalize().unwrap().join("debug.cjs");
        fs::write(
            &path,
            "let answer = 40;\nanswer += 2;\nconsole.log(answer);\nsetInterval(() => {}, 1000);\n",
        )
        .unwrap();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(path.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.simulate_keystrokes("down cmd-f8");
        window
            .update(&mut cx, |view, _, _| {
                assert_eq!(view.debug.breakpoints[&path], BTreeSet::from([2]));
            })
            .unwrap();
        cx.dispatch_action(AddDebugWatch);
        cx.simulate_input("answer + 1");
        cx.simulate_keystrokes("enter");
        cx.simulate_keystrokes("ctrl-d");
        let panel = window
            .update(&mut cx, |view, _, _| {
                view.debug.panel.as_ref().unwrap().0.clone()
            })
            .unwrap();
        let wait = |cx: &mut VisualTestContext, predicate: &dyn Fn(&DebugState) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                cx.run_until_parked();
                if panel.read_with(cx, |panel, _| predicate(&panel.state)) {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "debug state: {:?}",
                    panel.read_with(cx, |panel, _| panel.state.clone())
                );
                thread::sleep(Duration::from_millis(10));
            }
        };
        wait(&mut cx, &|state| {
            state.frames.first().is_some_and(|frame| frame.line == 2)
                && state.watches.iter().any(|watch| watch.value == "41")
        });
        window
            .update(&mut cx, |view, _, cx| {
                let editor = view.editor().unwrap().read(cx);
                assert_eq!(editor.buffer().offset_to_point(editor.caret()).line, 1);
            })
            .unwrap();
        cx.simulate_keystrokes("f8");
        wait(&mut cx, &|state| {
            state.frames.first().is_some_and(|frame| frame.line == 3)
                && state.watches.iter().any(|watch| watch.value == "43")
        });
        cx.dispatch_action(StopDebugging);
        wait(&mut cx, &|state| state.status == DebugStatus::Stopped);
    }
}
