//! Syntax highlighting for OpenStorm: tree-sitter grammars for TypeScript, TSX, JavaScript,
//! JSON, CSS, HTML and SCSS, their bundled highlight queries, an incrementally reparsed tree per
//! document, and light and dark theme colors.
//!
//! # Threading
//!
//! Nothing in this crate runs on the UI thread, and nothing in it spawns a thread. The caller
//! owns one [`SyntaxTree`] per buffer and drives it from a background executor: record each
//! edit with [`SyntaxTree::edit`], reparse with [`SyntaxTree::reparse`] (or
//! [`SyntaxTree::reparse_cancellable`] when a newer edit makes the result stale), then ask for
//! the spans of the visible lines with [`SyntaxTree::highlights`] and hand only those back to
//! the UI. The UI thread should only map [`TokenKind`] to a color with [`Theme::color`].
//!
//! # Cost
//!
//! A reparse after an edit follows the size of the change. Highlighting follows the size of the
//! requested byte window, so a 5 MB single-line file costs no more per frame than a short one,
//! provided the caller asks for the visible columns only.
//!
//! Columns in [`Point`] are bytes. Rows break on `\n`.

mod highlight;
mod language;
mod markdown;
mod theme;
mod tree;

pub use highlight::HighlightSpan;
pub use language::{CommentStyle, Language};
pub use markdown::MarkdownDocument;
pub use theme::{Appearance, Rgb, Theme, TokenKind};
pub use tree::{
    DelimiterPair, Point, SyntaxError, SyntaxStructure, SyntaxTree, TextEdit, TextSource,
};
