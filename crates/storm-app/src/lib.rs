//! The OpenStorm application shell: the app menu, the main window and its
//! light or dark theme, and the app-level key bindings.

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;

use gpui_kit::{
    App, AppContext as _, Bounds, Context, Entity, FocusHandle, Hsla, InteractiveElement as _,
    IntoElement, KeyBinding, Menu, MenuItem, ParentElement as _, Render, Styled as _, Subscription,
    Task, TitlebarOptions, Window, WindowAppearance, WindowBounds, WindowHandle, WindowOptions,
    actions, div, px, rgb, size,
};
use storm_buffer::Buffer;
use storm_editor::Editor;

/// The name shown in the menu bar and the window title.
pub const APP_NAME: &str = "OpenStorm";

actions!(
    openstorm,
    [
        /// Quits the application.
        Quit,
        /// Closes the focused window.
        CloseWindow
    ]
);

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    /// Print the version and exit.
    Version,
    /// Open a window, with `path` in an editor when given.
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
        KeyBinding::new("cmd-w", CloseWindow, Some(MainWindow::KEY_CONTEXT)),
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

/// Opens a main window, with `path` in an editor when given. The file is
/// read on a background thread.
pub fn open(
    path: Option<PathBuf>,
    cx: &mut App,
) -> Task<gpui_kit::Result<WindowHandle<MainWindow>>> {
    let load = path.map(|path| {
        cx.background_spawn(async move {
            Buffer::load(&path)
                .map(|buffer| (path.clone(), buffer))
                .map_err(|error| {
                    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
                })
        })
    });
    cx.spawn(async move |cx| {
        let file = match load {
            Some(load) => Some(load.await?),
            None => None,
        };
        cx.update(|cx| open_main_window(file, cx)).await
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
    let title = file
        .as_ref()
        .and_then(|(path, _)| path.file_name())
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
        cx.new(|cx| MainWindow::new(file, window, cx))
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
    editor: Option<Entity<Editor>>,
    _appearance: Subscription,
}

impl MainWindow {
    const KEY_CONTEXT: &'static str = "MainWindow";

    fn new(file: Option<(PathBuf, Buffer)>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let editor = file.map(|(path, buffer)| cx.new(|cx| Editor::new(buffer, Some(path), cx)));
        let focus = match &editor {
            Some(editor) => editor.read(cx).focus_handle().clone(),
            None => focus_handle.clone(),
        };
        window.focus(&focus, cx);
        let appearance = cx.observe_window_appearance(window, |this, window, cx| {
            this.set_appearance(window.appearance(), cx);
        });
        Self {
            focus_handle,
            theme: Theme::from_appearance(window.appearance()),
            editor,
            _appearance: appearance,
        }
    }

    pub fn theme(&self) -> Theme {
        self.theme
    }

    pub fn editor(&self) -> Option<&Entity<Editor>> {
        self.editor.as_ref()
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context(Self::KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::close_window))
            .size_full()
            .bg(self.theme.background())
            .text_color(self.theme.foreground())
            .children(self.editor.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{Action as _, Keystroke, OwnedMenuItem, TestAppContext};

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
}
