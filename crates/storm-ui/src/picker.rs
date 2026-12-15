use std::ops::Range;

use gpui_kit::{
    App, Context, Div, EventEmitter, FocusHandle, FontWeight, InteractiveElement as _, IntoElement,
    KeyBinding, KeyDownEvent, MouseButton, MouseDownEvent, ParentElement as _, Render,
    ScrollStrategy, SharedString, Styled as _, UniformListScrollHandle, Window, actions, div, px,
    uniform_list,
};

use crate::theme::Theme;

actions!(
    picker,
    [
        /// Moves the selection down one row, wrapping after the last.
        SelectNext,
        /// Moves the selection up one row, wrapping before the first.
        SelectPrevious,
        /// Chooses the selected row.
        Confirm,
        /// Closes the picker without a choice.
        Cancel,
        /// Deletes the last character of the query.
        DeleteBackward
    ]
);

const KEY_CONTEXT: &str = "Picker";
const ROW_HEIGHT: f32 = 24.;
/// How many rows the popup shows before it scrolls.
const VISIBLE_ROWS: usize = 12;
const WIDTH: f32 = 560.;
/// A label is clipped to this many bytes before it is split into spans, so a
/// huge label costs the same as a short one.
const MAX_LABEL_BYTES: usize = 1024;

pub(crate) fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("down", SelectNext, Some(KEY_CONTEXT)),
        KeyBinding::new("up", SelectPrevious, Some(KEY_CONTEXT)),
        KeyBinding::new("enter", Confirm, Some(KEY_CONTEXT)),
        KeyBinding::new("escape", Cancel, Some(KEY_CONTEXT)),
        KeyBinding::new("backspace", DeleteBackward, Some(KEY_CONTEXT)),
    ]
}

/// One row: the label and the byte ranges of it that matched the query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickerItem {
    pub label: SharedString,
    pub matches: Vec<Range<usize>>,
}

impl PickerItem {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            matches: Vec::new(),
        }
    }
}

/// What the picker tells its owner. The owner answers `QueryChanged` with
/// `set_items`, computed off the main thread when the list is large.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PickerEvent {
    QueryChanged(String),
    /// The selected row, or zero for a submitted input-only prompt.
    Confirmed(usize),
    Dismissed,
}

/// Splits `label` into runs, each flagged as matched or not. Ranges are
/// clamped to the label, snapped to char boundaries, sorted and merged, so
/// any input gives runs that slice the label safely.
pub fn highlight_segments(label: &str, matches: &[Range<usize>]) -> Vec<(Range<usize>, bool)> {
    let mut ranges: Vec<Range<usize>> = matches
        .iter()
        .filter_map(|range| {
            let mut start = range.start.min(label.len());
            let mut end = range.end.min(label.len());
            while !label.is_char_boundary(start) {
                start += 1;
            }
            while !label.is_char_boundary(end) {
                end -= 1;
            }
            (start < end).then_some(start..end)
        })
        .collect();
    ranges.sort_by_key(|range| range.start);
    let mut segments = Vec::new();
    let mut pos = 0;
    for range in ranges {
        let start = range.start.max(pos);
        if start >= range.end {
            continue;
        }
        if start > pos {
            segments.push((pos..start, false));
        }
        segments.push((start..range.end, true));
        pos = range.end;
    }
    if pos < label.len() {
        segments.push((pos..label.len(), false));
    }
    segments
}

/// A popup with a query line and a list. It filters nothing itself: it holds
/// the query and the rows it was given, and reports keys as events.
pub struct Picker {
    theme: Theme,
    placeholder: SharedString,
    show_results: bool,
    query: String,
    items: Vec<PickerItem>,
    selected: usize,
    scroll: UniformListScrollHandle,
    focus_handle: FocusHandle,
    /// How many row elements `render_rows` has built (tests only).
    #[cfg(test)]
    rows_built: usize,
}

impl EventEmitter<PickerEvent> for Picker {}

impl Picker {
    pub fn new(theme: Theme, cx: &mut Context<Self>) -> Self {
        Self {
            theme,
            placeholder: "Type to search".into(),
            show_results: true,
            query: String::new(),
            items: Vec::new(),
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            #[cfg(test)]
            rows_built: 0,
        }
    }

