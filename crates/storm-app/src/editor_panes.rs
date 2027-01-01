//! Editor views organized in a window's pane tree.

use std::path::Path;

use gpui_kit::{
    Action, Context, Div, Entity, InteractiveElement as _, ParentElement as _, Styled as _, Window,
    actions, div, px,
};
use storm_editor::Editor;
use storm_workspace::{PaneId, PaneLayout, SplitDirection};

use super::MainWindow;

actions!(
    openstorm,
    [SplitVertically, SplitHorizontally, NextSplitter]
);

pub(super) fn actions() -> [Box<dyn Action>; 3] {
    [
        Box::new(SplitVertically),
        Box::new(SplitHorizontally),
        Box::new(NextSplitter),
    ]
}

impl MainWindow {
    pub(super) fn move_editor_document(
        &mut self,
        movement: &crate::file_move::FileMove,
        cx: &mut Context<Self>,
    ) {
        let from = &movement.from;
        let to = &movement.to;
        self.close_language_document(from, cx);
        self.close_history_for_move(from, cx);
        self.close_problems(from, cx);
        self.observers.remove(from);
        let owner = self
            .editors
            .remove(from)
            .expect("the source editor is open");
        self.editors.insert(to.clone(), owner.clone());
        self.panes.move_path(from, to);
        let mut mirrors = Vec::new();
        for (&pane, editors) in &mut self.pane_editors {
            if let Some(editor) = editors.remove(from) {
                if editor != owner {
                    mirrors.push((pane, editor.clone()));
                }
                editors.insert(to.clone(), editor);
            }
        }
        for (pane, editor) in mirrors {
            if let Some(observers) = self.split_breadcrumb_observers.get_mut(&pane) {
                observers.remove(from);
            }
            self.watch_split_breadcrumb(pane, to, &editor, cx);
            editor.update(cx, |editor, cx| {
                editor.finish_path_move(Some(to.clone()), cx)
            });
        }
        self.watch_editor(to.clone(), &owner, cx);
        owner.update(cx, |editor, cx| {
            editor.finish_path_move(Some(to.clone()), cx)
        });
        self.move_breakpoints(from, to, cx);
        self.search.opened(to);
        self.sync_language(to, false, cx);
        self.queue_problems(to, cx);
    }

    pub(super) fn pane_editor(&self, pane: PaneId) -> Option<&Entity<Editor>> {
        let path = self.panes.tabs(pane)?.active_path()?;
        self.pane_editors.get(&pane)?.get(path)
    }

    pub(super) fn reopen_document(
        &mut self,
        pane: PaneId,
        path: &Path,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(owner) = self.editors.get(path) else {
            return false;
        };
        let editors = self.pane_editors.entry(pane).or_default();
        if !editors.contains_key(path) {
            let editor = owner.update(cx, Editor::split);
            editors.insert(path.to_path_buf(), editor.clone());
            let modified = owner.read(cx).has_unsaved_changes(cx);
            let conflict = self.panes.all_tabs().any(|tabs| tabs.has_conflict(path));
            let strip = self.panes.tabs_mut(pane).expect("pane exists");
            strip.open(path.to_path_buf());
            strip.set_modified(path, modified);
            strip.set_conflict(path, conflict);
            self.watch_split_breadcrumb(pane, path, &editor, cx);
        }
        self.activate_file(pane, path.to_path_buf(), cx);
        true
    }

    pub(super) fn split_right(
        &mut self,
        _: &SplitVertically,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.split_pane(SplitDirection::Right, window, cx);
    }

    pub(super) fn split_down(
        &mut self,
        _: &SplitHorizontally,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.split_pane(SplitDirection::Down, window, cx);
    }

    fn split_pane(
        &mut self,
        direction: SplitDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = self.editor().cloned() else {
            return;
        };
        let path = self
            .tabs()
            .active_path()
            .expect("editor has a tab")
            .to_path_buf();
        let new_pane = self.panes.split(direction).expect("pane has an active tab");
        let new_editor = source.update(cx, Editor::split);
        self.watch_split_breadcrumb(new_pane, &path, &new_editor, cx);
        self.pane_editors
            .entry(new_pane)
            .or_default()
            .insert(path, new_editor);
        self.focus_active(window, cx);
        cx.notify();
    }

