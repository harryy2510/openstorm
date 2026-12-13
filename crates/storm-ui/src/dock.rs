use std::collections::HashMap;

use gpui_kit::{
    AnyView, Context, DispatchPhase, Div, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Render, Styled as _, Window,
    canvas, div, px,
};

use crate::theme::Theme;

/// The name of a tool window, such as "project" or "terminal".
pub type PanelId = &'static str;

/// Where a tool window docks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Slot {
    Left,
    Bottom,
}

impl Slot {
    /// Smallest and largest size in pixels: width for `Left`, height for
    /// `Bottom`.
    pub fn limits(self) -> (f32, f32) {
        match self {
            Slot::Left => (120., 800.),
            Slot::Bottom => (80., 600.),
        }
    }

    pub fn default_size(self) -> f32 {
        match self {
            Slot::Left => 240.,
            Slot::Bottom => 200.,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct SlotState {
    panel: Option<PanelId>,
    /// Kept while the slot is closed, so it opens at the size it had.
    size: f32,
}

/// Which panel each slot shows and how big it is. Plain state, so it tests
/// without a window.
#[derive(Clone, Debug)]
pub struct DockState {
    left: SlotState,
    bottom: SlotState,
}

impl Default for DockState {
    fn default() -> Self {
        Self::new()
    }
}

impl DockState {
    pub fn new() -> Self {
        let slot = |slot: Slot| SlotState {
            panel: None,
            size: slot.default_size(),
        };
        Self {
            left: slot(Slot::Left),
            bottom: slot(Slot::Bottom),
        }
    }

    fn slot(&self, slot: Slot) -> &SlotState {
        match slot {
            Slot::Left => &self.left,
            Slot::Bottom => &self.bottom,
        }
    }

    fn slot_mut(&mut self, slot: Slot) -> &mut SlotState {
        match slot {
            Slot::Left => &mut self.left,
            Slot::Bottom => &mut self.bottom,
        }
    }

    /// The panel the slot shows, if it is open.
    pub fn panel(&self, slot: Slot) -> Option<PanelId> {
        self.slot(slot).panel
    }

    pub fn is_open(&self, slot: Slot) -> bool {
        self.panel(slot).is_some()
    }

    /// The size of the slot in pixels, also while it is closed.
    pub fn size(&self, slot: Slot) -> f32 {
        self.slot(slot).size
    }

    /// Shows `panel` in `slot`, replacing the one there. The size stays.
    pub fn open(&mut self, slot: Slot, panel: PanelId) {
        self.slot_mut(slot).panel = Some(panel);
    }

    /// Hides the slot and keeps its size.
    pub fn close(&mut self, slot: Slot) {
        self.slot_mut(slot).panel = None;
    }

    /// Sets the size, clamped to the limits of the slot. A size that is not
    /// a number is ignored. Returns the size that was stored.
    pub fn resize(&mut self, slot: Slot, size: f32) -> f32 {
        let state = self.slot_mut(slot);
        if size.is_finite() {
            let (min, max) = slot.limits();
            state.size = size.clamp(min, max);
        }
        state.size
    }
}

/// A resize in progress: where the pointer went down and the size then.
#[derive(Clone, Copy, Debug)]
struct Drag {
    slot: Slot,
    start: f32,
    start_size: f32,
}

/// The window body: a left tool window, a bottom tool window and the content
/// between them. Dragging the grip next to a tool window resizes it.
pub struct Dock {
    theme: Theme,
    state: DockState,
    panels: HashMap<PanelId, AnyView>,
    content: Option<AnyView>,
    drag: Option<Drag>,
}

impl Dock {
    const GRIP: f32 = 4.;

    pub fn new(theme: Theme) -> Self {
        Self {
            theme,
            state: DockState::new(),
            panels: HashMap::new(),
            content: None,
            drag: None,
        }
    }

    pub fn state(&self) -> &DockState {
        &self.state
    }

    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        if theme != self.theme {
            self.theme = theme;
            cx.notify();
        }
    }

    /// Registers the view a panel shows when its slot is open.
    pub fn add_panel(&mut self, id: PanelId, view: impl Into<AnyView>) {
        self.panels.insert(id, view.into());
    }

    /// The view between the tool windows, normally the editor area.
    pub fn set_content(&mut self, view: impl Into<AnyView>, cx: &mut Context<Self>) {
        self.content = Some(view.into());
        cx.notify();
    }

    /// Opens `panel` in `slot`. A panel that was never added shows nothing.
    pub fn open(&mut self, slot: Slot, panel: PanelId, cx: &mut Context<Self>) {
        self.state.open(slot, panel);
        cx.notify();
    }

    pub fn close(&mut self, slot: Slot, cx: &mut Context<Self>) {
        self.state.close(slot);
        self.drag = None;
        cx.notify();
    }

    pub fn resize(&mut self, slot: Slot, size: f32, cx: &mut Context<Self>) {
        self.state.resize(slot, size);
        cx.notify();
    }

    fn begin_drag(&mut self, slot: Slot, pointer: f32) {
        self.drag = Some(Drag {
            slot,
            start: pointer,
            start_size: self.state.size(slot),
        });
    }

    /// Moves the grip with the pointer: right grows the left panel, up grows
    /// the bottom one.
    fn drag_to(&mut self, pointer_x: f32, pointer_y: f32, cx: &mut Context<Self>) {
        let Some(drag) = self.drag else { return };
        let size = match drag.slot {
            Slot::Left => drag.start_size + (pointer_x - drag.start),
            Slot::Bottom => drag.start_size - (pointer_y - drag.start),
        };
        self.resize(drag.slot, size, cx);
    }

    fn grip(&self, slot: Slot, cx: &mut Context<Self>) -> Div {
        let grip = div().flex_none().bg(self.theme.colors().divider);
        let grip = match slot {
            Slot::Left => grip.w(px(Self::GRIP)).h_full().cursor_col_resize(),
            Slot::Bottom => grip.h(px(Self::GRIP)).w_full().cursor_row_resize(),
        };
        grip.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                let pointer = match slot {
                    Slot::Left => f32::from(event.position.x),
                    Slot::Bottom => f32::from(event.position.y),
                };
                this.begin_drag(slot, pointer);
                // Render again so the window-wide pointer tracker is added.
                cx.notify();
            }),
        )
    }

    /// The open panel of `slot` with its grip, or nothing.
    fn render_slot(&self, slot: Slot, cx: &mut Context<Self>) -> Option<Div> {
        let view = self.panels.get(self.state.panel(slot)?)?.clone();
        let size = px(self.state.size(slot));
        let colors = self.theme.colors();
        let body = div().flex_1().overflow_hidden().child(view);
        let panel = div().flex_none().flex().bg(colors.surface);
        Some(match slot {
            Slot::Left => panel
                .w(size)
                .h_full()
                .flex_row()
                .child(body.h_full())
                .child(self.grip(slot, cx)),
            Slot::Bottom => panel
                .h(size)
                .w_full()
                .flex_col()
                .child(self.grip(slot, cx))
                .child(body.w_full()),
        })
    }
}

