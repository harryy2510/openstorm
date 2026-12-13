//! The project picker and its background file index. The editor's command bindings are
//! reused so the same action runs from the keyboard and from Find Action.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures::{StreamExt as _, channel::mpsc};
use gpui_kit::{
    AppContext as _, Context, Entity, KeyBinding, ModifiersChangedEvent, Subscription, Task,
    Window, actions,
};
use storm_search::{Cancel, FileEvent, FileIndex, Match, Snapshot};
use storm_ui::{Picker, PickerEvent, PickerItem};
use storm_workspace::{ChangeKind, FileChange};

use super::{MainWindow, editor_panes};

actions!(openstorm, [GoToFile, FindAction, RecentFiles]);

const MAX_RESULTS: usize = 100;
const MAX_RECENT: usize = 50;
const DOUBLE_TAP: Duration = Duration::from_millis(300);

pub(super) fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("shift-cmd-o", GoToFile, Some(MainWindow::KEY_CONTEXT)),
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
}

enum Target {
    File(PathBuf),
    Action(&'static str),
}

struct Popup {
    mode: Mode,
    picker: Entity<Picker>,
    _events: Subscription,
    targets: Vec<Target>,
    cancel: Cancel,
    query_task: Option<Task<()>>,
}

impl Drop for Popup {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[derive(Default)]
pub(super) struct ProjectSearch {
    root: Option<PathBuf>,
    index: FileIndex,
    indexing: Option<Task<()>>,
    index_cancel: Cancel,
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
        self.search.root = Some(root.clone());
        let cancel = self.search.index_cancel.clone();
        let work = cx
            .background_executor()
            .spawn(async move { storm_search::scan(&root, &cancel) });
        self.search.indexing = Some(cx.spawn(async move |entity, cx| {
            let index = work.await;
            entity
                .update(cx, |view, cx| {
                    view.search.indexing = None;
                    match index {
                        Ok(index) => view.search.index = index,
                        Err(error) => eprintln!("openstorm: cannot index project files: {error}"),
                    }
                    view.update_project_index(cx);
                    view.refresh_search(cx);
                    view.refresh_project_find(cx);
                })
                .ok();
        }));
    }

    pub(super) fn update_index_for_changes(
        &mut self,
        changes: &[FileChange],
        cx: &mut Context<Self>,
    ) {
        let Some(root) = &self.search.root else {
            return;
        };
        self.search.pending.extend(
            changes
                .iter()
                .filter(|event| event.path.starts_with(root))
                .filter_map(|event| match event.kind {
                    ChangeKind::Created => Some(FileEvent::Created(event.path.clone())),
                    ChangeKind::Removed => Some(FileEvent::Removed(event.path.clone())),
                    ChangeKind::Modified => None,
                }),
        );
        self.update_project_index(cx);
    }

    fn update_project_index(&mut self, cx: &mut Context<Self>) {
        if self.search.indexing.is_some() || self.search.pending.is_empty() {
            return;
        }
        let Some(root) = self.search.root.clone() else {
            return;
        };
        let mut index = self.search.index.clone();
        let pending = std::mem::take(&mut self.search.pending);
        let cancel = self.search.index_cancel.clone();
        let work = cx.background_executor().spawn(async move {
            for event in pending {
                if cancel.is_cancelled() {
                    break;
                }
                index.apply(&root, &event);
            }
            index
        });
        self.search.indexing = Some(cx.spawn(async move |entity, cx| {
            let index = work.await;
            entity
                .update(cx, |view, cx| {
                    view.search.indexing = None;
                    view.search.index = index;
                    view.update_project_index(cx);
                    view.refresh_search(cx);
                    view.refresh_project_find(cx);
                })
                .ok();
        }));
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
        self.project_find = None;
        let theme = storm_ui::Theme::from_appearance(window.appearance());
        let picker = cx.new(|cx| Picker::new(theme, cx));
        let subscription =
            cx.subscribe_in(&picker, window, |view, _, event, window, cx| match event {
                PickerEvent::QueryChanged(_) => view.refresh_search(cx),
                PickerEvent::Confirmed(index) => view.confirm_search(*index, window, cx),
                PickerEvent::Dismissed => view.close_search(window, cx),
            });
        let focus = picker.read(cx).focus_handle().clone();
        self.search.popup = Some(Popup {
            mode,
            picker,
            _events: subscription,
            targets: Vec::new(),
            cancel: Cancel::new(),
            query_task: None,
        });
        window.focus(&focus, cx);
        self.refresh_search(cx);
        cx.notify();
    }

    pub(super) fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.popup = None;
        self.focus_active(window, cx);
        cx.notify();
    }

    fn confirm_search(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(popup) = &mut self.search.popup else {
            return;
        };
        if index >= popup.targets.len() {
            return;
        }
        let target = popup.targets.swap_remove(index);
        self.close_search(window, cx);
        match target {
            Target::File(path) => self.open_file(path, cx),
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
        let Some(popup) = &mut self.search.popup else {
            return;
        };
        popup.cancel.cancel();
        let cancel = Cancel::new();
        popup.cancel = cancel.clone();
        popup.query_task = None;
        let query = popup.picker.read(cx).query().to_owned();
        popup.targets.clear();
        popup
            .picker
            .update(cx, |picker, cx| picker.set_items(Vec::new(), cx));
        let mode = popup.mode;
        let root = self.search.root.clone();
        let files = self.search.index.snapshot();
        let recent = matches!(mode, Mode::Recent).then(|| self.search.recent.clone());
        let (sender, mut receiver) = mpsc::unbounded();
        let search_cancel = cancel.clone();
        let work = cx.background_executor().spawn(async move {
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
}

fn search_actions() -> Vec<Box<dyn gpui_kit::Action>> {
    storm_editor::actions::key_bindings()
        .into_iter()
        .chain(super::key_bindings())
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
