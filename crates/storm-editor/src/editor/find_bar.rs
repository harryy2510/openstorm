use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::{
    Context, Div, FocusHandle, InteractiveElement as _, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, Window, div, rgb,
};
use storm_buffer::Rope;

use super::{Editor, EditorColors};
use crate::actions::Command;
use crate::find::{MatchIndex, Pattern, Query};
use crate::layout::{Layout, char_column_from, window_start};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Find,
    Replace,
}

struct Matches {
    text: String,
    pattern: Pattern,
    index: MatchIndex,
}

struct Viewport {
    rows: Vec<(usize, Range<usize>)>,
    cells: usize,
    matches: Vec<(usize, Range<usize>)>,
}

pub(super) struct FindBar {
    query: Query,
    replacement: String,
    replace: bool,
    field: Field,
    select_input: bool,
    focus: FocusHandle,
    error: Option<String>,
    cancel: Arc<AtomicBool>,
    search: Option<Task<()>>,
    viewport: Option<Viewport>,
    view_task: Option<Task<()>>,
    operation: Option<Task<()>>,
    matches: Option<Arc<Matches>>,
}

impl FindBar {
    fn input(&mut self) -> &mut String {
        match self.field {
            Field::Find => &mut self.query.text,
            Field::Replace => &mut self.replacement,
        }
    }
}

impl Drop for FindBar {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Editor {
    pub(super) fn find_action(
        &mut self,
        command: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match command {
            Command::OpenFind(replace) => {
                let selection = self.selection();
                let bar = self.find.get_or_insert_with(|| {
                    let mut query = Query::default();
                    if (1..=256).contains(&selection.len()) {
                        let selected = self.buffer.borrow().rope().slice(selection).to_string();
                        if !selected.contains(['\n', '\r']) {
                            query.text = selected;
                        }
                    }
                    FindBar {
                        query,
                        replacement: String::new(),
                        replace,
                        field: Field::Find,
                        select_input: false,
                        focus: cx.focus_handle(),
                        error: None,
                        cancel: Arc::default(),
                        search: None,
                        viewport: None,
                        view_task: None,
                        operation: None,
                        matches: None,
                    }
                });
                bar.replace = replace;
                bar.field = Field::Find;
                bar.select_input = !bar.query.text.is_empty();
                window.focus(&bar.focus, cx);
                self.restart_find(cx);
                return true;
            }
            Command::FindNext(forward) if self.find.is_some() => {
                self.navigate_find(forward, cx);
                return true;
            }
            Command::DismissGoToLine if self.find.is_some() => {
                self.find = None;
                window.focus(&self.focus_handle, cx);
                cx.notify();
                return true;
            }
            _ => {}
        }
        let Some(bar) = self
            .find
            .as_mut()
            .filter(|bar| bar.focus.is_focused(window))
        else {
            return false;
        };
        match command {
            Command::Backspace | Command::DeleteForward => {
                let selected = std::mem::take(&mut bar.select_input);
                let input = bar.input();
                if selected {
                    input.clear();
                } else if command == Command::Backspace {
                    input.pop();
                }
                self.find_input_changed(cx);
            }
            Command::Newline => self.navigate_find(true, cx),
            Command::Tab | Command::Outdent if bar.replace => {
                bar.field = match bar.field {
                    Field::Find => Field::Replace,
                    Field::Replace => Field::Find,
                };
                bar.select_input = false;
                cx.notify();
            }
            _ => {}
        }
        true
    }

    pub(super) fn type_find(
        &mut self,
        text: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(bar) = self
            .find
            .as_mut()
            .filter(|bar| bar.focus.is_focused(window))
        else {
            return false;
        };
        let selected = std::mem::take(&mut bar.select_input);
        let input = bar.input();
        if selected {
            input.clear();
        }
        input.push_str(text);
        self.find_input_changed(cx);
        true
    }

