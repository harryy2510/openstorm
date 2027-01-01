//! The OpenStorm application shell: the app menu, the main window and its
//! light or dark theme, and the app-level key bindings.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use futures::StreamExt as _;
use futures::channel::mpsc;
use gpui_kit::{
    App, AppContext as _, Bounds, Context, Div, Entity, FocusHandle, Global, Hsla,
    InteractiveElement as _, IntoElement, KeyBinding, Menu, MenuItem, ParentElement as _,
    PathPromptOptions, PromptLevel, Render, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, TitlebarOptions, UniformListScrollHandle, Window, WindowAppearance,
    WindowBounds, WindowHandle, WindowOptions, actions, div, px, rgb, size,
};
use storm_buffer::{Buffer, Point as BufferPoint};
use storm_editor::{BreakpointRequested, Editor, TestRunRequested, TextChanged};
use storm_ui::{Dock, Slot};
use storm_workspace::{
    ChangeKind, Entry, FileChange, FileWatcher, PaneId, Panes, ProjectTree, Row, Tabs,
};

mod analysis_index;
#[cfg(test)]
mod close_tests;
mod completion;
mod debug_panel;
mod editor_panes;
mod file_move;
mod git_panel;
mod language;
mod local_history;
mod navigation;
#[cfg(test)]
mod open_tests;
pub mod perf;
mod preferences;
mod problems;
mod project_find;
mod project_replace;
mod project_runtime;
mod quick_fixes;
mod refactor;
mod reload;
#[cfg(test)]
mod reload_tests;
mod run_panel;
mod search_picker;
mod terminal_panel;
mod type_information;
mod workspace_bar;
mod workspace_chrome;

use editor_panes::{NextSplitter, SplitHorizontally, SplitVertically};
use project_find::{FindInFiles, ProjectFind, ReplaceInFiles};
use search_picker::{
    FileStructure, FindAction, GoToClass, GoToFile, GoToSymbol, Mode as SearchMode, ProjectSearch,
    RecentFiles,
};
use terminal_panel::{CloseTerminal, LeaveTerminal, NewTerminal, TerminalPanel, ToggleTerminal};

/// The name shown in the menu bar and the window title.
pub const APP_NAME: &str = "OpenStorm";

actions!(
    openstorm,
    [
        /// Quits the application.
        Quit,
        /// Selects a file or project folder in the system Open dialog.
        OpenFileOrFolder,
        /// Closes the focused window.
        CloseWindow,
        /// Closes the active editor tab. With one tab or none, closes the
        /// window instead.
        CloseTab,
        /// Activates the next editor tab, wrapping after the last.
        NextTab,
        /// Saves every tab with unsaved changes.
        SaveAll,
        /// Toggles formatting before saves in the focused window.
        ToggleFormatOnSave
    ]
);

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    /// Print the version and exit.
    Version,
    /// Open a window: `path` is a file for an editor or a folder for a
    /// project, when given.
    Open { path: Option<PathBuf> },
}

/// Parses the arguments after the program name. Arguments are read as OS
/// strings, so a path that is not UTF-8 still opens. Arguments that start
/// with `-` are flags and never a path: macOS passes `-psn_...` when it
/// launches an app bundle.
pub fn parse_args(args: impl IntoIterator<Item = OsString>) -> Command {
    let mut path = None;
    for arg in args {
        if arg == "--version" || arg == "-V" {
            return Command::Version;
        }
        if path.is_none() && !arg.to_string_lossy().starts_with('-') {
            path = Some(PathBuf::from(arg));
        }
    }
    Command::Open { path }
}

/// Key bindings from the IntelliJ macOS keymap that the app shell owns.
fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-w", CloseTab, Some(MainWindow::KEY_CONTEXT)),
        KeyBinding::new("ctrl-tab", NextTab, Some(MainWindow::KEY_CONTEXT)),
        KeyBinding::new("alt-cmd-s", SaveAll, Some(MainWindow::KEY_CONTEXT)),
        KeyBinding::new("shift-cmd-f", FindInFiles, Some(MainWindow::KEY_CONTEXT)),
        KeyBinding::new("shift-cmd-r", ReplaceInFiles, Some(MainWindow::KEY_CONTEXT)),
    ]
}

/// The menu bar. On macOS the first menu is the application menu.
pub fn app_menus() -> Vec<Menu> {
    vec![
        Menu::new(APP_NAME).items([
            MenuItem::action("Preferences…", preferences::OpenPreferences),
            MenuItem::action("Reload Preferences", preferences::ReloadPreferences),
            MenuItem::action("Quit OpenStorm", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("Open File or Folder…", OpenFileOrFolder),
            MenuItem::action("Save All", SaveAll),
            MenuItem::action("Local History", local_history::panel::ShowLocalHistory),
            MenuItem::action("Toggle Format on Save", ToggleFormatOnSave),
        ]),
        Menu::new("Search").items([
            MenuItem::action("Find in Files", FindInFiles),
            MenuItem::action("Replace in Files", ReplaceInFiles),
        ]),
        Menu::new("Git").items([
            MenuItem::action("Show Git Tool Window", git_panel::ToggleGit),
            MenuItem::action("Refresh Git Status", git_panel::RefreshGit),
        ]),
        Menu::new("Run").items([
            MenuItem::action("Choose Run Configuration", run_panel::ChooseRun),
            MenuItem::action("Show Run Tool Window", run_panel::ToggleRun),
            MenuItem::action("Rerun", run_panel::Rerun),
            MenuItem::action("Stop", run_panel::StopRun),
            MenuItem::separator(),
            MenuItem::action("Debug Current File", debug_panel::DebugCurrentFile),
            MenuItem::action("Debug in Chrome…", debug_panel::DebugChrome),
            MenuItem::action("Show Debug Tool Window", debug_panel::ShowDebugger),
            MenuItem::action("Toggle Breakpoint", storm_editor::actions::ToggleBreakpoint),
            MenuItem::action("Continue Debugging", debug_panel::DebugContinue),
            MenuItem::action("Step Over", debug_panel::DebugStepOver),
            MenuItem::action("Step Into", debug_panel::DebugStepInto),
            MenuItem::action("Step Out", debug_panel::DebugStepOut),
            MenuItem::action("Stop Debugging", debug_panel::StopDebugging),
            MenuItem::action("Add Watch…", debug_panel::AddDebugWatch),
        ]),
        Menu::new("Window").items([
            MenuItem::action("Close Window", CloseWindow),
            MenuItem::action("Split Right", SplitVertically),
            MenuItem::action("Split Down", SplitHorizontally),
            MenuItem::action("Go to Next Splitter", NextSplitter),
        ]),
    ]
}

/// Sets up the UI layers, key bindings, global actions and the menu bar.
pub fn init(cx: &mut App) {
    gpui_kit::init(cx);
    storm_editor::init(cx);
    cx.bind_keys(key_bindings());
    storm_ui::init(cx);
    cx.bind_keys(search_picker::key_bindings());
    cx.bind_keys(navigation::key_bindings());
    cx.bind_keys(completion::key_bindings());
    cx.bind_keys(type_information::key_bindings());
    cx.bind_keys(problems::key_bindings());
    cx.bind_keys(git_panel::key_bindings());
    cx.bind_keys(refactor::key_bindings());
    cx.bind_keys(quick_fixes::key_bindings());
    cx.bind_keys(project_find::key_bindings());
    cx.bind_keys(terminal_panel::key_bindings());
    cx.bind_keys(run_panel::key_bindings());
    cx.bind_keys(debug_panel::key_bindings());
    // Deferred: the action may run while the focused window is updating, and
    // `quit` updates windows.
    cx.on_action(|_: &Quit, cx| cx.defer(quit));
    cx.on_action(|_: &OpenFileOrFolder, cx| cx.defer(choose_path));
    preferences::init(cx);
    cx.set_menus(app_menus());
}

fn choose_path(cx: &mut App) {
    let origin = cx
        .active_window()
        .and_then(|window| window.downcast::<MainWindow>());
    let choice = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: true,
        multiple: false,
        prompt: None,
    });
    cx.spawn(async move |cx| {
        let result = match choice.await {
            Ok(Ok(Some(mut paths))) if paths.len() == 1 => {
                let path = paths.pop().expect("there is one selected path");
                cx.update(|cx| open(Some(path), cx)).await
            }
            Ok(Err(error)) => Err(error),
            _ => return,
        };
        match result {
            Ok(opened) => {
                if let Some(origin) =
                    origin.filter(|origin| origin.window_id() != opened.window_id())
                {
                    let _ = cx.update(|cx| {
                        origin.update(cx, |view, window, _| {
                            if view.is_launcher() {
                                window.remove_window();
                            }
                        })
                    });
                }
            }
            Err(error) => {
                eprintln!("openstorm: {error:#}");
                if let Some(origin) = origin {
                    let _ = cx.update(|cx| {
                        origin.update(cx, |_, window, cx| {
                            let _prompt = window.prompt(
                                PromptLevel::Warning,
                                "Could not open the selected item.",
                                Some(&error.to_string()),
                                &["OK"],
                                cx,
                            );
                        })
                    });
                }
            }
        }
    })
    .detach();
}

/// Gets the live main windows for app-wide work such as file events and quit.
fn open_windows(cx: &App) -> Vec<WindowHandle<MainWindow>> {
    cx.windows()
        .into_iter()
        .filter_map(|handle| handle.downcast::<MainWindow>())
        .collect()
}

#[derive(PartialEq, Eq)]
enum QuitState {
    Prompt,
    Saving(CloseWrites),
    Idle,
}

impl Global for QuitState {}

#[derive(Default, PartialEq, Eq)]
struct CloseWrites(HashMap<gpui_kit::EntityId, std::rc::Rc<u64>>);

#[derive(Clone, Copy)]
struct SaveStatus {
    owner: gpui_kit::EntityId,
    generation: u64,
    modified: bool,
    saving: bool,
    failed: bool,
}

impl SaveStatus {
    // None waits for settlement, false retires the request permanently.
    fn settled(self, accepted: u64) -> Option<bool> {
        if self.generation != accepted {
            Some(false)
        } else if self.saving {
            None
        } else {
            Some(!self.modified && !self.failed)
        }
    }
}

impl CloseWrites {
    fn observe(&mut self, status: SaveStatus) -> Option<bool> {
        let Some(accepted) = self.0.get(&status.owner) else {
            return status.modified.then_some(false);
        };
        if !status.settled(**accepted)? {
            return Some(false);
        }
        self.0.remove(&status.owner);
        self.0.is_empty().then_some(true)
    }
}

fn request_quit(cx: &mut App) {
    #[cfg(test)]
    {
        cx.default_global::<close_tests::QuitRequests>().0 += 1;
    }
    cx.quit();
}

