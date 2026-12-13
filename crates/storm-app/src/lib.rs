//! The OpenStorm application shell: the app menu, the main window and its
//! light or dark theme, and the app-level key bindings.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::ops::Range;
use std::path::PathBuf;

use gpui_kit::{
    App, AppContext as _, Bounds, Context, Div, Entity, FocusHandle, Hsla, InteractiveElement as _,
    IntoElement, KeyBinding, Menu, MenuItem, MouseButton, MouseDownEvent, ParentElement as _,
    Render, Styled as _, Subscription, Task, TitlebarOptions, UniformListScrollHandle, Window,
    WindowAppearance, WindowBounds, WindowHandle, WindowOptions, actions, div, px, rgb, size,
    uniform_list,
};
use storm_buffer::Buffer;
use storm_editor::Editor;
use storm_workspace::{Entry, ProjectTree, Row, Tabs};

pub mod perf;

/// The name shown in the menu bar and the window title.
pub const APP_NAME: &str = "OpenStorm";

actions!(
    openstorm,
    [
        /// Quits the application.
        Quit,
        /// Closes the focused window.
        CloseWindow,
        /// Closes the active editor tab. With one tab or none, closes the
        /// window instead.
        CloseTab,
        /// Activates the next editor tab, wrapping after the last.
        NextTab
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
    ]
}

/// The menu bar. On macOS the first menu is the application menu.
pub fn app_menus() -> Vec<Menu> {
    vec![
        Menu::new(APP_NAME).items([MenuItem::action("Quit OpenStorm", Quit)]),
        Menu::new("Window").items([MenuItem::action("Close Window", CloseWindow)]),
    ]
}

/// Sets up the UI layers, key bindings, global actions and the menu bar.
pub fn init(cx: &mut App) {
    gpui_kit::init(cx);
    storm_editor::init(cx);
    cx.bind_keys(key_bindings());
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.set_menus(app_menus());
}

/// What `open` found at the path it was given.
enum Opened {
    File(PathBuf, Buffer),
    Folder(PathBuf),
}

