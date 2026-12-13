//! The project a window shows: a lazy file tree that respects `.gitignore`
//! and the SPEC default exclusions, and the list of open editor tabs. Both
//! are plain state with no UI, so they test without a GPU.

mod tabs;
mod tree;

pub use tabs::Tabs;
pub use tree::{EXCLUDED_DIRS, Entry, ProjectTree, Row, is_excluded_dir, read_dir};
