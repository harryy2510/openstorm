use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// The open editor tabs, in order, and which one is active. Each tab can be
/// modified (unsaved edits) and in conflict (the file changed on disk while
/// it had unsaved edits, or was deleted).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tabs {
    paths: Vec<PathBuf>,
    active: Option<usize>,
    modified: HashSet<PathBuf>,
    conflicted: HashSet<PathBuf>,
}

impl Tabs {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    pub fn len(&self) -> usize {
        self.paths.len()
    }

    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.paths.iter().any(|open| open == path)
    }

    pub(crate) fn move_path(&mut self, from: &Path, to: &Path) {
        if let Some(path) = self.paths.iter_mut().find(|path| *path == from) {
            *path = to.to_path_buf();
            if self.modified.remove(from) {
                self.modified.insert(to.to_path_buf());
            }
            if self.conflicted.remove(from) {
                self.conflicted.insert(to.to_path_buf());
            }
        }
    }

    pub fn active_path(&self) -> Option<&Path> {
        self.active
            .and_then(|index| self.paths.get(index))
            .map(PathBuf::as_path)
    }

    /// Makes `path` the active tab, adding it after the last tab when it is
    /// not open yet. Returns whether a tab was added.
    pub fn open(&mut self, path: PathBuf) -> bool {
        if let Some(index) = self.paths.iter().position(|open| *open == path) {
            self.active = Some(index);
            return false;
        }
        self.paths.push(path);
        self.active = Some(self.paths.len() - 1);
        true
    }

    /// Activates the next tab, wrapping after the last one.
    pub fn next(&mut self) {
        if let Some(active) = self.active {
            self.active = Some((active + 1) % self.paths.len());
        }
    }

    /// Activates the previous tab, wrapping before the first one.
    pub fn previous(&mut self) {
        if let Some(active) = self.active {
            self.active = Some((active + self.paths.len() - 1) % self.paths.len());
        }
    }

    /// Closes the active tab. The tab that takes its place becomes active:
    /// the one after it, or the new last tab.
    pub fn close_active(&mut self) -> Option<PathBuf> {
        let active = self.active?;
        Some(self.remove_at(active))
    }

    /// Closes the tab for `path`, whether or not it is active. The active
    /// tab stays active unless it is the one closed. Returns whether a tab
    /// was closed.
    pub fn close(&mut self, path: &Path) -> bool {
        match self.paths.iter().position(|open| open == path) {
            Some(index) => {
                self.remove_at(index);
                true
            }
            None => false,
        }
    }

    fn remove_at(&mut self, index: usize) -> PathBuf {
        let path = self.paths.remove(index);
        self.modified.remove(&path);
        self.conflicted.remove(&path);
        self.active = match self.active {
            _ if self.paths.is_empty() => None,
            Some(active) if active > index => Some(active - 1),
            Some(active) => Some(active.min(self.paths.len() - 1)),
            None => None,
        };
        path
    }

    /// Records whether the tab for `path` has unsaved edits. Ignored when
    /// no tab is open for it.
    pub fn set_modified(&mut self, path: &Path, modified: bool) {
        if !self.contains(path) {
            return;
        }
        if modified {
            self.modified.insert(path.to_path_buf());
        } else {
            self.modified.remove(path);
        }
    }

    pub fn is_modified(&self, path: &Path) -> bool {
        self.modified.contains(path)
    }

    /// Whether any tab has unsaved edits.
    pub fn has_modified(&self) -> bool {
        !self.modified.is_empty()
    }

    /// The tabs with unsaved edits, in tab order.
    pub fn modified_paths(&self) -> Vec<&Path> {
        self.paths
            .iter()
            .filter(|path| self.modified.contains(*path))
            .map(PathBuf::as_path)
            .collect()
    }

    /// Records whether the file of the tab for `path` changed on disk under
    /// unsaved edits, or was deleted. Ignored when no tab is open for it.
    pub fn set_conflict(&mut self, path: &Path, conflict: bool) {
        if !self.contains(path) {
            return;
        }
        if conflict {
            self.conflicted.insert(path.to_path_buf());
        } else {
            self.conflicted.remove(path);
        }
    }

    pub fn has_conflict(&self, path: &Path) -> bool {
        self.conflicted.contains(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tabs(names: &[&str]) -> Tabs {
        let mut tabs = Tabs::new();
        for name in names {
            tabs.open(PathBuf::from(name));
        }
        tabs
    }

    fn active(tabs: &Tabs) -> Option<&str> {
        tabs.active_path().and_then(Path::to_str)
    }

    #[test]
    fn opening_activates_and_does_not_duplicate() {
        let mut tabs = tabs(&["a", "b"]);
        assert_eq!(active(&tabs), Some("b"));
        assert!(!tabs.open(PathBuf::from("a")));
        assert_eq!(active(&tabs), Some("a"));
        assert_eq!(tabs.len(), 2);
        assert!(tabs.open(PathBuf::from("c")));
        assert_eq!(active(&tabs), Some("c"));
    }

    #[test]
    fn next_and_previous_wrap() {
        let mut tabs = tabs(&["a", "b", "c"]);
        tabs.next();
        assert_eq!(active(&tabs), Some("a"));
        tabs.next();
        assert_eq!(active(&tabs), Some("b"));
        tabs.previous();
        tabs.previous();
        assert_eq!(active(&tabs), Some("c"));
    }

    #[test]
    fn closing_activates_the_neighbor() {
        let mut tabs = tabs(&["a", "b", "c"]);
        tabs.open(PathBuf::from("b"));
        assert_eq!(tabs.close_active(), Some(PathBuf::from("b")));
        assert_eq!(active(&tabs), Some("c"));
        assert_eq!(tabs.close_active(), Some(PathBuf::from("c")));
        assert_eq!(active(&tabs), Some("a"));
        assert_eq!(tabs.close_active(), Some(PathBuf::from("a")));
        assert_eq!(active(&tabs), None);
        assert!(tabs.is_empty());
        assert_eq!(tabs.close_active(), None);
    }

    #[test]
    fn modified_and_conflict_flags_follow_their_tab() {
        let mut tabs = tabs(&["a", "b", "c"]);
        tabs.set_modified(Path::new("b"), true);
        tabs.set_modified(Path::new("a"), true);
        tabs.set_conflict(Path::new("b"), true);
        // A path with no tab is ignored.
        tabs.set_modified(Path::new("none"), true);
        tabs.set_conflict(Path::new("none"), true);

        assert!(tabs.has_modified());
        assert_eq!(tabs.modified_paths(), [Path::new("a"), Path::new("b")]);
        assert!(tabs.is_modified(Path::new("a")));
        assert!(!tabs.is_modified(Path::new("c")));
        assert!(tabs.has_conflict(Path::new("b")));
        assert!(!tabs.has_conflict(Path::new("a")));
        assert!(!tabs.is_modified(Path::new("none")));

        tabs.set_modified(Path::new("a"), false);
        assert_eq!(tabs.modified_paths(), [Path::new("b")]);
    }

    #[test]
    fn closing_a_tab_drops_its_flags_and_keeps_the_active_tab() {
        let mut tabs = tabs(&["a", "b", "c"]);
        tabs.set_modified(Path::new("a"), true);
        tabs.set_conflict(Path::new("a"), true);
        assert_eq!(active(&tabs), Some("c"));

        assert!(tabs.close(Path::new("a")));

        assert_eq!(active(&tabs), Some("c"));
        assert!(!tabs.has_modified());
        assert!(!tabs.has_conflict(Path::new("a")));
        assert!(!tabs.close(Path::new("a")));

        // Closing the active tab activates its neighbor, as close_active does.
        assert!(tabs.close(Path::new("c")));
        assert_eq!(active(&tabs), Some("b"));
        assert!(tabs.close(Path::new("b")));
        assert_eq!(active(&tabs), None);
    }

    #[test]
    fn switching_with_no_tabs_does_nothing() {
        let mut tabs = Tabs::new();
        tabs.next();
        tabs.previous();
        assert_eq!(tabs.active_path(), None);
    }
}
