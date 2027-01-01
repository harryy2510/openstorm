//! Test-only observation of the watch text child in a single mounted frame.

use std::{cell::RefCell, rc::Rc};

use gpui_kit::{
    App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId, Pixels,
    SharedString, TextLayout, Window, px,
};

type Rows = Vec<(usize, String)>;

#[derive(Clone, Default)]
pub(super) struct Probe(Rc<RefCell<Rows>>);

impl Probe {
    pub(super) fn take(&self) -> Rows {
        self.0.take()
    }

    pub(super) fn child(&self, index: usize, text: String) -> WatchText {
        WatchText {
            probe: self.clone(),
            index,
            text: text.into(),
        }
    }
}

pub(super) struct WatchText {
    probe: Probe,
    index: usize,
    text: SharedString,
}

impl Element for WatchText {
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
        self.text.request_layout(id, iid, window, cx)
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
        self.text.prepaint(id, iid, bounds, layout, window, cx);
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
        self.text.paint(id, iid, bounds, layout, state, window, cx);
        let visible = bounds.intersect(&window.content_mask().bounds).size;
        if visible.width > px(0.) && visible.height > px(0.) {
            self.probe.0.borrow_mut().push((self.index, layout.text()));
        }
    }
}
