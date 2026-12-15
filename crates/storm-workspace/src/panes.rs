use std::collections::BTreeMap;
use std::path::Path;

use crate::Tabs;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct PaneId(usize);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SplitDirection {
    Right,
    Down,
}

/// The layout of a window's editor panes. Leaves refer to separate tab strips.
#[derive(Debug)]
pub enum PaneLayout {
    Leaf(PaneId),
    Split {
        direction: SplitDirection,
        first: Box<Self>,
        second: Box<Self>,
    },
}

impl PaneLayout {
    fn split(&mut self, pane: PaneId, new: PaneId, direction: SplitDirection) -> bool {
        match self {
            Self::Leaf(id) if *id == pane => {
                *self = Self::Split {
                    direction,
                    first: Box::new(Self::Leaf(pane)),
                    second: Box::new(Self::Leaf(new)),
                };
                true
            }
            Self::Leaf(_) => false,
            Self::Split { first, second, .. } => {
                first.split(pane, new, direction) || second.split(pane, new, direction)
            }
        }
    }

    fn remove(self, pane: PaneId) -> Option<Self> {
        match self {
            Self::Leaf(id) => (id != pane).then_some(Self::Leaf(id)),
            Self::Split {
                direction,
                first,
                second,
            } => match (first.remove(pane), second.remove(pane)) {
                (Some(first), Some(second)) => Some(Self::Split {
                    direction,
                    first: Box::new(first),
                    second: Box::new(second),
                }),
                (remaining, None) | (None, remaining) => remaining,
            },
        }
    }

    fn leaves(&self, order: &mut Vec<PaneId>) {
        match self {
            Self::Leaf(id) => order.push(*id),
            Self::Split { first, second, .. } => {
                first.leaves(order);
                second.leaves(order);
            }
        }
    }
}

/// Per-window layout, focus, and tabs. A file can appear in more than one pane.
#[derive(Debug)]
pub struct Panes {
    layout: PaneLayout,
    tabs: BTreeMap<PaneId, Tabs>,
    active: PaneId,
    next_id: usize,
}

impl Default for Panes {
    fn default() -> Self {
        let active = PaneId(0);
        Self {
            layout: PaneLayout::Leaf(active),
            tabs: BTreeMap::from([(active, Tabs::new())]),
            active,
            next_id: 1,
        }
    }
}

impl Panes {
    pub fn layout(&self) -> &PaneLayout {
        &self.layout
    }

    pub fn active(&self) -> PaneId {
        self.active
    }

    pub fn tabs(&self, pane: PaneId) -> Option<&Tabs> {
        self.tabs.get(&pane)
    }

    pub fn active_tabs(&self) -> &Tabs {
        &self.tabs[&self.active]
    }

    pub fn active_tabs_mut(&mut self) -> &mut Tabs {
        self.tabs.get_mut(&self.active).expect("active pane exists")
    }

    pub fn tabs_mut(&mut self, pane: PaneId) -> Option<&mut Tabs> {
        self.tabs.get_mut(&pane)
    }

    pub fn has_modified(&self) -> bool {
        self.all_tabs().any(Tabs::has_modified)
    }

    pub fn modified_paths(&self) -> Vec<&Path> {
        let mut paths: Vec<_> = self.all_tabs().flat_map(Tabs::modified_paths).collect();
        paths.sort_unstable();
        paths.dedup();
        paths
    }

    pub fn set_modified(&mut self, path: &Path, modified: bool) -> bool {
        let mut changed = false;
        for tabs in self.tabs.values_mut() {
            if tabs.contains(path) && tabs.is_modified(path) != modified {
                changed = true;
                tabs.set_modified(path, modified);
                if !modified {
                    tabs.set_conflict(path, false);
                }
            }
        }
        changed
    }

    pub fn set_conflict(&mut self, path: &Path, conflict: bool) {
        for tabs in self.tabs.values_mut() {
            tabs.set_conflict(path, conflict);
        }
    }

    pub fn all_tabs(&self) -> impl Iterator<Item = &Tabs> {
        self.tabs.values()
    }

