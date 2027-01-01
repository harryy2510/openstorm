//! Inspect the visible text children in one diff frame.

use std::cell::RefCell;

use gpui_kit::{
    App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId, Pixels,
    SharedString, TextLayout, VisualTestContext, Window, px,
};

thread_local! {
    static FRAME: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
}

pub(crate) fn frame(cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|window, cx| {
        FRAME.set(Some(Vec::new()));
        window.refresh();
        window.draw(cx).clear(cx);
        FRAME.take().unwrap()
    })
}

pub(crate) struct Text<const LABEL: bool>(pub(crate) SharedString);

impl<const LABEL: bool> Element for Text<LABEL> {
    type RequestLayoutState = TextLayout;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        iid: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, TextLayout) {
        self.0.request_layout(id, iid, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        iid: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut TextLayout,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0.prepaint(id, iid, bounds, layout, window, cx);
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        iid: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut TextLayout,
        state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0.paint(id, iid, bounds, layout, state, window, cx);
        FRAME.with_borrow_mut(|frame| {
            if let Some(frame) = frame {
                let visible = bounds.intersect(&window.content_mask().bounds).size;
                if LABEL {
                    assert_eq!(visible, bounds.size, "clipped label {}", layout.text());
                    assert_eq!(layout.wrapped_text(), layout.text());
                }
                if visible.width > px(0.) && visible.height > px(0.) {
                    frame.push(layout.text());
                }
            }
        });
    }
}