// Inspect every owner before starting even an unrelated write. Splits share
// one entry in editors, but two windows can own the same absolute path.
fn preflight_quit(windows: &[WindowHandle<MainWindow>], cx: &mut App) -> bool {
    let mut owners = HashMap::new();
    for handle in windows {
        let Ok(view) = handle.read(cx) else {
            return false;
        };
        for (path, owner) in &view.editors {
            if owner.read(cx).has_unsaved_changes(cx)
                && let Some(previous) = owners.insert(path, owner.entity_id())
                && previous != owner.entity_id()
            {
                let detail = format!(
                    "{} has unsaved changes in multiple windows. Resolve the copies and quit again.",
                    path.display()
                );
                let _ = handle.update(cx, |_, window, cx| {
                    window.activate_window();
                    let _prompt = window.prompt(
                        PromptLevel::Warning,
                        "Could not save before quitting.",
                        Some(&detail),
                        &["OK"],
                        cx,
                    );
                });
                return false;
            }
        }
    }
    true
}

fn quit(cx: &mut App) {
    if cx.try_global::<QuitState>() == Some(&QuitState::Prompt) {
        return;
    }
    // A repeated Quit asks again. Cancel must supersede the first Save.
    cx.set_global(QuitState::Idle);
    if open_windows(cx).into_iter().any(|handle| {
        handle
            .update(cx, |view, _, _| {
                view.file_move_pending() || view.prompt_open
            })
            .unwrap_or(false)
    }) {
        return;
    }
    let dirty_window = open_windows(cx).into_iter().find(|handle| {
        handle
            .update(cx, |view, _, cx| view.has_unsaved_changes(cx))
            .unwrap_or(false)
    });
    let Some(handle) = dirty_window else {
        request_quit(cx);
        return;
    };
    for window in open_windows(cx) {
        window.update(cx, |view, _, _| view.cancel_close()).ok();
    }
    cx.set_global(QuitState::Prompt);
    let answer = handle.update(cx, |_, window, cx| {
        window.prompt(
            PromptLevel::Warning,
            "Save changes before quitting OpenStorm?",
            None,
            &["Save", "Don't Save", "Cancel"],
            cx,
        )
    });
    cx.spawn(async move |cx| {
        let answer = match answer {
            Ok(prompt) => prompt.await.ok(),
            Err(_) => None,
        };
        cx.update(|cx| match answer {
            Some(0) => {
                let windows = open_windows(cx);
                if !preflight_quit(&windows, cx) {
                    cx.set_global(QuitState::Idle);
                    return;
                }
                let mut writes = CloseWrites::default();
                for handle in windows {
                    handle
                        .update(cx, |view, _, cx| view.save_for_close(&mut writes, cx))
                        .ok();
                }
                if writes.0.is_empty() {
                    cx.set_global(QuitState::Idle);
                    request_quit(cx);
                } else {
                    cx.set_global(QuitState::Saving(writes));
                }
            }
            Some(1) => {
                cx.set_global(QuitState::Idle);
                request_quit(cx);
            }
            _ => cx.set_global(QuitState::Idle),
        });
    })
    .detach();
}

enum WatchRequest {
    Add(PathBuf, bool),
    Remove(PathBuf, bool),
}

/// The app shares one watcher. Registration may traverse a directory tree, so this
/// global holds only a channel to the thread that owns the watcher and registrations.
struct AppWatcher(std::sync::mpsc::Sender<WatchRequest>);

impl Global for AppWatcher {}

fn run_watcher(
    requests: std::sync::mpsc::Receiver<WatchRequest>,
    events: mpsc::UnboundedSender<Vec<FileChange>>,
) {
    let mut watcher = match FileWatcher::new(move |batch| {
        let _ = events.unbounded_send(batch);
    }) {
        Ok(watcher) => watcher,
        Err(error) => {
            eprintln!("openstorm: cannot watch files: {error}");
            return;
        }
    };
    let mut counts = HashMap::<PathBuf, (usize, usize)>::new();
    for request in requests {
        let (path, recursive, adding) = match request {
            WatchRequest::Add(path, recursive) => (path, recursive, true),
            WatchRequest::Remove(path, recursive) => (path, recursive, false),
        };
        let previous = counts.get(&path).copied().unwrap_or_default();
        let (mut direct, mut nested) = previous;
        let count = if recursive { &mut nested } else { &mut direct };
        if adding {
            *count += 1;
        } else {
            *count = count.saturating_sub(1);
        }
        let result = match (previous, (direct, nested)) {
            ((0, 0), (0, 0)) => Ok(()),
            (_, (0, 0)) => watcher.unwatch(&path),
            ((0, 0), _) => watcher.watch(&path, nested > 0),
            ((_, old_nested), _) if (old_nested > 0) != (nested > 0) => {
                watcher.watch(&path, nested > 0)
            }
            _ => Ok(()),
        };
        if let Err(error) = result {
            eprintln!(
                "openstorm: cannot change watch for {}: {error}",
                path.display()
            );
        } else if (direct, nested) == (0, 0) {
            counts.remove(&path);
        } else {
            counts.insert(path, (direct, nested));
        }
    }
}

fn ensure_watcher(cx: &mut App) -> bool {
    if cx.has_global::<AppWatcher>() {
        return true;
    }
    // Real OS threads cannot wake GPUI's deterministic test scheduler. Headless views
    // inject batches at apply_changes; storm-workspace tests the real watcher separately.
    if cx.is_test() {
        return false;
    }
    let (events, receiver) = mpsc::unbounded::<Vec<FileChange>>();
    let (sender, requests) = std::sync::mpsc::channel();
    if let Err(error) = std::thread::Builder::new()
        .name("storm-watch-registration".into())
        .spawn(move || run_watcher(requests, events))
    {
        eprintln!("openstorm: cannot start file watcher: {error}");
        return false;
    }
    cx.set_global(AppWatcher(sender));
    dispatch_changes(receiver, cx);
    true
}

fn dispatch_changes(mut receiver: mpsc::UnboundedReceiver<Vec<FileChange>>, cx: &mut App) {
    cx.spawn(async move |cx| {
        while let Some(batch) = receiver.next().await {
            cx.update(|cx| apply_changes(&batch, cx));
        }
    })
    .detach();
}

/// Hands one batch of file changes to every open window.
fn apply_changes(batch: &[FileChange], cx: &mut App) {
    let arrival = perf::watch::arrival(batch.len());
    for handle in open_windows(cx) {
        handle
            .update(cx, |view, _, cx| {
                let entry = arrival
                    .as_ref()
                    .map(|a| a.enter(handle.window_id().as_u64()));
                view.apply_changes(batch, cx);
                if let Some(entry) = entry {
                    entry.returned();
                }
            })
            .ok();
    }
}

/// What `open` found at the path it was given.
enum Opened {
    File(PathBuf, Buffer),
    Folder(PathBuf),
}

#[derive(Clone)]
enum EditorLocation {
    Point(BufferPoint),
    Symbol(storm_analysis::Name),
    Protocol(
        storm_lsp::lsp_types::Position,
        storm_lsp::lsp_types::PositionEncodingKind,
    ),
}

/// Opens a main window. A file path opens in an editor tab and a folder
/// path opens as a project. The file is read on a background thread.
pub fn open(
    path: Option<PathBuf>,
    cx: &mut App,
) -> Task<gpui_kit::Result<WindowHandle<MainWindow>>> {
    let load = path.map(|path| {
        cx.background_spawn(async move {
            let path = std::path::absolute(path)?;
            if path.is_dir() {
                return path.canonicalize().map(Opened::Folder);
            }
            Buffer::load(&path)
                .map(|buffer| Opened::File(path.clone(), buffer))
                .map_err(|error| {
                    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
                })
        })
    });
    cx.spawn(async move |cx| {
        let opened = match load {
            Some(load) => Some(load.await?),
            None => None,
        };
        cx.update(|cx| match opened {
            Some(Opened::File(path, buffer)) => open_window(Some((path, buffer)), None, cx),
            Some(Opened::Folder(root)) => open_window(None, Some(root), cx),
            None => open_window(None, None, cx),
        })
        .await
    })
}

/// Called when the Dock icon is clicked while the app runs (macOS keeps it
/// running after the last window closes). Opens an empty main window when
/// none is open, and does nothing otherwise.
pub fn reopen(cx: &mut App) {
    if !cx.windows().is_empty() {
        return;
    }
    let window = open_main_window(None, cx);
    cx.spawn(async move |_| {
        if let Err(error) = window.await {
            eprintln!("openstorm: {error:#}");
        }
    })
    .detach();
}

/// Opens a main window centered on the primary display, showing `file` in
/// an editor when given.
pub fn open_main_window(
    file: Option<(PathBuf, Buffer)>,
    cx: &mut App,
) -> Task<gpui_kit::Result<WindowHandle<MainWindow>>> {
    open_window(file, None, cx)
}

/// Opens a main window with `file` in an editor tab, or with the folder
/// `root` as a project whose tree is listed in the background.
fn open_window(
    file: Option<(PathBuf, Buffer)>,
    root: Option<PathBuf>,
    cx: &mut App,
) -> Task<gpui_kit::Result<WindowHandle<MainWindow>>> {
    if let Some(root) = root.as_deref() {
        for handle in open_windows(cx) {
            let reused = handle.update(cx, |view, window, _| {
                if view.tree().is_some_and(|tree| tree.root() == root) {
                    window.activate_window();
                    return true;
                }
                false
            });
            if reused.unwrap_or(false) {
                return Task::ready(Ok(handle));
            }
        }
    }
    let title = file
        .as_ref()
        .map(|(path, _)| path)
        .or(root.as_ref())
        .and_then(|path| path.file_name())
        .map_or_else(
            || APP_NAME.to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
    let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        ..Default::default()
    };
    cx.open_window(options, |window, cx| {
        let startup = perf::on_window_open(window);
        cx.new(|cx| MainWindow::new(file, root, startup, window, cx))
    })
}

/// Light or dark, following the OS appearance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    Light,
    Dark,
}

impl Theme {
    pub fn from_appearance(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Light | WindowAppearance::VibrantLight => Theme::Light,
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Theme::Dark,
        }
    }

    /// Editor background of the JetBrains light and dark themes.
    pub fn background(self) -> Hsla {
        match self {
            Theme::Light => rgb(0xffffff).into(),
            Theme::Dark => rgb(0x1e1f22).into(),
        }
    }

    /// Background of the active editor tab.
    pub fn tab_active(self) -> Hsla {
        match self {
            Theme::Light => rgb(0xdfe1e5).into(),
            Theme::Dark => rgb(0x393b40).into(),
        }
    }

    /// Default text color of the JetBrains light and dark themes.
    pub fn foreground(self) -> Hsla {
        match self {
            Theme::Light => rgb(0x080808).into(),
            Theme::Dark => rgb(0xbcbec4).into(),
        }
    }
}

