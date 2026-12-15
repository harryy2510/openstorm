//! Window-level controls. A hidden tree keeps its listing, scroll handle and project services.

use gpui_kit::{
    Context, Div, FontWeight, InteractiveElement as _, MouseButton, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, px, svg,
};
use storm_buffer::{Buffer, LineEnding};
use storm_ui::{Colors, Slot};

use super::{MainWindow, SearchMode, ToggleTerminal, git_panel, problems, run_panel};

macro_rules! icon {
    ($path:literal) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16">"#,
            r#"<path fill="none" stroke="black" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" d=""#,
            $path,
            r#""/></svg>"#
        )
        .as_bytes()
    };
}

pub(super) use icon;

const PROJECT: &[u8] = icon!("M2 3h12v10H2z M6 3v10");
const GIT: &[u8] = icon!(
    "M4 3v7m0 1a1.5 1.5 0 1 0 0 3 1.5 1.5 0 1 0 0-3M4 10c0-4 8 0 8-5M12 2a1.5 1.5 0 1 0 0 3 1.5 1.5 0 1 0 0-3"
);
const PROBLEMS: &[u8] = icon!("M8 2a6 6 0 1 0 0 12A6 6 0 1 0 8 2M8 5v3.5M8 11v.1");
const TERMINAL: &[u8] = icon!("M2 3h12v10H2z M4.5 6l2 2-2 2M8.5 10h3");
const RUN: &[u8] = icon!("M4 2.5l9 5.5-9 5.5z");
pub(super) const SEARCH: &[u8] = icon!("M7 2a5 5 0 1 0 0 10A5 5 0 1 0 7 2M11 11l3 3");
const ACTIONS: &[u8] = icon!("M2 4h12M2 8h12M2 12h12M5 2v4M11 6v4M7 10v4");

fn document_format(buffer: &Buffer) -> &'static str {
    match (buffer.line_ending(), buffer.has_bom()) {
        (LineEnding::Lf, false) => "LF     UTF-8",
        (LineEnding::CrLf, false) => "CRLF     UTF-8",
        (LineEnding::Cr, false) => "CR     UTF-8",
        (LineEnding::Lf, true) => "LF     UTF-8 BOM",
        (LineEnding::CrLf, true) => "CRLF     UTF-8 BOM",
        (LineEnding::Cr, true) => "CR     UTF-8 BOM",
    }
}

#[derive(Clone, Copy)]
enum Tool {
    Project,
    Git,
    Problems,
    Terminal,
    Run,
}

impl MainWindow {
    pub(super) fn workspace_bar(&self, colors: Colors, cx: &mut Context<Self>) -> Div {
        let panel = self
            .dock
            .as_ref()
            .and_then(|d| d.read(cx).state().panel(Slot::Bottom));
        let project = self.tree.is_some();
        let problems_open = panel == Some("problems");
        let terminal_open = panel == Some("terminal");
        let tools = [
            (Tool::Project, "Project", PROJECT, !self.tree_hidden),
            (Tool::Git, "Git", GIT, panel == Some("git")),
            (Tool::Problems, "Problems", PROBLEMS, problems_open),
            (Tool::Terminal, "Terminal", TERMINAL, terminal_open),
            (Tool::Run, "Run", RUN, panel == Some("run")),
        ];
        let buttons = tools
            .into_iter()
            .filter(|(tool, ..)| project || !matches!(tool, Tool::Project | Tool::Run))
            .map(|(tool, label, data, active)| {
                let ink = if active {
                    colors.match_highlight
                } else {
                    colors.foreground
                };
                let button = div()
                    .id(label)
                    .debug_selector(|| label.to_owned())
                    .aria_label(label)
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(px(23.))
                    .gap(px(5.))
                    .px(px(8.))
                    .rounded(px(5.))
                    .text_color(ink)
                    .cursor_pointer()
                    .hover(|style| style.bg(colors.selection))
                    .on_mouse_down(MouseButton::Left, move |_, window, _| {
                        if matches!(tool, Tool::Project) {
                            window.prevent_default();
                        }
                    })
                    .child(svg().data(data).size(px(15.)).text_color(ink))
                    .child(label);
                let button = if active {
                    button.bg(ink.opacity(0.12))
                } else {
                    button
                };
                button.on_click(cx.listener(move |view, _, window, cx| match tool {
                    Tool::Project => {
                        view.tree_hidden = !view.tree_hidden;
                        cx.notify();
                    }
                    Tool::Git => view.toggle_git(&git_panel::ToggleGit, window, cx),
                    Tool::Problems => view.toggle_problems(&problems::ToggleProblems, window, cx),
                    Tool::Terminal => view.toggle_terminal(&ToggleTerminal, window, cx),
                    Tool::Run => view.toggle_run(&run_panel::ToggleRun, window, cx),
                }))
            });
        div()
            .flex()
            .items_center()
            .flex_none()
            .h(px(30.))
            .px(px(6.))
            .border_t_1()
            .border_color(colors.border)
            .bg(colors.surface)
            .text_size(px(12.))
            .whitespace_nowrap()
            .child(
                div()
                    .id("workspace-tools")
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .gap(px(2.))
                    .overflow_x_scroll()
                    .children(buttons),
            )
            .children(self.editor().map(|editor| {
                div()
                    .pr(px(8.))
                    .text_color(colors.muted)
                    .child(document_format(&editor.read(cx).buffer()))
            }))
    }

