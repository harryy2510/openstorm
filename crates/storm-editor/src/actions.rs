//! The editor's actions and its core key bindings, from the IntelliJ macOS
//! keymap. Each action has a stable id (`editor::<Name>`, the name GPUI
//! registers it under) that user keymaps and the command palette refer to,
//! so a name is never reused for another behavior.

use gpui_kit::{KeyBinding, actions};

use crate::motion::Motion;

/// The key context of the editor view. Bindings only fire inside it.
pub const KEY_CONTEXT: &str = "Editor";

actions!(editor, [RunCurrentTest, ToggleBreakpoint]);

/// What an action does to the editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Moves the caret; with the flag, the selection follows it.
    Move(Motion, bool),
    Backspace,
    DeleteForward,
    DeleteLine,
    DuplicateLine,
    Newline,
    Tab,
    Outdent,
    ToggleSoftWrap,
    ToggleLineComment,
    MoveLine(bool),
    ExtendSelection,
    ShrinkSelection,
    MatchingBrace,
    Collapse,
    Expand,
    CaretsOnSelectedLines,
    GoToLine,
    OpenFind(bool),
    FindNext(bool),
    Reformat,
    DismissGoToLine,
    Undo,
    Redo,
    Save,
}

/// One registered action: its id, its default key and what it does.
#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub id: &'static str,
    pub keystroke: &'static str,
    pub command: Command,
}

macro_rules! registry {
    ($($action:ident, $keystroke:literal, $command:expr;)*) => {
        actions!(editor, [$($action),*]);

        /// Every editor action, in keymap order.
        pub const REGISTRY: &[Entry] = &[$(Entry {
            id: concat!("editor::", stringify!($action)),
            keystroke: $keystroke,
            command: $command,
        }),*];

        /// The default key bindings of [`REGISTRY`].
        pub fn key_bindings() -> Vec<KeyBinding> {
            vec![$(KeyBinding::new($keystroke, $action, Some(KEY_CONTEXT))),*]
        }

        /// Registers a listener on `element` for every editor action.
        pub(crate) fn listen(
            element: gpui_kit::Div,
            cx: &mut gpui_kit::Context<crate::Editor>,
        ) -> gpui_kit::Div {
            use gpui_kit::InteractiveElement as _;
            element$(.on_action(cx.listener(|editor, _: &$action, window, cx| {
                editor.run($command, window, cx);
            })))*
        }

        /// The ids GPUI registered, in the same order as [`REGISTRY`].
        #[cfg(test)]
        pub(crate) fn registered_names() -> Vec<&'static str> {
            use gpui_kit::Action as _;
            vec![$($action.name()),*]
        }
    };
}

registry! {
    MoveLeft, "left", Command::Move(Motion::Left, false);
    MoveRight, "right", Command::Move(Motion::Right, false);
    MoveUp, "up", Command::Move(Motion::Up, false);
    MoveDown, "down", Command::Move(Motion::Down, false);
    MoveWordLeft, "alt-left", Command::Move(Motion::WordLeft, false);
    MoveWordRight, "alt-right", Command::Move(Motion::WordRight, false);
    MoveToLineStart, "cmd-left", Command::Move(Motion::LineStart, false);
    MoveToLineEnd, "cmd-right", Command::Move(Motion::LineEnd, false);
    MoveToFileStart, "cmd-up", Command::Move(Motion::FileStart, false);
    MoveToFileEnd, "cmd-down", Command::Move(Motion::FileEnd, false);
    SelectLeft, "shift-left", Command::Move(Motion::Left, true);
    SelectRight, "shift-right", Command::Move(Motion::Right, true);
    SelectUp, "shift-up", Command::Move(Motion::Up, true);
    SelectDown, "shift-down", Command::Move(Motion::Down, true);
    SelectWordLeft, "shift-alt-left", Command::Move(Motion::WordLeft, true);
    SelectWordRight, "shift-alt-right", Command::Move(Motion::WordRight, true);
    SelectToLineStart, "shift-cmd-left", Command::Move(Motion::LineStart, true);
    SelectToLineEnd, "shift-cmd-right", Command::Move(Motion::LineEnd, true);
    SelectToFileStart, "shift-cmd-home", Command::Move(Motion::FileStart, true);
    SelectToFileEnd, "shift-cmd-end", Command::Move(Motion::FileEnd, true);
    Backspace, "backspace", Command::Backspace;
    DeleteForward, "delete", Command::DeleteForward;
    DeleteLine, "cmd-backspace", Command::DeleteLine;
    DuplicateLine, "cmd-d", Command::DuplicateLine;
    InsertNewline, "enter", Command::Newline;
    InsertTab, "tab", Command::Tab;
    OutdentLines, "shift-tab", Command::Outdent;
    ToggleSoftWrap, "alt-z", Command::ToggleSoftWrap;
    ToggleLineComment, "cmd-/", Command::ToggleLineComment;
    MoveLineUp, "shift-cmd-up", Command::MoveLine(false);
    MoveLineDown, "shift-cmd-down", Command::MoveLine(true);
    ExtendSelection, "alt-up", Command::ExtendSelection;
    ShrinkSelection, "alt-down", Command::ShrinkSelection;
    MoveToMatchingBrace, "ctrl-m", Command::MatchingBrace;
    CollapseRegion, "cmd--", Command::Collapse;
    ExpandRegion, "cmd-+", Command::Expand;
    AddCaretToEachLine, "alt-shift-g", Command::CaretsOnSelectedLines;
    GoToLine, "cmd-l", Command::GoToLine;
    Find, "cmd-f", Command::OpenFind(false);
    Replace, "cmd-r", Command::OpenFind(true);
    FindNext, "cmd-g", Command::FindNext(true);
    FindPrevious, "shift-cmd-g", Command::FindNext(false);
    DismissGoToLine, "escape", Command::DismissGoToLine;
    Undo, "cmd-z", Command::Undo;
    Redo, "shift-cmd-z", Command::Redo;
    ReformatCode, "alt-cmd-l", Command::Reformat;
    Save, "cmd-s", Command::Save;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_the_registered_action_names() {
        let ids: Vec<&str> = REGISTRY.iter().map(|entry| entry.id).collect();
        assert_eq!(ids, registered_names());
    }

    #[test]
    fn ids_and_keystrokes_are_unique() {
        for (index, entry) in REGISTRY.iter().enumerate() {
            for other in &REGISTRY[index + 1..] {
                assert_ne!(entry.id, other.id);
                assert_ne!(entry.keystroke, other.keystroke);
            }
        }
    }

    #[test]
    fn one_binding_per_entry() {
        let bindings = key_bindings();
        assert_eq!(bindings.len(), REGISTRY.len());
        for (binding, entry) in bindings.iter().zip(REGISTRY) {
            assert_eq!(binding.action().name(), entry.id);
            assert_eq!(binding.keystrokes().len(), 1);
        }
    }
}
