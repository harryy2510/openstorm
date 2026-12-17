
// Appended only in the two disposable Actions checkouts.
impl Highlighter {
    pub(crate) fn cross_coverage(&self) -> [usize; 4] {
        let [q] = self.covered.ranges() else { panic!("expected plain viewport") };
        [q.start, q.end, self.running as usize, self.disabled as usize]
    }
}

impl Job {
    pub(crate) fn cross_query(&self) -> [usize; 6] {
        let [q] = self.window.ranges() else { panic!("expected one query") };
        [q.start, q.end, self.edits.len(), self.full as usize, self.version as usize,
         self.tree.as_ref().is_some_and(|tree| tree.has_tree()) as usize]
    }
}
