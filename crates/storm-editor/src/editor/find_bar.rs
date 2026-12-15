use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::{
    Context, Div, FocusHandle, InteractiveElement as _, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, Window, div, rgb,
};
use storm_buffer::Rope;

use super::{Editor, EditorColors, Input};
use crate::actions::Command;
use crate::find::{MatchIndex, Pattern, Query};
use crate::layout::{Layout, char_column_from, window_start};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Field {
    Find,
    Replace,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FindTarget {
    Current,
    Field,
    Editor,
    Closed,
}

struct Matches {
    text: String,
    pattern: Pattern,
    index: MatchIndex,
}

struct Viewport {
    lines: Vec<Range<usize>>,
    left: usize,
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
    pub(super) fn find_pending(&self) -> bool {
        match self.queued_find {
            FindTarget::Current => self.find.is_some(),
            FindTarget::Field | FindTarget::Editor => true,
            FindTarget::Closed => false,
        }
    }

    pub(super) fn find_target(&self, window: &Window) -> bool {
        let bar = self.find.as_ref();
        match self.queued_find {
            FindTarget::Current => bar.is_some_and(|bar| bar.focus.is_focused(window)),
            FindTarget::Field => true,
            FindTarget::Editor | FindTarget::Closed => false,
        }
    }

    pub(super) fn select_find_field(&mut self, field: Field, cx: &mut Context<Self>) {
        if let Some(bar) = &mut self.find {
            bar.field = field;
            bar.select_input = false;
            cx.notify();
        }
    }

    fn click_find_field(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        if self.queued_find == FindTarget::Closed {
            return;
        }
        if let Some(bar) = &self.find {
            window.focus(&bar.focus, cx);
        }
        if self.should_queue_input() {
            // Focus now for key dispatch. Change the field in order, so this
            // click cannot redirect keys already waiting for the other field.
            self.queued_find = FindTarget::Field;
            self.queue_input(Input::FindField(field), cx);
        } else {
            self.select_find_field(field, cx);
        }
    }

    // The target of queued input was fixed at key-down. Only the focus change
    // needs a window, and it must not take focus back from a different pane.
    pub(super) fn replay_find(
        &mut self,
        command: Command,
        handle: gpui_kit::AnyWindowHandle,
        revision: u64,
        cx: &mut Context<Self>,
    ) {
        self.find_action(command, None, cx);
        if !matches!(command, Command::OpenFind(_) | Command::DismissGoToLine) {
            return;
        }
        let view = cx.entity();
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                // A later click may have returned to this editor without
                // closing Find. Only the last focus request can still apply.
                let editor = view.read(cx);
                if editor.find_focus_revision != revision {
                    return;
                }
                let owner = &editor.focus_handle;
                if owner.is_focused(window) || owner.contains_focused(window, cx) {
                    let bar = editor.find.as_ref();
                    let focus = bar.map_or(owner, |bar| &bar.focus).clone();
                    window.focus(&focus, cx);
                }
            });
        });
    }

    pub(super) fn find_action(
        &mut self,
        command: Command,
        window: Option<&mut Window>,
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
                if let Some(window) = window {
                    window.focus(&bar.focus, cx);
                }
                self.restart_find(cx);
                return true;
            }
            Command::FindNext(forward) if self.find.is_some() => {
                self.navigate_find(forward, cx);
                return true;
            }
            Command::DismissGoToLine if self.find.is_some() => {
                self.find = None;
                if let Some(window) = window {
                    window.focus(&self.focus_handle, cx);
                }
                cx.notify();
                return true;
            }
            _ => {}
        }
        let Some(bar) = self
            .find
            .as_mut()
            .filter(|bar| window.as_deref().is_none_or(|w| bar.focus.is_focused(w)))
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
        window: Option<&Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(bar) = self
            .find
            .as_mut()
            .filter(|bar| window.is_none_or(|w| bar.focus.is_focused(w)))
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
        window: Option<&Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(bar) = self
            .find
            .as_mut()
            .filter(|bar| window.is_none_or(|w| bar.focus.is_focused(w)))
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

    pub(super) fn sync_find_viewport(
        &mut self,
        layout: &Layout,
        cells: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(bar) = &mut self.find else { return };
        let Some(matches) = bar.matches.clone() else {
            return;
        };
        let lines = self.folds.visible_source_lines(layout.visible_lines());
        let left = layout.left;
        if bar.view_task.is_some()
            || bar
                .viewport
                .as_ref()
                .is_some_and(|view| view.lines == lines && view.left == left && view.cells == cells)
        {
            return;
        }
        let rope = self.buffer.borrow().rope().clone();
        let cancel = bar.cancel.clone();
        let view_cancel = cancel.clone();
        let layout = layout.clone();
        let work = cx.background_executor().spawn(async move {
            visible_matches(&rope, &matches, lines, &layout, cells, &view_cancel)
        });
        bar.view_task = Some(cx.spawn(async move |entity, cx| {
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
                .debug_selector(|| name.to_owned())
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
                    editor.click_find_field(field, window, cx);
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
                        editor.run(Command::DismissGoToLine, window, cx);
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

fn visible_matches(
    rope: &Rope,
    matches: &Matches,
    lines: Vec<Range<usize>>,
    layout: &Layout,
    cells: usize,
    cancel: &AtomicBool,
) -> Option<Viewport> {
    let left = layout.left;
    let mut visible = Vec::new();
    for line in lines.iter().cloned().flatten() {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let slice = rope.line(line);
        let first = window_start(slice, left);
        let start = rope.line_to_char(line) + first;
        let chars = slice.chars_at(first);
        let column = char_column_from(chars, cells as f32 + 0.5, layout.origin(line));
        let end = start + column;
        let bytes = rope.char_to_byte(start)..rope.char_to_byte(end);
        for hit in matches
            .pattern
            .in_range(&matches.text, &matches.index, bytes)
        {
            visible.push((
                line,
                rope.byte_to_char(hit.start)..rope.byte_to_char(hit.end),
            ));
        }
    }
    Some(Viewport {
        lines,
        left,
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
        let lines = std::iter::once(0..1).collect();
        let view = visible_matches(&rope, &matches, lines, &layout, 1, &cancel).unwrap();
        assert_eq!(view.matches, [(0, 3..4)]);
    }

    #[gpui_kit::test]
    fn delayed_selection_seeds_find_and_routes_typing_and_escape(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let text = "0123456789abcdefghij";
        for (keys, query) in [
            ("shift-down cmd-f", Some("0123456789")),
            ("shift-down cmd-f x y", Some("xy")),
            ("shift-down cmd-f x y escape", None),
        ] {
            for delayed in [false, true] {
                let (view, cx) = open(cx, text, None);
                view.update(cx, |editor, _| {
                    if delayed {
                        editor.delay_next_row(10);
                    } else {
                        editor.test_row_step = Some(10);
                    }
                });
                cx.simulate_keystrokes(keys);
                cx.run_until_parked();
                cx.update(|window, cx| {
                    let editor = view.read(cx);
                    let bar = editor.find.as_ref();
                    assert_eq!(bar.map(|bar| bar.query.text.as_str()), query);
                    let focus = bar.map_or(editor.focus_handle(), |bar| &bar.focus);
                    assert!(focus.is_focused(window));
                    assert_eq!(editor.selection(), 0..10);
                    assert_eq!(editor.buffer().rope().to_string(), text);
                    assert!(!editor.buffer().is_modified());
                });
            }
        }
    }

    #[gpui_kit::test]
    fn editor_click_after_find_keeps_focus_when_the_queue_drains(cx: &mut TestAppContext) {
        use gpui_kit::{Keystroke, Modifiers, MouseDownEvent, PlatformInput, point, px};

        cx.update(crate::init);
        for delayed in [false, true] {
            let (view, cx) = open(cx, "0123456789abcdefghij", None);
            view.update(cx, |editor, _| {
                if delayed {
                    editor.delay_next_row(10);
                } else {
                    editor.test_row_step = Some(10);
                }
            });
            if !delayed {
                cx.simulate_keystrokes("down cmd-f");
            }
            let position = view.read_with(cx, |editor, _| {
                editor.bounds.origin + point(px(editor.layout().column_x(2)), px(5.))
            });
            cx.simulate_mouse_move(position, None, Modifiers::default());
            if delayed {
                let handle = cx.update(|window, _| window.window_handle());
                for key in ["down", "cmd-f"] {
                    cx.dispatch_keystroke(handle, Keystroke::parse(key).unwrap());
                }
                let target = view.read_with(cx, |editor, _| editor.queued_find);
                assert!(target == FindTarget::Field);
            }
            cx.update(|window, cx| {
                let click = MouseDownEvent {
                    button: gpui_kit::MouseButton::Left,
                    position,
                    click_count: 1,
                    ..Default::default()
                };
                window.dispatch_event(PlatformInput::MouseDown(click), cx);
            });
            cx.run_until_parked();
            cx.simulate_keystrokes("z");
            cx.update(|window, cx| {
                let editor = view.read(cx);
                assert!(editor.focus_handle().is_focused(window));
                assert!(editor.find.as_ref().unwrap().query.text.is_empty());
                assert_eq!(editor.caret(), 3);
                assert_eq!(editor.buffer().rope().to_string(), "01z23456789abcdefghij");
            });
        }
    }

    #[gpui_kit::test]
    fn pending_selection_respects_find_field_clicks_and_escape(cx: &mut TestAppContext) {
        use gpui_kit::{Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent};
        use gpui_kit::{PlatformInput, point, px};

        cx.update(crate::init);
        let text = "0123456789abcdefghij";
        for (field, keys, query, replacement) in [
            ("Find", "backspace", "x", "pq"),
            ("Replace with", "backspace", "xy", "p"),
            ("Find", "backspace tab cmd-a r tab s", "xs", "r"),
            ("Replace with", "backspace tab cmd-a r tab s", "r", "ps"),
            ("Find", "backspace escape z", "", ""),
        ] {
            for delayed in [false, true] {
                let (view, cx) = open(cx, text, None);
                cx.simulate_keystrokes("cmd-r x y tab p q");
                let start = view.read_with(cx, |editor, _| {
                    editor.bounds.origin + point(px(editor.layout().column_x(0)), px(5.))
                });
                cx.simulate_mouse_move(start, None, Modifiers::default());
                cx.simulate_click(start, Modifiers::default());
                let position = cx.debug_bounds(field).unwrap().center();
                cx.simulate_mouse_move(position, None, Modifiers::default());
                view.update(cx, |editor, _| {
                    assert_eq!(editor.selection(), 0..0);
                    if delayed {
                        editor.delay_next_row(10);
                    } else {
                        editor.test_row_step = Some(10);
                    }
                });
                let handle = cx.update(|window, _| window.window_handle());
                cx.dispatch_keystroke(handle, Keystroke::parse("shift-down").unwrap());
                cx.update(|window, cx| {
                    let down = MouseDownEvent {
                        button: MouseButton::Left,
                        position,
                        click_count: 1,
                        ..Default::default()
                    };
                    let up = MouseUpEvent {
                        button: MouseButton::Left,
                        position,
                        click_count: 1,
                        ..Default::default()
                    };
                    window.dispatch_event(PlatformInput::MouseDown(down), cx);
                    window.dispatch_event(PlatformInput::MouseUp(up), cx);
                    let editor = view.read(cx);
                    assert!(editor.find.as_ref().unwrap().focus.is_focused(window));
                });
                for key in keys.split_whitespace() {
                    cx.dispatch_keystroke(handle, Keystroke::parse(key).unwrap());
                }
                if delayed {
                    assert!(view.read_with(cx, |editor, _| editor.waiting_for_input()));
                }
                cx.run_until_parked();
                cx.update(|window, cx| {
                    let editor = view.read(cx);
                    let document = editor.buffer().rope().to_string();
                    if keys.contains("escape") {
                        assert!(editor.find.is_none());
                        assert!(editor.focus_handle().is_focused(window));
                        assert_eq!(editor.selection(), 1..1);
                        assert_eq!(document, "zabcdefghij");
                        assert!(editor.buffer().is_modified());
                    } else {
                        let bar = editor.find.as_ref().unwrap();
                        assert_eq!(bar.query.text, query);
                        assert_eq!(bar.replacement, replacement);
                        assert!(bar.focus.is_focused(window));
                        assert_eq!(editor.selection(), 0..10);
                        assert_eq!(document, text);
                        assert!(!editor.buffer().is_modified());
                    }
                });
            }
        }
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
