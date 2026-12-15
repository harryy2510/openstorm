//! Shared UI pieces: theme tokens, a popup picker and a tool-window dock.
//! They hold no app logic, so every window builds on the same colors and
//! the same keys.

mod dock;
mod picker;
mod theme;

use gpui_kit::App;

pub use dock::{Dock, DockState, PanelId, Slot};
pub use picker::{Picker, PickerEvent, PickerItem, highlight_segments};
pub use theme::{Colors, Theme, ThemeOverride};

/// Registers the key bindings of the picker.
pub fn init(cx: &mut App) {
    cx.bind_keys(picker::key_bindings());
}
