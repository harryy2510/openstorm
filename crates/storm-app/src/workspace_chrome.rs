//! Project navigation and per-pane editor tabs.

use std::ops::Range;
use std::path::{Path, PathBuf};

use gpui_kit::{
    Context, Div, FontWeight, Hsla, InteractiveElement as _, MouseButton, ParentElement as _,
    ScrollHandle, StatefulInteractiveElement as _, Styled as _, Svg, Window, div, px, rgb, svg,
    uniform_list,
};
use storm_ui::Colors;
use storm_workspace::PaneId;

use super::workspace_bar::{SEARCH, icon};
use super::{MainWindow, SearchMode, Theme};

const FOLDER: &[u8] = icon!("M1.5 3h5l2 2h6v8h-13zM2 6.5h12");
const FILE: &[u8] = icon!("M3 1.5H9L13 5.5V14.5H3ZM9 1.5V5.5H13M5.5 8H10.5M5.5 10.5H9");
const DOWN: &[u8] = icon!("M4 6L8 10L12 6");
const RIGHT: &[u8] = icon!("M6 4L10 8L6 12");
const CLOSE: &[u8] = icon!("M4 4L12 12M4 12L12 4");

fn icon(data: &[u8], color: Hsla) -> Svg {
    svg().data(data).size(px(16.)).text_color(color)
}

fn file_mark(path: &Path) -> Option<(&'static str, usize)> {
    match path.extension()?.to_str()? {
        "ts" | "tsx" | "mts" | "cts" => Some(("TS", 12)),
        "js" | "jsx" | "mjs" | "cjs" => Some(("JS", 11)),
        "json" | "jsonc" => Some(("{}", 11)),
        "css" | "scss" => Some(("#", 13)),
        "html" | "svg" => Some(("<>", 9)),
        "md" | "mdx" => Some(("M↓", 14)),
        "rs" => Some(("Rs", 9)),
        "toml" | "yaml" | "yml" => Some(("≡", 10)),
        _ => None,
    }
}

fn file_icon(path: &Path, palette: &[Hsla; 16], muted: Hsla) -> Div {
    let mark = div()
        .flex_none()
        .size(px(16.))
        .flex()
        .items_center()
        .justify_center();
    match file_mark(path) {
        Some((label, index)) => mark
            .text_size(px(10.))
            .line_height(px(14.))
            .font_weight(FontWeight::BOLD)
            .text_color(palette[index])
            .child(label),
        None => mark.child(icon(FILE, muted)),
    }
}

/// Don't repeat a lone filename immediately below its tab.
pub(super) fn breadcrumb(root: Option<&Path>, path: &Path, symbol: Option<&str>) -> Option<String> {
    // Root-level source files have no directory trail. Anchor the row to the project
    // so entering a declaration or editing the buffer never shifts the editor.
    if let Some(root) = root
        && path.parent() == Some(root)
        && storm_analysis::is_supported(path)
    {
        let project = root.file_name().unwrap_or(root.as_os_str());
        let project = project.to_string_lossy();
        return Some(match symbol {
            Some(name) => format!("{project}  ›  {name}"),
            None => project.into_owned(),
        });
    }
    let relative = root.and_then(|root| path.strip_prefix(root).ok());
    let mut parts = match relative {
        Some(path) => path.iter().map(|part| part.to_string_lossy()).collect(),
        None => vec![path.file_name()?.to_string_lossy()],
    };
    if let Some(symbol) = symbol {
        parts.push(symbol.into());
    }
    (parts.len() > 1).then(|| parts.join("  ›  "))
}

#[derive(Default)]
struct TabScroll {
    handle: ScrollHandle,
    active: Option<(usize, PathBuf)>,
}

impl MainWindow {
    fn chrome_theme(&self) -> storm_ui::Theme {
        match self.theme {
            Theme::Light => storm_ui::Theme::Light,
            Theme::Dark => storm_ui::Theme::Dark,
        }
    }

    pub(super) fn chrome_colors(&self) -> Colors {
        self.chrome_theme().colors()
    }

