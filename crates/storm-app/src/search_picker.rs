//! The project picker and its background file index. The editor's command bindings are
//! reused so the same action runs from the keyboard and from Find Action.

use std::collections::{BTreeMap, BinaryHeap, HashSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use futures::{StreamExt as _, channel::mpsc};
use gpui_kit::{
    AppContext as _, Context, Entity, KeyBinding, ModifiersChangedEvent, Subscription, Task,
    Window, actions,
};
use storm_search::{Cancel, FileEvent, FileIndex, Match, Snapshot};
use storm_ui::{Picker, PickerEvent, PickerItem};
use storm_workspace::{ChangeKind, FileChange};

use super::completion::{Candidate, CompletionOrigin};
use super::project_runtime::MAX_DEFERRED_FILE_EVENTS;
use super::{MainWindow, editor_panes, navigation::Destination};

actions!(
    openstorm,
    [
        GoToFile,
        GoToClass,
        GoToSymbol,
        FileStructure,
        FindAction,
        RecentFiles
    ]
);

const MAX_RESULTS: usize = 100;
const MAX_RECENT: usize = 50;
const DOUBLE_TAP: Duration = Duration::from_millis(300);

pub(super) fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("shift-cmd-o", GoToFile, Some(MainWindow::KEY_CONTEXT)),
        KeyBinding::new("cmd-o", GoToClass, Some(MainWindow::KEY_CONTEXT)),
        KeyBinding::new("alt-cmd-o", GoToSymbol, Some(MainWindow::KEY_CONTEXT)),
        KeyBinding::new("cmd-f12", FileStructure, Some(MainWindow::KEY_CONTEXT)),
        KeyBinding::new("shift-cmd-a", FindAction, Some(MainWindow::KEY_CONTEXT)),
        KeyBinding::new("cmd-e", RecentFiles, Some(MainWindow::KEY_CONTEXT)),
    ]
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Everywhere,
    Files,
    Actions,
    Recent,
    Classes,
    Symbols,
    Structure,
    Run,
    Usages,
    Completion,
    MovePath,
    Rename,
    Refactor,
    QuickFix,
    DebugText(crate::debug_panel::DebugText),
    GitText(crate::git_panel::GitText),
}

impl Mode {
    fn symbols(self) -> bool {
        matches!(self, Self::Classes | Self::Symbols | Self::Structure)
    }
}

enum Target {
    File(PathBuf),
    Symbol(PathBuf, storm_analysis::Name),
    Action(&'static str),
    Run(storm_run::Configuration),
    Usage(Destination),
    Completion(CompletionOrigin, Candidate),
}

struct Popup {
    mode: Mode,
    git_root: Option<PathBuf>,
    picker: Entity<Picker>,
    _events: Subscription,
    targets: Vec<Target>,
    cancel: Cancel,
    query_task: Option<Task<()>>,
    runs: Option<Arc<Vec<storm_run::Configuration>>>,
    run_scan: Option<(Arc<AtomicBool>, Task<()>)>,
    usages: Vec<Destination>,
    completions: Option<(CompletionOrigin, Vec<Candidate>)>,
}

impl Popup {
    fn clear_results(&mut self, cx: &mut Context<MainWindow>) {
        self.cancel.cancel();
        self.query_task = None;
        self.targets.clear();
        self.picker
            .update(cx, |picker, cx| picker.set_items(Vec::new(), cx));
    }
}

impl Drop for Popup {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some((cancel, _)) = &self.run_scan {
            cancel.store(true, Ordering::Release);
        }
    }
}

#[derive(Default)]
pub(super) struct ProjectSearch {
    root: Option<PathBuf>,
    index: FileIndex,
    indexing: Option<Task<()>>,
    #[cfg(test)]
    pub(super) hold_index: Option<futures::channel::oneshot::Receiver<()>>,
    #[cfg(test)]
    pub(super) refactor_rows: Vec<PickerItem>,
    index_cancel: Cancel,
    rebuild: bool,
    pending: Vec<FileEvent>,
    recent: VecDeque<PathBuf>,
    popup: Option<Popup>,
    shift_down: bool,
    last_shift: Option<Instant>,
}

impl Drop for ProjectSearch {
    fn drop(&mut self) {
        self.index_cancel.cancel();
    }
}

impl ProjectSearch {
    pub(super) fn opened(&mut self, path: &Path) {
        self.recent.retain(|entry| entry != path);
        self.recent.push_front(path.to_owned());
        self.recent.truncate(MAX_RECENT);
    }

    pub(super) fn picker(&self) -> Option<&Entity<Picker>> {
        self.popup.as_ref().map(|popup| &popup.picker)
    }

    pub(super) fn reset_shift(&mut self) {
        self.last_shift = None;
        self.shift_down = false;
    }
}

pub(crate) fn index_worker<T: Send + 'static>(
    executor: &gpui_kit::BackgroundExecutor,
    observer: crate::perf::Observer,
    scan: impl FnOnce() -> T + Send + 'static,
) -> Task<T> {
    executor.spawn(async move {
        let _scan = crate::perf::Scan::Index.start(&observer);
        scan()
    })
}

impl MainWindow {
    pub(super) fn project_find_inputs(&self) -> Option<(PathBuf, Snapshot)> {
        Some((self.search.root.clone()?, self.search.index.snapshot()))
    }

    pub(super) fn perf_search_inputs(&self) -> Option<(PathBuf, Snapshot)> {
        if self.search.indexing.is_some() {
            return None;
        }
        Some((self.search.root.clone()?, self.search.index.snapshot()))
    }

    pub(super) fn start_project_index(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.search.root = Some(root);
        self.search.rebuild = true;
        self.update_project_index(cx);
    }

    pub(super) fn pause_project_search(&mut self) {
        self.search.index_cancel.cancel();
        if let Some(popup) = &self.search.popup {
            popup.cancel.cancel();
        }
    }

    pub(super) fn resume_project_search(&mut self, cx: &mut Context<Self>) {
        self.update_project_index(cx);
        if self.search.indexing.is_none() {
            self.refresh_search(cx);
            self.refresh_project_find(cx);
        }
    }

    pub(super) fn evict_project_search(&mut self, cx: &mut Context<Self>) {
        self.pause_project_search();
        if let Some(popup) = &mut self.search.popup
            && matches!(popup.mode, Mode::Files | Mode::Everywhere)
        {
            popup.clear_results(cx);
        }
        self.search.rebuild = true;
        self.search.pending.clear();
        #[cfg(all(test, unix))]
        self.observe_pressure_eviction(cx);
        let index = std::mem::take(&mut self.search.index);
        cx.background_spawn(async move { drop(index) }).detach();
        self.invalidate_project_find(cx);
    }