    pub(super) fn project_start(&self, colors: Colors, cx: &mut Context<Self>) -> Div {
        let name = self
            .tree()
            .and_then(|tree| tree.root().file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "OpenStorm".to_owned());
        let actions = [
            ("Search Everywhere", SEARCH, SearchMode::Everywhere),
            ("Find Action", ACTIONS, SearchMode::Actions),
            ("Choose Run Configuration", RUN, SearchMode::Run),
        ];
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(21.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .mb(px(12.))
                    .text_ellipsis()
                    .child(name),
            )
            .children(actions.into_iter().map(|(label, data, mode)| {
                div()
                    .id(label)
                    .debug_selector(|| label.to_owned())
                    .aria_label(label)
                    .flex()
                    .items_center()
                    .w(px(240.))
                    .h(px(34.))
                    .px(px(12.))
                    .gap(px(10.))
                    .rounded(px(6.))
                    .text_size(px(13.))
                    .cursor_pointer()
                    .hover(|style| style.bg(colors.surface))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.open_search(mode, window, cx);
                    }))
                    .child(
                        svg()
                            .data(data)
                            .size(px(16.))
                            .text_color(colors.match_highlight),
                    )
                    .child(label)
            }))
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Modifiers, TestAppContext, VisualTestContext};

    use super::*;
    use crate::{init, open, tests::temp_project};

    #[test]
    fn status_uses_the_documents_newline_and_encoding() {
        assert_eq!(document_format(&Buffer::new("a\rb")), "CR     UTF-8");
        assert_eq!(document_format(&Buffer::new("a\nb")), "LF     UTF-8");
        let file = Buffer::from_bytes(b"\xef\xbb\xbfhello\r\n").unwrap();
        assert_eq!(document_format(&file), "CRLF     UTF-8 BOM");
    }

    #[gpui_kit::test]
    async fn project_controls_keep_the_tree_and_switch_real_panels(cx: &mut TestAppContext) {
        let root = temp_project("workspace-controls");
        std::fs::write(root.join("index.ts"), "export const n = 1;").unwrap();
        cx.update(init);
        let task = cx.update(|cx| open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        cx.run_until_parked();
        let click = |cx: &mut TestAppContext, label: &'static str| {
            let mut visual = VisualTestContext::from_window(window.into(), cx);
            let button = visual.debug_bounds(label).expect("visible control");
            visual.simulate_click(button.center(), Modifiers::default());
            visual.run_until_parked();
        };
        for hidden in [true, false] {
            click(cx, "Project");
            window
                .update(cx, |view, _, _| {
                    assert_eq!(view.tree_hidden, hidden);
                    assert_eq!(view.rows.len(), 1);
                    assert_eq!(view.tree().unwrap().root(), root);
                })
                .unwrap();
        }
        for (label, expected) in [
            ("Problems", Some("problems")),
            ("Run", Some("run")),
            ("Run", None),
        ] {
            click(cx, label);
            window
                .update(cx, |view, _, cx| {
                    let dock = view.dock.as_ref().unwrap().read(cx);
                    assert_eq!(dock.state().panel(Slot::Bottom), expected);
                })
                .unwrap();
        }
        click(cx, "Search Everywhere");
        window
            .update(cx, |view, _, _| assert!(view.search.picker().is_some()))
            .unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
}