    pub(super) fn render_tree(&self, cx: &mut Context<Self>) -> Option<Div> {
        let root = self.tree()?.root();
        let project = root.file_name().unwrap_or(root.as_os_str());
        let colors = self.chrome_colors();
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(Self::TAB_HEIGHT))
            .pl(px(14.))
            .pr(px(8.))
            .gap(px(8.))
            .border_b_1()
            .border_color(colors.border)
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Project"))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .text_size(px(12.))
                    .text_color(colors.muted)
                    .truncate()
                    .child(project.to_string_lossy().into_owned()),
            )
            .child(
                div()
                    .id("project-search")
                    .debug_selector(|| "project-search".to_owned())
                    .aria_label("Search Everywhere")
                    .flex_none()
                    .size(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .hover(|style| style.bg(colors.selection))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_search(SearchMode::Everywhere, window, cx)
                    }))
                    .child(icon(SEARCH, colors.foreground)),
            );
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
                .flex()
                .flex_col()
                .bg(colors.surface)
                .border_r_1()
                .border_color(colors.border)
                .text_size(px(13.))
                .text_color(colors.foreground)
                .child(header)
                .child(div().min_h_0().flex_1().px(px(5.)).child(list)),
        )
    }

    fn render_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<Div> {
        let end = range.end.min(self.rows.len());
        let start = range.start.min(end);
        #[cfg(test)]
        {
            self.rows_built += end - start;
        }
        let theme = self.chrome_theme();
        let colors = theme.colors();
        let palette = theme.terminal_ansi();
        let active = self.tabs().active_path();
        self.rows[start..end]
            .iter()
            .map(|row| {
                let path = row.entry.path.clone();
                let selected = active == Some(path.as_path());
                let is_dir = row.entry.is_dir;
                let mut item = div()
                    .w_full()
                    .h(px(Self::ROW_HEIGHT))
                    .flex()
                    .items_center()
                    .rounded(px(5.))
                    .pl(px(3. + 14. * row.depth.min(9) as f32))
                    .pr(px(6.))
                    .overflow_hidden()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if is_dir {
                                this.toggle_dir(path.clone(), cx);
                            } else {
                                this.open_file(path.clone(), cx);
                            }
                        }),
                    );
                item = if selected {
                    item.bg(colors.match_highlight.opacity(0.2))
                } else {
                    item.hover(|style| style.bg(colors.selection))
                };
                item = if is_dir {
                    let arrow = if row.expanded { DOWN } else { RIGHT };
                    item.child(icon(arrow, colors.muted))
                        .child(icon(FOLDER, colors.muted))
                } else {
                    item.child(div().flex_none().w(px(16.))).child(file_icon(
                        &row.entry.path,
                        &palette,
                        colors.muted,
                    ))
                };
                item = item.child(
                    div()
                        .ml(px(6.))
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(row.entry.name.to_string_lossy().into_owned()),
                );
                if let Some((status, color)) = self.git.path_style(&row.entry.path) {
                    item = item.child(
                        div()
                            .flex_none()
                            .text_size(px(10.))
                            .text_color(rgb(color))
                            .child(status),
                    );
                }
                item
            })
            .collect()
    }

    pub(super) fn render_tabs(
        &self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let strip = self.panes.tabs(pane).expect("pane exists");
        let Some(active) = strip.active_path() else {
            return div();
        };
        let theme = self.chrome_theme();
        let colors = theme.colors();
        let palette = theme.terminal_ansi();
        let key = format!("tab-scroll-{pane:?}");
        let state = window.use_keyed_state(key, cx, |_, _| TabScroll::default());
        let scroll = state.read(cx).handle.clone();
        let tabs = strip.paths().iter().enumerate().map(|(index, path)| {
            let selected = active == path.as_path();
            if selected {
                // Reveal a newly activated tab once. Normal redraws must not fight manual scroll.
                state.update(cx, |state, _| {
                    let key = (index, path.clone());
                    if state.active.as_ref() != Some(&key) {
                        state.handle.scroll_to_item(index);
                        state.active = Some(key);
                    }
                });
            }
            let file = path.file_name().unwrap_or(path.as_os_str());
            let name = file.to_string_lossy();
            let close = path.clone();
            let button = div()
                .id(("close-tab", index))
                .aria_label(format!("Close {name}"))
                .debug_selector(|| format!("close-tab-{index}"))
                .size(px(18.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .hover(|style| style.bg(colors.divider))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_named_tab(pane, close.clone(), window, cx);
                }))
                .child(icon(CLOSE, colors.muted));
            let target = path.clone();
            let tab = div()
                .id(("editor-tab", index))
                .debug_selector(|| format!("editor-tab-{index}"))
                .flex()
                .flex_none()
                .items_center()
                .h_full()
                .max_w(px(280.))
                .gap(px(7.))
                .pl(px(12.))
                .pr(px(6.))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.activate_tab(pane, target.clone(), window, cx);
                }))
                .child(file_icon(path, &palette, colors.muted))
                .child(div().min_w_0().truncate().child(name.into_owned()))
                .children(strip.is_modified(path).then(|| {
                    div()
                        .flex_none()
                        .size(px(6.))
                        .rounded_full()
                        .bg(colors.match_highlight)
                }))
                .children(strip.has_conflict(path).then(|| {
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(palette[9])
                        .child("Changed on disk")
                }))
                .child(button);
            if selected {
                let accent = if pane == self.panes.active() {
                    colors.match_highlight
                } else {
                    colors.divider
                };
                tab.bg(colors.background)
                    .border_b_2()
                    .border_color(accent)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(colors.foreground)
            } else {
                tab.hover(|style| style.bg(colors.selection))
            }
        });
        div()
            .flex_none()
            .h(px(Self::TAB_HEIGHT))
            .w_full()
            .bg(colors.surface)
            .text_color(colors.muted)
            .text_size(px(13.))
            .whitespace_nowrap()
            .child(
                div()
                    .id(format!("tabs-{pane:?}"))
                    .size_full()
                    .flex()
                    .overflow_x_scroll()
                    .track_scroll(&scroll)
                    .children(tabs),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Modifiers, TestAppContext, VisualTestContext};

    use super::*;
    use crate::{NextSplitter, SplitVertically, init, open, tests::temp_project};

    #[test]
    fn breadcrumbs_keep_project_context_without_repeating_a_lone_filename() {
        let root = Some(Path::new("/repo"));
        let nested = Path::new("/repo/src/lib/app.ts");
        assert_eq!(
            breadcrumb(root, nested, Some("build")).as_deref(),
            Some("src  ›  lib  ›  app.ts  ›  build")
        );
        let file = Path::new("/repo/app.ts");
        assert_eq!(breadcrumb(root, file, None).as_deref(), Some("repo"));
        assert_eq!(
            breadcrumb(root, file, Some("build")).as_deref(),
            Some("repo  ›  build")
        );
        assert_eq!(breadcrumb(root, Path::new("/repo/app.txt"), None), None);
        assert_eq!(breadcrumb(None, nested, None), None);
        assert_eq!(
            breadcrumb(root, Path::new("/other/app.ts"), Some("run")).as_deref(),
            Some("app.ts  ›  run")
        );
    }

    #[gpui_kit::test]
    async fn project_search_and_closing_a_dirty_background_tab(cx: &mut TestAppContext) {
        let root = temp_project("workspace-tabs");
        let first = root.join("a.ts");
        let second = root.join("b.ts");
        std::fs::write(&first, "a").unwrap();
        std::fs::write(&second, "b").unwrap();
        cx.update(init);
        let task = cx.update(|cx| open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        cx.run_until_parked();
        let click = |cx: &mut TestAppContext, id: &'static str| {
            let mut visual = VisualTestContext::from_window(window.into(), cx);
            let bounds = visual.debug_bounds(id).expect("visible control");
            visual.simulate_click(bounds.center(), Modifiers::default());
            visual.run_until_parked();
        };
        click(cx, "project-search");
        window
            .update(cx, |view, window, cx| {
                assert!(view.search.picker().is_some());
                view.close_search(window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        // The entire first row must respond, even well past the end of "a.ts".
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        visual.simulate_click(gpui_kit::point(px(195.), px(48.)), Modifiers::default());
        visual.run_until_parked();
        cx.simulate_keystrokes(window.into(), "x");
        window
            .update(cx, |view, _, cx| view.open_file(second.clone(), cx))
            .unwrap();
        cx.run_until_parked();
        click(cx, "close-tab-0");
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        window
            .update(cx, |view, _, _| {
                assert!(view.tabs().is_modified(&first));
                assert_eq!(view.tabs().active_path(), Some(second.as_path()));
            })
            .unwrap();
        let type_in_second = |cx: &mut TestAppContext, expected: &str| {
            cx.simulate_keystrokes(window.into(), "z");
            cx.run_until_parked();
            window
                .update(cx, |view, window, cx| {
                    assert_eq!(view.tabs().active_path(), Some(second.as_path()));
                    let editor = view.editor().unwrap().read(cx);
                    assert!(editor.focus_handle().is_focused(window));
                    assert_eq!(editor.buffer().rope().to_string(), expected);
                })
                .unwrap();
        };
        type_in_second(cx, "zb");
        click(cx, "Project");
        type_in_second(cx, "zzb");
        click(cx, "Project");
        type_in_second(cx, "zzzb");
        click(cx, "close-tab-0");
        cx.simulate_prompt_answer("Don't Save");
        cx.run_until_parked();
        window
            .update(cx, |view, _, _| {
                assert_eq!(view.tabs().paths(), std::slice::from_ref(&second));
            })
            .unwrap();
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "a");

        // Only the right pane has a second tab. Canceling its close must leave
        // the original pane selected and the original editor receiving input.
        let left = window.update(cx, |view, _, _| view.panes.active()).unwrap();
        cx.dispatch_action(window.into(), SplitVertically);
        window
            .update(cx, |view, _, cx| view.open_file(first.clone(), cx))
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes(window.into(), "x");
        cx.dispatch_action(window.into(), NextSplitter);
        cx.run_until_parked();
        click(cx, "close-tab-1");
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        window
            .update(cx, |view, _, _| assert_eq!(view.panes.active(), left))
            .unwrap();
        type_in_second(cx, "zzzzb");
        std::fs::remove_dir_all(root).unwrap();
    }
}