/// Opens a main window. A file path opens in an editor tab and a folder
/// path opens as a project. The file is read on a background thread.
pub fn open(
    path: Option<PathBuf>,
    cx: &mut App,
) -> Task<gpui_kit::Result<WindowHandle<MainWindow>>> {
    let load = path.map(|path| {
        cx.background_spawn(async move {
            if path.is_dir() {
                return Ok(Opened::Folder(path));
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
        perf::on_window_open(window);
        cx.new(|cx| MainWindow::new(file, root, window, cx))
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
    focus_handle: FocusHandle,
    theme: Theme,
    /// The project tree, when a folder was opened.
    tree: Option<ProjectTree>,
    /// The visible rows of `tree`, flattened. Rebuilt only when the tree changes
    /// (`refresh_rows`), never in `render`.
    rows: Vec<Row>,
    tree_scroll: UniformListScrollHandle,
    /// How many row elements `render_rows` has built (tests only).
    #[cfg(test)]
    rows_built: usize,
    tabs: Tabs,
    /// One editor per open tab, by path.
    editors: HashMap<PathBuf, Entity<Editor>>,
    /// Focus the active editor on the next render.
    focus_editor: bool,
    _appearance: Subscription,
}

impl MainWindow {
    const KEY_CONTEXT: &'static str = "MainWindow";
    const TREE_WIDTH: f32 = 240.;
    const ROW_HEIGHT: f32 = 22.;
    const TAB_HEIGHT: f32 = 28.;

    fn new(
        file: Option<(PathBuf, Buffer)>,
        root: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let appearance = cx.observe_window_appearance(window, |this, window, cx| {
            this.set_appearance(window.appearance(), cx);
        });
        let mut this = Self {
            focus_handle: cx.focus_handle(),
            theme: Theme::from_appearance(window.appearance()),
            tree: root.clone().map(ProjectTree::new),
            rows: Vec::new(),
            tree_scroll: UniformListScrollHandle::new(),
            #[cfg(test)]
            rows_built: 0,
            tabs: Tabs::new(),
            editors: HashMap::new(),
            focus_editor: false,
            _appearance: appearance,
        };
        if let Some((path, buffer)) = file {
            this.add_tab(path, buffer, cx);
        }
        if let Some(root) = root {
            this.load_dir(root, cx);
        }
        this.focus_active(window, cx);
        this
    }

    pub fn theme(&self) -> Theme {
        self.theme
    }

    /// The editor of the active tab.
    pub fn editor(&self) -> Option<&Entity<Editor>> {
        self.tabs
            .active_path()
            .and_then(|path| self.editors.get(path))
    }

    pub fn tabs(&self) -> &Tabs {
        &self.tabs
    }

    pub fn tree(&self) -> Option<&ProjectTree> {
        self.tree.as_ref()
    }

    /// Focuses the active editor, or the window when no tab is open.
    fn focus_active(&self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = match self.editor() {
            Some(editor) => editor.read(cx).focus_handle().clone(),
            None => self.focus_handle.clone(),
        };
        window.focus(&focus, cx);
    }

    /// Adds a tab for a loaded buffer and makes it active.
    fn add_tab(&mut self, path: PathBuf, buffer: Buffer, cx: &mut Context<Self>) {
        let editor = cx.new(|cx| Editor::new(buffer, Some(path.clone()), cx));
        self.editors.insert(path.clone(), editor);
        self.tabs.open(path);
        self.focus_editor = true;
        cx.notify();
    }

    /// Opens `path` in a tab, or activates its tab when it is open. The file
    /// is read on a background thread.
    pub fn open_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.tabs.contains(&path) {
            self.tabs.open(path);
            self.focus_editor = true;
            cx.notify();
            return;
        }
        let read_path = path.clone();
        let read = cx
            .background_executor()
            .spawn(async move { Buffer::load(&read_path) });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| match result {
                Ok(buffer) if this.tabs.contains(&path) => {
                    // A second click finished first: keep that tab.
                    drop(buffer);
                    this.tabs.open(path);
                    this.focus_editor = true;
                    cx.notify();
                }
                Ok(buffer) => this.add_tab(path, buffer, cx),
                Err(error) => eprintln!("openstorm: {}: {error}", path.display()),
            })
            .ok();
        })
        .detach();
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

    fn activate_tab(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs.open(path);
        self.focus_active(window, cx);
        cx.notify();
    }

    fn next_tab(&mut self, _: &NextTab, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs.next();
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Closes the active tab. The last tab, or none, closes the window.
    fn close_tab(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() <= 1 {
            window.remove_window();
            return;
        }
        if let Some(path) = self.tabs.close_active() {
            self.editors.remove(&path);
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    /// The tree panel. Its rows are a `uniform_list`: GPUI asks `render_rows`
    /// for the rows in the viewport only (gpui-pre-0.3.16
    /// elements/uniform_list.rs 474-493), so a frame costs the same for 50,000
    /// rows as for 50.
    fn render_tree(&self, cx: &mut Context<Self>) -> Option<Div> {
        self.tree.as_ref()?;
        let list = uniform_list(
            "project-tree",
            self.rows.len(),
            cx.processor(|this, range, _, cx| this.render_rows(range, cx)),
        )
        .track_scroll(&self.tree_scroll)
        .size_full();
        Some(
            div()
                .w(px(Self::TREE_WIDTH))
                .h_full()
                .flex_none()
                .child(list),
        )
    }

    /// The row elements for `range` of `rows`, clamped to the rows there are.
    fn render_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<Div> {
        let end = range.end.min(self.rows.len());
        let start = range.start.min(end);
        #[cfg(test)]
        {
            self.rows_built += end - start;
        }
        self.rows[start..end]
            .iter()
            .map(|row| {
                let path = row.entry.path.clone();
                let is_dir = row.entry.is_dir;
                let marker = match (is_dir, row.expanded) {
                    (true, true) => "v ",
                    (true, false) => "> ",
                    (false, _) => "  ",
                };
                let label = format!("{marker}{}", row.entry.name.to_string_lossy());
                div()
                    .h(px(Self::ROW_HEIGHT))
                    .pl(px(8. + 12. * row.depth as f32))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                            if is_dir {
                                this.toggle_dir(path.clone(), cx);
                            } else {
                                this.open_file(path.clone(), cx);
                            }
                        }),
                    )
                    .child(label)
            })
            .collect()
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> Div {
        let active = self.tabs.active_path();
        let tabs: Vec<_> = self
            .tabs
            .paths()
            .iter()
            .map(|path| {
                let name = path.file_name().map_or_else(
                    || path.display().to_string(),
                    |name| name.to_string_lossy().into_owned(),
                );
                let background = if active == Some(path.as_path()) {
                    self.theme.tab_active()
                } else {
                    self.theme.background()
                };
                let target = path.clone();
                div()
                    .h(px(Self::TAB_HEIGHT))
                    .pl(px(10.))
                    .pr(px(10.))
                    .flex()
                    .items_center()
                    .bg(background)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                            this.activate_tab(target.clone(), window, cx);
                        }),
                    )
                    .child(name)
            })
            .collect();
        div().flex().flex_row().flex_none().children(tabs)
    }

    fn set_appearance(&mut self, appearance: WindowAppearance, cx: &mut Context<Self>) {
        let theme = Theme::from_appearance(appearance);
        if theme != self.theme {
            self.theme = theme;
            cx.notify();
        }
    }

    fn close_window(&mut self, _: &CloseWindow, window: &mut Window, _: &mut Context<Self>) {
        window.remove_window();
    }
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        perf::on_render();
        if std::mem::take(&mut self.focus_editor) {
            self.focus_active(window, cx);
        }
        let tree_panel = self.render_tree(cx);
        let tab_bar = self.render_tabs(cx);
        div()
            .key_context(Self::KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::close_window))
            .on_action(cx.listener(Self::close_tab))
            .on_action(cx.listener(Self::next_tab))
            .size_full()
            .flex()
            .flex_row()
            .bg(self.theme.background())
            .text_color(self.theme.foreground())
            .children(tree_panel)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .h_full()
                    .child(tab_bar)
                    .child(div().flex_1().children(self.editor().cloned())),
            )
            .children(perf::paint_marker())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{Action as _, Keystroke, OwnedMenuItem, ScrollStrategy, TestAppContext};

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
        assert_eq!(names, [APP_NAME, "Window"]);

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
                ("Quit OpenStorm".to_string(), Quit.name()),
                ("Close Window".to_string(), CloseWindow.name()),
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
    async fn a_missing_file_is_an_error(cx: &mut TestAppContext) {
        cx.update(init);
        let path = std::env::temp_dir().join("openstorm-missing/none.ts");
        let task = cx.update(|cx| open(Some(path), cx));
        cx.run_until_parked();
        let error = task.await.unwrap_err();
        assert!(error.to_string().contains("none.ts"), "{error}");
        assert!(cx.windows().is_empty());
    }

    /// A fresh project directory under the system temp dir.
    fn temp_project(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("openstorm-app-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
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
