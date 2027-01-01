//! Test-only observation of the terminal status in a single mounted frame.

use std::{cell::RefCell, rc::Rc};

use gpui_kit::{
    App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId, Pixels,
    SharedString, TextLayout, Window, px,
};

#[derive(Clone, Default)]
pub(super) struct Probe(Rc<RefCell<Option<String>>>);

impl Probe {
    pub(super) fn take(&self) -> Option<String> {
        self.0.take()
    }

    pub(super) fn child(&self, text: SharedString) -> Notice {
        Notice {
            probe: self.clone(),
            text,
        }
    }
}

pub(super) struct Notice {
    probe: Probe,
    text: SharedString,
}

impl Element for Notice {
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
            self.probe.0.replace(Some(layout.text()));
        }
    }
}