    pub(super) fn update_index_for_changes(
        &mut self,
        changes: &[FileChange],
        cx: &mut Context<Self>,
    ) {
        let Some(root) = &self.search.root else {
            return;
        };
        for event in changes {
            let Ok(relative) = event.path.strip_prefix(root) else {
                continue;
            };
            // A rule can hide or reveal unchanged descendants. The full walk
            // also covers every other change in this batch.
            if matches!(
                relative.file_name().and_then(|name| name.to_str()),
                Some(".gitignore" | ".ignore")
            ) {
                self.evict_project_search(cx);
                break;
            }
            self.search.pending.push(match event.kind {
                ChangeKind::Created => FileEvent::Created(event.path.clone()),
                ChangeKind::Removed => FileEvent::Removed(event.path.clone()),
                ChangeKind::Modified => continue,
            });
            if self.search.pending.len() > MAX_DEFERRED_FILE_EVENTS {
                self.evict_project_search(cx);
                break;
            }
        }
        self.update_project_index(cx);
    }

    fn update_project_index(&mut self, cx: &mut Context<Self>) {
        if !self.runtime.active
            || self.search.indexing.is_some()
            || (!self.search.rebuild && self.search.pending.is_empty())
        {
            return;
        }
        let Some(root) = self.search.root.clone() else {
            return;
        };
        let rebuild = std::mem::take(&mut self.search.rebuild);
        let mut index = if rebuild {
            FileIndex::default()
        } else {
            self.search.index.clone()
        };
        let pending = std::mem::take(&mut self.search.pending);
        self.search.index_cancel = Cancel::new();
        let cancel = self.search.index_cancel.clone();
        let work = index_worker(cx.background_executor(), Default::default(), move || {
            if rebuild {
                return storm_search::scan(&root, &cancel);
            }
            for event in pending {
                if cancel.is_cancelled() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                index.apply_with_cancel(&root, &event, &cancel)?;
            }
            Ok(index)
        });
        #[cfg(test)]
        let hold = self.search.hold_index.take();
        self.search.indexing = Some(cx.spawn(async move |entity, cx| {
            let index = work.await;
            #[cfg(test)]
            if let Some(hold) = hold {
                hold.await.unwrap();
            }
            entity
                .update(cx, |view, cx| view.finish_project_index(index, cx))
                .ok();
        }));
    }

    fn finish_project_index(&mut self, index: io::Result<FileIndex>, cx: &mut Context<Self>) {
        self.search.indexing = None;
        match index {
            Ok(index) if self.search.rebuild => {
                // A rule change, pressure or an event overflow invalidated this job.
                cx.background_spawn(async move { drop(index) }).detach();
            }
            Ok(index) => {
                // A focus change after the job finished does not invalidate its result.
                let previous = std::mem::replace(&mut self.search.index, index);
                cx.background_spawn(async move { drop(previous) }).detach();
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                self.search.rebuild = true;
            }
            Err(error) => eprintln!("openstorm: cannot index project files: {error}"),
        }
        self.update_project_index(cx);
        self.refresh_search(cx);
        self.refresh_project_find(cx);
    }

    pub(super) fn search_modifiers(
        &mut self,
        event: &ModifiersChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = event.modifiers;
        if modifiers.alt || modifiers.control || modifiers.platform || modifiers.function {
            self.search.reset_shift();
            return;
        }
        if modifiers.shift {
            self.search.shift_down = true;
            return;
        }
        if !std::mem::take(&mut self.search.shift_down) {
            return;
        }
        let now = Instant::now();
        if self
            .search
            .last_shift
            .take()
            .is_some_and(|last| now.duration_since(last) <= DOUBLE_TAP)
        {
            if self.search.popup.is_none() {
                self.open_search(Mode::Everywhere, window, cx);
            }
        } else {
            self.search.last_shift = Some(now);
        }
    }

    pub(super) fn open_search(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        if self.refactor_picker_is_open() {
            self.dismiss_refactor_preview();
        }
        self.project_find = None;
        let theme = storm_ui::Theme::effective(window.appearance(), cx);
        let picker = cx.new(|cx| {
            let placeholder = match mode {
                Mode::Everywhere => "Search Everywhere · @symbols · #classes",
                Mode::Classes => "Go to Class",
                Mode::Symbols => "Go to Symbol",
                Mode::Structure => "File Structure",
                Mode::Run => "Choose Run Configuration",
                Mode::Usages => "Find Usages",
                Mode::Completion => "Complete Code",
                Mode::MovePath => "Enter the new project-relative path",
                Mode::Rename => "Enter the new name and press Return",
                Mode::Refactor => "Refactor Preview",
                Mode::QuickFix => "Choose an intention or quick fix",
                Mode::DebugText(kind) => kind.placeholder(),
                Mode::GitText(kind) => kind.placeholder(),
                _ => "Type to search",
            };
            let picker = Picker::new(theme, cx).with_placeholder(placeholder);
            if matches!(
                mode,
                Mode::Rename | Mode::MovePath | Mode::DebugText(_) | Mode::GitText(_)
            ) {
                picker.input_only()
            } else {
                picker
            }
        });
        let subscription =
            cx.subscribe_in(&picker, window, |view, _, event, window, cx| match event {
                PickerEvent::QueryChanged(_) => view.refresh_search(cx),
                PickerEvent::Confirmed(index) => view.confirm_search(*index, window, cx),
                PickerEvent::Dismissed => view.close_search(window, cx),
            });
        let focus = picker.read(cx).focus_handle().clone();
        let git_root = match mode {
            Mode::GitText(_) => self.git.root().map(Path::to_path_buf),
            _ => None,
        };
        self.search.popup = Some(Popup {
            mode,
            git_root,
            picker,
            _events: subscription,
            targets: Vec::new(),
            cancel: Cancel::new(),
            query_task: None,
            runs: None,
            run_scan: None,
            usages: Vec::new(),
            completions: None,
        });
        window.focus(&focus, cx);
        if mode == Mode::Run {
            self.scan_run_configurations(cx);
        }
        self.refresh_search(cx);
        cx.notify();
    }

    pub(super) fn show_usages(
        &mut self,
        destinations: Vec<Destination>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_search(Mode::Usages, window, cx);
        if let Some(popup) = &mut self.search.popup {
            popup.usages = destinations;
        }
        self.refresh_search(cx);
    }