    /// Retargets all views of a file without changing their order or selection.
    pub fn move_path(&mut self, from: &Path, to: &Path) {
        debug_assert!(!self.all_tabs().any(|tabs| tabs.contains(to)));
        for tabs in self.tabs.values_mut() {
            tabs.move_path(from, to);
        }
    }

    pub fn focus(&mut self, pane: PaneId) -> bool {
        if self.active == pane || !self.tabs.contains_key(&pane) {
            return false;
        }
        self.active = pane;
        true
    }

    pub fn focus_next(&mut self) -> bool {
        let order = self.order();
        let index = order.iter().position(|pane| *pane == self.active).unwrap();
        self.focus(order[(index + 1) % order.len()])
    }

    /// Adds a split with the current file open, leaving the original tabs in place.
    pub fn split(&mut self, direction: SplitDirection) -> Option<PaneId> {
        let current = self.active_tabs();
        let path = current.active_path()?;
        let mut tabs = Tabs::new();
        tabs.open(path.to_path_buf());
        tabs.set_modified(path, current.is_modified(path));
        tabs.set_conflict(path, current.has_conflict(path));
        let id = PaneId(self.next_id);
        self.next_id += 1;
        self.layout.split(self.active, id, direction);
        self.tabs.insert(id, tabs);
        self.active = id;
        Some(id)
    }

    /// Closes one view of a file and removes its strip when the last tab closes.
    pub fn close(&mut self, pane: PaneId, path: &Path) -> bool {
        let Some(tabs) = self.tabs.get_mut(&pane) else {
            return false;
        };
        if !tabs.close(path) {
            return false;
        }
        if tabs.is_empty() && self.tabs.len() > 1 {
            if self.active == pane {
                self.focus_next();
            }
            self.tabs.remove(&pane);
            let layout = std::mem::replace(&mut self.layout, PaneLayout::Leaf(self.active));
            self.layout = layout.remove(pane).expect("another pane remains");
        }
        true
    }

    fn order(&self) -> Vec<PaneId> {
        let mut order = Vec::with_capacity(self.tabs.len());
        self.layout.leaves(&mut order);
        order
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_splits_cycle_in_layout_order_and_keep_their_own_tabs() {
        let mut panes = Panes::default();
        let first = panes.active();
        panes.active_tabs_mut().open("shared.ts".into());
        let right = panes.split(SplitDirection::Right).unwrap();
        panes.active_tabs_mut().open("other.ts".into());
        assert_eq!(panes.active_tabs().len(), 2);
        panes.active_tabs_mut().next();
        assert_eq!(
            panes.active_tabs().active_path(),
            Some(Path::new("shared.ts"))
        );
        assert!(panes.focus(first));
        let down = panes.split(SplitDirection::Down).unwrap();
        assert_eq!(panes.order(), [first, down, right]);
        assert!(panes.focus_next());
        assert_eq!(panes.active(), right);
        assert!(panes.focus_next());
        assert_eq!(panes.active(), first);
        assert_eq!(panes.active_tabs().len(), 1);
    }

    #[test]
    fn closing_a_split_promotes_its_sibling_and_keeps_a_last_empty_pane() {
        let mut panes = Panes::default();
        let first = panes.active();
        assert_eq!(panes.split(SplitDirection::Right), None);
        panes.active_tabs_mut().open("shared.ts".into());
        panes
            .active_tabs_mut()
            .set_modified(Path::new("shared.ts"), true);
        let right = panes.split(SplitDirection::Right).unwrap();
        assert!(panes.active_tabs().is_modified(Path::new("shared.ts")));
        assert_eq!(panes.modified_paths(), [Path::new("shared.ts")]);
        assert!(panes.close(right, Path::new("shared.ts")));
        assert_eq!(panes.active(), first);
        assert!(matches!(panes.layout(), PaneLayout::Leaf(id) if *id == first));
        assert!(panes.close(first, Path::new("shared.ts")));
        assert!(panes.active_tabs().is_empty());
        assert!(!panes.focus_next());
    }
}
