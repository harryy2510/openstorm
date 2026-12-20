use std::collections::VecDeque;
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
use crate::find::{MatchIndex, Pattern, PreparedEdit, Query};
use crate::layout::wrap::Row;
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

// Keep actions independent of the current selection and field. Both can
// change between receiving a click and replaying it after a layout wait.
#[derive(Clone)]
pub(super) enum FindControl {
    Command(Command),
    Focus(Field),
    Text(String),
    SelectAll,
    Toggle(fn(&mut Query) -> &mut bool),
    Replace(bool),
}

struct Matches {
    source: Rope,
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
    replacing: bool,
    replace_cancel: Arc<AtomicBool>,
    matches: Option<Arc<Matches>>,
    pending: VecDeque<FindControl>,
    pending_selection: Range<usize>,
    #[cfg(test)]
    delayed: Option<Vec<FindControl>>,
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
        self.replace_cancel.store(true, Ordering::Relaxed);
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

    fn find_target(&self, window: &Window) -> bool {
        let bar = self.find.as_ref();
        match self.queued_find {
            FindTarget::Current => bar.is_some_and(|bar| bar.focus.is_focused(window)),
            FindTarget::Field => true,
            FindTarget::Editor | FindTarget::Closed => false,
        }
    }

    fn open_find(&mut self, replace: bool, cx: &mut Context<Self>) {
        let selection = self.selection();
        self.find.get_or_insert_with(|| {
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
                replacing: false,
                replace_cancel: Arc::default(),
                matches: None,
                pending: VecDeque::new(),
                pending_selection: 0..0,
                #[cfg(test)]
                delayed: None,
            }
        });
        self.apply_find(FindControl::Command(Command::OpenFind(replace)), cx);
    }

    // Seed from the selection at this point in document order. Only the
    // most recent request in a still-focused pane may move keyboard focus.
    pub(super) fn replay_find(
        &mut self,
        replace: bool,
        handle: gpui_kit::AnyWindowHandle,
        revision: u64,
        cx: &mut Context<Self>,
    ) {
        self.open_find(replace, cx);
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match command {
            Command::OpenFind(replace) => {
                self.find_focus_revision = self.find_focus_revision.wrapping_add(1);
                // Reopening restarts the search. Keep it behind a submitted
                // replacement even if that is the only pending document edit.
                if self.should_queue_input() {
                    self.queued_find = FindTarget::Field;
                    let handle = window.window_handle();
                    let revision = self.find_focus_revision;
                    self.queue_input(Input::OpenFind(replace, handle, revision), cx);
                } else {
                    self.queued_find = FindTarget::Current;
                    self.open_find(replace, cx);
                    if let Some(bar) = &self.find {
                        window.focus(&bar.focus, cx);
                    }
                }
                return true;
            }
            Command::FindNext(_) if self.find_pending() => {}
            Command::DismissGoToLine if self.find_pending() => {
                self.find_focus_revision = self.find_focus_revision.wrapping_add(1);
                if self.should_queue_input() && !self.only_find_wait() {
                    self.queued_find = FindTarget::Closed;
                } else {
                    self.queued_find = FindTarget::Current;
                }
                window.focus(&self.focus_handle, cx);
            }
            Command::Save => return false,
            _ if !self.find_target(window) => return false,
            _ => {}
        }
        self.submit_find(FindControl::Command(command), cx);
        true
    }

    pub(super) fn type_find(
        &mut self,
        text: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.find_target(window) {
            return false;
        }
        self.submit_find(FindControl::Text(text.to_owned()), cx);
        true
    }

    pub(super) fn find_input_shortcut(
        &mut self,
        key: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.find_target(window) {
            return false;
        }
        match key {
            "a" => self.submit_find(FindControl::SelectAll, cx),
            "v" => {
                // The clipboard belongs to the keypress, the target to replay.
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.submit_find(FindControl::Text(text.replace(['\r', '\n'], " ")), cx);
                }
            }
            _ => return false,
        }
        true
    }

    fn submit_find(&mut self, control: FindControl, cx: &mut Context<Self>) {
        #[cfg(test)]
        if let Some(queue) = self.find.as_mut().and_then(|bar| bar.delayed.as_mut()) {
            queue.push(control);
            return;
        }
        if self.should_queue_input() && !self.only_find_wait() {
            self.queue_input(Input::Find(control), cx);
        } else {
            self.run_find_control(control, cx);
        }
    }

    // With no intervening input, changing a field or a manual selection
    // can still invalidate a stale worker, just as on the immediate path.
    pub(super) fn only_find_wait(&self) -> bool {
        self.awaiting_find() && self.input_order.borrow().len() == 1
    }

    pub(super) fn awaiting_find(&self) -> bool {
        matches!(self.input.front(), Some(Input::AwaitFind))
    }

    pub(super) fn run_find_control(&mut self, control: FindControl, cx: &mut Context<Self>) {
        let may_edit = self.replaying || matches!(control, FindControl::Replace(_));
        self.apply_find(control, cx);
        if may_edit && self.find_edit_pending() && !self.only_find_wait() {
            // Hold this document slot through indexing, navigation and the
            // edit itself. Later pane input and saves must see the result.
            self.queue_input(Input::AwaitFind, cx);
        }
    }

    fn find_edit_pending(&self) -> bool {
        self.find.as_ref().is_some_and(|bar| {
            bar.replacing
                || bar
                    .pending
                    .iter()
                    .any(|control| matches!(control, FindControl::Replace(_)))
        })
    }

    fn wake_find_input(&self, cx: &mut Context<Self>) {
        if !self.awaiting_find() {
            return;
        }
        // Check after this callback has installed a successor operation or
        // cancelled the old one. A stale completion must not release a new wait.
        let view = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = view.update(cx, |editor, cx| {
                if editor.awaiting_find() && !editor.find_edit_pending() {
                    editor.drain_input(cx);
                }
            });
        });
    }

    fn apply_find(&mut self, control: FindControl, cx: &mut Context<Self>) {
        self.wake_find_input(cx);
        let selection = self.selection();
        let Some(bar) = &mut self.find else { return };
        if (bar.search.is_some() || bar.operation.is_some())
            && matches!(
                control,
                FindControl::Command(Command::FindNext(_) | Command::Newline)
                    | FindControl::Replace(_)
            )
        {
            // A manual selection starts a new sequence even while an older
            // operation is in flight. Only its own clicks may target it.
            if bar.pending_selection != selection {
                bar.pending.clear();
                bar.pending_selection = selection;
            }
            bar.pending.push_back(control);
            return;
        }
        match control {
            FindControl::Command(Command::OpenFind(replace)) => {
                bar.replace = replace;
                bar.field = Field::Find;
                bar.select_input = !bar.query.text.is_empty();
                self.restart_find(cx);
            }
            FindControl::Command(Command::DismissGoToLine) => {
                self.find = None;
                cx.notify();
            }
            FindControl::Focus(field) => {
                bar.field = field;
                bar.select_input = false;
                cx.notify();
            }
            FindControl::SelectAll => {
                bar.select_input = true;
                cx.notify();
            }
            FindControl::Text(text) => {
                if std::mem::take(&mut bar.select_input) {
                    bar.input().clear();
                }
                bar.input().push_str(&text);
                self.find_input_changed(cx);
            }
            FindControl::Command(command @ (Command::Backspace | Command::DeleteForward)) => {
                if std::mem::take(&mut bar.select_input) {
                    bar.input().clear();
                } else if command == Command::Backspace {
                    bar.input().pop();
                }
                self.find_input_changed(cx);
            }
            FindControl::Command(Command::Tab | Command::Outdent) if bar.replace => {
                bar.field = match bar.field {
                    Field::Find => Field::Replace,
                    Field::Replace => Field::Find,
                };
                bar.select_input = false;
                cx.notify();
            }
            FindControl::Toggle(select) => {
                let value = select(&mut bar.query);
                *value = !*value;
                self.restart_find(cx);
            }
            FindControl::Replace(all) => self.replace_find(all, cx),
            FindControl::Command(Command::FindNext(forward)) => self.navigate_find(forward, cx),
            FindControl::Command(Command::Newline) => self.navigate_find(true, cx),
            FindControl::Command(_) => {}
        }
    }

    fn resume_find(&mut self, cx: &mut Context<Self>) {
        let selection = self.selection();
        let Some(bar) = &mut self.find else { return };
        if bar.search.is_some() || bar.operation.is_some() {
            return;
        }
        if bar.pending_selection != selection
            || !bar.matches.as_ref().is_some_and(|hits| {
                !hits.index.is_empty() && self.buffer.borrow().rope().is_instance(&hits.source)
            })
        {
            bar.pending.clear();
        } else if let Some(control) = bar.pending.pop_front() {
            self.apply_find(control, cx);
        }
    }

    fn find_input_changed(&mut self, cx: &mut Context<Self>) {
        let Some(bar) = &mut self.find else { return };
        if bar.field == Field::Find {
            self.restart_find(cx);
        } else {
            // Never commit a worker's stale copy of the replacement field.
            bar.pending
                .retain(|control| !matches!(control, FindControl::Replace(_)));
            if bar.matches.is_some() {
                bar.error = None;
            }
            if bar.replacing {
                bar.replace_cancel.store(true, Ordering::Relaxed);
                bar.operation = None;
                bar.replacing = false;
                self.resume_find(cx);
            }
            cx.notify();
        }
    }

    pub(super) fn restart_find(&mut self, cx: &mut Context<Self>) {
        self.wake_find_input(cx);
        let Some(bar) = &mut self.find else { return };
        bar.cancel.store(true, Ordering::Relaxed);
        bar.replace_cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        bar.cancel = cancel.clone();
        bar.error = None;
        bar.search = None;
        bar.pending.clear();
        bar.replacing = false;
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
                    source: rope,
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
                    editor.wake_find_input(cx);
                    if let Some(bar) = editor
                        .find
                        .as_mut()
                        .filter(|bar| Arc::ptr_eq(&bar.cancel, &cancel))
                    {
                        bar.search = None;
                        match matches {
                            Ok(matches) => {
                                bar.matches = matches.filter(|hits| {
                                    editor.buffer.borrow().rope().is_instance(&hits.source)
                                });
                            }
                            Err(error) => bar.error = Some(error),
                        }
                        editor.resume_find(cx);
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
        if !self.buffer.borrow().rope().is_instance(&matches.source) {
            return;
        }
        let buffer = self.buffer.borrow();
        let rows: Vec<_> = layout
            .visible_lines()
            .filter_map(|display| {
                let row = self.visual_row(&buffer, display);
                if layout.left > row.columns.end {
                    return None;
                }
                Some((display, find_row(buffer.rope(), layout, row, cells)))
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
        let source = rope.clone();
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
                            if editor.buffer.borrow().rope().is_instance(&source) {
                                bar.viewport = result;
                            }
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
        if !rope.is_instance(&matches.source) {
            return;
        }
        let bytes = rope.char_to_byte(selection.start)..rope.char_to_byte(selection.end);
        let source = rope.clone();
        let rope = rope.clone();
        let cancel = bar.cancel.clone();
        let work = cx.background_executor().spawn(async move {
            matches
                .pattern
                .adjacent(&matches.text, &matches.index, bytes, forward)
                .map(|hit| rope.byte_to_char(hit.start)..rope.byte_to_char(hit.end))
        });
        bar.replacing = false;
        bar.operation = Some(cx.spawn(async move |entity, cx| {
            let hit = work.await;
            entity
                .update(cx, |editor, cx| {
                    editor.wake_find_input(cx);
                    let current = editor.selection();
                    let Some(bar) = editor
                        .find
                        .as_mut()
                        .filter(|bar| Arc::ptr_eq(&bar.cancel, &cancel))
                    else {
                        return;
                    };
                    bar.operation = None;
                    if !editor.buffer.borrow().rope().is_instance(&source) {
                        bar.pending.clear();
                        return;
                    }
                    if current == selection {
                        let Some(hit) = hit else {
                            bar.pending.clear();
                            return;
                        };
                        // A successful Next advances its own queued controls.
                        if bar.pending_selection != current {
                            bar.pending.clear();
                        }
                        bar.pending_selection = hit.clone();
                        if editor.awaiting_find() {
                            editor.apply_selection(hit.start, false, cx);
                            editor.apply_selection(hit.end, true, cx);
                        } else {
                            editor.select_to(hit.start, false, cx);
                            editor.select_to(hit.end, true, cx);
                        }
                    }
                    editor.resume_find(cx);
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
        if !rope.is_instance(&matches.source) {
            return;
        }
        let bytes = rope.char_to_byte(selection.start)..rope.char_to_byte(selection.end);
        let source = rope.clone();
        let cancel = bar.cancel.clone();
        let replace_cancel = Arc::new(AtomicBool::new(false));
        bar.replace_cancel = replace_cancel.clone();
        bar.error = None;
        let replacement = bar.replacement.clone();
        let work = cx.background_executor().spawn(async move {
            matches.pattern.prepare_edit(
                &matches.text,
                (!all).then_some(bytes),
                &replacement,
                &replace_cancel,
            )
        });
        bar.replacing = true;
        bar.operation = Some(cx.spawn(async move |entity, cx| {
            let edit = work.await;
            entity
                .update(cx, |editor, cx| {
                    editor.wake_find_input(cx);
                    let current = editor.selection();
                    let Some(bar) = editor
                        .find
                        .as_mut()
                        .filter(|bar| Arc::ptr_eq(&bar.cancel, &cancel))
                    else {
                        return;
                    };
                    bar.operation = None;
                    bar.replacing = false;
                    if !editor.buffer.borrow().rope().is_instance(&source) {
                        bar.pending.clear();
                        return;
                    }
                    if !all && current != selection {
                        editor.resume_find(cx);
                        return;
                    }
                    if bar.pending_selection != current {
                        bar.pending.clear();
                    }
                    let prepared = match edit {
                        None => {
                            editor.navigate_find(true, cx);
                            return;
                        }
                        Some(PreparedEdit::Unchanged) => {
                            if !all {
                                bar.pending_selection = selection.end..selection.end;
                                editor.apply_selection(selection.end, false, cx);
                            }
                            editor.resume_find(cx);
                            return;
                        }
                        Some(PreparedEdit::TooLarge) => None,
                        Some(PreparedEdit::Change {
                            bytes,
                            trailing_chars,
                            output,
                        }) => {
                            let range =
                                source.byte_to_char(bytes.start)..source.byte_to_char(bytes.end);
                            let edit = (range, output);
                            editor
                                .buffer
                                .borrow()
                                .replacements_fit_history(std::slice::from_ref(&edit))
                                .then_some((edit, trailing_chars))
                        }
                    };
                    let Some(((range, text), trailing)) = prepared else {
                        bar.error = Some("Too large to undo. Try a smaller replacement.".into());
                        editor.resume_find(cx);
                        cx.notify();
                        return;
                    };
                    // Only our own edit carries later clicks into the new search.
                    let pending = std::mem::take(&mut bar.pending);
                    let caret = editor.head;
                    let inserted = editor.edit_buffer(range, &text, cx);
                    let end = inserted.end + trailing;
                    editor.set_caret(if all { caret } else { end }, cx);
                    let selection = editor.selection();
                    if let Some(bar) = &mut editor.find {
                        bar.pending = pending;
                        bar.pending_selection = selection;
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
                    if editor.find_pending()
                        && let Some(bar) = &editor.find
                    {
                        window.focus(&bar.focus, cx);
                        if editor.should_queue_input() && !editor.only_find_wait() {
                            editor.queued_find = FindTarget::Field;
                        }
                        editor.submit_find(FindControl::Focus(field), cx);
                    }
                }))
                .child(SharedString::from(if text.is_empty() {
                    name.to_owned()
                } else {
                    text.to_owned()
                }))
        };
        let button = |label: &'static str, active, control: FindControl, cx: &mut Context<Self>| {
            div()
                .id(label)
                .debug_selector(|| label.to_owned())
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
                    if editor.find_pending() {
                        editor.submit_find(control.clone(), cx);
                    }
                }))
                .child(label)
        };
        let navigate = |forward| FindControl::Command(Command::FindNext(forward));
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
            .child(button("Previous", false, navigate(false), cx))
            .child(button("Next", false, navigate(true), cx))
            .child(button(
                "Match Case",
                bar.query.case_sensitive,
                FindControl::Toggle(|q| &mut q.case_sensitive),
                cx,
            ))
            .child(button(
                "Whole Word",
                bar.query.whole_word,
                FindControl::Toggle(|q| &mut q.whole_word),
                cx,
            ))
            .child(button(
                "Regex",
                bar.query.regex,
                FindControl::Toggle(|q| &mut q.regex),
                cx,
            ))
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
                        .child(button("Replace", false, FindControl::Replace(false), cx))
                        .child(button("Replace All", false, FindControl::Replace(true), cx))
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

fn find_row(rope: &Rope, layout: &Layout, row: Row, cells: usize) -> Range<usize> {
    let slice = rope.line(row.line);
    let first = if layout.left == 0 {
        row.columns.start
    } else {
        window_start(slice, layout.left).min(row.columns.end)
    };
    let start = rope.line_to_char(row.line) + first;
    // Only the final segment owns the physical break. Include it in the
    // same bounded walk as the text, never past the horizontal clip.
    let limit = if row.last {
        slice.len_chars()
    } else {
        row.columns.end
    };
    let chars = slice.chars_at(first).take(limit - first);
    let end = start + char_column_from(chars, cells as f32 + 0.5, layout.origin(row.line));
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
    use crate::editor::tests::{open, temp_path};
    use gpui_kit::{ClipboardItem, Entity, Keystroke, TestAppContext, VisualTestContext};

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        use gpui_kit::{MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};

        let position = cx.debug_bounds(selector).unwrap().center();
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
        });
    }

    fn keys(cx: &mut VisualTestContext, sequence: &'static str) {
        let handle = cx.update(|window, _| window.window_handle());
        for key in sequence.split_whitespace() {
            cx.dispatch_keystroke(handle, Keystroke::parse(key).unwrap());
        }
    }

    fn delay(view: &Entity<Editor>, cx: &mut VisualTestContext, delayed: bool) {
        if delayed {
            view.update(cx, |editor, _| {
                editor.find.as_mut().unwrap().delayed = Some(Vec::new());
            });
        }
    }

    fn deliver(view: &Entity<Editor>, cx: &mut VisualTestContext, delayed: bool) {
        if delayed {
            view.update(cx, |editor, cx| {
                let queue = editor.find.as_mut().unwrap().delayed.take().unwrap();
                assert!(!queue.is_empty());
                for control in queue {
                    editor.apply_find(control, cx);
                }
            });
        }
    }

    fn replay(view: &Entity<Editor>, cx: &mut VisualTestContext, delayed: bool) {
        deliver(view, cx, delayed);
        cx.run_until_parked();
    }

    fn prepare_replace(
        view: &Entity<Editor>,
        cx: &mut VisualTestContext,
        pattern: &str,
        replacement: &str,
        regex: bool,
    ) {
        cx.simulate_keystrokes("cmd-r");
        view.update(cx, |editor, cx| {
            let bar = editor.find.as_mut().unwrap();
            bar.query.text = pattern.into();
            bar.query.regex = regex;
            bar.query.case_sensitive = true;
            bar.replacement = replacement.into();
            bar.field = Field::Replace;
            bar.select_input = false;
            editor.restart_find(cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |editor, _| {
            let bar = editor.find.as_ref().unwrap();
            assert!(!bar.matches.as_ref().unwrap().index.is_empty());
        });
    }

    #[gpui_kit::test]
    fn editor_replace_sparse_undo(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let padding = "x".repeat(5 * 1024 * 1024);
        for (position, regex) in [
            (0, false),
            (padding.len() / 2, true),
            (padding.len() / 2, false),
            (padding.len(), true),
        ] {
            let (left, right) = padding.split_at(position);
            let original = format!("{left}界é猫{right}\r\n");
            let before = format!("{original}!");
            let after = format!("{left}界ê猫{right}\r\n!");
            let (view, cx) = open(cx, &original, None);
            let split = view.update(cx, |editor, cx| {
                let end = editor.buffer().len_chars();
                editor.replace(end..end, "!", cx);
                editor.split(cx)
            });
            let (pattern, replacement) = if regex {
                ("(界)é(猫)", "${1}ê$2")
            } else {
                ("é", "ê")
            };
            prepare_replace(&view, cx, pattern, replacement, regex);
            click(cx, "Replace All");
            for (keys, expected) in [
                ("escape", &after),
                ("cmd-z", &before),
                ("shift-cmd-z", &after),
                ("cmd-z", &before),
                ("cmd-z", &original),
            ] {
                cx.run_until_parked();
                cx.simulate_keystrokes(keys);
                for pane in [&view, &split] {
                    pane.read_with(cx, |editor, _| {
                        assert!(editor.buffer().rope() == expected);
                    });
                }
            }
        }
    }

    #[gpui_kit::test]
    fn editor_replace_noop(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for button in ["Replace", "Replace All"] {
            let (view, cx) = open(cx, "foo", None);
            cx.simulate_keystrokes("x cmd-z");
            prepare_replace(&view, cx, "(foo)", "$1", true);
            cx.simulate_keystrokes("enter");
            let version = view.read_with(cx, |editor, _| editor.buffer().version());
            click(cx, button);
            cx.run_until_parked();
            view.read_with(cx, |editor, _| {
                let buffer = editor.buffer();
                assert_eq!(buffer.version(), version);
                assert!(!buffer.is_modified());
                assert!(!buffer.can_undo());
                assert!(buffer.can_redo());
            });
            cx.simulate_keystrokes("escape shift-cmd-z");
            assert_eq!(
                view.read_with(cx, |e, _| e.buffer().rope().to_string()),
                "xfoo"
            );
        }
    }

    #[gpui_kit::test]
    fn editor_replace_undo_limit(cx: &mut TestAppContext) {
        cx.update(crate::init);
        // At 2 MiB per run the text fits exactly. Only the edit record exceeds D12.
        check_undo_limit(cx, 2 * 1024 * 1024);
        check_undo_limit(cx, 5 * 1024 * 512);
    }

    fn check_undo_limit(cx: &mut TestAppContext, n: usize) {
        let original = format!("{}{}", "a".repeat(n), "b".repeat(n));
        for button in ["Replace", "Replace All"] {
            let (view, cx) = open(cx, &original, None);
            cx.simulate_keystrokes("x");
            prepare_replace(&view, cx, "(a+)(b+)", "$2$1", true);
            cx.simulate_keystrokes("enter");
            let version = view.read_with(cx, |editor, _| editor.buffer().version());
            click(cx, button);
            cx.run_until_parked();
            view.read_with(cx, |editor, _| {
                let error = editor.find.as_ref().unwrap().error.as_deref().unwrap();
                assert!(error.contains("undo") && error.contains("smaller"));
                assert_eq!(editor.selection(), 1..original.len() + 1);
                assert_eq!(editor.buffer().version(), version);
                assert!(editor.buffer().can_undo_version(version));
                assert!(*editor.buffer().rope() == format!("x{original}"));
            });
            prepare_replace(&view, cx, "x", "y", false);
            click(cx, "Replace All");
            cx.run_until_parked();
            view.read_with(cx, |editor, _| {
                assert!(editor.find.as_ref().unwrap().error.is_none());
                assert!(*editor.buffer().rope() == format!("y{original}"));
            });
            cx.simulate_keystrokes("escape cmd-z cmd-z");
            view.read_with(cx, |editor, _| {
                assert!(*editor.buffer().rope() == original);
                assert!(!editor.buffer().is_modified());
            });
        }
    }

    #[gpui_kit::test]
    fn editor_replace_caret_includes_the_unchanged_suffix(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (view, cx) = open(cx, "界é猫!", None);
        prepare_replace(&view, cx, "界é猫", "界êê猫", false);
        cx.simulate_keystrokes("enter");
        click(cx, "Replace");
        cx.run_until_parked();
        view.read_with(cx, |editor, _| {
            assert_eq!(editor.buffer().rope().to_string(), "界êê猫!");
            assert_eq!(editor.selection(), 4..4);
        });
    }

    #[gpui_kit::test]
    fn editor_replace_order(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let path = temp_path("editor-replace-order.txt");
        for event in ["field", "split", "save"] {
            std::fs::write(&path, "foo").unwrap();
            let (view, cx) = open(cx, "foo", Some(path.clone()));
            let split = view.update(cx, Editor::split);
            prepare_replace(&view, cx, "foo", "bar", false);
            click(cx, "Replace All");
            assert!(view.read_with(cx, |e, _| e.find.as_ref().unwrap().replacing));
            // Dispatch before the test executor can deliver the worker.
            match event {
                "field" => keys(cx, "x"),
                "split" => split.update(cx, |editor, cx| editor.replace(0..1, "z", cx)),
                _ => view.update(cx, Editor::save),
            }
            cx.run_until_parked();
            let expected = match event {
                "field" => "foo",
                "split" => "zoo",
                _ => "bar",
            };
            view.read_with(cx, |editor, _| {
                assert_eq!(editor.buffer().rope().to_string(), expected);
                assert!(editor.find.as_ref().unwrap().error.is_none());
                assert!(!editor.waiting_for_input());
            });
            if event == "save" {
                assert_eq!(std::fs::read_to_string(&path).unwrap(), "bar");
            }
        }
        // A stale refusal must not overwrite the next search's status.
        let original = "a".repeat(1024 * 1024);
        for field in [true, false] {
            let (view, cx) = open(cx, &original, None);
            let split = view.update(cx, Editor::split);
            prepare_replace(&view, cx, "a+", &"$0".repeat(10), true);
            click(cx, "Replace All");
            assert!(view.read_with(cx, |e, _| e.find.as_ref().unwrap().replacing));
            if field {
                keys(cx, "x");
            } else {
                split.update(cx, |editor, cx| editor.replace(0..1, "z", cx));
            }
            cx.run_until_parked();
            view.read_with(cx, |editor, _| {
                assert!(editor.find.as_ref().unwrap().error.is_none());
                assert!(!editor.waiting_for_input());
                assert_eq!(editor.buffer().len_chars(), original.len());
                assert_eq!(editor.buffer().is_modified(), !field);
            });
        }
        // A refused Replace All must leave the following Replace ahead of Save.
        let padding = "x".repeat(5 * 1024 * 1024);
        let original = format!("a{padding}a");
        let expected = format!("b{padding}a");
        for wait_for_refusal in [false, true] {
            std::fs::write(&path, &original).unwrap();
            let (view, cx) = open(cx, &original, Some(path.clone()));
            prepare_replace(&view, cx, "a", "b", false);
            cx.simulate_keystrokes("enter");
            assert_eq!(view.read_with(cx, |editor, _| editor.selection()), 0..1);
            click(cx, "Replace All");
            if wait_for_refusal {
                cx.run_until_parked();
                view.read_with(cx, |editor, _| {
                    assert!(editor.find.as_ref().unwrap().error.is_some());
                });
            }
            click(cx, "Replace");
            keys(cx, "cmd-s");
            view.read_with(cx, |editor, _| {
                assert!(editor.waiting_for_input());
                if !wait_for_refusal {
                    assert_eq!(editor.find.as_ref().unwrap().pending.len(), 1);
                }
            });
            cx.run_until_parked();
            view.read_with(cx, |editor, _| {
                assert!(*editor.buffer().rope() == expected);
                assert!(!editor.waiting_for_input());
            });
            assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
            cx.simulate_keystrokes("escape cmd-z");
            view.read_with(cx, |editor, _| {
                assert!(*editor.buffer().rope() == original);
                assert!(!editor.buffer().can_undo());
            });
        }
        std::fs::remove_file(path).unwrap();
    }

    #[gpui_kit::test]
    fn replacement_buttons_follow_pending_field_input(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for (button, wanted) in [("Replace All", "x x"), ("Replace", "x foo")] {
            for delayed in [false, true] {
                let (view, cx) = open(cx, "foo foo", None);
                cx.simulate_keystrokes("cmd-r f o o");
                cx.simulate_keystrokes("enter");
                cx.update(|window, cx| {
                    let editor = view.read(cx);
                    assert_eq!(editor.selection(), 0..3);
                    assert_eq!(editor.find_visible().count(), 2);
                    let focus = editor.focus_handle().clone();
                    window.focus(&focus, cx);
                });
                delay(&view, cx, delayed);
                click(cx, "Replace with");
                keys(cx, "x");
                click(cx, button);
                if delayed {
                    view.read_with(cx, |editor, _| {
                        let bar = editor.find.as_ref().unwrap();
                        assert_eq!(bar.delayed.as_ref().unwrap().len(), 3);
                        assert!(bar.replacement.is_empty());
                        assert!(!editor.buffer().is_modified());
                    });
                }
                replay(&view, cx, delayed);
                view.read_with(cx, |editor, _| {
                    assert_eq!(editor.buffer().rope().to_string(), wanted);
                    assert!(editor.buffer().is_modified());
                });
                cx.simulate_keystrokes("escape cmd-z");
                view.read_with(cx, |editor, _| {
                    assert_eq!(editor.buffer().rope().to_string(), "foo foo");
                    assert!(!editor.buffer().is_modified());
                });
            }
        }
    }

    #[gpui_kit::test]
    fn next_then_replace_uses_the_new_selection(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for delayed in [false, true] {
            for restart in [false, true] {
                let (view, cx) = open(cx, "foo foo", None);
                cx.simulate_keystrokes("cmd-r f o o tab x");
                cx.simulate_keystrokes("enter");
                assert_eq!(view.read_with(cx, |editor, _| editor.selection()), 0..3);
                delay(&view, cx, delayed);
                if restart {
                    click(cx, "Match Case");
                }
                click(cx, "Next");
                click(cx, "Replace");
                replay(&view, cx, delayed);
                view.read_with(cx, |editor, _| {
                    assert_eq!(editor.buffer().rope().to_string(), "foo x");
                    assert!(editor.buffer().is_modified());
                });
                cx.simulate_keystrokes("escape cmd-z");
                view.read_with(cx, |editor, _| {
                    assert_eq!(editor.buffer().rope().to_string(), "foo foo");
                    assert!(!editor.buffer().is_modified());
                });
            }
        }
    }

    #[gpui_kit::test]
    fn manual_selection_keeps_the_new_replace_after_stale_controls(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for delayed in [false, true] {
            for (restart, first) in [(true, "Next"), (false, "Next"), (false, "Replace")] {
                let (view, cx) = open(cx, "foo foo", None);
                cx.simulate_keystrokes("cmd-r f o o tab x");
                cx.simulate_keystrokes("enter");
                assert_eq!(view.read_with(cx, |editor, _| editor.selection()), 0..3);
                delay(&view, cx, delayed);
                if restart {
                    click(cx, "Match Case");
                }
                click(cx, first);
                deliver(&view, cx, delayed);
                view.update(cx, |editor, cx| {
                    let bar = editor.find.as_ref().unwrap();
                    assert!(bar.search.is_some() || bar.operation.is_some());
                    editor.select_to(4, false, cx);
                    editor.select_to(7, true, cx);
                });
                delay(&view, cx, delayed);
                click(cx, "Replace");
                replay(&view, cx, delayed);
                view.read_with(cx, |editor, _| {
                    assert_eq!(editor.buffer().rope().to_string(), "foo x");
                    assert!(editor.buffer().is_modified());
                });
                cx.simulate_keystrokes("escape cmd-z");
                view.read_with(cx, |editor, _| {
                    assert_eq!(editor.buffer().rope().to_string(), "foo foo");
                    assert!(!editor.buffer().is_modified());
                });
            }
        }
    }

    #[gpui_kit::test]
    fn field_keys_and_paste_follow_clicks_and_escape_returns_focus(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for delayed in [false, true] {
            let (view, cx) = open(cx, "foo foo", None);
            cx.simulate_keystrokes("cmd-r f o o tab p q");
            cx.simulate_keystrokes("enter");
            cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("x\ny".into())));
            delay(&view, cx, delayed);
            click(cx, "Find");
            keys(cx, "backspace tab cmd-a cmd-v");
            cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("later".into())));
            replay(&view, cx, delayed);
            view.read_with(cx, |editor, _| {
                let bar = editor.find.as_ref().unwrap();
                assert_eq!(bar.query.text, "fo");
                assert_eq!(bar.replacement, "x y");
                assert_eq!(editor.selection(), 0..3);
                assert!(!editor.buffer().is_modified());
            });
            delay(&view, cx, delayed);
            click(cx, "Replace with");
            keys(cx, "backspace escape");
            replay(&view, cx, delayed);
            cx.update(|window, cx| {
                let editor = view.read(cx);
                assert!(editor.find.is_none());
                assert!(editor.focus_handle().is_focused(window));
                assert_eq!(editor.buffer().rope().to_string(), "foo foo");
            });
            cx.simulate_keystrokes("z");
            view.read_with(cx, |editor, _| {
                assert_eq!(editor.buffer().rope().to_string(), "z foo");
            });
        }
    }

    #[gpui_kit::test]
    fn navigation_waits_for_the_current_options(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for delayed in [false, true] {
            let (view, cx) = open(cx, "FOO foobar foo", None);
            cx.simulate_keystrokes("cmd-f f o o");
            delay(&view, cx, delayed);
            click(cx, "Match Case");
            click(cx, "Whole Word");
            click(cx, "Next");
            replay(&view, cx, delayed);
            view.read_with(cx, |editor, _| {
                assert_eq!(editor.find_visible().count(), 1);
                assert_eq!(editor.selection(), 11..14);
            });
            delay(&view, cx, delayed);
            click(cx, "Match Case");
            click(cx, "Previous");
            replay(&view, cx, delayed);
            view.read_with(cx, |editor, _| {
                assert_eq!(editor.find_visible().count(), 2);
                assert_eq!(editor.selection(), 0..3);
            });
        }
    }

    #[gpui_kit::test]
    fn replacement_ignores_changed_fields_and_documents(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for change in ["Find", "Replace with", "document"] {
            let (view, cx) = open(cx, "foo foo", None);
            cx.simulate_keystrokes("cmd-r f o o tab x");
            click(cx, "Replace All");
            if change == "document" {
                view.update(cx, |editor, cx| editor.replace(0..3, "bar", cx));
            } else {
                click(cx, change);
                keys(cx, "y");
            }
            cx.run_until_parked();
            view.read_with(cx, |editor, _| {
                let changed = change == "document";
                let wanted = if changed { "bar foo" } else { "foo foo" };
                assert_eq!(editor.buffer().rope().to_string(), wanted);
                assert_eq!(editor.buffer().is_modified(), changed);
            });
        }
    }

    #[gpui_kit::test]
    fn workers_recheck_the_shared_rope_before_split_delivery(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for button in ["Next", "Replace All"] {
            let (view, cx) = open(cx, "foo foo", None);
            let split = view.update(cx, |editor, cx| editor.split(cx));
            cx.simulate_keystrokes("cmd-r f o o tab x");
            click(cx, button);
            // Mutate the shared document without notifying this view yet.
            // Its query generation and selection still look current.
            split.update(cx, |other, _| {
                other.buffer.borrow_mut().edit(0..7, "bar bar");
            });
            cx.run_until_parked();
            view.read_with(cx, |editor, _| {
                assert_eq!(editor.selection(), 0..0);
                assert_eq!(editor.buffer().rope().to_string(), "bar bar");
            });
        }
    }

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
            source: rope.clone(),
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
        let row = Row {
            line: 0,
            columns: 0..4,
            last: true,
        };
        let rows = vec![(0, find_row(&rope, &layout, row, 1))];
        let view = visible_matches(&rope, &matches, rows, 1, &cancel).unwrap();
        assert_eq!(view.matches, [(0, 3..4)]);
    }

    #[test]
    fn find_keeps_the_horizontal_clip_before_a_physical_break() {
        let rope = Rope::from_str("0123456789\r\nnext");
        let metrics = crate::layout::Metrics {
            cell_width: 8.,
            line_height: 20.,
        };
        let layout = Layout::new(metrics, 2, 0., 40.).with_left(3);
        let row = Row {
            line: 0,
            columns: 0..10,
            last: true,
        };
        assert_eq!(find_row(&rope, &layout, row, 4), 3..8);
    }

    #[gpui_kit::test]
    fn find_paints_each_physical_break_once_with_and_without_wrap(cx: &mut TestAppContext) {
        use crate::editor::CARET_WIDTH;
        use gpui_kit::{Bounds, point, px, solid_background};

        cx.update(crate::init);
        for ending in ["\n", "\r\n"] {
            // Keep the separate zero-width EOF match outside the viewport.
            let text = format!("abcd!xy{ending}{}", "z".repeat(4096));
            let lf = 7 + ending.len() - 1;
            for wrap in [false, true] {
                let (view, cx) = open(cx, &text, None);
                if wrap {
                    view.update(cx, |editor, cx| {
                        editor.wrap.test_width = Some(4);
                        editor.set_soft_wrap(true, cx);
                    });
                    cx.run_until_parked();
                }
                cx.simulate_keystrokes("cmd-f");
                for (pattern, hit, column) in [
                    (r"\r?\n", 7..lf + 1, 7),
                    (r"\n", lf..lf + 1, 7),
                    (r"(?m)$", lf..lf, 7),
                    (r"(?mR)$", 7..7, 7),
                    ("!", 4..5, 4),
                ] {
                    view.update(cx, |editor, cx| {
                        let bar = editor.find.as_mut().unwrap();
                        bar.query.text = pattern.into();
                        bar.query.regex = true;
                        editor.restart_find(cx);
                    });
                    cx.run_until_parked();
                    cx.update(|window, cx| {
                        let editor = view.read(cx);
                        let row = usize::from(wrap);
                        let hits = editor.find_visible().cloned().collect::<Vec<_>>();
                        assert_eq!(hits, [(row, hit.clone())], "{pattern} in {ending:?}");
                        let layout = editor.layout();
                        let x = editor.bounds.origin.x + px(layout.column_x(column - row * 4));
                        let y = editor.bounds.origin.y + px(layout.line_y(row));
                        let width = if hit.is_empty() {
                            CARET_WIDTH
                        } else {
                            layout.metrics.cell_width
                        };
                        let snap = |p| window.pixel_snap(p).scale(window.scale_factor());
                        let right = snap(x + px(width));
                        let bottom = snap(y + px(layout.metrics.line_height));
                        let origin = point(snap(x), snap(y));
                        let expected = Bounds::from_corners(origin, point(right, bottom));
                        let color = solid_background(rgb(0xcb9332).opacity(0.55));
                        let rects = window
                            .painted_quads()
                            .into_iter()
                            .filter(|quad| quad.background == color)
                            .map(|quad| quad.bounds)
                            .collect::<Vec<_>>();
                        assert_eq!(rects, [expected], "{pattern} in {ending:?}");
                    });
                }
            }
        }
    }

    fn prepare_row(
        view: &Entity<Editor>,
        cx: &mut VisualTestContext,
        delayed: bool,
        wrap: bool,
        width: usize,
    ) {
        view.update(cx, |editor, cx| {
            assert_eq!(editor.selection(), 0..0);
            if wrap {
                editor.wrap.test_width = Some(width);
                editor.set_soft_wrap(true, cx);
                assert!(!editor.layout_ready());
            } else if delayed {
                editor.delay_next_row(width);
            } else {
                editor.test_row_step = Some(width);
            }
        });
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
            for (delayed, wrap) in [(false, false), (true, false), (true, true)] {
                let (view, cx) = open(cx, text, None);
                prepare_row(&view, cx, delayed, wrap, 10);
                if wrap {
                    let handle = cx.update(|window, _| window.window_handle());
                    for key in keys.split_whitespace() {
                        cx.dispatch_keystroke(handle, Keystroke::parse(key).unwrap());
                    }
                } else {
                    cx.simulate_keystrokes(keys);
                }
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
        use gpui_kit::{Modifiers, MouseDownEvent, PlatformInput, point, px};

        cx.update(crate::init);
        for (delayed, wrap) in [(false, false), (true, false), (true, true)] {
            let (view, cx) = open(cx, "0123456789abcdefghij", None);
            if !delayed {
                prepare_row(&view, cx, delayed, wrap, 10);
                cx.simulate_keystrokes("down cmd-f");
            }
            let position = view.read_with(cx, |editor, _| {
                editor.bounds.origin + point(px(editor.layout().column_x(2)), px(5.))
            });
            cx.simulate_mouse_move(position, None, Modifiers::default());
            if delayed {
                prepare_row(&view, cx, delayed, wrap, 10);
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
        use gpui_kit::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent};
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
            for (delayed, wrap) in [(false, false), (true, false), (true, true)] {
                let (view, cx) = open(cx, text, None);
                cx.simulate_keystrokes("cmd-r x y tab p q");
                let start = view.read_with(cx, |editor, _| {
                    editor.bounds.origin + point(px(editor.layout().column_x(0)), px(5.))
                });
                cx.simulate_mouse_move(start, None, Modifiers::default());
                cx.simulate_click(start, Modifiers::default());
                let position = cx.debug_bounds(field).unwrap().center();
                cx.simulate_mouse_move(position, None, Modifiers::default());
                prepare_row(&view, cx, delayed, wrap, 10);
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

    fn start_row_move(
        view: &Entity<Editor>,
        cx: &mut VisualTestContext,
        delayed: bool,
        wrap: bool,
        select: bool,
    ) {
        use gpui_kit::{Modifiers, point, px};

        cx.simulate_keystrokes("cmd-r f o o");
        let start = view.read_with(cx, |editor, _| {
            assert_eq!(editor.find_visible().count(), 2);
            editor.bounds.origin + point(px(editor.layout().column_x(0)), px(5.))
        });
        cx.simulate_mouse_move(start, None, Modifiers::default());
        cx.simulate_click(start, Modifiers::default());
        prepare_row(view, cx, delayed, wrap, 3);
        keys(cx, if select { "shift-down" } else { "down" });
    }

    #[gpui_kit::test]
    fn row_move_orders_field_input_replacement_save_and_undo(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let path = temp_path("find-row.txt");
        let original = "foo foo";
        for (button, input, next, wanted) in [
            ("Replace All", "x", false, "x x"),
            ("Replace", "x", false, "x foo"),
            ("Replace", "x", true, "foo x"),
            ("Replace All", "", false, " "),
            ("Replace", "", false, " foo"),
        ] {
            for (delayed, wrap) in [(false, false), (true, false), (true, true)] {
                std::fs::write(&path, original).unwrap();
                let (view, cx) = open(cx, original, Some(path.clone()));
                start_row_move(&view, cx, delayed, wrap, button == "Replace");
                // No executor drain between movement, field click, text and button.
                click(cx, "Replace with");
                keys(cx, input);
                if next {
                    click(cx, "Next");
                }
                click(cx, button);
                view.read_with(cx, |editor, cx| {
                    assert!(editor.has_unsaved_changes(cx));
                    assert!(!editor.buffer().is_modified());
                    if delayed {
                        assert!(editor.find.as_ref().unwrap().replacement.is_empty());
                    }
                });
                cx.run_until_parked();
                view.update(cx, |editor, cx| {
                    assert!(!editor.waiting_for_input());
                    assert_eq!(editor.find.as_ref().unwrap().replacement, input);
                    assert_eq!(editor.buffer().rope().to_string(), wanted);
                    assert!(editor.buffer().is_modified());
                    editor.save(cx);
                });
                cx.run_until_parked();
                assert_eq!(std::fs::read_to_string(&path).unwrap(), wanted);
                cx.simulate_keystrokes("escape cmd-z");
                view.read_with(cx, |editor, _| {
                    assert_eq!(editor.buffer().rope().to_string(), original);
                    assert!(!editor.buffer().can_undo());
                });
            }
        }
        std::fs::remove_file(path).unwrap();
    }

    #[gpui_kit::test]
    fn reopening_find_waits_for_replace_all_before_save(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let path = temp_path("find-reopen.txt");
        for (shortcut, replace) in [("cmd-f", false), ("cmd-r", true)] {
            for (delayed, wrap) in [(false, false), (true, false), (true, true)] {
                std::fs::write(&path, "foo foo").unwrap();
                let (view, cx) = open(cx, "foo foo", Some(path.clone()));
                start_row_move(&view, cx, delayed, wrap, false);
                click(cx, "Replace with");
                keys(cx, "x");
                click(cx, "Replace All");
                keys(cx, shortcut);
                keys(cx, "y");
                view.update(cx, Editor::save);
                cx.run_until_parked();
                cx.update(|window, cx| {
                    let editor = view.read(cx);
                    let bar = editor.find.as_ref().unwrap();
                    assert!(bar.focus.is_focused(window));
                    assert!(bar.field == Field::Find);
                    assert_eq!(bar.replace, replace);
                    assert_eq!(bar.query.text, "y");
                    assert_eq!(bar.replacement, "x");
                    assert!(editor.input.is_empty());
                    assert!(editor.input_order.borrow().is_empty());
                    assert!(!editor.has_unsaved_changes(cx));
                    assert_eq!(editor.buffer().rope().to_string(), "x x");
                });
                assert_eq!(std::fs::read_to_string(&path).unwrap(), "x x");
                cx.simulate_keystrokes("escape cmd-z");
                view.read_with(cx, |editor, _| {
                    assert_eq!(editor.buffer().rope().to_string(), "foo foo");
                    assert!(!editor.buffer().can_undo());
                });
            }
        }
        std::fs::remove_file(path).unwrap();
    }

    #[gpui_kit::test]
    fn later_field_input_cancels_the_queued_replacement(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for (delayed, wrap) in [(false, false), (true, false), (true, true)] {
            let (view, cx) = open(cx, "foo foo", None);
            start_row_move(&view, cx, delayed, wrap, false);
            click(cx, "Replace with");
            keys(cx, "x");
            click(cx, "Replace All");
            keys(cx, "y");
            cx.run_until_parked();
            view.read_with(cx, |editor, cx| {
                assert_eq!(editor.find.as_ref().unwrap().replacement, "xy");
                assert_eq!(editor.buffer().rope().to_string(), "foo foo");
                assert!(!editor.has_unsaved_changes(cx));
                assert!(!editor.waiting_for_input());
            });
        }
    }

    #[gpui_kit::test]
    fn split_typing_and_save_wait_for_the_find_worker(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let path = temp_path("find-split.txt");
        for (delayed, wrap) in [(false, false), (true, false), (true, true)] {
            std::fs::write(&path, "foo foo").unwrap();
            let (view, cx) = open(cx, "foo foo", Some(path.clone()));
            let split = view.update(cx, Editor::split);
            split.update(cx, |editor, cx| editor.select_to(7, false, cx));
            start_row_move(&view, cx, delayed, wrap, true);
            click(cx, "Replace with");
            keys(cx, "x");
            click(cx, "Replace");
            split.update(cx, |editor, cx| editor.type_text("z", cx));
            view.update(cx, Editor::save);
            cx.run_until_parked();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "x fooz");
            view.read_with(cx, |editor, cx| {
                assert!(!editor.has_unsaved_changes(cx));
                assert!(!editor.waiting_for_input());
                assert!(!editor.is_saving());
            });
        }
        std::fs::remove_file(path).unwrap();
    }

    #[gpui_kit::test]
    fn reopened_find_keeps_its_own_keys_without_stealing_split_focus(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for wrap in [false, true] {
            let (view, cx) = open(cx, "foo foo", None);
            let split = view.update(cx, Editor::split);
            prepare_row(&view, cx, true, wrap, 3);
            keys(cx, "shift-down cmd-r tab x escape cmd-f y");
            cx.update(|window, cx| {
                let focus = split.read(cx).focus_handle().clone();
                window.focus(&focus, cx);
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                assert!(split.read(cx).focus_handle().is_focused(window));
                let editor = view.read(cx);
                let bar = editor.find.as_ref().unwrap();
                assert_eq!(bar.query.text, "y");
                assert!(bar.replacement.is_empty());
                assert_eq!(editor.selection(), 0..3);
                assert!(!editor.buffer().is_modified());
            });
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