    pub(super) fn show_completion_items(
        &mut self,
        origin: CompletionOrigin,
        candidates: Vec<Candidate>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_search(Mode::Completion, window, cx);
        if let Some(popup) = &mut self.search.popup {
            popup.completions = Some((origin, candidates));
        }
        self.refresh_search(cx);
    }

    pub(super) fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.refactor_picker_is_open() {
            self.dismiss_refactor_preview();
        }
        self.search.popup = None;
        self.focus_active(window, cx);
        cx.notify();
    }

    pub(super) fn set_refactor_rows(
        &mut self,
        rows: Vec<PickerItem>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(popup) = self
            .search
            .popup
            .as_ref()
            .filter(|popup| matches!(popup.mode, Mode::Refactor | Mode::QuickFix))
        else {
            return false;
        };
        #[cfg(test)]
        let delivered = rows.clone();
        popup
            .picker
            .update(cx, |picker, cx| picker.set_items(rows, cx));
        #[cfg(test)]
        {
            self.search.refactor_rows = delivered;
        }
        true
    }

    pub(super) fn refactor_preview_is_open(&self) -> bool {
        self.search
            .popup
            .as_ref()
            .is_some_and(|popup| popup.mode == Mode::Refactor)
    }

    fn refactor_picker_is_open(&self) -> bool {
        matches!(
            self.search.popup.as_ref().map(|popup| popup.mode),
            Some(Mode::MovePath | Mode::Rename | Mode::Refactor | Mode::QuickFix)
        )
    }

    fn confirm_search(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(popup) = &mut self.search.popup else {
            return;
        };
        if let Mode::DebugText(kind) = popup.mode {
            let query = popup.picker.read(cx).query().trim().to_owned();
            if !query.is_empty() {
                self.close_search(window, cx);
                self.confirm_debug_text(kind, query, window, cx);
            }
            return;
        }
        if popup.mode == Mode::MovePath {
            let query = popup.picker.read(cx).query().trim().to_owned();
            self.build_move_preview(&query, window, cx);
            return;
        }
        if let Mode::GitText(kind) = popup.mode {
            if popup.git_root.is_none() || popup.git_root.as_deref() != self.git.root() {
                self.close_search(window, cx);
                drop(window.prompt(
                    gpui_kit::PromptLevel::Warning,
                    "The Git repository changed",
                    Some("No action was taken. Check the Git panel and choose the action again."),
                    &["OK"],
                    cx,
                ));
                return;
            }
            let query = popup.picker.read(cx).query().trim().to_owned();
            if !query.is_empty() && self.confirm_git_text(kind, query, cx) {
                self.close_search(window, cx);
            }
            return;
        }
        if popup.mode == Mode::Rename {
            let query = popup.picker.read(cx).query().trim().to_owned();
            self.build_named_refactor_preview(query, window, cx);
            return;
        }
        if popup.mode == Mode::Refactor {
            if index == 0 {
                self.confirm_refactor_preview(window, cx);
            }
            return;
        }
        if popup.mode == Mode::QuickFix {
            self.choose_quick_fix(index, window, cx);
            return;
        }
        if index >= popup.targets.len() {
            return;
        }
        let target = popup.targets.swap_remove(index);
        self.close_search(window, cx);
        match target {
            Target::File(path) => self.open_file(path, cx),
            Target::Symbol(path, name) => {
                self.visit_destination(Destination::symbol(path, name), cx);
            }
            Target::Run(configuration) => self.start_run(configuration, window, cx),
            Target::Usage(destination) => self.visit_destination(destination, cx),
            Target::Completion(origin, completion) => {
                self.accept_completion(origin, completion, cx)
            }
            Target::Action(name) => {
                if let Some(action) = search_actions()
                    .into_iter()
                    .find(|action| action.name() == name)
                {
                    window.dispatch_action(action, cx);
                }
            }
        }
    }

    fn refresh_search(&mut self, cx: &mut Context<Self>) {
        if !self.runtime.active {
            return;
        }
        let Some(popup) = &self.search.popup else {
            return;
        };
        let query = popup.picker.read(cx).query();
        let (mode, query) = symbol_query(popup.mode, query);
        let query = query.to_owned();
        if matches!(mode, Mode::Classes | Mode::Symbols) {
            self.start_project_analysis(cx);
        }
        let project_facts = mode.symbols().then(|| self.project_facts()).flatten();
        let active_document = (mode == Mode::Structure)
            .then(|| {
                let path = self.tabs().active_path()?;
                let buffer = self.editor()?.read(cx).buffer();
                (storm_analysis::is_supported(path) && buffer.rope().len_bytes() <= 2 * 1024 * 1024)
                    .then(|| (path.to_path_buf(), buffer.text_snapshot()))
            })
            .flatten();
        let Some(popup) = &mut self.search.popup else {
            return;
        };
        if matches!(mode, Mode::Rename | Mode::MovePath) {
            popup.picker.update(cx, |picker, cx| {
                picker.set_items(vec![PickerItem::new("Preview refactoring")], cx);
            });
            return;
        }
        if matches!(
            mode,
            Mode::Refactor | Mode::QuickFix | Mode::DebugText(_) | Mode::GitText(_)
        ) {
            return;
        }
        if mode == Mode::Completion {
            if let Some((origin, candidates)) = &popup.completions {
                let (items, targets) = candidates
                    .iter()
                    .filter(|candidate| candidate.matches(&query))
                    .map(|candidate| {
                        let label = candidate.source().map_or_else(
                            || candidate.label().to_owned(),
                            |source| format!("{} · {source}", candidate.label()),
                        );
                        (
                            PickerItem::new(label),
                            Target::Completion(origin.clone(), candidate.clone()),
                        )
                    })
                    .unzip();
                popup.targets = targets;
                popup
                    .picker
                    .update(cx, |picker, cx| picker.set_items(items, cx));
            }
            return;
        }
        if mode == Mode::Usages {
            let query = query.to_lowercase();
            let (items, targets) = popup
                .usages
                .iter()
                .filter_map(|destination| {
                    let label = destination.label(self.search.root.as_deref());
                    label
                        .to_lowercase()
                        .contains(&query)
                        .then(|| (PickerItem::new(label), Target::Usage(destination.clone())))
                })
                .take(MAX_RESULTS)
                .unzip();
            popup.targets = targets;
            popup
                .picker
                .update(cx, |picker, cx| picker.set_items(items, cx));
            return;
        }
        popup.clear_results(cx);
        let cancel = Cancel::new();
        popup.cancel = cancel.clone();
        let root = self.search.root.clone();
        let files = self.search.index.snapshot();
        let recent = matches!(mode, Mode::Recent).then(|| self.search.recent.clone());
        let runs = popup.runs.clone();
        let (sender, mut receiver) = mpsc::unbounded();
        let search_cancel = cancel.clone();
        let work = cx.background_executor().spawn(async move {
            if mode == Mode::Run {
                if let Some(runs) = runs {
                    let query = query.to_lowercase();
                    let rows = runs
                        .iter()
                        .take_while(|_| !search_cancel.is_cancelled())
                        .filter(|entry| entry.name.to_lowercase().contains(&query))
                        .take(MAX_RESULTS)
                        .map(|entry| {
                            (
                                PickerItem::new(entry.name.clone()),
                                Target::Run(entry.clone()),
                            )
                        })
                        .collect();
                    let _ = sender.unbounded_send(rows);
                }
                return;
            }
            if mode.symbols() {
                let facts = if mode == Mode::Structure {
                    active_document
                        .filter(|_| !search_cancel.is_cancelled())
                        .and_then(|(path, snapshot)| {
                            let facts = storm_analysis::analyze(&path, &snapshot.text())?;
                            Some(Arc::new(BTreeMap::from([(path, Arc::new(facts))])))
                        })
                } else {
                    project_facts
                };
                if let Some(facts) = facts {
                    let rows =
                        symbol_results(mode, root.as_deref(), &facts, &query, &search_cancel);
                    let _ = sender.unbounded_send(rows);
                }
                return;
            }
            search_results(
                mode,
                root.as_deref(),
                &files,
                recent,
                &query,
                &search_cancel,
                |rows| {
                    let _ = sender.unbounded_send(rows);
                },
            );
        });
        popup.query_task = Some(cx.spawn(async move |entity, cx| {
            while let Some(rows) = receiver.next().await {
                if cancel.is_cancelled() {
                    break;
                }
                entity
                    .update(cx, |view, cx| {
                        if let Some(popup) = &mut view.search.popup {
                            let (items, targets) = rows.into_iter().unzip();
                            popup.targets = targets;
                            popup
                                .picker
                                .update(cx, |picker, cx| picker.set_items(items, cx));
                        }
                    })
                    .ok();
            }
            work.await;
        }));
    }

    fn scan_run_configurations(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.tree.as_ref().map(|tree| tree.root().to_path_buf()) else {
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let background_cancel = cancel.clone();
        let work = cx.background_executor().spawn(async move {
            let mut configured = storm_run::load(&root).unwrap_or_else(|error| {
                eprintln!("openstorm: cannot load run configurations: {error}");
                Vec::new()
            });
            if let Ok(discovered) = storm_run::discover(&root, &background_cancel) {
                let saved: HashSet<_> = configured
                    .iter()
                    .map(|entry| (entry.cwd.clone(), entry.name.clone()))
                    .collect();
                configured.extend(
                    discovered
                        .configurations
                        .into_iter()
                        .filter(|entry| !saved.contains(&(entry.cwd.clone(), entry.name.clone()))),
                );
            }
            configured
        });
        let scan = cx.spawn(async move |entity, cx| {
            let runs = work.await;
            entity
                .update(cx, |view, cx| {
                    if let Some(popup) = &mut view.search.popup {
                        popup.runs = Some(Arc::new(runs));
                        view.refresh_search(cx);
                    }
                })
                .ok();
        });
        if let Some(popup) = &mut self.search.popup {
            popup.run_scan = Some((cancel, scan));
        }
    }

    pub(super) fn refresh_symbol_search(&mut self, cx: &mut Context<Self>) {
        if self.search.popup.as_ref().is_some_and(|popup| {
            matches!(
                symbol_query(popup.mode, popup.picker.read(cx).query()).0,
                Mode::Classes | Mode::Symbols
            )
        }) {
            self.refresh_search(cx);
        }
    }
}

