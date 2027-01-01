//! Project save and watcher integration for Local History.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
};

use futures::channel::mpsc;
use gpui_kit::{AppContext as _, Context, Entity};
use storm_buffer::Snapshot;
use storm_editor::Editor;
use storm_history::{History, Limits, MAX_FILE_BYTES};
use storm_workspace::{ChangeKind, FileChange, is_excluded_path};

use crate::{
    MainWindow,
    file_move::{FileIdentity, FileMove},
};

pub(super) mod panel;

pub(super) struct LocalHistory {
    root: PathBuf,
    database: PathBuf,
    state: Mutex<State>,
    committed: AtomicBool,
    list: Mutex<Option<ListUpdates>>,
    #[cfg(test)]
    move_waiting: std::sync::OnceLock<std::sync::mpsc::Sender<()>>,
}

struct ListUpdates {
    path: PathBuf,
    sender: mpsc::Sender<()>,
}

#[derive(Default)]
struct State {
    history: Option<History>,
    pending: Option<PendingMove>,
}

struct PendingMove {
    movement: FileMove,
    disk: Snapshot,
    destination_removed: bool,
}

impl LocalHistory {
    pub(super) fn configured(root: &Path) -> Option<Arc<Self>> {
        if cfg!(test) {
            return None;
        }
        let home = std::env::var_os("HOME").map(PathBuf::from)?;
        let data = if cfg!(target_os = "macos") {
            home.join("Library/Application Support/OpenStorm")
        } else {
            std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .unwrap_or_else(|| home.join(".local/share"))
                .join("openstorm")
        };
        Some(Arc::new(Self::new(root, &data.join("history"))))
    }