    pub(super) fn next_splitter(
        &mut self,
        _: &NextSplitter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panes.focus_next() {
            self.focus_active(window, cx);
            cx.notify();
        }
    }

    fn watch_split_breadcrumb(
        &mut self,
        pane: PaneId,
        path: &Path,
        editor: &Entity<Editor>,
        cx: &mut Context<Self>,
    ) {
        if storm_analysis::is_supported(path) {
            let document = path.to_path_buf();
            let observer = cx.observe(editor, move |view, editor, cx| {
                // The owner handles dirty transitions for all views of this document.
                let active = view.panes.tabs(pane).and_then(|tabs| tabs.active_path());
                if active == Some(&document) && !editor.read(cx).buffer().is_modified() {
                    cx.notify();
                }
            });
            self.split_breadcrumb_observers
                .entry(pane)
                .or_default()
                .insert(path.to_path_buf(), observer);
        }
    }

    pub(super) fn breadcrumb_symbol(&self, pane: PaneId, cx: &Context<Self>) -> Option<String> {
        let path = self.panes.tabs(pane)?.active_path()?;
        let facts = self.file_facts(path)?;
        let editor = self.pane_editor(pane)?.read(cx);
        let buffer = editor.buffer();
        if buffer.is_modified() {
            return None;
        }
        let rope = buffer.rope();
        let byte = u32::try_from(rope.char_to_byte(editor.caret())).ok()?;
        let binding = facts.enclosing_declaration(byte)?;
        let name = &binding.name;
        let spelling = rope.get_byte_slice(name.range.start as usize..name.range.end as usize)?;
        (spelling == name.text.as_str()).then(|| name.text.clone())
    }

    fn render_breadcrumb(&self, pane: PaneId, cx: &Context<Self>) -> Option<Div> {
        let path = self.panes.tabs(pane)?.active_path()?;
        let colors = self.chrome_colors();
        let root = self.tree().map(|tree| tree.root());
        let symbol = self.breadcrumb_symbol(pane, cx);
        let label = super::workspace_chrome::breadcrumb(root, path, symbol.as_deref())?;
        Some(
            div()
                .flex_none()
                .h(px(26.))
                .px(px(14.))
                .text_size(px(12.))
                .line_height(px(25.))
                .text_color(colors.muted)
                .bg(colors.background)
                .border_b_1()
                .border_color(colors.border)
                .truncate()
                .child(label),
        )
    }