fn symbol_query(mode: Mode, query: &str) -> (Mode, &str) {
    if mode == Mode::Everywhere {
        if let Some(query) = query.strip_prefix('@') {
            return (Mode::Symbols, query.trim_start());
        }
        if let Some(query) = query.strip_prefix('#') {
            return (Mode::Classes, query.trim_start());
        }
    }
    (mode, query)
}

fn symbol_results(
    mode: Mode,
    root: Option<&Path>,
    files: &BTreeMap<PathBuf, Arc<storm_analysis::FileFacts>>,
    query: &str,
    cancel: &Cancel,
) -> Vec<(PickerItem, Target)> {
    let query = query.trim().to_lowercase();
    let mut ranked = BinaryHeap::new();
    for (path, facts) in files {
        if cancel.is_cancelled() {
            return Vec::new();
        }
        for (index, binding) in facts.bindings.iter().enumerate() {
            if binding.flags.is_import()
                || (mode == Mode::Classes && !binding.flags.is_class())
                || (mode == Mode::Symbols && binding.scope != storm_analysis::ScopeId(0))
            {
                continue;
            }
            let name = binding.name.text.to_lowercase();
            let score = if query.is_empty() || name == query {
                0
            } else if name.starts_with(&query) {
                1
            } else if name.contains(&query) {
                2
            } else {
                continue;
            };
            let order = if mode == Mode::Structure {
                binding.name.range.start
            } else {
                0
            };
            ranked.push((score, order, &binding.name.text, path, index));
            if ranked.len() > MAX_RESULTS {
                ranked.pop();
            }
        }
    }
    ranked
        .into_sorted_vec()
        .into_iter()
        .map(|(_, _, title, path, index)| {
            let binding = &files[path].bindings[index];
            let display_path = root
                .and_then(|root| path.strip_prefix(root).ok())
                .unwrap_or(path);
            let label = if mode == Mode::Structure {
                title.clone()
            } else {
                format!("{title} · {}", display_path.display())
            };
            (
                PickerItem::new(label),
                Target::Symbol(path.clone(), binding.name.clone()),
            )
        })
        .collect()
}

fn search_actions() -> Vec<Box<dyn gpui_kit::Action>> {
    storm_editor::actions::key_bindings()
        .into_iter()
        .chain(super::key_bindings())
        .chain(super::run_panel::key_bindings())
        .chain(super::navigation::key_bindings())
        .chain(super::completion::key_bindings())
        .chain(super::type_information::key_bindings())
        .chain(super::problems::key_bindings())
        .chain(super::refactor::key_bindings())
        .chain(super::quick_fixes::key_bindings())
        .map(|binding| binding.action().boxed_clone())
        .chain(editor_panes::actions())
        .collect()
}