    fn new(root: &Path, directory: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            database: History::database_path(directory, root),
            state: Mutex::default(),
            committed: AtomicBool::new(false),
            list: Mutex::default(),
            #[cfg(test)]
            move_waiting: Default::default(),
        }
    }

    fn relative<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        let relative = path.strip_prefix(&self.root).ok()?;
        (!relative.as_os_str().is_empty()
            && !is_excluded_path(path, std::slice::from_ref(&self.root)))
        .then_some(relative)
    }

    // Workers serialize all access here. A save, panel read or subsequent move
    // can overtake the scheduled flush, so each drains the single commit first.
    fn serialized(&self) -> MutexGuard<'_, State> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if self.committed.swap(false, Ordering::Acquire)
            && let Some(pending) = state.pending.take()
            && let Err(error) = self.record_move(&mut state, pending)
        {
            eprintln!("openstorm: could not record Local History move: {error}");
        }
        state
    }

    fn store<'a>(&self, state: &'a mut State) -> storm_history::Result<&'a History> {
        if state.history.is_none() {
            state.history = Some(History::open(&self.database, Limits::default())?);
        }
        Ok(state.history.as_ref().expect("history was opened"))
    }

    fn with_history<T>(
        &self,
        read: impl FnOnce(&History) -> storm_history::Result<T>,
    ) -> storm_history::Result<T> {
        let mut state = self.serialized();
        read(self.store(&mut state)?)
    }

    pub(super) fn prepare_move<T>(
        &self,
        movement: &FileMove,
        verify: impl FnOnce() -> Result<(T, Snapshot), String>,
    ) -> Result<(T, FileIdentity), String> {
        #[cfg(test)]
        if let Some(waiting) = self.move_waiting.get() {
            assert!(self.state.try_lock().is_err());
            waiting.send(()).unwrap();
        }
        // Drain earlier writes before verification. Keep the lock through
        // rename so a watcher cannot attribute an earlier absence to this move.
        let mut state = self.serialized();
        let (baseline, disk) = verify()?;
        let identity = movement.rename(None)?;
        state.pending = Some(PendingMove {
            movement: movement.clone(),
            disk,
            destination_removed: false,
        });
        Ok((baseline, identity))
    }

    pub(super) fn cancel_move(&self) {
        self.serialized().pending = None;
    }

    fn record_move(&self, state: &mut State, pending: PendingMove) -> storm_history::Result<()> {
        let PendingMove {
            movement,
            disk,
            destination_removed,
        } = pending;
        let source = self.relative(&movement.from);
        let target = self
            .relative(&movement.to)
            .filter(|_| disk.len_bytes() <= MAX_FILE_BYTES);
        if source.is_none() && target.is_none() {
            return Ok(());
        }
        let mut bytes;
        let destination = if let Some(path) = target {
            bytes = Vec::with_capacity(disk.len_bytes());
            disk.write_to(&mut bytes)?;
            Some((path, bytes.as_slice()))
        } else {
            None
        };
        let removed = || destination_removed || missing(&movement.to);
        self.store(state)?.moved(source, destination, removed)
    }

    fn watch_versions(&self, path: PathBuf) -> mpsc::Receiver<()> {
        // One sender reserves one slot. Never take the store lock on GPUI.
        let (sender, receiver) = mpsc::channel(0);
        let mut list = self.list.lock().unwrap_or_else(|error| error.into_inner());
        *list = Some(ListUpdates { path, sender });
        receiver
    }

    fn saved(&self, snapshot: &Snapshot, path: &Path) -> storm_history::Result<()> {
        let Some(relative) = self.relative(path) else {
            return Ok(());
        };
        if snapshot.len_bytes() > MAX_FILE_BYTES {
            return Ok(());
        }
        let mut bytes = Vec::with_capacity(snapshot.len_bytes());
        snapshot.write_to(&mut bytes)?;
        self.with_history(|history| {
            let saved = history.saved(relative, &bytes)?.is_some();
            if saved {
                let mut list = self.list.lock().unwrap_or_else(|error| error.into_inner());
                if let Some(updates) = list.as_mut()
                    && updates.path == relative
                {
                    // A full channel already has a refresh pending. A closed panel needs none.
                    let _ = updates.sender.try_send(());
                }
            }
            if missing(path) {
                history.deleted(relative)?;
            }
            Ok(())
        })
    }

    fn removed(&self, paths: &[PathBuf]) -> storm_history::Result<()> {
        let mut state = self.serialized();
        let roots: Vec<_> = paths.iter().filter_map(|p| self.relative(p)).collect();
        if roots.is_empty() {
            return Ok(());
        }
        // A queued save can recreate the destination before its observer
        // drains this move. Remember the gap even without a store.
        if let Some(pending) = &mut state.pending
            && let Some(to) = self.relative(&pending.movement.to)
            && roots.iter().any(|root| to.starts_with(root))
        {
            pending.destination_removed |= missing(&pending.movement.to);
        }
        if state.history.is_none() && !self.database.is_file() {
            return Ok(());
        }
        let pending = state.pending.as_ref().map(|p| p.movement.clone());
        self.store(&mut state)?.deleted_under(roots, |relative| {
            let path = self.root.join(relative);
            if let Some(movement) = &pending
                && (movement.from == path || movement.to == path)
            {
                return false;
            }
            self.relative(&path).is_some() && missing(&path)
        })
    }
}