/// The root view of a main window.
pub struct MainWindow {
    startup: Option<perf::Startup>,
    analysis: analysis_index::AnalysisIndex,
    navigation: navigation::Navigation,
    completion_request: u64,
    type_card_request: u64,
    inlay_hint_request: u64,
    problems: problems::ProjectProblems,
    refactoring: refactor::Refactoring,
    quick_fixes: Option<quick_fixes::QuickFixContext>,
    language: language::ProjectLanguage,
    runtime: project_runtime::ProjectRuntime,
    local_history: Option<std::sync::Arc<local_history::LocalHistory>>,
    local_history_panel: Option<local_history::panel::Session>,
    format_on_save: bool,
    search: ProjectSearch,
    project_find: Option<(Entity<ProjectFind>, Subscription)>,
    dock: Option<Entity<Dock>>,
    terminal: Option<Entity<TerminalPanel>>,
    run: Option<(Entity<run_panel::RunPanel>, Subscription)>,
    git: git_panel::ProjectGit,
    debug: debug_panel::ProjectDebug,
    focus_handle: FocusHandle,
    theme: Theme,
    /// The project tree, when a folder was opened.
    tree: Option<ProjectTree>,
    /// The visible rows of `tree`, flattened. Rebuilt only when the tree changes
    /// (`refresh_rows`), never in `render`.
    rows: Vec<Row>,
    tree_hidden: bool,
    tree_scroll: UniformListScrollHandle,
    /// How many row elements `render_rows` has built (tests only).
    #[cfg(test)]
    rows_built: usize,
    #[cfg(test)]
    open_probe: open_tests::Probe,
    panes: Panes,
    // Only outstanding reads own slots. A request never holds an editor alive.
    pending_opens: HashMap<PaneId, HashMap<PathBuf, std::rc::Rc<()>>>,
    /// The original view owns document saves even if its own tab closes first.
    editors: HashMap<PathBuf, Entity<Editor>>,
    pane_editors: HashMap<PaneId, HashMap<PathBuf, Entity<Editor>>>,
    /// Watches each editor so the tab follows its modified state.
    observers: HashMap<PathBuf, Vec<Subscription>>,
    /// Also watch split carets, which are independent of their document owner.
    split_breadcrumb_observers: HashMap<PaneId, HashMap<PathBuf, Subscription>>,
    /// Focus the active editor on the next render.
    focus_editor: bool,
    /// Remove the window on the next render. Set by code that has no
    /// `Window`, such as the answer to a save prompt.
    close_requested: bool,
    /// A save prompt is open, so another one is not stacked on it.
    prompt_open: bool,
    /// Tabs whose close waits for their save to finish.
    closing_after_save: HashMap<PathBuf, (PaneId, std::rc::Rc<u64>)>,
    /// Close this window once every modified tab has been saved.
    close_after_save: Option<CloseWrites>,
    reload_sources: HashMap<gpui_kit::EntityId, reload::Source>,
    /// Files waiting for save or being read. The value is whether
    /// another change came in meanwhile, so the file is read once more.
    reloading: HashMap<PathBuf, bool>,
    #[cfg(test)]
    reload_probe: reload_tests::Probe,
    /// The roots this window registered with the app's file watcher.
    watched: Vec<(PathBuf, bool)>,
    _appearance: Subscription,
    _release: Subscription,
}

impl MainWindow {
    const KEY_CONTEXT: &'static str = "MainWindow";
    const TREE_WIDTH: f32 = 240.;
    const ROW_HEIGHT: f32 = 24.;
    const TAB_HEIGHT: f32 = 36.;

