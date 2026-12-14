use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use gpui_kit::{AppContext as _, Context, Task};
use storm_analysis::{FileFacts, NavigationSnapshot, ProjectIndex};
use storm_workspace::{FileChange, ProjectTree};

use crate::{MainWindow, project_runtime::MAX_DEFERRED_FILE_EVENTS};

#[derive(Default)]
pub(super) struct AnalysisIndex {
    root: Option<PathBuf>,
    index: Option<ProjectIndex>,
    running: Option<Task<()>>,
    pending: BTreeMap<PathBuf, FileChange>,
    cancel: Arc<AtomicBool>,
}

impl Drop for AnalysisIndex {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

impl MainWindow {
    pub(super) fn project_navigation(&self) -> NavigationSnapshot {
        self.analysis
            .index
            .as_ref()
            .map(ProjectIndex::navigation)
            .unwrap_or_default()
    }

    pub(super) fn project_facts(&self) -> Option<Arc<BTreeMap<PathBuf, Arc<FileFacts>>>> {
        self.analysis.index.as_ref().map(ProjectIndex::snapshot)
    }

    pub(super) fn file_facts(&self, path: &Path) -> Option<Arc<FileFacts>> {
        self.analysis.index.as_ref()?.facts(path)
    }

    pub(super) fn start_analysis(&mut self, path: &Path, cx: &mut Context<Self>) {
        if !storm_analysis::is_supported(path)
            || !self
                .tree
                .as_ref()
                .is_some_and(|tree| path.starts_with(tree.root()))
        {
            return;
        }
        self.start_project_analysis(cx);
    }

    pub(super) fn start_project_analysis(&mut self, cx: &mut Context<Self>) {
        if self.analysis.root.is_some() {
            return;
        }
        let Some(root) = self.tree.as_ref().map(ProjectTree::root) else {
            return;
        };
        self.analysis.root = Some(root.to_path_buf());
        self.run_analysis(cx);
    }

    pub(super) fn pause_project_analysis(&mut self) {
        self.analysis.cancel.store(true, Ordering::Release);
    }

    pub(super) fn resume_project_analysis(&mut self, cx: &mut Context<Self>) {
        if self.analysis.index.is_none() || !self.analysis.pending.is_empty() {
            self.run_analysis(cx);
        }
    }

    pub(super) fn evict_project_analysis(&mut self, cx: &mut Context<Self>) {
        self.pause_project_analysis();
        if let Some(index) = self.analysis.index.take() {
            cx.background_spawn(async move { drop(index) }).detach();
        }
        self.analysis.pending.clear();
    }

    pub(super) fn update_analysis_for_changes(
        &mut self,
        changes: &[FileChange],
        cx: &mut Context<Self>,
    ) {
        let Some(root) = &self.analysis.root else {
            return;
        };
        self.analysis.pending.extend(
            changes
                .iter()
                .filter(|change| change.path.starts_with(root))
                .map(|change| (change.path.clone(), change.clone())),
        );
        if self.analysis.pending.len() > MAX_DEFERRED_FILE_EVENTS {
            self.evict_project_analysis(cx);
            self.run_analysis(cx);
            return;
        }
        if !self.analysis.pending.is_empty() {
            self.run_analysis(cx);
        }
    }

    fn run_analysis(&mut self, cx: &mut Context<Self>) {
        if !self.runtime.active || self.analysis.running.is_some() {
            return;
        }
        let Some(root) = self.analysis.root.clone() else {
            return;
        };
        let previous = self.analysis.index.take();
        let changes: Vec<_> = std::mem::take(&mut self.analysis.pending)
            .into_values()
            .collect();
        self.analysis.cancel = Arc::default();
        let cancel = Arc::clone(&self.analysis.cancel);
        let cancelled = cancel.clone();
        let work = cx.background_spawn(async move {
            let mut index = match previous {
                Some(index) => index,
                None => ProjectIndex::build(&root, &cancel)?,
            };
            index.apply_changes(&changes, &cancel)?;
            Ok::<_, storm_analysis::IndexError>(index)
        });
        self.analysis.running = Some(cx.spawn(async move |entity, cx| {
            let result = work.await;
            entity
                .update(cx, |view, cx| {
                    view.analysis.running = None;
                    if cancelled.load(Ordering::Acquire) {
                        if let Ok(index) = result {
                            cx.background_spawn(async move { drop(index) }).detach();
                        }
                        view.resume_project_analysis(cx);
                        return;
                    }
                    match result {
                        Ok(index) => view.analysis.index = Some(index),
                        Err(error) => eprintln!("openstorm: cannot index project symbols: {error}"),
                    }
                    if !view.analysis.pending.is_empty() {
                        view.run_analysis(cx);
                    }
                    view.refresh_symbol_search(cx);
                    for path in view.editors.keys() {
                        view.refresh_test_gutter(path, cx);
                    }
                    cx.notify();
                })
                .ok();
        }));
    }
}