fn action_label(name: &str) -> String {
    let name = name.rsplit_once("::").map_or(name, |(_, name)| name);
    match name {
        "SplitVertically" => return "Split Right".into(),
        "SplitHorizontally" => return "Split Down".into(),
        "NextSplitter" => return "Go to Next Splitter".into(),
        _ => {}
    }
    let mut label = String::new();
    let mut previous_lowercase = false;
    for ch in name.chars() {
        if previous_lowercase && ch.is_ascii_uppercase() {
            label.push(' ');
        }
        label.push(ch);
        previous_lowercase = ch.is_ascii_lowercase();
    }
    label
}

fn search_results(
    mode: Mode,
    root: Option<&Path>,
    files: &Snapshot,
    recent: Option<VecDeque<PathBuf>>,
    query: &str,
    cancel: &Cancel,
    mut send: impl FnMut(Vec<(PickerItem, Target)>),
) {
    if let Some(recent) = recent {
        let query = query.to_lowercase();
        send(
            recent
                .into_iter()
                .filter_map(|path| {
                    let label = root
                        .and_then(|root| path.strip_prefix(root).ok())
                        .unwrap_or(&path)
                        .to_string_lossy()
                        .into_owned();
                    label
                        .to_lowercase()
                        .contains(&query)
                        .then(|| (PickerItem::new(label), Target::File(path)))
                })
                .collect(),
        );
        return;
    }
    let mut actions = Vec::new();
    if mode != Mode::Files {
        let query = query.to_lowercase();
        for binding in search_actions() {
            let name = binding.name();
            let label = action_label(name);
            if label.to_ascii_lowercase().contains(&query) {
                actions.push((label, name));
            }
        }
        actions.sort_by(|(a, _), (b, _)| a.cmp(b));
    }
    let rows = |found: &[Match]| {
        let files = found.iter().filter_map(|matched| {
            let root = root?;
            Some((
                PickerItem::new(matched.entry.as_str().to_owned()),
                Target::File(root.join(matched.entry.relative_path())),
            ))
        });
        let actions = actions
            .iter()
            .map(|(label, name)| (PickerItem::new(label.clone()), Target::Action(name)));
        files.chain(actions).take(MAX_RESULTS).collect()
    };
    if mode == Mode::Actions || root.is_none() {
        send(rows(&[]));
        return;
    }
    storm_search::search(files, query, MAX_RESULTS, cancel, |batch| {
        if !cancel.is_cancelled() {
            send(rows(&batch.matches));
        }
    });
}

pub(super) fn perf_first_file<T>(
    root: &Path,
    files: &Snapshot,
    query: &str,
    first_result: impl FnOnce() -> T,
) -> Option<T> {
    let cancel = Cancel::new();
    let mut first = None;
    let mut first_result = Some(first_result);
    search_results(
        Mode::Everywhere,
        Some(root),
        files,
        None,
        query,
        &cancel,
        |rows| {
            if rows
                .iter()
                .any(|(_, target)| matches!(target, Target::File(_)))
            {
                first = first_result.take().map(|record| record());
                cancel.cancel();
            }
        },
    );
    first
}

#[cfg(test)]
mod tests {
    use std::fs;

    use gpui_kit::{Modifiers, TestAppContext, VisualTestContext, WindowHandle};

    use super::*;

    async fn project(cx: &mut TestAppContext, name: &str) -> (PathBuf, WindowHandle<MainWindow>) {
        let root = crate::tests::temp_project(name);
        fs::write(root.join("alpha.ts"), "first").unwrap();
        fs::write(root.join("beta.ts"), "second").unwrap();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        (root, open.await.unwrap())
    }

    fn assert_listing(
        cx: &mut TestAppContext,
        window: WindowHandle<MainWindow>,
        root: &Path,
        present: &[&str],
        absent: &[&str],
    ) {
        cx.run_until_parked();
        let fresh = storm_search::scan(root, &Cancel::new()).unwrap().snapshot();
        window
            .update(cx, |view, _, cx| {
                assert!(view.search.indexing.is_none());
                assert!(!view.search.rebuild);
                assert!(view.search.pending.is_empty());
                let (base, files) = view.project_find_inputs().unwrap();
                assert_eq!(base, root);
                assert_eq!(files, fresh);
                let popup = view.search.popup.as_ref().unwrap();
                assert!(popup.mode == Mode::Files);
                let targets: Vec<_> = popup
                    .targets
                    .iter()
                    .map(|target| match target {
                        Target::File(path) => path.clone(),
                        _ => panic!("unexpected Go to File result"),
                    })
                    .collect();
                let expected: Vec<_> = storm_search::rank(&fresh, "", MAX_RESULTS)
                    .iter()
                    .map(|item| root.join(item.entry.relative_path()))
                    .collect();
                assert_eq!(targets, expected);
                assert_eq!(popup.picker.read(cx).item_count(), targets.len());
                for path in present {
                    assert!(targets.contains(&root.join(path)), "missing {path}");
                }
                for path in absent {
                    assert!(!targets.contains(&root.join(path)), "unexpected {path}");
                }
            })
            .unwrap();
    }

    fn assert_invalidated(view: &MainWindow, cx: &Context<MainWindow>) {
        assert!(view.project_find_inputs().unwrap().1.is_empty());
        let popup = view.search.popup.as_ref().unwrap();
        assert!(popup.targets.is_empty());
        assert_eq!(popup.picker.read(cx).item_count(), 0);
    }

    fn activate(cx: &mut TestAppContext, handle: WindowHandle<MainWindow>) {
        handle
            .update(cx, |_, window, _| window.activate_window())
            .unwrap();
        cx.run_until_parked();
        handle
            .update(cx, |view, _, _| assert!(view.runtime.active))
            .unwrap();
    }

    struct OtherProject {
        root: PathBuf,
        handle: WindowHandle<MainWindow>,
        files: Snapshot,
    }

    impl OtherProject {
        async fn open(cx: &mut TestAppContext, name: &str) -> Self {
            let root = crate::tests::temp_project(name);
            fs::write(root.join("stable.ts"), "unchanged").unwrap();
            let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
            cx.run_until_parked();
            let handle = open.await.unwrap();
            activate(cx, handle);
            cx.simulate_keystrokes(handle.into(), "shift-cmd-o");
            assert_listing(cx, handle, &root, &["stable.ts"], &[]);
            let files = handle
                .update(cx, |view, _, _| view.search.index.snapshot())
                .unwrap();
            Self {
                root,
                handle,
                files,
            }
        }