    pub fn with_placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    pub fn input_only(mut self) -> Self {
        self.show_results = false;
        self
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn item_count(&self) -> usize {
        self.items.len()
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus_handle, cx);
    }

    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        if theme != self.theme {
            self.theme = theme;
            cx.notify();
        }
    }

    /// Replaces the rows and selects the first one.
    pub fn set_items(&mut self, items: Vec<PickerItem>, cx: &mut Context<Self>) {
        self.items = items;
        self.selected = 0;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    /// Adds streamed rows without moving the current selection or scroll position.
    pub fn append_items(&mut self, items: Vec<PickerItem>, cx: &mut Context<Self>) {
        self.items.extend(items);
        cx.notify();
    }

    fn move_selection(&mut self, forward: bool, cx: &mut Context<Self>) {
        let count = self.items.len();
        if count == 0 {
            return;
        }
        self.selected = if forward {
            (self.selected + 1) % count
        } else {
            (self.selected + count - 1) % count
        };
        self.scroll
            .scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(true, cx);
    }

    fn select_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(false, cx);
    }

    fn confirm_selected(&mut self, cx: &mut Context<Self>) {
        if !self.show_results {
            if !self.query.trim().is_empty() {
                cx.emit(PickerEvent::Confirmed(0));
            }
        } else if self.selected < self.items.len() {
            cx.emit(PickerEvent::Confirmed(self.selected));
        }
    }

    fn confirm(&mut self, _: &Confirm, _: &mut Window, cx: &mut Context<Self>) {
        self.confirm_selected(cx);
    }

    fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(PickerEvent::Dismissed);
    }

    fn delete_backward(&mut self, _: &DeleteBackward, _: &mut Window, cx: &mut Context<Self>) {
        if self.query.pop().is_some() {
            cx.emit(PickerEvent::QueryChanged(self.query.clone()));
            cx.notify();
        }
    }

    /// Typed text goes to the query. Shortcuts with Ctrl or Cmd do not.
    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        if modifiers.control || modifiers.platform {
            return;
        }
        let Some(text) = event.keystroke.key_char.as_deref() else {
            return;
        };
        if text.is_empty() || text.chars().any(char::is_control) {
            return;
        }
        self.query.push_str(text);
        cx.emit(PickerEvent::QueryChanged(self.query.clone()));
        cx.notify();
        cx.stop_propagation();
    }

    /// The row elements for `range`, clamped to the rows there are. GPUI asks
    /// for the visible range only, so a frame does not grow with the items.
    fn render_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<Div> {
        let end = range.end.min(self.items.len());
        let start = range.start.min(end);
        #[cfg(test)]
        {
            self.rows_built += end - start;
        }
        let colors = self.theme.colors();
        (start..end)
            .map(|index| {
                let item = &self.items[index];
                let label: &str = &item.label;
                let mut clip = label.len().min(MAX_LABEL_BYTES);
                while !label.is_char_boundary(clip) {
                    clip -= 1;
                }
                let label = &label[..clip];
                let spans: Vec<Div> = highlight_segments(label, &item.matches)
                    .into_iter()
                    .map(|(range, matched)| {
                        let span = div().child(SharedString::from(label[range].to_string()));
                        if matched {
                            span.text_color(colors.match_highlight)
                                .font_weight(FontWeight::BOLD)
                        } else {
                            span
                        }
                    })
                    .collect();
                let background = if index == self.selected {
                    colors.selection
                } else {
                    colors.surface
                };
                div()
                    .h(px(ROW_HEIGHT))
                    .px(px(10.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .overflow_hidden()
                    .bg(background)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                            this.selected = index;
                            this.confirm_selected(cx);
                        }),
                    )
                    .children(spans)
            })
            .collect()
    }
}

