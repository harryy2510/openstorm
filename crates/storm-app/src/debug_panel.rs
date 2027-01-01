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
use storm_run::RunTools;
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
    tools: RunTools,
    adapter: Option<PathBuf>,
    browser: Option<PathBuf>,
    session: Option<DebugSession>,
    launch_id: u64,
    #[cfg(test)]
    hold_refresh: bool,
    state: DebugState,
    watches: Vec<String>,
    watch_revision: u64,
    #[cfg(test)]
    watch_paint: watch_paint::Probe,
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
            tools: RunTools::new(env::var_os("PATH"), env::var_os("OPENSTORM_NODE")),
            adapter: env::var_os("OPENSTORM_JS_DEBUG").map(PathBuf::from),
            browser: env::var_os("OPENSTORM_CHROME").map(PathBuf::from),
            session: None,
            launch_id: 0,
            #[cfg(test)]
            hold_refresh: false,
            state: DebugState {
                status: DebugStatus::Stopped,
                ..DebugState::default()
            },
            watches: Vec::new(),
            watch_revision: 0,
            #[cfg(test)]
            watch_paint: watch_paint::Probe::default(),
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
        self.launch_id += 1;
        self.state = DebugState::default();
        self.error = None;
        self.pending_breakpoints = None;
        self.navigated = 0;
        self.set_tab(Tab::Console, cx);
        let tools = self.tools.clone();
        let adapter = self.adapter.clone();
        let prepare = cx.background_executor().spawn(async move {
            let (node, path) = tools.direct_node()?;
            let adapter = debug_adapter(adapter)?;
            let root = root.canonicalize()?;
            require_stop_tools(&path)?;
            let launch = match launch {
                DebugLaunch::Node { program, arguments } => DebugLaunch::Node {
                    program: program.canonicalize()?,
                    arguments,
                },
                chrome => chrome,
            };
            DebugSession::start_with_path(node, adapter, root, launch, breakpoints, Some(path))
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
        #[cfg(test)]
        if self.hold_refresh {
            return;
        }
        let Some(state) = self
            .session
            .as_ref()
            .and_then(|session| session.changes_since(Some(self.state.revision)))
        else {
            return;
        };
        self.apply_snapshot(state, cx);
    }

    fn apply_snapshot(&mut self, mut state: DebugState, cx: &mut Context<Self>) {
        if self.state.status == DebugStatus::Starting
            && let DebugStatus::Failed(message) = &mut state.status
        {
            *message = format!("Check Node and js-debug: {message}");
        }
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
            if frame.disk_path().is_some() && frame.line > 0 {
                cx.emit(frame.clone());
            }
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
            self.error = if let DebugCommand::Watch(watches) = command {
                self.watch_revision = session.select_watches(watches);
                None
            } else {
                session.send(command).err().map(|error| error.to_string())
            };
            cx.notify();
        } else if self.task.is_some()
            && let DebugCommand::SetBreakpoints(breakpoints) = command
        {
            self.pending_breakpoints = Some(breakpoints);
        }
    }

    fn step(&mut self, command: DebugCommand, cx: &mut Context<Self>) {
        if self.state.status == DebugStatus::Paused
            && !self.stopping
            && let Some(session) = &self.session
        {
            self.error = session
                .send_at_pause(command, self.state.pause_revision)
                .err()
                .map(|error| error.to_string());
            cx.notify();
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

    fn watch_text(&self, index: usize) -> Option<String> {
        let expression = self.watches.get(index)?;
        if self.state.watch_revision == self.watch_revision
            && let Some(row) = self
                .state
                .watches
                .iter()
                .find(|row| &row.name == expression)
        {
            return Some(format!("{expression} = {}", row.value));
        }
        Some(expression.clone())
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
                let text = format!("{} = {}", value.name, value.value);
                #[cfg(test)]
                let text = self.watch_paint.child(index, text);
                row.child(text)
            }
            Tab::Watches => {
                let text = self.watch_text(index)?;
                let remove = div()
                    .debug_selector(|| format!("remove-watch-{index}"))
                    .cursor_pointer()
                    .child("×")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |panel, _, _, cx| {
                            if index < panel.watches.len() {
                                panel.watches.remove(index);
                                panel.send(DebugCommand::Watch(panel.watches.clone()), cx);
                                cx.notify();
                            }
                        }),
                    );
                #[cfg(test)]
                let text = self.watch_paint.child(index, text);
                let content = row.flex().gap_2().items_center();
                content.child(remove).child(text)
            }
            Tab::Stack => {
                let frame = self.state.frames.get(index)?.clone();
                let label = frame.path().map_or_else(
                    || frame.name.clone(),
                    |path| format!("{} · {}:{}", frame.name, path.display(), frame.line),
                );
                let label = if frame.is_adapter_source() {
                    format!("Adapter source unavailable · {label}")
                } else {
                    label
                };
                #[cfg(test)]
                let label = self.watch_paint.child(index, label);
                #[cfg(test)]
                let row = row.debug_selector(|| format!("stack-{index}"));
                let row = row.child(label);
                if frame.disk_path().is_some() && frame.line > 0 {
                    row.cursor_pointer().on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_, _, _, cx| cx.emit(frame.clone())),
                    )
                } else {
                    row
                }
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
        let displayed = (self.launch_id, self.state.pause_revision);
        let controls = [
            ("Continue", DebugCommand::Resume),
            ("Step Over", DebugCommand::StepOver),
            ("Step Into", DebugCommand::StepInto),
            ("Step Out", DebugCommand::StepOut),
        ]
        .into_iter()
        .map(|(label, command)| {
            if paused {
                button(label)
                    .debug_selector(|| format!("debug-{label}"))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |panel, _, _, cx| {
                            if displayed == (panel.launch_id, panel.state.pause_revision) {
                                panel.step(command.clone(), cx);
                            }
                        }),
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

// js-debug needs sh and pgrep on Stop and when it fails to attach to Chrome.
// Check the adapter's actual PATH without adding competing Node installations.
fn require_stop_tools(path: &std::ffi::OsStr) -> io::Result<()> {
    for tool in ["sh", "pgrep"] {
        if !env::split_paths(path).any(|dir| {
            let file = dir.join(tool);
            file.is_file() && rustix::fs::access(&file, rustix::fs::Access::EXEC_OK).is_ok()
        }) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("Add {tool} to PATH to stop Node or Chrome and their children."),
            ));
        }
    }
    Ok(())
}

fn debug_adapter(adapter: Option<PathBuf>) -> io::Result<PathBuf> {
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
    adapter.canonicalize()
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
            if let Some(path) = frame.disk_path()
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
                        executable: panel.browser.clone(),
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
        self.publish_breakpoints(&path, cx);
    }

    pub(super) fn move_breakpoints(&mut self, from: &Path, to: &Path, cx: &mut Context<Self>) {
        // Both Move File and Undo commit here. A closed destination can still
        // have markers. Removing first keeps the union within both limits.
        let selected = &mut self.debug.breakpoints;
        if let Some(lines) = selected.remove(from) {
            selected.entry(to.to_owned()).or_default().extend(lines);
        } else if !selected.contains_key(to) {
            return;
        }
        // A missing destination was filtered out at launch. Submit it now
        // even if all the selected lines came from that closed document.
        self.publish_breakpoints(to, cx);
    }

    fn publish_breakpoints(&self, path: &Path, cx: &mut Context<Self>) {
        self.debug_gutter(path, cx);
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
}

#[cfg(test)]
mod moves;
#[cfg(test)]
mod selection;
#[cfg(test)]
mod watch_paint;
