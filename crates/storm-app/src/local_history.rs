//! Project save and watcher integration for Local History.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use gpui_kit::{AppContext as _, Context, Entity};
use storm_buffer::Snapshot;
use storm_editor::Editor;
use storm_history::{History, Limits, MAX_FILE_BYTES};
use storm_workspace::{ChangeKind, FileChange, is_excluded_path};

use crate::MainWindow;

pub(super) mod panel;

pub(super) struct LocalHistory {
    root: PathBuf,
    database: PathBuf,
    history: Mutex<Option<History>>,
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
            history: Mutex::new(None),
        }
    }

    fn relative<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        let relative = path.strip_prefix(&self.root).ok()?;
        (!relative.as_os_str().is_empty()
            && !is_excluded_path(path, std::slice::from_ref(&self.root)))
        .then_some(relative)
    }

    fn with_history<T>(
        &self,
        read: impl FnOnce(&History) -> storm_history::Result<T>,
    ) -> storm_history::Result<T> {
        let mut history = self
            .history
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if history.is_none() {
            *history = Some(History::open(&self.database, Limits::default())?);
        }
        read(history.as_ref().expect("history was opened"))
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
            history.saved(relative, &bytes)?;
            if missing(path) {
                history.deleted(relative)?;
            }
            Ok(())
        })
    }

    fn removed(&self, paths: &[PathBuf]) -> storm_history::Result<()> {
        if !self.database.is_file() {
            return Ok(());
        }
        self.with_history(|history| {
            for path in paths {
                if missing(path)
                    && let Some(relative) = self.relative(path)
                {
                    history.deleted(relative)?;
                }
            }
            Ok(())
        })
    }
}

fn missing(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

impl MainWindow {
    pub(super) fn attach_local_history(
        &self,
        path: &Path,
        editor: &Entity<Editor>,
        cx: &mut Context<Self>,
    ) {
        let Some(history) = self
            .local_history
            .clone()
            .filter(|history| history.relative(path).is_some())
        else {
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