    pub(super) fn find_input_shortcut(
        &mut self,
        key: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(bar) = self
            .find
            .as_mut()
            .filter(|bar| bar.focus.is_focused(window))
        else {
            return false;
        };
        match key {
            "a" => {
                bar.select_input = true;
                cx.notify();
            }
            "v" => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.type_find(&text.replace(['\r', '\n'], " "), window, cx);
                }
            }
            _ => return false,
        }
        true
    }

    fn find_input_changed(&mut self, cx: &mut Context<Self>) {
        if self
            .find
            .as_ref()
            .is_some_and(|bar| bar.field == Field::Find)
        {
            self.restart_find(cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn restart_find(&mut self, cx: &mut Context<Self>) {
        let Some(bar) = &mut self.find else { return };
        bar.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        bar.cancel = cancel.clone();
        bar.error = None;
        bar.search = None;
        bar.matches = None;
        bar.viewport = None;
        bar.view_task = None;
        bar.operation = None;
        cx.notify();
        if bar.query.text.is_empty() {
            return;
        }
        let query = bar.query.clone();
        let rope = self.buffer.borrow().rope().clone();
        let search_cancel = cancel.clone();
        let work = cx.background_executor().spawn(async move {
            let Some(pattern) = query.compile().map_err(|error| error.to_string())? else {
                return Ok(None);
            };
            if search_cancel.load(Ordering::Relaxed) {
                return Ok(None);
            }
            let text = rope.to_string();
            let index = pattern.index(&text, &search_cancel);
            Ok::<_, String>(index.map(|index| {
                Arc::new(Matches {
                    text,
                    pattern,
                    index,
                })
            }))
        });
        bar.search = Some(cx.spawn(async move |entity, cx| {
            let matches = work.await;
            entity
                .update(cx, |editor, cx| {
                    if let Some(bar) = editor
                        .find
                        .as_mut()
                        .filter(|bar| Arc::ptr_eq(&bar.cancel, &cancel))
                    {
                        bar.search = None;
                        match matches {
                            Ok(matches) => bar.matches = matches,
                            Err(error) => bar.error = Some(error),
                        }
                        cx.notify();
                    }
                })
                .ok();
        }));
    }

    pub(super) fn invalidate_find_viewport(&mut self) {
        if let Some(bar) = &mut self.find {
            bar.viewport = None;
            bar.view_task = None;
        }
    }

    pub(super) fn sync_find_viewport(
        &mut self,
        layout: &Layout,
        cells: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(bar) = &self.find else { return };
        let Some(matches) = bar.matches.clone() else {
            return;
        };
        let buffer = self.buffer.borrow();
        let rows: Vec<_> = layout
            .visible_lines()
            .map(|display| {
                let row = self.visual_row(&buffer, display);
                let range = find_row(buffer.rope(), layout, row.line, row.columns, cells);
                (display, range)
            })
            .collect();
        if bar.view_task.is_some()
            || bar
                .viewport
                .as_ref()
                .is_some_and(|view| view.rows == rows && view.cells == cells)
        {
            return;
        }
        let rope = buffer.rope().clone();
        drop(buffer);
        let cancel = bar.cancel.clone();
        let view_cancel = cancel.clone();
        let work = cx
            .background_executor()
            .spawn(async move { visible_matches(&rope, &matches, rows, cells, &view_cancel) });
        self.find.as_mut().expect("find is open").view_task =
            Some(cx.spawn(async move |entity, cx| {
                let result = work.await;
                entity
                    .update(cx, |editor, cx| {
                        if let Some(bar) = editor
                            .find
                            .as_mut()
                            .filter(|bar| Arc::ptr_eq(&bar.cancel, &cancel))
                        {
                            bar.view_task = None;
                            bar.viewport = result;
                            cx.notify();
                        }
                    })
                    .ok();
            }));
    }

    pub(super) fn find_hits(&self, display: usize) -> &[(usize, Range<usize>)] {
        let Some(viewport) = self.find.as_ref().and_then(|bar| bar.viewport.as_ref()) else {
            return &[];
        };
        let hits = &viewport.matches;
        let start = hits.partition_point(|(row, _)| *row < display);
        let end = start + hits[start..].partition_point(|(row, _)| *row == display);
        &hits[start..end]
    }

    #[cfg(test)]
    pub(super) fn find_visible(&self) -> impl Iterator<Item = &(usize, Range<usize>)> {
        self.find
            .iter()
            .filter_map(|bar| bar.viewport.as_ref())
            .flat_map(|view| &view.matches)
    }

    fn navigate_find(&mut self, forward: bool, cx: &mut Context<Self>) {
        let selection = self.selection();
        let Some(bar) = &mut self.find else { return };
        let Some(matches) = bar.matches.clone() else {
            return;
        };
        let buffer = self.buffer.borrow();
        let rope = buffer.rope();
        let bytes = rope.char_to_byte(selection.start)..rope.char_to_byte(selection.end);
        let rope = rope.clone();
        let cancel = bar.cancel.clone();
        let work = cx.background_executor().spawn(async move {
            matches
                .pattern
                .adjacent(&matches.text, &matches.index, bytes, forward)
                .map(|hit| rope.byte_to_char(hit.start)..rope.byte_to_char(hit.end))
        });
        bar.operation = Some(cx.spawn(async move |entity, cx| {
            let Some(hit) = work.await else { return };
            entity
                .update(cx, |editor, cx| {
                    if editor.selection() == selection
                        && editor
                            .find
                            .as_ref()
                            .is_some_and(|bar| Arc::ptr_eq(&bar.cancel, &cancel))
                    {
                        editor.select_to(hit.start, false, cx);
                        editor.select_to(hit.end, true, cx);
                    }
                })
                .ok();
        }));
    }

    fn replace_find(&mut self, all: bool, cx: &mut Context<Self>) {
        let selection = self.selection();
        let Some(bar) = &mut self.find else { return };
        let Some(matches) = bar.matches.clone() else {
            return;
        };
        if matches.index.is_empty() {
            return;
        }
        let buffer = self.buffer.borrow();
        let rope = buffer.rope();
        let bytes = rope.char_to_byte(selection.start)..rope.char_to_byte(selection.end);
        let chars = rope.len_chars();
        let cancel = bar.cancel.clone();
        let replace_cancel = cancel.clone();
        let replacement = bar.replacement.clone();
        let work = cx.background_executor().spawn(async move {
            if all {
                matches
                    .pattern
                    .replace_all(&matches.text, &replacement, &replace_cancel)
                    .filter(|text| text != &matches.text)
                    .map(|text| (0..chars, text))
            } else {
                matches
                    .pattern
                    .replacement(&matches.text, bytes, &replacement)
                    .map(|text| (selection, text))
            }
        });
        bar.operation = Some(cx.spawn(async move |entity, cx| {
            let edit = work.await;
            entity
                .update(cx, |editor, cx| {
                    if !editor
                        .find
                        .as_ref()
                        .is_some_and(|bar| Arc::ptr_eq(&bar.cancel, &cancel))
                    {
                        return;
                    }
                    if let Some((range, text)) = edit {
                        let caret = editor.head;
                        let inserted = editor.edit_buffer(range, &text, cx);
                        editor.set_caret(if all { caret } else { inserted.end }, cx);
                    } else if !all {
                        editor.navigate_find(true, cx);
                    }
                })
                .ok();
        }));
    }

    pub(super) fn find_bar(&self, colors: EditorColors, cx: &mut Context<Self>) -> Option<Div> {
        let bar = self.find.as_ref()?;
        let input = |field, name: &'static str, text: &str, cx: &mut Context<Self>| {
            div()
                .id(name)
                .border_1()
                .rounded_sm()
                .px_2()
                .py_1()
                .min_w_32()
                .border_color(if bar.field == field {
                    colors.selection
                } else {
                    colors.line_number
                })
                .bg(if bar.field == field && bar.select_input {
                    colors.selection
                } else {
                    colors.background
                })
                .on_click(cx.listener(move |editor, _, window, cx| {
                    if let Some(bar) = &mut editor.find {
                        bar.field = field;
                        bar.select_input = false;
                        window.focus(&bar.focus, cx);
                        cx.notify();
                    }
                }))
                .child(SharedString::from(if text.is_empty() {
                    name.to_owned()
                } else {
                    text.to_owned()
                }))
        };
        let toggle =
            |label, active, select: fn(&mut Query) -> &mut bool, cx: &mut Context<Self>| {
                div()
                    .id(label)
                    .border_1()
                    .rounded_sm()
                    .px_2()
                    .py_1()
                    .border_color(if active {
                        colors.selection
                    } else {
                        colors.line_number
                    })
                    .on_click(cx.listener(move |editor, _, _, cx| {
                        if let Some(bar) = &mut editor.find {
                            let value = select(&mut bar.query);
                            *value = !*value;
                            editor.restart_find(cx);
                        }
                    }))
                    .child(label)
            };
        let replace_button = |label, all, cx: &mut Context<Self>| {
            div()
                .id(label)
                .border_1()
                .rounded_sm()
                .px_2()
                .py_1()
                .border_color(colors.line_number)
                .on_click(cx.listener(move |editor, _, _, cx| editor.replace_find(all, cx)))
                .child(label)
        };
        let nav_button = |label, forward, cx: &mut Context<Self>| {
            div()
                .id(label)
                .border_1()
                .rounded_sm()
                .px_2()
                .py_1()
                .border_color(colors.line_number)
                .on_click(cx.listener(move |editor, _, _, cx| editor.navigate_find(forward, cx)))
                .child(label)
        };
        let status = match (&bar.error, &bar.matches) {
            (Some(error), _) => error.clone(),
            (_, Some(matches)) => format!("{} matches", matches.index.len()),
            _ if bar.search.is_some() => "Searching…".into(),
            _ => String::new(),
        };
        let row = div()
            .flex()
            .gap_1()
            .items_center()
            .flex_wrap()
            .child(input(Field::Find, "Find", &bar.query.text, cx))
            .child(nav_button("Previous", false, cx))
            .child(nav_button("Next", true, cx))
            .child(toggle(
                "Match Case",
                bar.query.case_sensitive,
                |q| &mut q.case_sensitive,
                cx,
            ))
            .child(toggle(
                "Whole Word",
                bar.query.whole_word,
                |q| &mut q.whole_word,
                cx,
            ))
            .child(toggle("Regex", bar.query.regex, |q| &mut q.regex, cx))
            .child(
                div()
                    .id("Close find")
                    .px_2()
                    .py_1()
                    .child("Close")
                    .on_click(cx.listener(|editor, _, window, cx| {
                        editor.find_action(Command::DismissGoToLine, window, cx);
                    })),
            );
        Some(
            div()
                .key_context("EditorPrompt")
                .track_focus(&bar.focus)
                .border_1()
                .border_color(colors.line_number)
                .bg(colors.background)
                .text_color(colors.text)
                .text_sm()
                .px_2()
                .py_2()
                .flex()
                .flex_col()
                .gap_1()
                .child(row)
                .children(bar.replace.then(|| {
                    div()
                        .flex()
                        .gap_1()
                        .child(input(Field::Replace, "Replace with", &bar.replacement, cx))
                        .child(replace_button("Replace", false, cx))
                        .child(replace_button("Replace All", true, cx))
                }))
                .children((!status.is_empty()).then(|| {
                    div()
                        .max_w_96()
                        .text_color(if bar.error.is_some() {
                            rgb(0xcb635a).into()
                        } else {
                            colors.text
                        })
                        .child(SharedString::from(status))
                })),
        )
    }
}

fn find_row(
    rope: &Rope,
    layout: &Layout,
    line: usize,
    columns: Range<usize>,
    cells: usize,
) -> Range<usize> {
    let slice = rope.line(line);
    let first = if layout.left == 0 {
        columns.start
    } else {
        window_start(slice, layout.left).min(columns.end)
    };
    let start = rope.line_to_char(line) + first;
    let chars = slice.chars_at(first).take(columns.end - first);
    let end = start + char_column_from(chars, cells as f32 + 0.5, layout.origin(line));
    start..end
}

fn visible_matches(
    rope: &Rope,
    matches: &Matches,
    rows: Vec<(usize, Range<usize>)>,
    cells: usize,
    cancel: &AtomicBool,
) -> Option<Viewport> {
    let mut visible = Vec::new();
    for (display, range) in &rows {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let bytes = rope.char_to_byte(range.start)..rope.char_to_byte(range.end);
        for hit in matches
            .pattern
            .in_range(&matches.text, &matches.index, bytes)
        {
            visible.push((
                *display,
                rope.byte_to_char(hit.start)..rope.byte_to_char(hit.end),
            ));
        }
    }
    Some(Viewport {
        rows,
        cells,
        matches: visible,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::tests::open;
    use gpui_kit::TestAppContext;

    #[test]
    fn find_window_uses_the_hidden_wide_glyphs_phase() {
        let text = "界X\tY".to_owned();
        let rope = Rope::from_str(&text);
        let cancel = AtomicBool::new(false);
        let query = Query {
            text: "Y".into(),
            ..Query::default()
        };
        let pattern = query.compile().unwrap().unwrap();
        let index = pattern.index(&text, &cancel).unwrap();
        let matches = Matches {
            text,
            pattern,
            index,
        };
        let metrics = crate::layout::Metrics {
            cell_width: 8.,
            line_height: 20.,
        };
        let origins = Arc::new(std::collections::BTreeMap::from([(0, 3)]));
        let layout = Layout::new(metrics, 1, 0., 20.)
            .with_left(2)
            .with_origins(&origins);
        let rows = vec![(0, find_row(&rope, &layout, 0, 0..4, 1))];
        let view = visible_matches(&rope, &matches, rows, 1, &cancel).unwrap();
        assert_eq!(view.matches, [(0, 3..4)]);
    }

    #[gpui_kit::test]
    fn find_keys_select_matches_wrap_and_keep_the_document_unchanged(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open(cx, "x X x", None);
        cx.simulate_keystrokes("cmd-f x");
        cx.run_until_parked();
        assert_eq!(
            editor.read_with(cx, |editor, _| editor.find_visible().count()),
            3
        );
        for (key, wanted) in [
            ("enter", 0..1),
            ("cmd-g", 2..3),
            ("shift-cmd-g", 0..1),
            ("shift-cmd-g", 4..5),
        ] {
            cx.simulate_keystrokes(key);
            cx.run_until_parked();
            assert_eq!(editor.read_with(cx, |editor, _| editor.selection()), wanted);
        }
        cx.simulate_keystrokes("escape");
        assert!(editor.read_with(cx, |editor, _| editor.find.is_none()));
        assert!(!editor.read_with(cx, |editor, _| editor.buffer().is_modified()));
    }

    #[gpui_kit::test]
    fn replace_all_is_an_undo_step_and_the_old_query_is_cancelled(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open(cx, "x X x", None);
        cx.simulate_keystrokes("cmd-r x tab z");
        cx.run_until_parked();
        let old = editor.read_with(cx, |editor, _| editor.find.as_ref().unwrap().cancel.clone());
        editor.update(cx, |editor, cx| editor.replace_find(true, cx));
        cx.run_until_parked();
        assert!(old.load(Ordering::Relaxed));
        assert_eq!(
            editor.read_with(cx, |editor, _| editor.buffer().rope().to_string()),
            "z z z"
        );
        cx.simulate_keystrokes("escape cmd-z");
        assert_eq!(
            editor.read_with(cx, |editor, _| editor.buffer().rope().to_string()),
            "x X x"
        );
    }

    #[gpui_kit::test]
    fn an_edit_cancels_the_pending_search_and_an_invalid_regex_clears_hits(
        cx: &mut TestAppContext,
    ) {
        cx.update(crate::init);
        let (editor, cx) = open(cx, "xx", None);
        cx.simulate_keystrokes("cmd-f x");
        editor.update(cx, |editor, cx| {
            let old = editor.find.as_ref().unwrap().cancel.clone();
            editor.replace(0..2, "x", cx);
            assert!(old.load(Ordering::Relaxed));
        });
        cx.run_until_parked();
        assert_eq!(
            editor.read_with(cx, |editor, _| editor.find_visible().count()),
            1
        );
        editor.update(cx, |editor, cx| {
            let bar = editor.find.as_mut().unwrap();
            bar.query.text = "(".into();
            bar.query.regex = true;
            editor.restart_find(cx);
        });
        cx.run_until_parked();
        assert!(editor.read_with(cx, |editor, _| {
            editor.find.as_ref().unwrap().error.is_some()
        }));
        assert_eq!(
            editor.read_with(cx, |editor, _| editor.find_visible().count()),
            0
        );
    }
}
