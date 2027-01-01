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
        #[cfg(all(test, unix))]
        self.observe_pressure_eviction(cx);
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

#[cfg(test)]
mod tests {
    use std::{fs, path::Path, sync::Arc};

    use gpui_kit::{TestAppContext, WindowHandle};
    use storm_workspace::{ChangeKind, FileChange};

    use crate::MainWindow;

    async fn indexed_window(root: &Path, cx: &mut TestAppContext) -> WindowHandle<MainWindow> {
        let opening = cx.update(|cx| crate::open(Some(root.to_path_buf()), cx));
        cx.run_until_parked();
        let handle = opening.await.unwrap();
        handle
            .update(cx, |view, window, cx| {
                window.activate_window();
                view.start_project_analysis(cx);
            })
            .unwrap();
        cx.run_until_parked();
        handle
    }

    #[gpui_kit::test]
    async fn analysis_deferred_ignore(cx: &mut TestAppContext) {
        use storm_analysis::ProjectIndex;
        use storm_workspace::ChangeKind::{Created, Modified};

        let root = crate::tests::temp_project("analysis-deferred-ignore");
        fs::create_dir(root.join("private")).unwrap();
        fs::write(root.join(".gitignore"), "private/\n").unwrap();
        let base = root.join("base.ts");
        fs::write(&base, "export const base = 1;").unwrap();
        let other = crate::tests::temp_project("analysis-focused");
        let control = other.join("control.ts");
        fs::write(&control, "export const control = 3;").unwrap();
        cx.update(crate::init);
        let window = indexed_window(&root, cx).await;
        let focused = indexed_window(&other, cx).await;
        let (snapshot, revision) = focused
            .update(cx, |view, _, _| {
                let index = view.analysis.index.as_ref().unwrap();
                assert!(index.facts(&control).is_some());
                (index.snapshot(), index.revision())
            })
            .unwrap();
        let check_other = |cx: &mut TestAppContext, active| {
            focused
                .update(cx, |view, _, _| {
                    assert_eq!(view.runtime.active, active);
                    assert!(view.analysis.running.is_none());
                    assert!(view.analysis.pending.is_empty());
                    let index = view.analysis.index.as_ref().unwrap();
                    assert!(Arc::ptr_eq(&snapshot, &index.snapshot()));
                    assert_eq!(index.revision(), revision);
                })
                .unwrap();
        };

        for (relative, symbol, allowed, pressure) in [
            ("private/one.ts", "hiddenOne", false, false),
            ("東京.ts", "visibleOne", true, false),
            ("private/two.ts", "hiddenTwo", false, true),
            ("京都.ts", "visibleTwo", true, true),
        ] {
            let path = root.join(relative);
            focused
                .update(cx, |_, window, _| window.activate_window())
                .unwrap();
            cx.run_until_parked();
            check_other(cx, true);
            window
                .update(cx, |view, _, _| {
                    assert!(!view.runtime.active);
                    assert!(view.file_facts(&base).is_some());
                })
                .unwrap();
            if pressure {
                cx.update(crate::project_runtime::on_memory_pressure);
                cx.run_until_parked();
                check_other(cx, true);
            }
            for (kind, name) in [(Created, "initial"), (Modified, symbol)] {
                fs::write(&path, format!("export const {name} = 2;")).unwrap();
                let change = FileChange {
                    path: path.clone(),
                    kind,
                };
                cx.update(|cx| crate::apply_changes(&[change], cx));
                let check_batch = |cx: &mut TestAppContext| {
                    check_other(cx, true);
                    window
                        .update(cx, |view, _, _| {
                            assert!(!view.runtime.active);
                            assert_eq!(view.analysis.pending.len(), 1);
                            assert_eq!(view.analysis.pending[&path].kind, kind);
                            assert_eq!(view.analysis.index.is_none(), pressure);
                            assert!(view.analysis.running.is_none());
                            assert!(view.file_facts(&path).is_none());
                        })
                        .unwrap();
                };
                check_batch(cx);
                cx.run_until_parked();
                check_batch(cx);
            }
            window
                .update(cx, |_, window, _| window.activate_window())
                .unwrap();
            cx.run_until_parked();
            check_other(cx, false);
            let clean = ProjectIndex::build(&root, &Default::default()).unwrap();
            window
                .update(cx, |view, _, _| {
                    let index = view.analysis.index.as_ref().unwrap();
                    assert!(view.runtime.active);
                    assert!(view.analysis.running.is_none());
                    assert!(view.analysis.pending.is_empty());
                    assert_eq!(index.snapshot(), clean.snapshot());
                    assert!(index.symbols("initial").is_empty());
                    assert_eq!(index.facts(&path).is_some(), allowed);
                    assert_eq!(index.symbols(symbol).len(), usize::from(allowed));
                })
                .unwrap();
        }
        fs::remove_dir_all(other).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn vitest_gutter_tracks_both_reload_and_index_completion_orders(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for index_first in [true, false] {
            let project = crate::tests::temp_project(&format!("vitest-reload-{index_first}"));
            let root = project.canonicalize().unwrap();
            let path = root.join("suite.test.ts");
            let original = "// file\ndescribe('old', () => {});\n";
            let moved = "// file\n// moved\n// to\n// here\ndescribe('new', () => {});\n";
            fs::write(&path, original).unwrap();
            let opening = cx.update(|cx| crate::open(Some(root.clone()), cx));
            cx.run_until_parked();
            let window = opening.await.unwrap();
            window
                .update(cx, |view, _, cx| view.open_file(path.clone(), cx))
                .unwrap();
            cx.run_until_parked();
            let marker = |cx: &mut TestAppContext, offset| {
                window
                    .update(cx, |view, _, cx| {
                        view.editor().unwrap().update(cx, |editor, cx| {
                            editor.select_to(offset, false, cx);
                            editor.test_at_caret().map(|(row, name)| (row + 1, name))
                        })
                    })
                    .unwrap()
            };
            let old = original.find("describe").unwrap();
            let new = moved.find("describe").unwrap();
            assert_eq!(marker(cx, old), Some((2, "old".into())));
            fs::write(&path, moved).unwrap();
            let change = FileChange {
                path: path.clone(),
                kind: ChangeKind::Modified,
            };
            // Hold one result back so the executor cannot reorder the two phases.
            let index = window
                .update(cx, |view, _, cx| {
                    if index_first {
                        view.reloading.insert(path.clone(), false);
                        view.update_analysis_for_changes(std::slice::from_ref(&change), cx);
                        None
                    } else {
                        let index = view.analysis.index.take().unwrap();
                        view.reload_path(&path, cx);
                        Some(index)
                    }
                })
                .unwrap();
            cx.run_until_parked();
            assert_eq!(marker(cx, old), None);
            assert_eq!(marker(cx, new), None);
            window
                .update(cx, |view, _, cx| {
                    if index_first {
                        view.reloading.remove(&path);
                        view.reload_path(&path, cx);
                    } else {
                        view.analysis.index = index;
                        view.update_analysis_for_changes(&[change], cx);
                    }
                })
                .unwrap();
            cx.run_until_parked();
            assert_eq!(marker(cx, old), None);
            assert_eq!(marker(cx, new), Some((5, "new".into())));
            fs::remove_dir_all(project).unwrap();
        }
    }
}
