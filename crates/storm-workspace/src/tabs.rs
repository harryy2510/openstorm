use std::path::{Path, PathBuf};

/// The open editor tabs, in order, and which one is active.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tabs {
    paths: Vec<PathBuf>,
    active: Option<usize>,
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
        let path = self.paths.remove(active);
        self.active = if self.paths.is_empty() {
            None
        } else {
            Some(active.min(self.paths.len() - 1))
        };
        Some(path)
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
    fn switching_with_no_tabs_does_nothing() {
        let mut tabs = Tabs::new();
        tabs.next();
        tabs.previous();
        assert_eq!(tabs.active_path(), None);
    }
}
