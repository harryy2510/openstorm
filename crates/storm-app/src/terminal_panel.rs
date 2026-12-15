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
        let colors = Theme::effective(window.appearance(), cx).colors();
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
    use std::collections::BTreeSet;
    use std::fs;
    use std::thread;
    use std::time::{Duration, Instant};

    use gpui_kit::{TestAppContext, VisualTestContext};
    use storm_ui::Slot;

    fn live_processes() -> BTreeSet<u32> {
        let output = std::process::Command::new("ps")
            .args(["-axo", "pid="])
            .output()
            .unwrap();
        assert!(output.status.success());
        let pids: BTreeSet<_> = String::from_utf8_lossy(&output.stdout)
            .split_whitespace()
            .map(|pid| pid.parse().unwrap())
            .collect();
        assert!(pids.contains(&std::process::id()));
        pids
    }

    #[gpui_kit::test]
    #[ignore = "requires the pinned js-debug stdio bundle and a local Node debugger socket"]
    async fn js_debug_ui_closing_a_project_reaps_its_tools(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            crate::init(cx);
            cx.set_quit_mode(gpui_kit::QuitMode::Explicit);
        });
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let path = root.join("debug.cjs");
        fs::write(root.join("mark"), "echo $$ > terminal.pid\n").unwrap();
        // The pinned internalConsole launcher spawns Node directly. Capture both the
        // target and its adapter so a reparented debuggee cannot escape detection.
        fs::write(
            &path,
            r#"
const fs = require('node:fs');
fs.writeFileSync('adapter.pid', String(process.ppid));
fs.writeFileSync('debug.pid', String(process.pid));
setTimeout(() => {}, 60000);
"#,
        )
        .unwrap();
        fs::write(
            root.join("run.cjs"),
            r#"
require('node:fs').writeFileSync('run.pid', String(process.pid));
setTimeout(() => {}, 60000);
"#,
        )
        .unwrap();
        let markers =
            ["terminal.pid", "run.pid", "debug.pid", "adapter.pid"].map(|name| root.join(name));
        for _ in 0..2 {
            let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
            cx.run_until_parked();
            let handle = open.await.unwrap();
            handle
                .update(cx, |view, _, cx| view.open_file(path.clone(), cx))
                .unwrap();
            cx.run_until_parked();
            {
                let mut visual = VisualTestContext::from_window(handle.into(), cx);
                visual.simulate_keystrokes("alt-f12");
                let terminal = handle
                    .update(&mut visual, |view, _, cx| {
                        view.terminal.as_ref().unwrap().read(cx).tabs[0].1.clone()
                    })
                    .unwrap();
                let deadline = Instant::now() + Duration::from_secs(8);
                while !terminal.read_with(&visual, |terminal, _| {
                    terminal
                        .visible_text()
                        .is_some_and(|text| !text.trim().is_empty())
                }) {
                    assert!(Instant::now() < deadline, "terminal did not start");
                    visual.run_until_parked();
                    thread::sleep(Duration::from_millis(10));
                }
                visual.simulate_keystrokes(". space . / m a r k enter");
            }
            handle
                .update(cx, |view, window, cx| {
                    assert!(view.editor().is_some());
                    view.start_run(
                        storm_run::Configuration {
                            name: "Lifecycle".into(),
                            target: storm_run::Target::Node {
                                file: "run.cjs".into(),
                            },
                            arguments: vec![],
                            cwd: Default::default(),
                        },
                        window,
                        cx,
                    );
                    view.debug_current_file(&crate::debug_panel::DebugCurrentFile, window, cx);
                })
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(15);
            let pids = loop {
                cx.run_until_parked();
                let pids: BTreeSet<u32> = markers
                    .iter()
                    .filter_map(|file| fs::read_to_string(file).ok()?.trim().parse().ok())
                    .collect();
                if pids.len() == markers.len() {
                    break pids;
                }
                assert!(
                    Instant::now() < deadline,
                    "tools did not all start: {pids:?}"
                );
                thread::sleep(Duration::from_millis(20));
            };
            assert!(pids.is_subset(&live_processes()));
            // No Stop command, app quit, or explicit tab cleanup.
            handle
                .update(cx, |_, window, _| window.remove_window())
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                cx.run_until_parked();
                let live = live_processes();
                if pids.is_disjoint(&live) {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "tools survived close: {:?}",
                    pids.intersection(&live)
                );
                thread::sleep(Duration::from_millis(50));
            }
            for file in &markers {
                fs::remove_file(file).unwrap();
            }
        }
    }

    #[gpui_kit::test]
    async fn debugger_keys_reach_the_focused_terminal(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("editor.js");
        fs::write(&path, "const n = 1;\n").unwrap();
        // Only EOF can advance cat. Then read the four function keys without line buffering.
        fs::write(
            root.path().join("keys"),
            r#"printf '\nwaiting-for-eof\n'
cat >/dev/null
stty raw -echo
printf 'waiting-for-keys\r\n'
keys=$(dd bs=1 count=22 2>/dev/null)
stty sane
expected=$(printf '\033[18~\033[19~\033[19;2~\033[20~')
[ "$keys" = "$expected" ] && echo received-keys
"#,
        )
        .unwrap();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(path), cx));
        cx.run_until_parked();
        let handle = open.await.unwrap();
        let mut cx = VisualTestContext::from_window(handle.into(), cx);
        cx.simulate_keystrokes("cmd-f ctrl-d escape cmd-l ctrl-d escape");
        handle
            .update(&mut cx, |view, _, cx| {
                if let Some(dock) = &view.dock {
                    assert_ne!(dock.read(cx).state().panel(Slot::Bottom), Some("debug"));
                }
            })
            .unwrap();
        cx.simulate_keystrokes("alt-f12");
        let terminal = handle
            .update(&mut cx, |view, _, cx| {
                view.terminal.as_ref().unwrap().read(cx).tabs[0].1.clone()
            })
            .unwrap();
        let wait_for = |cx: &mut VisualTestContext, marker: &str| {
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                cx.run_until_parked();
                let text = terminal.read_with(cx, |terminal, _| terminal.visible_text());
                if let Some(text) = &text
                    && !text.trim().is_empty()
                    && text.contains(marker)
                {
                    break;
                }
                assert!(Instant::now() < deadline, "waiting for {marker}: {text:?}");
                thread::sleep(Duration::from_millis(5));
            }
        };
        wait_for(&mut cx, "");
        cx.simulate_keystrokes("s h space k e y s enter");
        wait_for(&mut cx, "waiting-for-eof");
        cx.simulate_keystrokes("ctrl-d");
        wait_for(&mut cx, "waiting-for-keys");
        cx.simulate_keystrokes("f7 f8 shift-f8 f9");
        wait_for(&mut cx, "received-keys");
        handle
            .update(&mut cx, |view, _, cx| {
                let dock = view.dock.as_ref().unwrap().read(cx);
                assert_eq!(dock.state().panel(Slot::Bottom), Some("terminal"));
            })
            .unwrap();
    }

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
