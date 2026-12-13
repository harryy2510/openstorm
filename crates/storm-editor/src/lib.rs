//! The code editor view: paints a buffer in JetBrains Mono with a caret,
//! a selection, vertical scrolling and a line-number gutter.

mod editor;
pub mod layout;

use std::borrow::Cow;

use gpui_kit::App;

pub use editor::{Editor, EditorColors, FONT_FAMILY};

/// JetBrains Mono Regular, SIL Open Font License 1.1 (see assets/fonts/OFL.txt).
static JETBRAINS_MONO: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf");

/// Registers the bundled editor font.
pub fn init(cx: &mut App) {
    if let Err(error) = cx
        .text_system()
        .add_fonts(vec![Cow::Borrowed(JETBRAINS_MONO)])
    {
        eprintln!("openstorm: could not load {FONT_FAMILY}: {error:#}");
    }
}
