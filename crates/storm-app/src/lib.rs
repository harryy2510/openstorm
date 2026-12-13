//! The OpenStorm application shell: the app menu, the main window and its
//! light or dark theme, and the app-level key bindings.

use gpui_kit::{
    App, AppContext as _, Bounds, Context, FocusHandle, Hsla, InteractiveElement as _, IntoElement,
    KeyBinding, Menu, MenuItem, ParentElement as _, Render, Styled as _, Subscription, Task,
    TitlebarOptions, Window, WindowAppearance, WindowBounds, WindowHandle, WindowOptions, actions,
    div, px, rgb, size,
};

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
    cx.bind_keys(key_bindings());
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.set_menus(app_menus());
}

/// Opens the main window, centered on the primary display.
pub fn open_main_window(cx: &mut App) -> Task<gpui_kit::Result<WindowHandle<MainWindow>>> {
    let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(APP_NAME.into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        ..Default::default()
    };
    cx.open_window(options, |window, cx| {
        cx.new(|cx| MainWindow::new(window, cx))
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
    _appearance: Subscription,
}

impl MainWindow {
    const KEY_CONTEXT: &'static str = "MainWindow";

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        let appearance = cx.observe_window_appearance(window, |this, window, cx| {
            this.set_appearance(window.appearance(), cx);
        });
        Self {
            focus_handle,
            theme: Theme::from_appearance(window.appearance()),
            _appearance: appearance,
        }
    }

    pub fn theme(&self) -> Theme {
        self.theme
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{Action as _, Keystroke, OwnedMenuItem, TestAppContext};

    async fn open(cx: &mut TestAppContext) -> WindowHandle<MainWindow> {
        cx.update(init);
        let task = cx.update(open_main_window);
        cx.run_until_parked();
        task.await.expect("main window opens")
    }

    #[gpui_kit::test]
    async fn opens_one_window_and_cmd_w_closes_it(cx: &mut TestAppContext) {
        let window = open(cx).await;
        assert_eq!(cx.windows().len(), 1);

        cx.simulate_keystrokes(window.into(), "cmd-w");
        cx.run_until_parked();

        assert!(cx.windows().is_empty());
    }

    #[gpui_kit::test]
    async fn close_window_action_closes_the_window(cx: &mut TestAppContext) {
        let window = open(cx).await;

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
        let window = open(cx).await;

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
}
