//! The project a window shows: a lazy file tree that respects `.gitignore`
//! and the SPEC default exclusions, and the list of open editor tabs. Both
//! are plain state with no UI, so they test without a GPU.

mod panes;
mod preferences;
mod tabs;
mod tree;
mod watch;

pub use panes::{PaneId, PaneLayout, Panes, SplitDirection};
pub use preferences::{EditorPreferences, ThemePreference};
pub use tabs::Tabs;
pub use tree::{EXCLUDED_DIRS, Entry, ProjectTree, Row, is_excluded_dir, read_dir};
pub use watch::{
    ChangeKind, FileChange, FileWatcher, changes_from_event, coalesce, is_excluded_path,
};