        fn assert_unchanged(&self, cx: &mut TestAppContext, active: bool) {
            self.handle
                .update(cx, |view, _, cx| {
                    assert_eq!(view.runtime.active, active);
                    assert!(view.search.indexing.is_none());
                    assert!(view.search.pending.is_empty());
                    assert!(!view.search.rebuild);
                    let (root, files) = view.project_find_inputs().unwrap();
                    assert_eq!(root, self.root);
                    assert!(Arc::ptr_eq(&files, &self.files));
                    let popup = view.search.popup.as_ref().unwrap();
                    assert!(popup.mode == Mode::Files);
                    assert_eq!(popup.picker.read(cx).item_count(), 1);
                    assert!(matches!(
                        popup.targets.as_slice(),
                        [Target::File(path)] if path == &root.join("stable.ts")
                    ));
                })
                .unwrap();
        }

        fn assert_deferred(&self, cx: &mut TestAppContext, handle: WindowHandle<MainWindow>) {
            handle
                .update(cx, |view, _, cx| {
                    assert!(!view.runtime.active);
                    assert!(view.search.indexing.is_none());
                    assert!(view.search.rebuild);
                    assert_invalidated(view, cx);
                })
                .unwrap();
            self.assert_unchanged(cx, true);
        }
    }

    #[gpui_kit::test]
    async fn search_deferred_ignore(cx: &mut TestAppContext) {
        let root = crate::tests::temp_project("search-deferred-ignore");
        let nested = root.join("src");
        fs::create_dir_all(nested.join("generated")).unwrap();
        fs::create_dir_all(nested.join("dist")).unwrap();
        for path in [
            "root.ts",
            "src/λ.ts",
            "src/keep.ts",
            "src/.env",
            "src/generated/keep.ts",
            "src/dist/output.ts",
        ] {
            fs::write(root.join(path), "unchanged").unwrap();
        }
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        let other = OtherProject::open(cx, "search-deferred-peer").await;
        activate(cx, window);
        cx.simulate_keystrokes(window.into(), "shift-cmd-o");
        let all = ["root.ts", "src/λ.ts", "src/keep.ts", "src/.env"];
        let excluded = ["src/dist/output.ts"];
        assert_listing(cx, window, &root, &all, &excluded);

        for name in [".gitignore", ".ignore"] {
            let rule = nested.join(name);
            let first = "*.ts\n!keep.ts\ngenerated/\n!generated/keep.ts\n";
            let second = "keep.ts\n.env\n";
            for (kind, contents, deferred) in [
                (ChangeKind::Created, first, true),
                (ChangeKind::Modified, second, true),
                (ChangeKind::Modified, first, false),
                (ChangeKind::Removed, "", true),
            ] {
                if deferred {
                    activate(cx, other.handle);
                    other.assert_unchanged(cx, true);
                }
                if kind == ChangeKind::Removed {
                    fs::remove_file(&rule).unwrap();
                } else {
                    fs::write(&rule, contents).unwrap();
                }
                let change = FileChange {
                    path: rule.clone(),
                    kind,
                };
                cx.update(|cx| crate::apply_changes(&[change], cx));
                if deferred {
                    other.assert_deferred(cx, window);
                    cx.run_until_parked();
                    other.assert_deferred(cx, window);
                    activate(cx, window);
                } else {
                    window
                        .update(cx, |view, _, cx| {
                            assert!(view.search.indexing.is_some());
                            assert_invalidated(view, cx);
                        })
                        .unwrap();
                }
                if contents == first {
                    assert_listing(
                        cx,
                        window,
                        &root,
                        &["root.ts", "src/keep.ts", "src/.env"],
                        &["src/λ.ts", "src/generated/keep.ts", "src/dist/output.ts"],
                    );
                } else if contents == second {
                    assert_listing(
                        cx,
                        window,
                        &root,
                        &["root.ts", "src/λ.ts"],
                        &["src/keep.ts", "src/.env", "src/dist/output.ts"],
                    );
                } else {
                    assert_listing(cx, window, &root, &all, &excluded);
                }
                other.assert_unchanged(cx, false);
            }
        }
        fs::remove_dir_all(other.root).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn search_ignore_mounted_find(cx: &mut TestAppContext) {
        let root = crate::tests::temp_project("search-ignore-find");
        let rule = root.join(".ignore");
        fs::write(&rule, "beta.ts\n").unwrap();
        for name in ["alpha.ts", "beta.ts", "other.js"] {
            fs::write(root.join(name), "need").unwrap();
        }
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        let other = OtherProject::open(cx, "search-ignore-find-peer").await;
        activate(cx, window);
        cx.simulate_keystrokes(window.into(), "shift-cmd-f n e e d");
        cx.simulate_keystrokes(window.into(), "tab * . t s tab");
        cx.run_until_parked();
        let panel = window
            .update(cx, |view, _, cx| {
                let panel = &view.project_find.as_ref().unwrap().0;
                let expected = Some(root.join("alpha.ts"));
                panel.read(cx).assert_ignore_results(expected, cx);
                panel.clone()
            })
            .unwrap();

        activate(cx, other.handle);
        fs::write(&rule, "alpha.ts\n").unwrap();
        let change = FileChange {
            path: rule,
            kind: ChangeKind::Modified,
        };
        cx.update(|cx| crate::apply_changes(&[change], cx));
        cx.run_until_parked();
        let (release, hold) = futures::channel::oneshot::channel();
        window
            .update(cx, |view, _, cx| {
                assert!(!view.runtime.active);
                assert!(view.search.rebuild);
                assert!(view.search.indexing.is_none());
                panel.read(cx).assert_ignore_results(None, cx);
                view.search.hold_index = Some(hold);
            })
            .unwrap();
        activate(cx, window);
        cx.simulate_keystrokes(window.into(), "enter");
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                assert!(view.search.indexing.is_some());
                assert_eq!(view.project_find.as_ref().unwrap().0, panel);
                assert!(view.tabs().active_path().is_none());
                panel.read(cx).assert_ignore_results(None, cx);
            })
            .unwrap();