impl Dock {
    /// Builds the dock around content supplied by the owning window for this frame.
    pub fn render_with(&mut self, content: impl IntoElement, cx: &mut Context<Self>) -> Div {
        let colors = self.theme.colors();
        let left = self.render_slot(Slot::Left, cx);
        let bottom = self.render_slot(Slot::Bottom, cx);
        // While a grip is held, follow the pointer anywhere in the window,
        // not only over the dock: element listeners stop at their hitbox.
        let tracker = self.drag.is_some().then(|| {
            let dock = cx.entity();
            canvas(
                |_, _, _| (),
                move |_, (), window, _| {
                    let on_move = dock.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble {
                            on_move.update(cx, |this, cx| {
                                this.drag_to(
                                    f32::from(event.position.x),
                                    f32::from(event.position.y),
                                    cx,
                                );
                            });
                        }
                    });
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                            dock.update(cx, |this, cx| {
                                this.drag = None;
                                cx.notify();
                            });
                        }
                    });
                },
            )
            .absolute()
            .size_full()
        });
        div()
            .relative()
            .size_full()
            .flex()
            .flex_row()
            .bg(colors.background)
            .text_color(colors.foreground)
            .children(tracker)
            .children(left)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .h_full()
                    .child(div().min_h_0().flex_1().w_full().child(content))
                    .children(bottom),
            )
    }
}

impl Render for Dock {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_with(div().size_full().children(self.content.clone()), cx)
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{AppContext, Modifiers, TestAppContext, point};

    use super::*;

    #[test]
    fn a_new_dock_is_closed_with_default_sizes() {
        let state = DockState::new();

        assert!(!state.is_open(Slot::Left));
        assert!(!state.is_open(Slot::Bottom));
        assert_eq!(state.size(Slot::Left), Slot::Left.default_size());
        assert_eq!(state.size(Slot::Bottom), Slot::Bottom.default_size());
    }