impl Render for Picker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = self.theme.colors();
        let input_border = if self.focus_handle.is_focused(window) {
            colors.match_highlight
        } else {
            colors.border
        };
        let query = if self.query.is_empty() {
            div()
                .text_color(colors.muted)
                .child(self.placeholder.clone())
        } else {
            div().child(SharedString::from(self.query.clone()))
        };
        let list = uniform_list(
            "picker-list",
            self.items.len(),
            cx.processor(|this, range, _, cx| this.render_rows(range, cx)),
        )
        .track_scroll(&self.scroll)
        .w_full()
        .h(px(ROW_HEIGHT * VISIBLE_ROWS as f32));
        div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::delete_backward))
            .on_key_down(cx.listener(Self::key_down))
            .w(px(WIDTH))
            .flex()
            .flex_col()
            .bg(colors.surface)
            .text_color(colors.foreground)
            .border_1()
            .border_color(colors.border)
            .child(
                div()
                    .h(px(ROW_HEIGHT + 8.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_color(input_border)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|picker, _, window, cx| picker.focus(window, cx)),
                    )
                    .child(query),
            )
            .children(self.show_results.then_some(list))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui_kit::TestAppContext;

    use super::*;

    fn items(labels: &[&str]) -> Vec<PickerItem> {
        labels.iter().map(|label| PickerItem::new(*label)).collect()
    }

    /// A picker in a window, focused, with its events collected.
    fn open_picker(
        cx: &mut TestAppContext,
    ) -> (
        gpui_kit::Entity<Picker>,
        &mut gpui_kit::VisualTestContext,
        Rc<RefCell<Vec<PickerEvent>>>,
    ) {
        cx.update(crate::init);
        let (picker, cx) = cx.add_window_view(|window, cx| {
            let picker = Picker::new(Theme::Dark, cx);
            picker.focus(window, cx);
            picker
        });
        let events = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&events);
        picker.update(cx, |_, cx| {
            cx.subscribe_self(move |_, event: &PickerEvent, _| {
                sink.borrow_mut().push(event.clone())
            })
            .detach();
        });
        (picker, cx, events)
    }

    #[gpui_kit::test]
    async fn arrow_keys_move_the_selection_and_wrap(cx: &mut TestAppContext) {
        let (picker, cx, _) = open_picker(cx);
        picker.update(cx, |picker, cx| {
            picker.set_items(items(&["a", "b", "c"]), cx)
        });
        let selected =
            |cx: &mut gpui_kit::VisualTestContext| picker.read_with(cx, |p, _| p.selected());
        assert_eq!(selected(cx), 0);

        cx.simulate_keystrokes("down down");
        assert_eq!(selected(cx), 2);
        cx.simulate_keystrokes("down");
        assert_eq!(selected(cx), 0, "down wraps to the first row");
        cx.simulate_keystrokes("up");
        assert_eq!(selected(cx), 2, "up wraps to the last row");
    }

    #[gpui_kit::test]
    async fn enter_reports_the_selected_row(cx: &mut TestAppContext) {
        let (picker, cx, events) = open_picker(cx);
        picker.update(cx, |picker, cx| {
            picker.set_items(items(&["a", "b", "c"]), cx)
        });

        cx.simulate_keystrokes("down enter");

        assert_eq!(*events.borrow(), [PickerEvent::Confirmed(1)]);
    }

    #[gpui_kit::test]
    async fn input_only_confirms_nonblank_text_without_a_result_row(cx: &mut TestAppContext) {
        let (picker, cx, events) = open_picker(cx);
        picker.update(cx, |picker, _| picker.show_results = false);
        cx.simulate_keystrokes("enter");
        assert!(events.borrow().is_empty());
        cx.simulate_input(" ");
        events.borrow_mut().clear();
        cx.simulate_keystrokes("enter");
        assert!(events.borrow().is_empty());
        cx.simulate_input("answer + 1");
        events.borrow_mut().clear();
        cx.simulate_keystrokes("enter");
        assert_eq!(*events.borrow(), [PickerEvent::Confirmed(0)]);
        assert_eq!(
            picker.read_with(cx, |p, _| p.query().trim().to_owned()),
            "answer + 1"
        );
    }

    #[gpui_kit::test]
    async fn enter_on_an_empty_list_reports_nothing(cx: &mut TestAppContext) {
        let (_picker, cx, events) = open_picker(cx);

        cx.simulate_keystrokes("enter down up");

        assert!(events.borrow().is_empty());
    }

    #[gpui_kit::test]
    async fn input_only_confirms_nonempty_text_without_a_result_row(cx: &mut TestAppContext) {
        let (picker, cx, events) = open_picker(cx);
        picker.update(cx, |picker, _| picker.show_results = false);
        cx.simulate_keystrokes("enter");
        assert!(events.borrow().is_empty());
        cx.simulate_keystrokes("t enter");
        let events = events.borrow();
        assert_eq!(events[0], PickerEvent::QueryChanged("t".into()));
        assert_eq!(events[1], PickerEvent::Confirmed(0));
    }

    #[gpui_kit::test]
    async fn escape_dismisses(cx: &mut TestAppContext) {
        let (_picker, cx, events) = open_picker(cx);

        cx.simulate_keystrokes("escape");

        assert_eq!(*events.borrow(), [PickerEvent::Dismissed]);
    }

    #[gpui_kit::test]
    async fn typing_and_backspace_edit_the_query(cx: &mut TestAppContext) {
        let (picker, cx, events) = open_picker(cx);

        cx.simulate_keystrokes("a b backspace");

        assert_eq!(picker.read_with(cx, |p, _| p.query().to_string()), "a");
        assert_eq!(
            *events.borrow(),
            [
                PickerEvent::QueryChanged("a".into()),
                PickerEvent::QueryChanged("ab".into()),
                PickerEvent::QueryChanged("a".into()),
            ]
        );
    }

    #[gpui_kit::test]
    async fn new_items_reset_the_selection(cx: &mut TestAppContext) {
        let (picker, cx, _) = open_picker(cx);
        picker.update(cx, |picker, cx| {
            picker.set_items(items(&["a", "b", "c"]), cx)
        });
        cx.simulate_keystrokes("down down");

        picker.update(cx, |picker, cx| picker.set_items(items(&["x", "y"]), cx));

        assert_eq!(picker.read_with(cx, |p, _| p.selected()), 0);
    }

    #[gpui_kit::test]
    async fn a_50000_item_list_builds_only_the_visible_rows(cx: &mut TestAppContext) {
        let (picker, cx, _) = open_picker(cx);
        let many: Vec<PickerItem> = (0..50_000)
            .map(|n| PickerItem::new(format!("src/file{n:05}.ts")))
            .collect();
        picker.update(cx, |picker, cx| {
            picker.rows_built = 0;
            picker.set_items(many, cx);
        });
        cx.run_until_parked();

        let (count, built) = picker.read_with(cx, |p, _| (p.item_count(), p.rows_built));
        assert_eq!(count, 50_000);
        assert!(
            (1..=VISIBLE_ROWS * 3).contains(&built),
            "built {built} rows for 50,000 items"
        );

        // Walking to the last row scrolls, and still builds a window of rows.
        picker.update(cx, |picker, _| picker.rows_built = 0);
        cx.simulate_keystrokes("up");
        let (selected, built) = picker.read_with(cx, |p, _| (p.selected(), p.rows_built));
        assert_eq!(selected, 49_999);
        assert!(
            (1..=VISIBLE_ROWS * 3).contains(&built),
            "built {built} rows at the bottom"
        );
    }

    #[test]
    fn segments_split_the_label_at_the_matches() {
        let segments = highlight_segments("editor/component.ts", &[0..2, 7..11]);

        assert_eq!(
            segments,
            [(0..2, true), (2..7, false), (7..11, true), (11..19, false)]
        );
    }

    #[test]
    fn segments_cover_the_whole_label_without_matches() {
        assert_eq!(highlight_segments("abc", &[]), [(0..3, false)]);
        let out_of_bounds = std::iter::once(0..3).collect::<Vec<_>>();
        assert!(highlight_segments("", &out_of_bounds).is_empty());
    }

    #[test]
    fn segments_survive_bad_ranges() {
        // Out of order, overlapping, past the end, empty and inside a char.
        let label = "a\u{e9}b";
        let segments = highlight_segments(label, &[3..9, 0..1, 0..2, 2..2, 2..3]);

        let mut pos = 0;
        for (range, _) in &segments {
            assert_eq!(range.start, pos);
            assert!(label.is_char_boundary(range.start) && label.is_char_boundary(range.end));
            pos = range.end;
        }
        assert_eq!(pos, label.len());
        assert!(segments[0].1, "the first byte matched");
    }
}