    fn new(
        file: Option<(PathBuf, Buffer)>,
        root: Option<PathBuf>,
        startup: Option<perf::Startup>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let appearance = cx.observe_window_appearance(window, |this, window, cx| {
            this.set_appearance(window.appearance(), cx);
        });
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            this.project_activation_changed(window.is_window_active(), cx);
        });
        // The window's watches end with it.
        let release = cx.on_release(|this: &mut MainWindow, cx: &mut App| {
            this.language.stop(cx);
            if let Some(watcher) = cx.try_global::<AppWatcher>() {
                for (path, recursive) in std::mem::take(&mut this.watched) {
                    let _ = watcher.0.send(WatchRequest::Remove(path, recursive));
                }
            }
        });
        let mut this = Self {
            startup,
            analysis: analysis_index::AnalysisIndex::default(),
            navigation: navigation::Navigation::default(),
            completion_request: 0,
            type_card_request: 0,
            inlay_hint_request: 0,
            problems: problems::ProjectProblems::default(),
            refactoring: refactor::Refactoring::default(),
            quick_fixes: None,
            language: language::ProjectLanguage::configured(root.as_deref()),
            runtime: project_runtime::ProjectRuntime::new(activation),
            local_history: root
                .as_deref()
                .and_then(local_history::LocalHistory::configured),
            local_history_panel: None,
            format_on_save: false,
            search: ProjectSearch::default(),
            project_find: None,
            dock: None,
            terminal: None,
            run: None,
            git: git_panel::ProjectGit::default(),
            debug: debug_panel::ProjectDebug::default(),
            focus_handle: cx.focus_handle(),
            theme: Theme::from_appearance(
                storm_ui::Theme::effective(window.appearance(), cx).appearance(),
            ),
            tree: root.clone().map(ProjectTree::new),
            rows: Vec::new(),
            tree_hidden: false,
            tree_scroll: UniformListScrollHandle::new(),
            #[cfg(test)]
            rows_built: 0,
            #[cfg(test)]
            open_probe: open_tests::Probe::default(),
            panes: Panes::default(),
            pending_opens: HashMap::new(),
            editors: HashMap::new(),
            pane_editors: HashMap::new(),
            observers: HashMap::new(),
            split_breadcrumb_observers: HashMap::new(),
            focus_editor: false,
            close_requested: false,
            prompt_open: false,
            closing_after_save: HashMap::new(),
            close_after_save: None,
            reload_sources: HashMap::new(),
            reloading: HashMap::new(),
            #[cfg(test)]
            reload_probe: reload_tests::Probe::default(),
            watched: Vec::new(),
            _appearance: appearance,
            _release: release,
        };
        if let Some((path, buffer)) = file {
            this.add_tab(this.panes.active(), path, buffer, cx);
        }
        if let Some(root) = root {
            this.runtime.monitor_pressure(cx);
            this.watch(root.clone(), true, cx);
            this.start_project_index(root.clone(), cx);
            this.load_dir(root, cx);
            this.scan_git(cx);
        } else if let Some(dir) = this
            .tabs()
            .active_path()
            .and_then(Path::parent)
            .filter(|dir| !dir.as_os_str().is_empty())
            .map(Path::to_path_buf)
        {
            // A lone file: its folder, without what is below it.
            this.watch(dir, false, cx);
            this.scan_git(cx);
        }
        let view = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            view.update(cx, |view, cx| !view.confirm_window_close(window, cx))
                .unwrap_or(true)
        });
        this.focus_active(window, cx);
        this
    }

    /// Registers `path` with the app's file watcher for the life of the
    /// window. A failure is reported and the window works without events.
    fn watch(&mut self, path: PathBuf, recursive: bool, cx: &mut Context<Self>) {
        if !ensure_watcher(cx) {
            return;
        }
        let request = WatchRequest::Add(path.clone(), recursive);
        if cx.global::<AppWatcher>().0.send(request).is_ok() {
            self.watched.push((path, recursive));
        }
    }

    pub fn theme(&self) -> Theme {
        self.theme
    }

    /// The editor of the active tab.
    pub fn editor(&self) -> Option<&Entity<Editor>> {
        self.pane_editor(self.panes.active())
    }

    pub fn tabs(&self) -> &Tabs {
        self.panes.active_tabs()
    }

    pub fn tree(&self) -> Option<&ProjectTree> {
        self.tree.as_ref()
    }

    fn dock(&mut self, window: &Window, cx: &mut Context<Self>) -> Entity<Dock> {
        self.dock
            .get_or_insert_with(|| {
                let theme = storm_ui::Theme::effective(window.appearance(), cx);
                cx.new(|_| Dock::new(theme))
            })
            .clone()
    }

    fn toggle_terminal(&mut self, _: &ToggleTerminal, window: &mut Window, cx: &mut Context<Self>) {
        let dock = self.dock(window, cx);
        if self.terminal.is_none() {
            let root = self
                .tree
                .as_ref()
                .map(ProjectTree::root)
                .or_else(|| self.tabs().active_path().and_then(Path::parent))
                .filter(|root| !root.as_os_str().is_empty())
                .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
            let panel = cx.new(|_| TerminalPanel::new(root));
            dock.update(cx, |dock, _| dock.add_panel("terminal", panel.clone()));
            self.terminal = Some(panel);
        }
        let Some(panel) = self.terminal.as_ref() else {
            return;
        };
        let open = dock.read(cx).state().panel(Slot::Bottom) == Some("terminal");
        dock.update(cx, |dock, cx| {
            if open {
                dock.close(Slot::Bottom, cx);
            } else {
                dock.open(Slot::Bottom, "terminal", cx);
            }
        });
        if open {
            self.focus_active(window, cx);
        } else {
            panel.update(cx, |panel, cx| panel.focus(window, cx));
        }
        cx.notify();
    }

    fn new_terminal(&mut self, _: &NewTerminal, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = self.terminal.as_ref() {
            panel.update(cx, |panel, cx| panel.new_tab(window, cx));
        }
    }

    fn close_terminal(&mut self, _: &CloseTerminal, window: &mut Window, cx: &mut Context<Self>) {
        if let (Some(dock), Some(panel)) = (&self.dock, &self.terminal)
            && panel.update(cx, |panel, cx| panel.close_tab(window, cx))
        {
            dock.update(cx, |dock, cx| dock.close(Slot::Bottom, cx));
            self.focus_active(window, cx);
            cx.notify();
        }
    }

    fn focus_active(&self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = match self.editor() {
            Some(editor) => editor.read(cx).focus_handle().clone(),
            None => self.focus_handle.clone(),
        };
        window.focus(&focus, cx);
    }

    /// Adds a tab for a loaded buffer and makes it active.
    fn add_tab(&mut self, pane: PaneId, path: PathBuf, buffer: Buffer, cx: &mut Context<Self>) {
        self.runtime.monitor_pressure(cx);
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(buffer, Some(path.clone()), cx);
            editor.set_format_on_save(self.format_on_save);
            editor
        });
        self.attach_local_history(&path, &editor, cx);
        preferences::observe_save(&path, &editor, cx);
        self.watch_editor(path.clone(), &editor, cx);
        self.editors.insert(path.clone(), editor.clone());
        self.pane_editors
            .entry(pane)
            .or_default()
            .insert(path.clone(), editor);
        self.activate_file(pane, path, cx);
    }

    fn activate_file(&mut self, pane: PaneId, path: PathBuf, cx: &mut Context<Self>) {
        // This also covers synchronous opens that reuse another pane's owner.
        self.retire_open(pane, &path);
        self.panes
            .tabs_mut(pane)
            .expect("pane exists")
            .open(path.clone());
        self.search.opened(&path);
        self.start_analysis(&path, cx);
        self.refresh_test_gutter(&path, cx);
        #[cfg(test)]
        {
            self.open_probe.language_syncs += 1;
        }
        self.sync_language(&path, false, cx);
        self.queue_problems(&path, cx);
        self.git_gutter(&path, cx);
        self.debug_gutter(&path, cx);
        self.focus_editor |= pane == self.panes.active();
        cx.notify();
    }

    /// Follows `editor`: it notifies on every edit and when a save ends, and
    /// the tab's modified state is read back from its buffer then.
    fn watch_editor(&mut self, path: PathBuf, editor: &Entity<Editor>, cx: &mut Context<Self>) {
        let key = path.clone();
        let observer = cx.observe(editor, move |this, _, cx| this.editor_changed(&key, cx));
        let language = (self.language.handles(&path) || self.problems_enabled(&path)).then(|| {
            editor.update(cx, |editor, _| editor.enable_text_changes());
            let key = path.clone();
            cx.subscribe(editor, move |this, _, change: &TextChanged, cx| {
                this.sync_language(&key, matches!(change, TextChanged::Reload), cx);
                this.queue_problems(&key, cx);
            })
        });
        let key = path.clone();
        let breakpoint = cx.subscribe(editor, move |this, _, event: &BreakpointRequested, cx| {
            this.toggle_line_at(key.clone(), event.0, cx);
        });
        let key = path.clone();
        let run = cx.subscribe(editor, move |_, _, event: &TestRunRequested, cx| {
            let view = cx.weak_entity();
            let file = key.clone();
            let test = event.clone();
            cx.defer(move |cx| {
                let _ = view.update_in(cx, |this, window, cx| {
                    this.run_test_at(&file, test.line, test.name, window, cx);
                });
            });
        });
        let reload = self.watch_reload(path.clone(), editor, cx);
        let mut subscriptions = vec![observer, breakpoint, run, reload];
        subscriptions.extend(language);
        self.observers.insert(path, subscriptions);
    }

    /// An editor changed: update its tab's modified state, and finish what
    /// waited for a save.
    fn editor_changed(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(owner) = self.editors.get(path) else {
            return;
        };
        let editor = owner.read(cx);
        let modified = editor.has_unsaved_changes(cx);
        let status = SaveStatus {
            owner: owner.entity_id(),
            generation: editor.edit_generation(),
            modified,
            saving: editor.is_saving(),
            failed: editor.save_error().is_some(),
        };
        // Dirty buffers show only the filename in every breadcrumb. The editor
        // paints each edit itself. Only a dirty transition or a clean buffer's
        // caret can change the tab strip or the enclosing symbol.
        let tab_changed = self.panes.set_modified(path, modified);
        if tab_changed || (!modified && storm_analysis::is_supported(path)) {
            cx.notify();
        }
        if !modified {
            self.forget_moved_disk_text(path);
        }
        if let Some((pane, accepted)) = self.closing_after_save.get(path)
            && let Some(close) = status.settled(**accepted)
        {
            let pane = *pane;
            self.closing_after_save.remove(path);
            if close {
                self.close_path(pane, path.to_path_buf(), cx);
            }
        }
        if let Some(writes) = &mut self.close_after_save
            && let Some(close) = writes.observe(status)
        {
            self.close_after_save = None;
            if close {
                self.close_requested = true;
                cx.notify();
            }
        }
        if matches!(cx.try_global::<QuitState>(), Some(QuitState::Saving(_)))
            && let QuitState::Saving(writes) = cx.global_mut::<QuitState>()
            && let Some(done) = writes.observe(status)
        {
            cx.set_global(QuitState::Idle);
            if done {
                request_quit(cx);
            }
        }
    }

    fn retire_open(&mut self, pane: PaneId, path: &Path) {
        if let Some(reads) = self.pending_opens.get_mut(&pane) {
            reads.remove(path);
            if reads.is_empty() {
                self.pending_opens.remove(&pane);
            }
        }
    }

    /// Opens `path` in a tab, or activates its tab when it is open. The file
    /// is read on a background thread.
    pub fn open_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.open_file_at(path, None, cx);
    }

    fn open_file_at(&mut self, path: PathBuf, point: Option<BufferPoint>, cx: &mut Context<Self>) {
        self.open_file_at_location(path, point.map(EditorLocation::Point), cx);
    }

    fn open_file_at_location(
        &mut self,
        path: PathBuf,
        location: Option<EditorLocation>,
        cx: &mut Context<Self>,
    ) {
        if self.moving_file(&path) {
            return;
        }
        let pane = self.panes.active();
        if self.reopen_document(pane, &path, cx) {
            self.select_location(pane, location, cx);
            return;
        }
        let request = std::rc::Rc::new(());
        self.pending_opens
            .entry(pane)
            .or_default()
            .insert(path.clone(), request.clone());
        #[cfg(test)]
        let hold = self.open_probe.hold.take();
        let read_path = path.clone();
        let read = cx
            .background_executor()
            .spawn(async move { Buffer::load(&read_path) });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            #[cfg(test)]
            if let Some((loaded, release)) = hold {
                loaded.send(result.is_ok()).unwrap();
                release.await.unwrap();
            }
            this.update(cx, |this, cx| {
                let current = this
                    .pending_opens
                    .get(&pane)
                    .and_then(|reads| reads.get(&path));
                if !current.is_some_and(|open| std::rc::Rc::ptr_eq(open, &request)) {
                    return;
                }
                this.retire_open(pane, &path);
                if this.panes.tabs(pane).is_none() || this.moving_file(&path) {
                    return;
                }
                match result {
                    Ok(buffer) => {
                        if !this.reopen_document(pane, &path, cx) {
                            this.add_tab(pane, path, buffer, cx);
                        }
                        this.select_location(pane, location, cx);
                    }
                    Err(error) => eprintln!("openstorm: {}: {error}", path.display()),
                }
            })
            .ok();
        })
        .detach();
    }

    fn select_location(
        &self,
        pane: PaneId,
        location: Option<EditorLocation>,
        cx: &mut Context<Self>,
    ) {
        if let (Some(editor), Some(location)) = (self.pane_editor(pane), location) {
            editor.update(cx, |editor, cx| {
                let buffer = editor.buffer();
                let offset = match location {
                    EditorLocation::Point(point) => Some(buffer.point_to_offset(point)),
                    EditorLocation::Protocol(position, encoding) => {
                        navigation::protocol_offset(&buffer, position, &encoding)
                    }
                    EditorLocation::Symbol(name) => {
                        let rope = buffer.rope();
                        let range = name.range.start as usize..name.range.end as usize;
                        rope.get_byte_slice(range.clone())
                            .filter(|slice| slice == name.text.as_str())
                            .map(|_| rope.byte_to_char(range.start))
                    }
                };
                drop(buffer);
                if let Some(offset) = offset {
                    editor.select_to(offset, false, cx);
                }
            });
        }
    }

    /// Lists `dir` on a background thread and hands the entries to the tree.
    fn load_dir(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        let list_dir = dir.clone();
        let listing = cx
            .background_executor()
            .spawn(async move { storm_workspace::read_dir(&list_dir) });
        cx.spawn(async move |this, cx| {
            let result = listing.await;
            this.update(cx, |this, cx| this.finish_load_dir(dir, result, cx))
                .ok();
        })
        .detach();
    }

    fn finish_load_dir(
        &mut self,
        dir: PathBuf,
        result: io::Result<Vec<Entry>>,
        cx: &mut Context<Self>,
    ) {
        if let Some(tree) = self.tree.as_mut() {
            match result {
                Ok(entries) => tree.set_children(dir, entries),
                Err(error) => {
                    eprintln!("openstorm: {}: {error}", dir.display());
                    // Closed again, so a later click retries the listing.
                    tree.collapse(&dir);
                }
            }
        }
        self.refresh_rows();
        cx.notify();
    }

    /// Flattens the tree into `rows`. Call it after every change of the tree.
    /// A row shares its entry with the tree, so this copies no path.
    fn refresh_rows(&mut self) {
        self.rows = self
            .tree
            .as_ref()
            .map(ProjectTree::rows)
            .unwrap_or_default();
    }

    /// Opens or closes a directory row. Opening lists it when needed.
    fn toggle_dir(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        let needs_listing = match self.tree.as_mut() {
            Some(tree) if tree.is_expanded(&dir) => {
                tree.collapse(&dir);
                false
            }
            Some(tree) => tree.expand(&dir),
            None => false,
        };
        if needs_listing {
            self.load_dir(dir, cx);
        }
        self.refresh_rows();
        cx.notify();
    }

    fn activate_tab(
        &mut self,
        pane: PaneId,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.panes.focus(pane);
        self.activate_file(pane, path, cx);
        self.focus_active(window, cx);
    }

    fn next_tab(&mut self, _: &NextTab, window: &mut Window, cx: &mut Context<Self>) {
        self.panes.active_tabs_mut().next();
        self.focus_active(window, cx);
        cx.notify();
    }

    fn toggle_format_on_save(
        &mut self,
        _: &ToggleFormatOnSave,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.format_on_save = !self.format_on_save;
        for editor in self.editors.values() {
            editor.update(cx, |editor, _| {
                editor.set_format_on_save(self.format_on_save)
            });
        }
        cx.notify();
    }

    // A close or Save All can arrive before tab observers see the latest input.
    fn has_unsaved_changes(&self, cx: &App) -> bool {
        self.editors
            .values()
            .any(|editor| editor.read(cx).has_unsaved_changes(cx))
    }

    fn save_modified(&mut self, cx: &mut Context<Self>) {
        for editor in self.editors.values() {
            if editor.read(cx).has_unsaved_changes(cx) {
                editor.update(cx, Editor::save);
            }
        }
    }

    fn cancel_close(&mut self) {
        self.closing_after_save.clear();
        self.close_after_save = None;
    }

    fn save_for_close(&mut self, writes: &mut CloseWrites, cx: &mut Context<Self>) {
        for owner in self.editors.values() {
            let editor = owner.read(cx);
            if editor.has_unsaved_changes(cx) {
                let accepted = owner.update(cx, Editor::save_for_close);
                writes.0.insert(owner.entity_id(), accepted);
            }
        }
    }

    fn close_path(&mut self, pane: PaneId, path: PathBuf, cx: &mut Context<Self>) {
        if self.moving_file(&path) || !self.panes.close(pane, &path) {
            return;
        }
        if self.panes.tabs(pane).is_none() {
            self.pending_opens.remove(&pane);
        } else {
            self.retire_open(pane, &path);
        }
        self.close_history_for_tab(pane, &path, cx);
        if let Some(editors) = self.pane_editors.get_mut(&pane) {
            editors.remove(&path);
            if editors.is_empty() {
                self.pane_editors.remove(&pane);
            }
        }
        if let Some(observers) = self.split_breadcrumb_observers.get_mut(&pane) {
            observers.remove(&path);
            if observers.is_empty() {
                self.split_breadcrumb_observers.remove(&pane);
            }
        }
        if !self.panes.all_tabs().any(|tabs| tabs.contains(&path)) {
            self.close_language_document(&path, cx);
            self.close_problems(&path, cx);
            self.observers.remove(&path);
            self.reloading.remove(&path);
            self.closing_after_save.remove(&path);
            if let Some(owner) = self.editors.remove(&path) {
                self.reload_sources.remove(&owner.entity_id());
            }
        }
        self.close_requested = self.editors.is_empty();
        self.focus_editor = true;
        cx.notify();
    }

    fn close_tab(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.tabs().active_path().map(Path::to_path_buf) else {
            window.remove_window();
            return;
        };
        self.close_named_tab(self.panes.active(), path, window, cx);
    }

    fn close_named_tab(
        &mut self,
        pane: PaneId,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tabs) = self.panes.tabs(pane) else {
            return;
        };
        if !tabs.contains(&path) || self.moving_file(&path) {
            return;
        }
        let has_other_view = self
            .panes
            .all_tabs()
            .filter(|tabs| tabs.contains(&path))
            .count()
            > 1;
        if !has_other_view && self.editors[&path].read(cx).has_unsaved_changes(cx) {
            self.prompt_save(Some((pane, path)), window, cx);
        } else if self.editors.len() == 1 && !has_other_view {
            window.remove_window();
        } else {
            self.close_path(pane, path, cx);
            self.focus_active(window, cx);
        }
    }

    /// Returns true if the close is waiting for a decision.
    fn confirm_window_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.file_move_pending() {
            return true;
        }
        if self.has_unsaved_changes(cx) {
            self.prompt_save(None, window, cx);
            true
        } else {
            false
        }
    }

    fn prompt_save(
        &mut self,
        path: Option<(PaneId, PathBuf)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prompt_open || cx.try_global::<QuitState>() == Some(&QuitState::Prompt) {
            return;
        }
        cx.set_global(QuitState::Idle);
        self.cancel_close();
        self.prompt_open = true;
        let (target, message) = match &path {
            Some((_, path)) => (
                Some(self.editors[path].entity_id()),
                format!("Save changes to {}?", path.display()),
            ),
            None => (None, "Save changes before closing the window?".into()),
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &message,
            None,
            &["Save", "Don't Save", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            let answer = answer.await.ok();
            this.update(cx, |this, cx| {
                this.prompt_open = false;
                if let Some((pane, path)) = &path {
                    let owner = this.editors.get(path).map(Entity::entity_id);
                    let tabs = this.panes.tabs(*pane);
                    if owner != target || !tabs.is_some_and(|tabs| tabs.contains(path)) {
                        return;
                    }
                }
                match (answer, path) {
                    (Some(0), Some((pane, path)))
                        if this
                            .editors
                            .get(&path)
                            .is_some_and(|editor| editor.read(cx).has_unsaved_changes(cx)) =>
                    {
                        let accepted = this.editors[&path].update(cx, Editor::save_for_close);
                        this.closing_after_save.insert(path, (pane, accepted));
                    }
                    (Some(0 | 1), Some((pane, path))) => this.close_path(pane, path, cx),
                    (Some(0), None) if this.has_unsaved_changes(cx) => {
                        let mut writes = CloseWrites::default();
                        this.save_for_close(&mut writes, cx);
                        this.close_after_save = Some(writes);
                    }
                    (Some(0 | 1), None) => {
                        this.close_requested = true;
                        cx.notify();
                    }
                    _ => {}
                }
            })
            .ok();
        })
        .detach();
    }

    fn apply_changes(&mut self, changes: &[FileChange], cx: &mut Context<Self>) {
        self.git_files_changed(changes, cx);
        // The watcher broadcasts every root. A new importer anywhere below
        // this project matters, even inside another open project.
        if changes.iter().any(|change| {
            self.tree
                .as_ref()
                .is_none_or(|tree| change.path.starts_with(tree.root()))
                || self.editors.contains_key(&change.path)
        }) {
            self.refactor_files_changed();
        }
        if let Some((find, _)) = &self.project_find {
            find.update(cx, |find, cx| find.files_changed(changes, cx));
        }
        self.update_index_for_changes(changes, cx);
        self.update_analysis_for_changes(changes, cx);
        self.update_local_history_for_changes(changes, cx);
        let mut refresh = HashSet::new();
        for change in changes {
            if change.kind != ChangeKind::Modified
                && let Some(parent) = change.path.parent()
                && self
                    .tree
                    .as_ref()
                    .is_some_and(|tree| tree.is_expanded(parent))
            {
                refresh.insert(parent.to_path_buf());
            }
            self.reload_path(&change.path, cx);
        }
        for dir in refresh {
            self.load_dir(dir, cx);
        }
    }

    fn set_appearance(&mut self, appearance: WindowAppearance, cx: &mut Context<Self>) {
        let shared_theme = storm_ui::Theme::effective(appearance, cx);
        let theme = Theme::from_appearance(shared_theme.appearance());
        if theme != self.theme {
            self.theme = theme;
            if let Some(picker) = self.search.picker() {
                picker.update(cx, |picker, cx| picker.set_theme(shared_theme, cx));
            }
            if let Some((find, _)) = &self.project_find {
                find.update(cx, |find, cx| find.set_theme(shared_theme, cx));
            }
            cx.notify();
        }
    }

    fn close_window(&mut self, _: &CloseWindow, window: &mut Window, cx: &mut Context<Self>) {
        if !self.confirm_window_close(window, cx) {
            window.remove_window();
        }
    }

    fn is_launcher(&self) -> bool {
        self.tree.is_none() && self.editors.is_empty() && self.dock.is_none()
    }

    fn render_launcher(theme: storm_ui::Theme) -> Div {
        let colors = theme.colors();
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .flex_col()
            .gap(px(18.))
            .child(
                div()
                    .text_size(px(26.))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child(APP_NAME),
            )
            .child(
                div()
                    .id("open-file-or-folder")
                    .text_size(px(13.))
                    .debug_selector(|| "open-file-or-folder".to_owned())
                    .px_4()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.surface)
                    .hover(|style| style.bg(colors.selection))
                    .cursor_pointer()
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(OpenFileOrFolder), cx)
                    })
                    .child("Open File or Folder…"),
            )
    }
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        perf::isolation::track(|events| events.draws += 1);
        if let Some(startup) = &self.startup {
            perf::on_render(startup);
        }
        if std::mem::take(&mut self.close_requested) {
            window.remove_window();
        }
        if std::mem::take(&mut self.focus_editor) {
            self.focus_active(window, cx);
        }
        let theme = storm_ui::Theme::effective(window.appearance(), cx);
        let launcher = self.is_launcher();
        let (tree_panel, body) = if launcher {
            (None, Self::render_launcher(theme))
        } else {
            let tree_panel = if self.tree_hidden {
                None
            } else {
                self.render_tree(cx)
            };
            let editor_area = if self.tree.is_some() && self.editors.is_empty() {
                self.project_start(theme.colors(), cx)
            } else {
                self.render_pane_layout(self.panes.layout(), window, cx)
            };
            let body = if let Some(dock) = self.dock.as_ref() {
                dock.update(cx, |dock, cx| {
                    dock.set_theme(theme, cx);
                    dock.render_with(editor_area, cx)
                })
            } else {
                editor_area
            };
            (tree_panel, body)
        };
        div()
            .relative()
            .key_context(Self::KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_modifiers_changed(cx.listener(Self::search_modifiers))
            .capture_key_down(cx.listener(|this, _, _, _| this.search.reset_shift()))
            .on_action(cx.listener(|this, _: &GoToFile, window, cx| {
                this.open_search(SearchMode::Files, window, cx)
            }))
            .on_action(cx.listener(|this, _: &GoToClass, window, cx| {
                this.open_search(SearchMode::Classes, window, cx)
            }))
            .on_action(cx.listener(|this, _: &GoToSymbol, window, cx| {
                this.open_search(SearchMode::Symbols, window, cx)
            }))
            .on_action(cx.listener(|this, _: &FileStructure, window, cx| {
                this.open_search(SearchMode::Structure, window, cx)
            }))
            .on_action(cx.listener(|this, _: &FindAction, window, cx| {
                this.open_search(SearchMode::Actions, window, cx)
            }))
            .on_action(cx.listener(|this, _: &RecentFiles, window, cx| {
                this.open_search(SearchMode::Recent, window, cx)
            }))
            .on_action(cx.listener(Self::open_project_find))
            .on_action(cx.listener(Self::optimize_imports))
            .on_action(cx.listener(Self::move_file))
            .on_action(cx.listener(Self::go_to_definition))
            .on_action(cx.listener(Self::rename_symbol))
            .on_action(cx.listener(Self::extract_variable))
            .on_action(cx.listener(Self::extract_function))
            .on_action(cx.listener(Self::show_quick_fixes))
            .on_action(cx.listener(Self::undo_last_refactoring))
            .on_action(cx.listener(Self::find_usages))
            .on_action(cx.listener(Self::navigate_back))
            .on_action(cx.listener(Self::navigate_forward))
            .on_action(cx.listener(Self::show_completion))
            .on_action(cx.listener(Self::quick_documentation))
            .on_action(cx.listener(Self::parameter_info))
            .on_action(cx.listener(Self::show_inlay_hints))
            .on_action(cx.listener(Self::toggle_problems))
            .on_action(cx.listener(Self::toggle_git))
            .on_action(cx.listener(Self::refresh_git))
            .on_action(cx.listener(Self::show_local_history))
            .on_action(cx.listener(Self::open_project_replace))
            .on_action(cx.listener(Self::close_window))
            .on_action(cx.listener(Self::close_tab))
            .on_action(cx.listener(Self::next_tab))
            .on_action(cx.listener(Self::split_right))
            .on_action(cx.listener(Self::split_down))
            .on_action(cx.listener(Self::next_splitter))
            .on_action(cx.listener(|this, _: &SaveAll, _, cx| this.save_modified(cx)))
            .on_action(cx.listener(Self::toggle_format_on_save))
            .on_action(cx.listener(Self::toggle_terminal))
            .on_action(cx.listener(Self::new_terminal))
            .on_action(cx.listener(Self::close_terminal))
            .on_action(cx.listener(Self::choose_run))
            .on_action(cx.listener(Self::run_current_test))
            .on_action(cx.listener(Self::toggle_run))
            .on_action(cx.listener(Self::stop_run))
            .on_action(cx.listener(Self::rerun))
            .on_action(cx.listener(Self::debug_current_file))
            .on_action(cx.listener(Self::debug_chrome))
            .on_action(cx.listener(Self::show_debugger))
            .on_action(cx.listener(Self::toggle_breakpoint))
            .on_action(cx.listener(Self::add_debug_watch))
            .on_action(cx.listener(Self::stop_debugging))
            .on_action(cx.listener(|this, _: &debug_panel::DebugContinue, _, cx| {
                this.debug_step(storm_debug::DebugCommand::Resume, cx);
            }))
            .on_action(cx.listener(|this, _: &debug_panel::DebugStepOver, _, cx| {
                this.debug_step(storm_debug::DebugCommand::StepOver, cx);
            }))
            .on_action(cx.listener(|this, _: &debug_panel::DebugStepInto, _, cx| {
                this.debug_step(storm_debug::DebugCommand::StepInto, cx);
            }))
            .on_action(cx.listener(|this, _: &debug_panel::DebugStepOut, _, cx| {
                this.debug_step(storm_debug::DebugCommand::StepOut, cx);
            }))
            .on_action(cx.listener(|this, _: &LeaveTerminal, window, cx| {
                this.focus_active(window, cx);
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(self.theme.background())
            .text_color(self.theme.foreground())
            .child(
                div()
                    .flex()
                    .min_h_0()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .children(tree_panel)
                    .child(div().min_w_0().flex_1().h_full().child(body)),
            )
            .children((!launcher).then(|| self.workspace_bar(theme.colors(), cx)))
            .children(self.search.picker().cloned().map(|picker| {
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top_8()
                    .flex()
                    .justify_center()
                    .child(picker)
            }))
            .children(self.project_find.as_ref().map(|(find, _)| {
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top_8()
                    .flex()
                    .justify_center()
                    .child(find.clone())
            }))
            .children(self.startup.clone().map(perf::paint_marker))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{
        Action as _, Keystroke, Modifiers, OwnedMenuItem, ScrollStrategy, TestAppContext,
        VisualTestContext,
    };

    async fn open_empty_window(cx: &mut TestAppContext) -> WindowHandle<MainWindow> {
        cx.update(init);
        let task = cx.update(|cx| open_main_window(None, cx));
        cx.run_until_parked();
        task.await.expect("main window opens")
    }

    fn args(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_the_command_line() {
        let open = |path: Option<&str>| Command::Open {
            path: path.map(PathBuf::from),
        };
        assert_eq!(parse_args(args(&[])), open(None));
        assert_eq!(parse_args(args(&["a.ts"])), open(Some("a.ts")));
        assert_eq!(parse_args(args(&["a.ts", "b.ts"])), open(Some("a.ts")));
        assert_eq!(parse_args(args(&["--version"])), Command::Version);
        assert_eq!(parse_args(args(&["a.ts", "-V"])), Command::Version);
        // macOS adds a process serial number when it launches the bundle.
        assert_eq!(parse_args(args(&["-psn_0_12345"])), open(None));
        assert_eq!(
            parse_args(args(&["-psn_0_12345", "a.ts"])),
            open(Some("a.ts"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_non_utf8_path_is_kept_as_is() {
        use std::os::unix::ffi::OsStringExt as _;
        let bytes = vec![b'f', 0xff, b'.', b't', b's'];
        let arg = OsString::from_vec(bytes.clone());
        assert!(arg.to_str().is_none());
        assert_eq!(
            parse_args([arg]),
            Command::Open {
                path: Some(PathBuf::from(OsString::from_vec(bytes))),
            }
        );
        // A flag that is not UTF-8 is still a flag.
        let flag = OsString::from_vec(vec![b'-', 0xff]);
        assert_eq!(parse_args([flag]), Command::Open { path: None });
    }

    #[gpui_kit::test]
    async fn opens_one_window_and_cmd_w_closes_it(cx: &mut TestAppContext) {
        let window = open_empty_window(cx).await;
        assert_eq!(cx.windows().len(), 1);

        cx.simulate_keystrokes(window.into(), "cmd-w");
        cx.run_until_parked();

        assert!(cx.windows().is_empty());
    }

    #[gpui_kit::test]
    async fn reopen_opens_one_window_only_when_none_is_open(cx: &mut TestAppContext) {
        let window = open_empty_window(cx).await;
        cx.simulate_keystrokes(window.into(), "cmd-w");
        cx.run_until_parked();
        assert!(cx.windows().is_empty());

        cx.update(reopen);
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);

        cx.update(reopen);
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
    }

    #[gpui_kit::test]
    async fn close_window_action_closes_the_window(cx: &mut TestAppContext) {
        let window = open_empty_window(cx).await;

        cx.dispatch_action(window.into(), CloseWindow);
        cx.run_until_parked();

        assert!(cx.windows().is_empty());
    }

    #[gpui_kit::test]
    async fn native_open_dialog_replaces_launcher_with_project(cx: &mut TestAppContext) {
        let root = temp_project("launcher-project");
        std::fs::write(root.join("index.ts"), "export const value = 5;\n").unwrap();
        let window = open_empty_window(cx).await;
        window
            .update(cx, |view, window, _| {
                assert!(view.is_launcher());
                window.activate_window();
            })
            .unwrap();

        cx.dispatch_action(window.into(), OpenFileOrFolder);
        cx.run_until_parked();
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response(|options| {
            assert!(options.files && options.directories && !options.multiple);
            None
        });
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);

        {
            let mut visual = VisualTestContext::from_window(window.into(), cx);
            let button = visual
                .debug_bounds("open-file-or-folder")
                .expect("open button is visible");
            visual.simulate_click(button.center(), Modifiers::default());
        }
        cx.run_until_parked();
        cx.simulate_path_prompt_response(|_| Some(vec![root.clone()]));
        cx.run_until_parked();

        assert_eq!(cx.windows().len(), 1);
        assert!(window.update(cx, |_, _, _| ()).is_err());
        let project = cx.windows()[0].downcast::<MainWindow>().unwrap();
        project
            .update(cx, |view, _, _| {
                assert_eq!(view.tree().unwrap().root(), root);
                assert!(
                    view.rows
                        .iter()
                        .any(|row| row.entry.path == root.join("index.ts"))
                );
            })
            .unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    fn cmd_q_is_bound_to_a_global_quit_action(cx: &mut TestAppContext) {
        cx.update(init);
        cx.update(|cx| {
            let keymap = cx.key_bindings();
            let keymap = keymap.borrow();
            let keystrokes: Vec<Keystroke> = keymap
                .bindings_for_action(&Quit)
                .flat_map(|binding| binding.keystrokes().iter().map(|k| k.inner().clone()))
                .collect();
            assert_eq!(keystrokes, vec![Keystroke::parse("cmd-q").unwrap()]);
            assert!(cx.is_action_available(&Quit));
        });
    }

    #[gpui_kit::test]
    fn menu_bar_has_quit_and_close_window(cx: &mut TestAppContext) {
        cx.update(init);
        let menus = cx.update(|cx| cx.get_menus()).expect("menus are set");

        let names: Vec<&str> = menus.iter().map(|menu| menu.name.as_ref()).collect();
        assert_eq!(names, [APP_NAME, "File", "Search", "Git", "Run", "Window"]);

        let actions: Vec<(String, &str)> = menus
            .iter()
            .flat_map(|menu| &menu.items)
            .filter_map(|item| match item {
                OwnedMenuItem::Action { name, action, .. } => {
                    Some((name.to_string(), action.name()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            actions,
            [
                (
                    "Preferences…".to_string(),
                    preferences::OpenPreferences.name()
                ),
                (
                    "Reload Preferences".to_string(),
                    preferences::ReloadPreferences.name()
                ),
                ("Quit OpenStorm".to_string(), Quit.name()),
                ("Open File or Folder…".to_string(), OpenFileOrFolder.name()),
                ("Save All".to_string(), SaveAll.name()),
                (
                    "Local History".to_string(),
                    local_history::panel::ShowLocalHistory.name(),
                ),
                (
                    "Toggle Format on Save".to_string(),
                    ToggleFormatOnSave.name(),
                ),
                ("Find in Files".to_string(), FindInFiles.name()),
                ("Replace in Files".to_string(), ReplaceInFiles.name()),
                (
                    "Show Git Tool Window".to_string(),
                    git_panel::ToggleGit.name()
                ),
                (
                    "Refresh Git Status".to_string(),
                    git_panel::RefreshGit.name()
                ),
                (
                    "Choose Run Configuration".to_string(),
                    run_panel::ChooseRun.name()
                ),
                (
                    "Show Run Tool Window".to_string(),
                    run_panel::ToggleRun.name()
                ),
                ("Rerun".to_string(), run_panel::Rerun.name()),
                ("Stop".to_string(), run_panel::StopRun.name()),
                (
                    "Debug Current File".to_string(),
                    debug_panel::DebugCurrentFile.name()
                ),
                (
                    "Debug in Chrome…".to_string(),
                    debug_panel::DebugChrome.name()
                ),
                (
                    "Show Debug Tool Window".to_string(),
                    debug_panel::ShowDebugger.name()
                ),
                (
                    "Toggle Breakpoint".to_string(),
                    storm_editor::actions::ToggleBreakpoint.name()
                ),
                (
                    "Continue Debugging".to_string(),
                    debug_panel::DebugContinue.name()
                ),
                ("Step Over".to_string(), debug_panel::DebugStepOver.name()),
                ("Step Into".to_string(), debug_panel::DebugStepInto.name()),
                ("Step Out".to_string(), debug_panel::DebugStepOut.name()),
                (
                    "Stop Debugging".to_string(),
                    debug_panel::StopDebugging.name()
                ),
                ("Add Watch…".to_string(), debug_panel::AddDebugWatch.name()),
                ("Close Window".to_string(), CloseWindow.name()),
                ("Split Right".to_string(), SplitVertically.name()),
                ("Split Down".to_string(), SplitHorizontally.name()),
                ("Go to Next Splitter".to_string(), NextSplitter.name()),
            ]
        );
    }

    #[gpui_kit::test]
    async fn theme_follows_the_window_appearance(cx: &mut TestAppContext) {
        let window = open_empty_window(cx).await;

        window
            .update(cx, |view, window, cx| {
                assert_eq!(view.theme(), Theme::from_appearance(window.appearance()));
                view.set_appearance(WindowAppearance::VibrantDark, cx);
                assert_eq!(view.theme(), Theme::Dark);
                view.set_appearance(WindowAppearance::Light, cx);
                assert_eq!(view.theme(), Theme::Light);
            })
            .unwrap();
    }

    #[test]
    fn appearance_maps_to_theme() {
        assert_eq!(
            Theme::from_appearance(WindowAppearance::Light),
            Theme::Light
        );
        assert_eq!(
            Theme::from_appearance(WindowAppearance::VibrantLight),
            Theme::Light
        );
        assert_eq!(Theme::from_appearance(WindowAppearance::Dark), Theme::Dark);
        assert_eq!(
            Theme::from_appearance(WindowAppearance::VibrantDark),
            Theme::Dark
        );
        assert_ne!(Theme::Light.background(), Theme::Dark.background());
        assert_ne!(Theme::Light.foreground(), Theme::Dark.foreground());
    }

    #[gpui_kit::test]
    async fn opens_a_file_in_an_editor(cx: &mut TestAppContext) {
        let path = std::env::temp_dir().join(format!("openstorm-open-{}.ts", std::process::id()));
        std::fs::write(&path, "const a = 1;\r\n").unwrap();
        cx.update(init);
        let task = cx.update(|cx| open(Some(path.clone()), cx));
        cx.run_until_parked();
        let window = task.await.expect("window opens");
        std::fs::remove_file(&path).unwrap();

        let (text, editor_path) = window
            .update(cx, |view, _, cx| {
                let editor = view.editor().expect("editor is open").read(cx);
                (
                    editor.buffer().rope().to_string(),
                    editor.path().map(PathBuf::from),
                )
            })
            .unwrap();
        assert_eq!(text, "const a = 1;\r\n");
        assert_eq!(editor_path, Some(path));

        cx.simulate_keystrokes(window.into(), "cmd-w");
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
    }

    #[gpui_kit::test]
    async fn typing_and_cmd_s_edit_and_save_the_opened_file(cx: &mut TestAppContext) {
        let path = std::env::temp_dir().join(format!("openstorm-save-{}.ts", std::process::id()));
        std::fs::write(&path, "let a;\n").unwrap();
        cx.update(init);
        let task = cx.update(|cx| open(Some(path.clone()), cx));
        cx.run_until_parked();
        let window = task.await.expect("window opens");

        cx.simulate_keystrokes(window.into(), "cmd-down x cmd-s");

        assert_eq!(std::fs::read_to_string(&path).unwrap(), "let a;\nx");
        let modified = window
            .update(cx, |view, _, cx| {
                view.editor().unwrap().read(cx).buffer().is_modified()
            })
            .unwrap();
        assert!(!modified);
        std::fs::remove_file(&path).unwrap();
    }

    #[gpui_kit::test]
    async fn typing_in_a_dirty_document_only_notifies_the_editor(cx: &mut TestAppContext) {
        use std::{cell::Cell, rc::Rc};

        let root = temp_project("dirty-notifications");
        let path = root.join("typing.ts");
        std::fs::write(&path, "").unwrap();
        cx.update(init);
        let task = cx.update(|cx| open(Some(path.clone()), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        let shell = window.entity(cx).unwrap();
        let notified = Rc::new(Cell::new(false));
        let flag = notified.clone();
        let _watch = cx.update(|cx| cx.observe(&shell, move |_, _| flag.set(true)));

        cx.simulate_keystrokes(window.into(), "a");
        assert!(notified.replace(false), "the tab became dirty");
        cx.simulate_keystrokes(window.into(), "b c");
        assert!(
            !notified.get(),
            "the dirty tab and breadcrumb did not change"
        );

        cx.dispatch_action(window.into(), SplitVertically);
        cx.run_until_parked();
        notified.set(false);
        cx.simulate_keystrokes(window.into(), "cmd-down d e");
        assert!(!notified.get(), "the split also shows only the filename");
        cx.simulate_keystrokes(window.into(), "cmd-s");
        assert!(notified.replace(false), "the shared document became clean");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "abcde");
        cx.simulate_keystrokes(window.into(), "left");
        assert!(
            notified.get(),
            "clean split navigation updates the breadcrumb"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn a_missing_file_is_an_error(cx: &mut TestAppContext) {
        cx.update(init);
        let path = std::env::temp_dir().join("openstorm-missing/none.ts");
        let task = cx.update(|cx| open(Some(path), cx));
        cx.run_until_parked();
        let error = task.await.unwrap_err();
        assert!(error.to_string().contains("none.ts"), "{error}");
        assert!(cx.windows().is_empty());
    }

    /// A fresh project directory with the same canonical path the app will use.
    pub(super) fn temp_project(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("openstorm-app-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    #[cfg(unix)]
    #[gpui_kit::test]
    async fn a_symlink_and_its_target_share_one_project_window(cx: &mut TestAppContext) {
        let fixture = temp_project("linked-project");
        let project = fixture.join("source");
        let link = fixture.join("link");
        std::fs::create_dir(&project).unwrap();
        std::os::unix::fs::symlink(&project, &link).unwrap();

        cx.update(init);
        let first = cx.update(|cx| open(Some(link), cx));
        cx.run_until_parked();
        let first = first.await.unwrap();
        first
            .update(cx, |view, _, _| {
                assert_eq!(view.tree().unwrap().root(), project)
            })
            .unwrap();
        let second = cx.update(|cx| open(Some(project.clone()), cx));
        cx.run_until_parked();
        second.await.unwrap();
        assert_eq!(cx.windows().len(), 1);
        std::fs::remove_dir_all(fixture).unwrap();
    }

    fn tree_names(view: &MainWindow) -> Vec<String> {
        view.tree()
            .expect("a project is open")
            .rows()
            .iter()
            .map(|row| row.entry.name.to_string_lossy().into_owned())
            .collect()
    }

    fn active_name(view: &MainWindow) -> Option<String> {
        view.tabs()
            .active_path()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
    }

    #[gpui_kit::test]
    async fn a_folder_opens_as_a_lazy_project_tree(cx: &mut TestAppContext) {
        let root = temp_project("folder");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/react")).unwrap();
        std::fs::write(root.join("src/a.ts"), "let a;\n").unwrap();
        std::fs::write(root.join("package.json"), "{}").unwrap();
        cx.update(init);
        let task = cx.update(|cx| open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = task.await.expect("window opens");
        cx.run_until_parked();

        let (names, loaded) = window
            .update(cx, |view, _, _| {
                (tree_names(view), view.tree().unwrap().loaded_count())
            })
            .unwrap();
        // Only the root is listed, and node_modules is excluded.
        assert_eq!(names, ["src", "package.json"]);
        assert_eq!(loaded, 1);

        window
            .update(cx, |view, _, cx| view.toggle_dir(root.join("src"), cx))
            .unwrap();
        cx.run_until_parked();
        let names = window.update(cx, |view, _, _| tree_names(view)).unwrap();
        assert_eq!(names, ["src", "a.ts", "package.json"]);

        window
            .update(cx, |view, _, cx| view.open_file(root.join("src/a.ts"), cx))
            .unwrap();
        cx.run_until_parked();
        let (tabs, active) = window
            .update(cx, |view, _, _| (view.tabs().len(), active_name(view)))
            .unwrap();
        assert_eq!(tabs, 1);
        assert_eq!(active.as_deref(), Some("a.ts"));

        window
            .update(cx, |view, _, cx| view.toggle_dir(root.join("src"), cx))
            .unwrap();
        let names = window.update(cx, |view, _, _| tree_names(view)).unwrap();
        assert_eq!(names, ["src", "package.json"]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gpui_kit::test]
    async fn the_cached_rows_follow_expand_and_collapse(cx: &mut TestAppContext) {
        let root = temp_project("cached-rows");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/a.ts"), "let a;\n").unwrap();
        cx.update(init);
        let task = cx.update(|cx| open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = task.await.expect("window opens");
        cx.run_until_parked();
        let rows = |cx: &mut TestAppContext| window.update(cx, |view, _, _| view.rows.len());

        assert_eq!(rows(cx).unwrap(), 1);
        window
            .update(cx, |view, _, cx| view.toggle_dir(root.join("src"), cx))
            .unwrap();
        cx.run_until_parked();
        assert_eq!(rows(cx).unwrap(), 2);
        window
            .update(cx, |view, _, cx| view.toggle_dir(root.join("src"), cx))
            .unwrap();
        assert_eq!(rows(cx).unwrap(), 1);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gpui_kit::test]
    async fn a_listing_that_arrives_after_a_collapse_is_ignored(cx: &mut TestAppContext) {
        let root = temp_project("late-listing");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/a.ts"), "let a;\n").unwrap();
        cx.update(init);
        let task = cx.update(|cx| open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = task.await.expect("window opens");
        cx.run_until_parked();

        // Open and close src before its listing comes back.
        window
            .update(cx, |view, _, cx| {
                view.toggle_dir(root.join("src"), cx);
                view.toggle_dir(root.join("src"), cx);
            })
            .unwrap();
        cx.run_until_parked();

        let (loaded, rows) = window
            .update(cx, |view, _, _| {
                (view.tree().unwrap().loaded_count(), view.rows.len())
            })
            .unwrap();
        assert_eq!(loaded, 1, "only the root is listed");
        assert_eq!(rows, 1);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gpui_kit::test]
    async fn a_50000_entry_listing_builds_only_the_visible_rows(cx: &mut TestAppContext) {
        let root = temp_project("huge");
        cx.update(init);
        let task = cx.update(|cx| open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = task.await.expect("window opens");
        cx.run_until_parked();

        let entries: Vec<Entry> = (0..50_000)
            .map(|n| Entry {
                name: OsString::from(format!("file{n:05}.ts")),
                is_dir: false,
                path: root.join(format!("file{n:05}.ts")),
            })
            .collect();
        window
            .update(cx, |view, _, cx| {
                view.rows_built = 0;
                view.finish_load_dir(root.clone(), Ok(entries), cx);
            })
            .unwrap();
        cx.run_until_parked();

        let (rows, built) = window
            .update(cx, |view, _, _| (view.rows.len(), view.rows_built))
            .unwrap();
        assert_eq!(rows, 50_000);
        assert!(
            (10..=500).contains(&built),
            "built {built} row elements for 50,000 rows"
        );

        // At the bottom of the list the work is the same, not the whole list.
        window
            .update(cx, |view, _, cx| {
                view.rows_built = 0;
                view.tree_scroll
                    .scroll_to_item(49_999, ScrollStrategy::Bottom);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        let built = window.update(cx, |view, _, _| view.rows_built).unwrap();
        assert!(
            (1..=500).contains(&built),
            "built {built} row elements at the bottom"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gpui_kit::test]
    async fn ctrl_tab_switches_tabs_and_cmd_w_closes_the_active_one(cx: &mut TestAppContext) {
        let root = temp_project("tabs");
        std::fs::write(root.join("a.ts"), "a").unwrap();
        std::fs::write(root.join("b.ts"), "b").unwrap();
        cx.update(init);
        let task = cx.update(|cx| open(Some(root.join("a.ts")), cx));
        cx.run_until_parked();
        let window = task.await.expect("window opens");
        window
            .update(cx, |view, _, cx| view.open_file(root.join("b.ts"), cx))
            .unwrap();
        cx.run_until_parked();
        let active =
            |cx: &mut TestAppContext| window.update(cx, |view, _, _| active_name(view)).unwrap();
        assert_eq!(active(cx).as_deref(), Some("b.ts"));

        cx.simulate_keystrokes(window.into(), "ctrl-tab");
        assert_eq!(active(cx).as_deref(), Some("a.ts"));
        cx.simulate_keystrokes(window.into(), "ctrl-tab");
        assert_eq!(active(cx).as_deref(), Some("b.ts"));

        cx.simulate_keystrokes(window.into(), "cmd-w");
        assert_eq!(active(cx).as_deref(), Some("a.ts"));
        let tabs = window.update(cx, |view, _, _| view.tabs().len()).unwrap();
        assert_eq!(tabs, 1);
        assert_eq!(cx.windows().len(), 1);

        // The last tab closes the window.
        cx.simulate_keystrokes(window.into(), "cmd-w");
        assert!(cx.windows().is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    pub(super) fn queue_delayed_replacement(
        window: WindowHandle<MainWindow>,
        cx: &mut TestAppContext,
    ) {
        window
            .update(cx, |view, _, cx| {
                let editor = view.editor().unwrap();
                editor.update(cx, |editor, _| editor.delay_next_row(10));
            })
            .unwrap();
        for key in ["shift-down", "b"] {
            cx.dispatch_keystroke(window.into(), Keystroke::parse(key).unwrap());
        }
        window
            .update(cx, |view, _, cx| {
                let owner = view.editors.values().next().unwrap().read(cx);
                assert!(owner.has_unsaved_changes(cx));
                assert!(!owner.buffer().is_modified());
            })
            .unwrap();
    }

    #[gpui_kit::test]
    async fn closing_a_split_preserves_its_pending_replacement(cx: &mut TestAppContext) {
        let root = temp_project("pending-split-close");
        let path = root.join("a.txt");
        let text = "x".repeat(4096);
        std::fs::write(&path, &text).unwrap();
        cx.update(init);
        let task = cx.update(|cx| open(Some(path.clone()), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        cx.dispatch_action(window.into(), SplitVertically);
        queue_delayed_replacement(window, cx);
        cx.dispatch_keystroke(window.into(), Keystroke::parse("cmd-w").unwrap());
        assert!(!cx.has_pending_prompt());
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                assert_eq!(view.panes.all_tabs().count(), 1);
                let editor = view.editor().unwrap().read(cx);
                let result = editor.buffer().rope().to_string();
                assert_eq!(result, format!("b{}", &text[10..]));
                assert!(view.tabs().is_modified(&path));
            })
            .unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn quit_prompts_and_saves_pending_split_input(cx: &mut TestAppContext) {
        let root = temp_project("pending-quit");
        let path = root.join("a.txt");
        let text = "x".repeat(4096);
        std::fs::write(&path, &text).unwrap();
        cx.update(init);
        let task = cx.update(|cx| open(Some(path.clone()), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        cx.dispatch_action(window.into(), SplitVertically);
        queue_delayed_replacement(window, cx);
        cx.update(quit);
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Save");
        cx.run_until_parked();
        let disk = std::fs::read_to_string(path).unwrap();
        assert_eq!(disk, format!("b{}", &text[10..]));
        assert!(cx.read(|cx| cx.try_global::<QuitState>() == Some(&QuitState::Idle)));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn last_tab_prompts_for_queued_input_before_save_or_discard(cx: &mut TestAppContext) {
        cx.update(init);
        for save in [true, false] {
            let root = temp_project("pending-last-close");
            let path = root.join("a.txt");
            let text = "x".repeat(4096);
            std::fs::write(&path, &text).unwrap();
            let task = cx.update(|cx| open(Some(path.clone()), cx));
            cx.run_until_parked();
            let window = task.await.unwrap();
            queue_delayed_replacement(window, cx);
            cx.dispatch_keystroke(window.into(), Keystroke::parse("cmd-w").unwrap());
            assert!(cx.has_pending_prompt());
            cx.simulate_prompt_answer(if save { "Save" } else { "Don't Save" });
            cx.run_until_parked();
            assert!(cx.windows().is_empty());
            let disk = std::fs::read_to_string(path).unwrap();
            if save {
                assert_eq!(disk, format!("b{}", &text[10..]));
            } else {
                assert_eq!(disk, text);
            }
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    fn queue_wrapped_replacement(window: WindowHandle<MainWindow>, cx: &mut TestAppContext) {
        for key in ["alt-z", "shift-down", "b"] {
            cx.dispatch_keystroke(window.into(), Keystroke::parse(key).unwrap());
        }
        window
            .update(cx, |view, _, cx| {
                let owner = view.editors.values().next().unwrap().read(cx);
                assert!(owner.has_unsaved_changes(cx));
                assert!(!owner.buffer().is_modified());
            })
            .unwrap();
    }

    #[gpui_kit::test]
    async fn closing_a_wrapped_split_preserves_its_pending_replacement(cx: &mut TestAppContext) {
        let root = temp_project("wrapping-split-close");
        let path = root.join("a.txt");
        let text = "x".repeat(4096);
        std::fs::write(&path, &text).unwrap();
        cx.update(init);
        let task = cx.update(|cx| open(Some(path.clone()), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        cx.dispatch_action(window.into(), SplitVertically);
        cx.run_until_parked();
        queue_wrapped_replacement(window, cx);
        cx.dispatch_keystroke(window.into(), Keystroke::parse("cmd-w").unwrap());
        assert!(!cx.has_pending_prompt());
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                assert_eq!(view.panes.all_tabs().count(), 1);
                let editor = view.editor().unwrap().read(cx);
                let result = editor.buffer().rope().to_string();
                assert!(result.starts_with('b'));
                assert!((2..text.len()).contains(&result.len()));
                assert_eq!(&result[1..], &text[text.len() + 1 - result.len()..]);
                assert!(view.tabs().is_modified(&path));
            })
            .unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn last_wrapped_tab_waits_for_save_or_discard(cx: &mut TestAppContext) {
        cx.update(init);
        for (save, cancel) in [(true, false), (false, false), (true, true)] {
            let root = temp_project("wrapping-last-close");
            let path = root.join("a.txt");
            let text = "x".repeat(4096);
            std::fs::write(&path, &text).unwrap();
            let task = cx.update(|cx| open(Some(path.clone()), cx));
            cx.run_until_parked();
            let window = task.await.unwrap();
            queue_wrapped_replacement(window, cx);
            cx.dispatch_keystroke(window.into(), Keystroke::parse("cmd-w").unwrap());
            assert!(cx.has_pending_prompt());
            if cancel {
                cx.simulate_prompt_answer("Cancel");
                cx.run_until_parked();
                assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
                cx.dispatch_keystroke(window.into(), Keystroke::parse("cmd-w").unwrap());
                assert!(cx.has_pending_prompt());
            }
            cx.simulate_prompt_answer(if save { "Save" } else { "Don't Save" });
            cx.run_until_parked();
            assert!(cx.windows().is_empty());
            let disk = std::fs::read_to_string(path).unwrap();
            if save {
                assert!(disk.starts_with('b'));
                assert!((2..text.len()).contains(&disk.len()));
            } else {
                assert_eq!(disk, text);
            }
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[gpui_kit::test]
    async fn quit_prompts_and_saves_wrapped_split_input(cx: &mut TestAppContext) {
        let root = temp_project("wrapping-quit");
        let path = root.join("a.txt");
        let text = "x".repeat(4096);
        std::fs::write(&path, &text).unwrap();
        cx.update(init);
        let task = cx.update(|cx| open(Some(path.clone()), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        cx.dispatch_action(window.into(), SplitVertically);
        cx.run_until_parked();
        queue_wrapped_replacement(window, cx);
        cx.update(quit);
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Save");
        cx.run_until_parked();
        let disk = std::fs::read_to_string(path).unwrap();
        assert!(disk.starts_with('b'));
        assert!((2..text.len()).contains(&disk.len()));
        assert_eq!(&disk[1..], &text[text.len() + 1 - disk.len()..]);
        assert!(cx.read(|cx| cx.try_global::<QuitState>() == Some(&QuitState::Idle)));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn dirty_tab_close_waits_for_cancel_or_discard(cx: &mut TestAppContext) {
        let root = temp_project("dirty-close");
        let path = root.join("a.ts");
        std::fs::write(&path, "original").unwrap();
        cx.update(init);
        let task = cx.update(|cx| open(Some(path.clone()), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        cx.simulate_keystrokes(window.into(), "x cmd-w");
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert!(
            window
                .update(cx, |view, _, _| view.tabs().is_modified(&path))
                .unwrap()
        );
        cx.simulate_keystrokes(window.into(), "cmd-w");
        cx.simulate_prompt_answer("Don't Save");
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "original");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn save_all_writes_dirty_tabs_including_the_inactive_tab(cx: &mut TestAppContext) {
        let root = temp_project("save-all");
        let a = root.join("a.ts");
        let b = root.join("b.ts");
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        cx.update(init);
        let task = cx.update(|cx| open(Some(a.clone()), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        cx.simulate_keystrokes(window.into(), "x");
        window
            .update(cx, |view, _, cx| view.open_file(b.clone(), cx))
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes(window.into(), "y alt-cmd-s");
        cx.run_until_parked();
        assert_eq!(std::fs::read_to_string(a).unwrap(), "xa");
        assert_eq!(std::fs::read_to_string(b).unwrap(), "yb");
        assert!(
            !window
                .update(cx, |view, _, _| view.panes.has_modified())
                .unwrap()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn file_event_reloads_clean_tab_and_marks_dirty_tab(cx: &mut TestAppContext) {
        let root = temp_project("reload");
        let path = root.join("a.ts");
        std::fs::write(&path, "original").unwrap();
        cx.update(init);
        let task = cx.update(|cx| open(Some(path.clone()), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        let change = FileChange {
            path: path.clone(),
            kind: ChangeKind::Modified,
        };
        let read = |cx: &mut TestAppContext| {
            window
                .update(cx, |view, _, cx| {
                    let text = view.editor().unwrap().read(cx).buffer().rope().to_string();
                    (text, view.tabs().has_conflict(&path))
                })
                .unwrap()
        };
        std::fs::write(&path, "from disk").unwrap();
        cx.update(|cx| apply_changes(std::slice::from_ref(&change), cx));
        cx.run_until_parked();
        assert_eq!(read(cx), ("from disk".into(), false));
        cx.simulate_keystrokes(window.into(), "x");
        let (edited, _) = read(cx);
        assert_ne!(edited, "from disk");
        std::fs::write(&path, "external edit").unwrap();
        cx.update(|cx| apply_changes(&[change], cx));
        cx.run_until_parked();
        assert_eq!(read(cx), (edited, true));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn opening_an_open_file_activates_its_tab(cx: &mut TestAppContext) {
        let root = temp_project("reopen");
        std::fs::write(root.join("a.ts"), "a").unwrap();
        std::fs::write(root.join("b.ts"), "b").unwrap();
        cx.update(init);
        let task = cx.update(|cx| open(Some(root.join("a.ts")), cx));
        cx.run_until_parked();
        let window = task.await.expect("window opens");
        window
            .update(cx, |view, _, cx| view.open_file(root.join("b.ts"), cx))
            .unwrap();
        cx.run_until_parked();

        window
            .update(cx, |view, _, cx| view.open_file(root.join("a.ts"), cx))
            .unwrap();
        cx.run_until_parked();

        let (tabs, active) = window
            .update(cx, |view, _, _| (view.tabs().len(), active_name(view)))
            .unwrap();
        assert_eq!(tabs, 2);
        assert_eq!(active.as_deref(), Some("a.ts"));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