        release.send(()).unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                assert!(view.search.indexing.is_none());
                assert_eq!(view.project_find.as_ref().unwrap().0, panel);
                let expected = Some(root.join("beta.ts"));
                panel.read(cx).assert_ignore_results(expected, cx);
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "enter");
        cx.run_until_parked();
        window
            .update(cx, |view, _, _| {
                assert!(view.project_find.is_none());
                let target = root.join("beta.ts");
                assert_eq!(view.tabs().active_path(), Some(target.as_path()));
            })
            .unwrap();
        other.assert_unchanged(cx, false);
        fs::remove_dir_all(other.root).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn search_ignore_in_flight(cx: &mut TestAppContext) {
        let (root, window) = project(cx, "search-ignore-in-flight").await;
        let other = OtherProject::open(cx, "search-in-flight-peer").await;
        activate(cx, window);
        cx.simulate_keystrokes(window.into(), "shift-cmd-o");
        assert_listing(cx, window, &root, &["alpha.ts", "beta.ts"], &[]);
        let rule = root.join(".ignore");
        let change = |path: PathBuf, kind| FileChange { path, kind };
        let held = storm_search::scan(&root, &Cancel::new()).unwrap();
        fs::write(&rule, "alpha.ts\n").unwrap();
        let old = window
            .update(cx, |view, _, _| {
                // A finished worker still owns the slot until its callback runs.
                view.search.indexing = Some(Task::ready(()));
                view.search.index_cancel = Cancel::new();
                view.search.index_cancel.clone()
            })
            .unwrap();
        let created = change(rule.clone(), ChangeKind::Created);
        cx.update(|cx| crate::apply_changes(&[created], cx));
        window
            .update(cx, |view, _, cx| {
                assert!(old.is_cancelled());
                assert!(view.search.rebuild);
                assert_invalidated(view, cx);
                view.finish_project_index(Ok(held), cx);
                assert!(view.search.indexing.is_some());
                assert_invalidated(view, cx);
            })
            .unwrap();
        assert_listing(cx, window, &root, &["beta.ts"], &["alpha.ts"]);

        other.assert_unchanged(cx, false);
        let previous = window
            .update(cx, |view, _, _| view.search.index.snapshot())
            .unwrap();
        let unrelated = root.with_file_name("other").join(".gitignore");
        let edits = [
            change(root.join("beta.ts"), ChangeKind::Modified),
            change(unrelated, ChangeKind::Created),
        ];
        cx.update(|cx| crate::apply_changes(&edits, cx));
        window
            .update(cx, |view, _, _| {
                assert!(view.search.indexing.is_none());
                assert!(!view.search.rebuild);
                assert!(Arc::ptr_eq(&previous, &view.search.index.snapshot()));
            })
            .unwrap();

        fs::write(&rule, "beta.ts\n").unwrap();
        let modified = change(rule.clone(), ChangeKind::Modified);
        cx.update(|cx| crate::apply_changes(&[modified], cx));
        let active = window
            .update(cx, |view, _, cx| {
                assert!(view.search.indexing.is_some());
                assert_invalidated(view, cx);
                view.search.index_cancel.clone()
            })
            .unwrap();
        activate(cx, other.handle);
        assert!(active.is_cancelled());
        other.assert_unchanged(cx, true);
        fs::write(&rule, "*.js\n").unwrap();
        let modified = change(rule, ChangeKind::Modified);
        cx.update(|cx| crate::apply_changes(&[modified], cx));
        other.assert_deferred(cx, window);
        cx.run_until_parked();
        other.assert_deferred(cx, window);
        cx.update(crate::project_runtime::on_memory_pressure);
        cx.run_until_parked();
        other.assert_deferred(cx, window);

        let added = root.join("added.ts");
        let removed = root.join("beta.ts");
        fs::write(&added, "added").unwrap();
        fs::remove_file(&removed).unwrap();
        fs::write(root.join("ignored.js"), "hidden").unwrap();
        let mut events = vec![
            change(added, ChangeKind::Created),
            change(removed, ChangeKind::Removed),
        ];
        for i in 2..MAX_DEFERRED_FILE_EVENTS {
            events.push(change(root.join(format!("old-{i}")), ChangeKind::Removed));
        }
        for batch in events.chunks(512) {
            cx.update(|cx| crate::apply_changes(batch, cx));
            other.assert_deferred(cx, window);
        }
        window
            .update(cx, |view, _, _| {
                assert_eq!(view.search.pending.len(), MAX_DEFERRED_FILE_EVENTS);
            })
            .unwrap();
        let extra = change(root.join("ignored.js"), ChangeKind::Created);
        cx.update(|cx| crate::apply_changes(&[extra], cx));
        window
            .update(cx, |view, _, _| assert!(view.search.pending.is_empty()))
            .unwrap();
        cx.run_until_parked();
        other.assert_deferred(cx, window);
        activate(cx, window);
        assert_listing(
            cx,
            window,
            &root,
            &["alpha.ts", "added.ts"],
            &["beta.ts", "ignored.js"],
        );
        other.assert_unchanged(cx, false);
        fs::remove_dir_all(other.root).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn interrupted_directory_update_rebuilds_on_focus(cx: &mut TestAppContext) {
        let (root, window) = project(cx, "index-refocus").await;
        let folder = root.join("new");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("one.ts"), "first").unwrap();
        fs::write(folder.join("two.ts"), "second").unwrap();
        window
            .update(cx, |view, _, cx| {
                view.search.pending.push(FileEvent::Created(folder));
                view.update_project_index(cx);
                view.project_activation_changed(false, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                assert!(view.search.rebuild);
                assert!(view.search.indexing.is_none());
                assert!(!view.search.index.contains(Path::new("new/one.ts")));
                view.project_activation_changed(true, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, _| {
                assert!(!view.search.rebuild);
                assert!(view.search.index.contains(Path::new("alpha.ts")));
                assert!(view.search.index.contains(Path::new("new/one.ts")));
                assert!(view.search.index.contains(Path::new("new/two.ts")));
            })
            .unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn focus_change_keeps_a_completed_index_until_pressure_evicts_it(
        cx: &mut TestAppContext,
    ) {
        let (root, window) = project(cx, "index-completion-after-focus").await;
        window
            .update(cx, |view, _, cx| {
                view.project_activation_changed(false, cx);
                let completed = FileIndex::from_relative_paths(["finished.ts".into()]);
                view.finish_project_index(Ok(completed.clone()), cx);
                assert!(view.search.index.contains(Path::new("finished.ts")));
                assert!(!view.search.rebuild);

                view.evict_background_indexes(cx);
                view.finish_project_index(Ok(completed), cx);
                assert!(view.search.index.is_empty());
                assert!(view.search.rebuild);
            })
            .unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn symbol_picker_jumps_to_unicode_file_and_outline_follows_saves(
        cx: &mut TestAppContext,
    ) {
        let (root, window) = project(cx, "symbol-navigation").await;
        let path = root.join("api.ts");
        let source = "// 🚀\r\nexport class Rocket {}\r\nexport function launch() {}";
        fs::write(&path, format!("\u{feff}{source}")).unwrap();
        let rocket = source[..source.find("Rocket").unwrap()].chars().count();
        let launch = source[..source.find("launch").unwrap()].chars().count();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.dispatch_action(GoToClass);
        cx.simulate_keystrokes("r o c k");
        window
            .update(&mut cx, |view, _, _| {
                assert!(matches!(
                    &view.search.popup.as_ref().unwrap().targets[..],
                    [Target::Symbol(found, name)] if found == &path && name.text == "Rocket"
                ));
            })
            .unwrap();
        cx.simulate_keystrokes("enter");
        window
            .update(&mut cx, |view, _, cx| {
                let editor = view.editor().unwrap();
                assert_eq!(view.tabs().active_path(), Some(path.as_path()));
                assert_eq!(editor.read(cx).caret(), rocket);
                assert_eq!(
                    view.breadcrumb_symbol(view.panes.active(), cx).as_deref(),
                    Some("Rocket")
                );
                editor.update(cx, |editor, cx| editor.select_to(launch, false, cx));
                assert_eq!(
                    view.breadcrumb_symbol(view.panes.active(), cx).as_deref(),
                    Some("launch")
                );
                editor.update(cx, |editor, cx| {
                    let source = editor.buffer().rope().clone();
                    assert!(editor.apply_replacements(
                        &source,
                        vec![(launch..launch + 6, "liftoff".into())],
                        cx
                    ));
                });
            })
            .unwrap();
        cx.dispatch_action(FileStructure);
        cx.simulate_keystrokes("l i f t");
        window
            .update(&mut cx, |view, _, _| {
                assert!(matches!(
                    &view.search.popup.as_ref().unwrap().targets[..],
                    [Target::Symbol(found, name)] if found == &path && name.text == "liftoff"
                ));
            })
            .unwrap();
        cx.simulate_keystrokes("enter cmd-s");
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("function liftoff")
        );
        window
            .update(&mut cx, |view, _, cx| {
                view.apply_changes(
                    &[FileChange {
                        path: path.clone(),
                        kind: ChangeKind::Modified,
                    }],
                    cx,
                );
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |view, window, cx| {
                assert_eq!(
                    view.breadcrumb_symbol(view.panes.active(), cx).as_deref(),
                    Some("liftoff")
                );
                view.open_search(Mode::Everywhere, window, cx);
            })
            .unwrap();
        cx.simulate_keystrokes("@ l i f t");
        window
            .update(&mut cx, |view, _, _| {
                assert!(matches!(
                    &view.search.popup.as_ref().unwrap().targets[..],
                    [Target::Symbol(found, name)] if found == &path && name.text == "liftoff"
                ));
            })
            .unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn double_shift_finds_and_opens_files_and_escape_restores_the_editor(
        cx: &mut TestAppContext,
    ) {
        let (root, window) = project(cx, "project-search").await;
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        for _ in 0..2 {
            cx.simulate_modifiers_change(Modifiers {
                shift: true,
                ..Modifiers::none()
            });
            cx.simulate_modifiers_change(Modifiers::none());
        }
        window
            .update(&mut cx, |view, _, _| {
                assert!(
                    view.search
                        .popup
                        .as_ref()
                        .is_some_and(|popup| popup.mode == Mode::Everywhere)
                );
            })
            .unwrap();
        cx.simulate_keystrokes("b e t a");
        window.update(&mut cx, |view, _, _| {
            assert!(matches!(view.search.popup.as_ref().unwrap().targets.first(), Some(Target::File(path)) if path == &root.join("beta.ts")));
        }).unwrap();
        cx.simulate_keystrokes("enter");
        window
            .update(&mut cx, |view, _, _| {
                assert_eq!(
                    view.tabs().active_path(),
                    Some(root.join("beta.ts").as_path())
                );
            })
            .unwrap();
        cx.simulate_keystrokes("shift-cmd-o escape x");
        window
            .update(&mut cx, |view, window, cx| {
                assert!(view.search.picker().is_none());
                let editor = view.editor().unwrap().read(cx);
                assert!(editor.focus_handle().is_focused(window));
                assert_eq!(editor.buffer().rope().to_string(), "xsecond");
            })
            .unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn find_action_dispatches_save_and_recent_files_are_newest_first(
        cx: &mut TestAppContext,
    ) {
        let (root, window) = project(cx, "project-recent").await;
        cx.simulate_keystrokes(window.into(), "shift-cmd-o a l p h a");
        cx.simulate_keystrokes(window.into(), "enter");
        cx.simulate_keystrokes(window.into(), "shift-cmd-o b e t a");
        cx.simulate_keystrokes(window.into(), "enter");
        cx.simulate_keystrokes(window.into(), "x shift-cmd-a s a v e");
        cx.simulate_keystrokes(window.into(), "enter");
        assert_eq!(fs::read_to_string(root.join("beta.ts")).unwrap(), "xsecond");
        cx.simulate_keystrokes(window.into(), "cmd-e");
        window
            .update(cx, |view, _, _| {
                let targets = &view.search.popup.as_ref().unwrap().targets;
                assert!(matches!(&targets[0], Target::File(path) if path == &root.join("beta.ts")));
                assert!(
                    matches!(&targets[1], Target::File(path) if path == &root.join("alpha.ts"))
                );
            })
            .unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn file_events_update_the_open_picker_index(cx: &mut TestAppContext) {
        let (root, window) = project(cx, "project-search-update").await;
        let added = root.join("new.ts");
        let removed = root.join("alpha.ts");
        fs::write(&added, "new").unwrap();
        fs::remove_file(&removed).unwrap();
        cx.simulate_keystrokes(window.into(), "shift-cmd-o");
        window
            .update(cx, |view, _, cx| {
                view.update_index_for_changes(
                    &[
                        FileChange {
                            path: added,
                            kind: ChangeKind::Created,
                        },
                        FileChange {
                            path: removed,
                            kind: ChangeKind::Removed,
                        },
                    ],
                    cx,
                );
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, _| {
                assert!(view.search.index.contains(Path::new("new.ts")));
                assert!(!view.search.index.contains(Path::new("alpha.ts")));
                assert_eq!(view.search.popup.as_ref().unwrap().targets.len(), 2);
            })
            .unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}