    #[test]
    fn opening_and_closing_a_slot_changes_only_that_slot() {
        let mut state = DockState::new();

        state.open(Slot::Left, "project");
        assert_eq!(state.panel(Slot::Left), Some("project"));
        assert_eq!(state.panel(Slot::Bottom), None);

        state.open(Slot::Left, "git");
        assert_eq!(
            state.panel(Slot::Left),
            Some("git"),
            "a new panel replaces it"
        );

        state.close(Slot::Left);
        assert!(!state.is_open(Slot::Left));
    }

    #[test]
    fn resize_stays_within_the_limits() {
        let mut state = DockState::new();
        let (min, max) = Slot::Left.limits();

        assert_eq!(state.resize(Slot::Left, 10_000.), max);
        assert_eq!(state.resize(Slot::Left, -5.), min);
        assert_eq!(state.resize(Slot::Left, 300.), 300.);
        let (min, max) = Slot::Bottom.limits();
        assert_eq!(state.resize(Slot::Bottom, 0.), min);
        assert_eq!(state.resize(Slot::Bottom, 9_000.), max);
    }

    #[test]
    fn a_size_that_is_not_a_number_is_ignored() {
        let mut state = DockState::new();
        state.resize(Slot::Left, 300.);

        assert_eq!(state.resize(Slot::Left, f32::NAN), 300.);
        assert_eq!(state.resize(Slot::Left, f32::INFINITY), 300.);
    }

    #[test]
    fn a_closed_slot_reopens_at_the_size_it_had() {
        let mut state = DockState::new();
        state.open(Slot::Bottom, "terminal");
        state.resize(Slot::Bottom, 320.);

        state.close(Slot::Bottom);
        state.open(Slot::Bottom, "terminal");

        assert_eq!(state.size(Slot::Bottom), 320.);
    }

    struct Stub;

    impl Render for Stub {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child("panel")
        }
    }

    fn open_dock(
        cx: &mut TestAppContext,
    ) -> (gpui_kit::Entity<Dock>, &mut gpui_kit::VisualTestContext) {
        cx.add_window_view(|_, cx| {
            let mut dock = Dock::new(Theme::Dark);
            dock.add_panel("project", cx.new(|_| Stub));
            dock.add_panel("terminal", cx.new(|_| Stub));
            dock
        })
    }

    #[gpui_kit::test]
    async fn the_dock_opens_and_closes_a_panel(cx: &mut TestAppContext) {
        let (dock, cx) = open_dock(cx);

        dock.update(cx, |dock, cx| dock.open(Slot::Left, "project", cx));
        cx.run_until_parked();
        assert_eq!(
            dock.read_with(cx, |dock, _| dock.state().panel(Slot::Left)),
            Some("project")
        );

        dock.update(cx, |dock, cx| dock.close(Slot::Left, cx));
        cx.run_until_parked();
        assert!(!dock.read_with(cx, |dock, _| dock.state().is_open(Slot::Left)));
    }

    #[gpui_kit::test]
    async fn dragging_the_grip_resizes_within_the_limits(cx: &mut TestAppContext) {
        let (dock, cx) = open_dock(cx);
        dock.update(cx, |dock, cx| dock.open(Slot::Left, "project", cx));
        cx.run_until_parked();
        let width = |cx: &mut gpui_kit::VisualTestContext| {
            dock.read_with(cx, |dock, _| dock.state().size(Slot::Left))
        };
        // The grip is the last 4 pixels of the 240 pixel panel.
        let grip = point(px(238.), px(100.));

        cx.simulate_mouse_down(grip, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            point(px(338.), px(100.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        assert_eq!(width(cx), 340.);

        cx.simulate_mouse_move(
            point(px(5_000.), px(100.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        assert_eq!(width(cx), Slot::Left.limits().1);

        cx.simulate_mouse_up(
            point(px(5_000.), px(100.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(
            point(px(300.), px(100.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        assert_eq!(
            width(cx),
            Slot::Left.limits().1,
            "the drag ended on mouse up"
        );
    }

    #[gpui_kit::test]
    async fn two_slots_open_together_and_keep_their_own_sizes(cx: &mut TestAppContext) {
        let (dock, cx) = open_dock(cx);

        dock.update(cx, |dock, cx| {
            dock.open(Slot::Left, "project", cx);
            dock.open(Slot::Bottom, "terminal", cx);
            dock.resize(Slot::Bottom, 300., cx);
        });
        cx.run_until_parked();

        let (left, bottom) = dock.read_with(cx, |dock, _| {
            (
                dock.state().size(Slot::Left),
                dock.state().size(Slot::Bottom),
            )
        });
        assert_eq!(left, Slot::Left.default_size());
        assert_eq!(bottom, 300.);
    }
}
