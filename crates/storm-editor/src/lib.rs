//! The code editor view: paints a buffer in JetBrains Mono with a caret,
//! a selection, vertical scrolling and a line-number gutter.

pub mod actions;
mod edit;
mod editor;
pub mod find;
pub mod highlight;
pub mod layout;
pub mod motion;
#[cfg(feature = "scroll-work")]
pub mod scroll_work;

use std::borrow::Cow;

use gpui_kit::App;

pub use editor::{
    BreakpointRequested, Editor, EditorColors, EditorFont, FONT_FAMILY, LineChange, PaintProbe,
    Painted, PaintedView, TestRunRequested, TextChanged, ViewProbe,
};

/// JetBrains Mono Regular, SIL Open Font License 1.1 (see assets/fonts/OFL.txt).
static JETBRAINS_MONO: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf");

/// Registers the bundled editor font and the editor's key bindings.
pub fn init(cx: &mut App) {
    cx.bind_keys(actions::key_bindings());
    if let Err(error) = cx
        .text_system()
        .add_fonts(vec![Cow::Borrowed(JETBRAINS_MONO)])
    {
        eprintln!("openstorm: could not load {FONT_FAMILY}: {error:#}");
    }
}