    pub(super) fn render_pane_layout(
        &self,
        layout: &PaneLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        match layout {
            PaneLayout::Leaf(pane) => {
                let pane = *pane;
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .child(self.render_tabs(pane, window, cx))
                    .children(self.render_breadcrumb(pane, cx))
                    .child(
                        div()
                            .debug_selector(|| "pane-editor".to_owned())
                            .capture_any_mouse_down(cx.listener(move |view, _, _, cx| {
                                if view.panes.focus(pane) {
                                    cx.notify();
                                }
                            }))
                            .min_h_0()
                            .flex_1()
                            .children(self.pane_editor(pane).cloned()),
                    )
            }
            PaneLayout::Split {
                direction,
                first,
                second,
            } => {
                let axis = match direction {
                    SplitDirection::Right => div().flex_row(),
                    SplitDirection::Down => div().flex_col(),
                };
                axis.flex()
                    .size_full()
                    .gap(px(1.))
                    .bg(self.theme.tab_active())
                    .child(
                        div()
                            .min_h_0()
                            .min_w_0()
                            .flex_1()
                            .child(self.render_pane_layout(first, window, cx)),
                    )
                    .child(
                        div()
                            .min_h_0()
                            .min_w_0()
                            .flex_1()
                            .child(self.render_pane_layout(second, window, cx)),
                    )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::{init, open, tests::temp_project};

    #[gpui_kit::test]
    async fn root_file_editor_stays_put_across_symbol_and_dirty_changes(cx: &mut TestAppContext) {
        let root = temp_project("root-breadcrumb");
        let path = root.join("index.ts");
        let source = "\nexport function build() {}\n";
        std::fs::write(&path, source).unwrap();
        cx.update(init);
        let task = cx.update(|cx| open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        window
            .update(cx, |view, _, cx| view.open_file(path.clone(), cx))
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        let bounds = cx.debug_bounds("pane-editor").unwrap();
        window
            .update(&mut cx, |view, _, cx| {
                assert_eq!(view.breadcrumb_symbol(view.panes.active(), cx), None);
                view.editor().unwrap().update(cx, |editor, cx| {
                    editor.select_to(source.find("build").unwrap(), false, cx);
                });
                assert_eq!(
                    view.breadcrumb_symbol(view.panes.active(), cx).as_deref(),
                    Some("build")
                );
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("pane-editor"), Some(bounds));
        cx.simulate_keystrokes("x");
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                assert!(view.tabs().is_modified(&path));
                assert_eq!(view.breadcrumb_symbol(view.panes.active(), cx), None);
            })
            .unwrap();
        assert_eq!(cx.debug_bounds("pane-editor"), Some(bounds));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn split_views_share_document_history_but_keep_their_own_focus_and_tabs(
        cx: &mut TestAppContext,
    ) {
        let root = temp_project("split-editor");
        let first = root.join("a.txt");
        let other = root.join("b.txt");
        std::fs::write(&first, "a").unwrap();
        std::fs::write(&other, "b").unwrap();
        cx.update(init);
        let task = cx.update(|cx| open(Some(first.clone()), cx));
        cx.run_until_parked();
        let window = task.await.expect("window opens");
        let original = window.update(cx, |view, _, _| view.panes.active()).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);

        cx.dispatch_action(SplitVertically);
        cx.run_until_parked();
        let second = window
            .update(&mut cx, |view, window, cx| {
                assert!(matches!(
                    view.panes.layout(),
                    PaneLayout::Split {
                        direction: SplitDirection::Right,
                        ..
                    }
                ));
                let id = view.panes.active();
                assert_ne!(id, original);
                assert!(
                    view.editor()
                        .unwrap()
                        .read(cx)
                        .focus_handle()
                        .is_focused(window)
                );
                view.open_file(other.clone(), cx);
                id
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-tab");
        let (left, right) = window
            .update(&mut cx, |view, _, cx| {
                assert_eq!(view.panes.active(), second);
                assert_eq!(view.tabs().active_path(), Some(first.as_path()));
                assert_eq!(view.panes.tabs(original).unwrap().len(), 1);
                let left = view.pane_editor(original).unwrap().clone();
                let right = view.editor().unwrap().clone();
                assert_ne!(left, right);
                right.update(cx, |editor, cx| editor.select_to(1, false, cx));
                (left, right)
            })
            .unwrap();
        cx.simulate_keystrokes("x");
        cx.run_until_parked();
        left.read_with(&cx, |editor, _| {
            assert_eq!(editor.buffer().rope().to_string(), "ax")
        });
        right.read_with(&cx, |editor, _| assert_eq!(editor.caret(), 2));
        cx.dispatch_action(NextSplitter);
        cx.run_until_parked();
        window
            .update(&mut cx, |view, window, cx| {
                assert_eq!(view.panes.active(), original);
                assert!(left.read(cx).focus_handle().is_focused(window));
            })
            .unwrap();
        cx.simulate_keystrokes("cmd-z");
        cx.run_until_parked();
        right.read_with(&cx, |editor, _| {
            assert_eq!(editor.buffer().rope().to_string(), "a")
        });

        // Closing the original view keeps the other view and its undo history alive.
        cx.simulate_keystrokes("cmd-w");
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, _| {
                assert!(matches!(view.panes.layout(), PaneLayout::Leaf(id) if *id == second));
                assert_eq!(view.tabs().active_path(), Some(first.as_path()));
            })
            .unwrap();
        cx.simulate_keystrokes("shift-cmd-z");
        cx.simulate_keystrokes("cmd-s");
        cx.run_until_parked();
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "ax");
        std::fs::remove_dir_all(root).unwrap();
    }
}
