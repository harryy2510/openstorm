//! Observe only the text that GPUI laid out and painted in the Problems header.

use std::{cell::Cell, rc::Rc};

use gpui_kit::{
    App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId, Pixels,
    SharedString, TextLayout, Window, px,
};

#[derive(Clone, Default)]
pub(super) struct Probe(Rc<Cell<bool>>);

impl Probe {
    pub(super) fn painted(&self) -> bool {
        self.0.get()
    }
}

pub(super) fn missing_error() -> String {
    let error = std::io::Error::from(rustix::io::Errno::NOENT);
    let advice = "Check .oxlintrc.json and the tsgolint installation.";
    format!("Oxlint: Cannot locate tsgolint: {error}. {advice}")
}

pub(super) struct StatusText {
    pub text: SharedString,
    pub probe: Option<Probe>,
}

impl Element for StatusText {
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
        if let Some(probe) = &self.probe {
            let visible = bounds.intersect(&window.content_mask().bounds).size;
            let shown = visible.width > px(0.) && visible.height > px(0.);
            probe.0.set(shown && layout.text() == missing_error());
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{TestAppContext, UniformListScrollHandle};

    use super::*;
    use crate::problems::ProblemsPanel;

    #[gpui_kit::test]
    fn missing_helper_requires_a_fresh_visible_status(cx: &mut TestAppContext) {
        let first = Probe::default();
        let (panel, cx) = cx.add_window_view(|_, _| ProblemsPanel {
            rows: Vec::new(),
            status: missing_error(),
            status_probe: Some(first.clone()),
            scroll: UniformListScrollHandle::new(),
        });
        assert!(first.painted());

        let next = Probe::default();
        panel.update(cx, |panel, cx| {
            panel.status_probe = Some(next.clone());
            panel.status.clear();
            cx.notify();
        });
        assert!(!next.painted());
        cx.run_until_parked();
        assert!(!next.painted());
        panel.update(cx, |panel, cx| {
            panel.status = "Problems".into();
            cx.notify();
        });
        cx.run_until_parked();
        assert!(!next.painted());
        panel.update(cx, |panel, cx| {
            panel.status = missing_error();
            cx.notify();
        });
        cx.run_until_parked();
        assert!(next.painted());
    }
}