fn missing(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

impl MainWindow {
    pub(super) fn commit_history_move(&self, cx: &mut Context<Self>) {
        if let Some(history) = self.local_history.clone() {
            history.committed.store(true, Ordering::Release);
            cx.background_spawn(async move { drop(history.serialized()) })
                .detach();
        }
    }

    pub(super) fn attach_local_history(
        &self,
        _path: &Path,
        editor: &Entity<Editor>,
        cx: &mut Context<Self>,
    ) {
        // An excluded file may later move into the project. Check the
        // actual path on each save, as well as on both ends of a move.
        let Some(history) = self.local_history.clone() else {
            return;
        };
        editor.update(cx, |editor, _| {
            editor.observe_saved(move |snapshot, path| {
                if let Err(error) = history.saved(snapshot, path) {
                    eprintln!("openstorm: could not record Local History: {error}");
                }
            });
        });
    }

    pub(super) fn update_local_history_for_changes(
        &self,
        changes: &[FileChange],
        cx: &mut Context<Self>,
    ) {
        let Some(history) = self.local_history.clone() else {
            return;
        };
        let removed: Vec<_> = changes
            .iter()
            .filter(|change| {
                change.kind == ChangeKind::Removed && history.relative(&change.path).is_some()
            })
            .map(|change| change.path.clone())
            .collect();
        if !removed.is_empty() {
            cx.background_spawn(async move {
                if let Err(error) = history.removed(&removed) {
                    eprintln!("openstorm: could not update Local History: {error}");
                }
            })
            .detach();
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{TestAppContext, VisualTestContext};

    use super::*;

    fn timeline(history: &LocalHistory, path: &Path, expected: &[Option<&[u8]>]) {
        history
            .with_history(|store| {
                let rows = store.versions(path, 10)?;
                assert_eq!(rows.len(), expected.len(), "{path:?}");
                for (row, bytes) in rows.iter().rev().zip(expected) {
                    assert_eq!(row.deleted, bytes.is_none());
                    assert_eq!(store.content(path, row.id)?.as_deref(), *bytes);
                }
                Ok(())
            })
            .unwrap();
    }

    #[gpui_kit::test]
    async fn history_folder_removed(cx: &mut TestAppContext) {
        let fixture = crate::tests::temp_project("history-folder-removed");
        let files = ["direct.txt", "nested/child.txt"];
        let bytes = b"\xef\xbb\xbfxhello\r\n".as_slice();
        let saved = Some(bytes);
        cx.update(crate::init);
        for action in ["rename", "delete"] {
            let root = fixture.join(action);
            let folder = root.join("src");
            fs::create_dir_all(folder.join("nested")).unwrap();
            let anchor = root.join("keep-open.txt");
            fs::write(&anchor, "anchor").unwrap();
            let history = Arc::new(LocalHistory::new(&root, &fixture.join("history")));
            let task = cx.update(|cx| crate::open(Some(root.clone()), cx));
            cx.run_until_parked();
            let window = task.await.unwrap();
            let mut cx = VisualTestContext::from_window(window.into(), cx);
            window
                .update(&mut cx, |view, _, cx| {
                    view.local_history = Some(history.clone());
                    view.open_file(anchor, cx);
                })
                .unwrap();
            cx.run_until_parked();

            let save_files = |cx: &mut VisualTestContext| {
                for file in files {
                    let path = folder.join(file);
                    fs::write(&path, b"\xef\xbb\xbfhello\r\n").unwrap();
                    window
                        .update(cx, |view, _, cx| view.open_file(path.clone(), cx))
                        .unwrap();
                    cx.run_until_parked();
                    cx.simulate_keystrokes("x cmd-s");
                    cx.run_until_parked();
                    assert_eq!(fs::read(&path).unwrap(), bytes);
                    cx.simulate_keystrokes("cmd-w");
                    cx.run_until_parked();
                    window
                        .update(cx, |view, _, _| assert!(!view.editors.contains_key(&path)))
                        .unwrap();
                }
            };
            save_files(&mut cx);
            history.state.lock().unwrap().history = None;
            for file in files {
                timeline(&history, &Path::new("src").join(file), &[saved]);
            }
            history.state.lock().unwrap().history = None;
            if action == "rename" {
                fs::rename(&folder, root.join("away")).unwrap();
            } else {
                fs::remove_dir_all(&folder).unwrap();
            }
            let change = FileChange {
                path: folder.clone(),
                kind: ChangeKind::Removed,
            };
            window
                .update(&mut cx, |view, _, cx| view.apply_changes(&[change], cx))
                .unwrap();
            cx.run_until_parked();
            history.state.lock().unwrap().history = None;
            for file in files {
                timeline(&history, &Path::new("src").join(file), &[saved, None]);
                timeline(&history, &Path::new("away").join(file), &[]);
            }
            fs::create_dir_all(folder.join("nested")).unwrap();
            save_files(&mut cx);
            save_files(&mut cx);
            history.state.lock().unwrap().history = None;
            for file in files {
                let path = Path::new("src").join(file);
                timeline(&history, &path, &[saved, None, saved]);
            }
        }
        fs::remove_dir_all(fixture).unwrap();
    }

    #[test]
    fn history_folder_overlap() {
        let fixture = crate::tests::temp_project("history-folder-overlap");
        for reverse in [false, true] {
            let root = fixture.join(reverse.to_string());
            let folder = root.join("src");
            let directory = fixture.join("history");
            let history = LocalHistory::new(&root, &directory);
            let other = LocalHistory::new(&fixture.join("other"), &directory);
            let saved = Some(b"old".as_slice());
            let seed = |history: &LocalHistory, file: &Path| {
                history
                    .with_history(|store| store.saved(file, b"old"))
                    .unwrap();
            };
            let nested = Path::new("src/sub/child");
            let sibling = Path::new("src-old/child");
            let excluded = Path::new("src/node_modules/child");
            let deleted = Path::new("src/deleted");
            let recreated = Path::new("src/recreated");
            let absent = Path::new("src/absent");
            let blocked = Path::new("src/blocked/child");
            seed(&other, nested);
            for path in [nested, sibling, excluded, deleted] {
                seed(&history, path);
            }
            history
                .with_history(|store| store.deleted(deleted))
                .unwrap()
                .unwrap();
            let mut batch = vec![
                folder.clone(),
                folder.clone(),
                folder.join("sub"),
                root.join(nested),
                folder.join("unknown"),
                other.root.join("src"),
            ];
            if reverse {
                batch.reverse();
            }
            history.removed(&batch).unwrap();
            batch.reverse();
            history.removed(&batch).unwrap();
            timeline(&history, nested, &[saved, None]);
            timeline(&history, deleted, &[saved, None]);
            timeline(&history, sibling, &[saved]);
            timeline(&history, excluded, &[saved]);
            timeline(&history, Path::new("src/unknown"), &[]);
            timeline(&other, nested, &[saved]);

            fs::create_dir_all(&folder).unwrap();
            for path in [recreated, absent] {
                fs::write(root.join(path), "old").unwrap();
                seed(&history, path);
            }
            fs::remove_dir_all(&folder).unwrap();
            fs::create_dir(&folder).unwrap();
            fs::write(root.join(recreated), "back").unwrap();
            seed(&history, blocked);
            fs::write(folder.join("blocked"), "not a directory").unwrap();
            history.removed(std::slice::from_ref(&folder)).unwrap();
            timeline(&history, recreated, &[saved]);
            timeline(&history, absent, &[saved, None]);
            timeline(&history, blocked, &[saved]);

            #[cfg(unix)]
            {
                use std::os::unix::{ffi::OsStrExt as _, fs::symlink};

                let raw = Path::new(std::ffi::OsStr::from_bytes(b"src/\xff"));
                let link = Path::new("src/dangling");
                seed(&history, raw);
                seed(&history, link);
                symlink("missing", root.join(link)).unwrap();
                history.removed(std::slice::from_ref(&folder)).unwrap();
                timeline(&history, raw, &[saved, None]);
                timeline(&history, link, &[saved]);
            }
        }
        fs::remove_dir_all(fixture).unwrap();
    }

    #[gpui_kit::test]
    async fn saves_preserve_file_bytes_and_a_watcher_deletion_retains_the_version(
        cx: &mut TestAppContext,
    ) {
        let fixture = crate::tests::temp_project("local-history");
        let root = fixture.join("project");
        fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let path = root.join("log.txt");
        let relative = Path::new("log.txt");
        fs::write(&path, b"\xef\xbb\xbfhello\r\n").unwrap();
        let history = Arc::new(LocalHistory::new(&root, &fixture.join("history")));

        cx.update(crate::init);
        let task = cx.update(|cx| crate::open(Some(root), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        window
            .update(&mut cx, |view, _, cx| {
                view.local_history = Some(history.clone());
                view.open_file(path.clone(), cx);
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes("x");
        assert!(!history.database.exists());
        cx.simulate_keystrokes("cmd-s cmd-s");
        cx.run_until_parked();

        let saved = history
            .with_history(|stored| {
                let versions = stored.versions(relative, 10)?;
                assert_eq!(versions.len(), 1);
                assert_eq!(
                    stored.content(relative, versions[0].id)?.unwrap(),
                    b"\xef\xbb\xbfxhello\r\n"
                );
                Ok(versions[0].id)
            })
            .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"\xef\xbb\xbfxhello\r\n");

        fs::remove_file(&path).unwrap();
        window
            .update(&mut cx, |view, _, cx| {
                view.apply_changes(
                    &[FileChange {
                        path,
                        kind: ChangeKind::Removed,
                    }],
                    cx,
                );
            })
            .unwrap();
        cx.run_until_parked();
        history
            .with_history(|stored| {
                let versions = stored.versions(relative, 10)?;
                assert!(versions[0].deleted);
                assert_eq!(versions[1].id, saved);
                assert!(stored.content(relative, saved)?.is_some());
                Ok(())
            })
            .unwrap();
        fs::remove_dir_all(fixture).unwrap();
    }
}
