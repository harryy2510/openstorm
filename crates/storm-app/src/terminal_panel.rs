use std::path::PathBuf;

use gpui_kit::{
    AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement,
    KeyBinding, MouseButton, ParentElement as _, Render, Styled as _, Window, actions, div, px,
};
use storm_terminal::Terminal;
use storm_ui::Theme;

use crate::MainWindow;

actions!(
    openstorm,
    [ToggleTerminal, NewTerminal, CloseTerminal, LeaveTerminal]
);

pub(crate) fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("alt-f12", ToggleTerminal, Some(MainWindow::KEY_CONTEXT)),
        KeyBinding::new("cmd-t", NewTerminal, Some("Terminal")),
        KeyBinding::new("cmd-w", CloseTerminal, Some("Terminal")),
        KeyBinding::new("escape", LeaveTerminal, Some("Terminal")),
    ]
}

pub(crate) struct TerminalPanel {
    root: PathBuf,
    tabs: Vec<(usize, Entity<Terminal>)>,
    active: usize,
    next_label: usize,
}

impl TerminalPanel {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            tabs: Vec::new(),
            active: 0,
            next_label: 1,
        }
    }

    pub fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let terminal = cx.new(|cx| Terminal::new(root, cx));
        self.tabs.push((self.next_label, terminal));
        self.next_label += 1;
        self.activate(self.tabs.len() - 1, window, cx);
    }

    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.is_empty() {
            self.new_tab(window, cx);
        } else {
            self.activate(self.active, window, cx);
        }
    }

    pub fn close_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.tabs.is_empty() {
            return true;
        }
        self.tabs.remove(self.active);
        if self.tabs.is_empty() {
            self.active = 0;
            cx.notify();
            true
        } else {
            self.activate(self.active.min(self.tabs.len() - 1), window, cx);
            false
        }
    }

    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, terminal)) = self.tabs.get(index) {
            self.active = index;
            window.focus(&terminal.focus_handle(cx), cx);
            cx.notify();
        }
    }
}

impl Render for TerminalPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::from_appearance(window.appearance()).colors();
        let tabs = self.tabs.iter().enumerate().map(|(index, (label, _))| {
            let active = index == self.active;
            div()
                .px_3()
                .h_full()
                .flex()
                .items_center()
                .bg(if active {
                    colors.selection
                } else {
                    colors.surface
                })
                .text_color(if active {
                    colors.foreground
                } else {
                    colors.muted
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |panel, _, window, cx| {
                        panel.activate(index, window, cx);
                    }),
                )
                .child(format!("Terminal {label}"))
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(colors.surface)
            .child(
                div()
                    .h(px(26.))
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .text_sm()
                    .children(tabs),
            )
            .child(
                div()
                    .min_h_0()
                    .w_full()
                    .flex_1()
                    .children(self.tabs.get(self.active).map(|(_, view)| view.clone())),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::thread;
    use std::time::{Duration, Instant};

    use gpui_kit::{TestAppContext, VisualTestContext};
    use storm_ui::Slot;

    #[gpui_kit::test]
    async fn terminal_shortcuts_open_shells_and_restore_editor_focus(cx: &mut TestAppContext) {
        let root = crate::tests::temp_project("terminal-tools");
        let path = root.join("editor.ts");
        fs::write(&path, "const n = 1;\n").unwrap();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(path), cx));
        cx.run_until_parked();
        let handle = open.await.unwrap();
        let mut cx = VisualTestContext::from_window(handle.into(), cx);

        cx.simulate_keystrokes("alt-f12");
        let panel = handle
            .update(&mut cx, |view, _, cx| {
                let dock = view.dock.as_ref().unwrap();
                assert!(dock.read(cx).state().is_open(Slot::Bottom));
                view.terminal.as_ref().unwrap().clone()
            })
            .unwrap();
        let first = panel.read_with(&cx, |panel, _| panel.tabs[0].1.clone());
        let deadline = Instant::now() + Duration::from_secs(8);
        // The PTY grid exists before the interactive shell prints its first prompt.
        // Sending input during startup can put the prompt on the command's output line.
        while !first.read_with(&cx, |terminal, _| {
            terminal
                .visible_text()
                .is_some_and(|text| !text.trim().is_empty())
        }) {
            assert!(Instant::now() < deadline, "shell did not print a prompt");
            cx.run_until_parked();
            thread::sleep(Duration::from_millis(5));
        }
        cx.simulate_keystrokes("e c h o space h i enter");
        while !first.read_with(&cx, |terminal, _| {
            terminal
                .visible_text()
                .is_some_and(|text| text.lines().any(|line| line.trim() == "hi"))
        }) {
            assert!(Instant::now() < deadline, "shell did not echo hi");
            thread::sleep(Duration::from_millis(5));
        }

        cx.simulate_keystrokes("cmd-t");
        panel.read_with(&cx, |panel, _| assert_eq!(panel.tabs.len(), 2));
        cx.simulate_keystrokes("cmd-w");
        panel.read_with(&cx, |panel, _| assert_eq!(panel.tabs.len(), 1));
        cx.simulate_keystrokes("escape");
        handle
            .update(&mut cx, |view, window, cx| {
                assert!(
                    view.editor()
                        .unwrap()
                        .read(cx)
                        .focus_handle()
                        .is_focused(window)
                );
            })
            .unwrap();
        cx.simulate_keystrokes("alt-f12");
        handle
            .update(&mut cx, |view, _, cx| {
                assert!(
                    !view
                        .dock
                        .as_ref()
                        .unwrap()
                        .read(cx)
                        .state()
                        .is_open(Slot::Bottom)
                );
            })
            .unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}
