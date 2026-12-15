use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use notify::event::{ModifyKind, RenameMode};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};

use crate::tree::is_excluded_dir;

/// Events that arrive within this gap of each other form one batch.
const DEBOUNCE: Duration = Duration::from_millis(50);
/// A batch is delivered after this long even if events keep coming.
const MAX_BATCH_WAIT: Duration = Duration::from_millis(500);
/// A batch is delivered once it holds this many raw changes.
const MAX_BATCH_CHANGES: usize = 4096;

/// What happened to a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    Created,
    Modified,
    Removed,
}

/// One path that changed on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    pub path: PathBuf,
    pub kind: ChangeKind,
}

/// Whether `path` lies below a default-excluded directory (SPEC "Default
/// exclusions"), counted from the watched root it is under. Only directories
/// above the last component count, so a file named `build` is kept. The
/// directory itself (`node_modules` created or removed) is kept too: the
/// tree shows what its parent lists.
pub fn is_excluded_path(path: &Path, roots: &[PathBuf]) -> bool {
    let relative = roots
        .iter()
        .filter(|root| path.starts_with(root))
        .max_by_key(|root| root.as_os_str().len())
        .and_then(|root| path.strip_prefix(root).ok())
        .unwrap_or(path);
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        if parts.peek().is_some() && is_excluded_dir(part.as_os_str()) {
            return true;
        }
    }
    false
}

/// The changes one `notify` event stands for, with the default exclusions
/// applied. Reads and metadata-only changes give nothing. A rename is a
/// removal of the old path and a creation of the new one.
pub fn changes_from_event(event: &Event, roots: &[PathBuf]) -> Vec<FileChange> {
    let change = |path: &PathBuf, kind| FileChange {
        path: path.clone(),
        kind,
    };
    let changes: Vec<FileChange> = match event.kind {
        EventKind::Access(_) | EventKind::Other => Vec::new(),
        EventKind::Any => event
            .paths
            .iter()
            .map(|path| change(path, ChangeKind::Modified))
            .collect(),
        EventKind::Create(_) => event
            .paths
            .iter()
            .map(|path| change(path, ChangeKind::Created))
            .collect(),
        EventKind::Remove(_) => event
            .paths
            .iter()
            .map(|path| change(path, ChangeKind::Removed))
            .collect(),
        EventKind::Modify(ModifyKind::Metadata(_)) => Vec::new(),
        EventKind::Modify(ModifyKind::Name(RenameMode::From)) => event
            .paths
            .iter()
            .map(|path| change(path, ChangeKind::Removed))
            .collect(),
        EventKind::Modify(ModifyKind::Name(RenameMode::To)) => event
            .paths
            .iter()
            .map(|path| change(path, ChangeKind::Created))
            .collect(),
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => event
            .paths
            .iter()
            .enumerate()
            .map(|(index, path)| {
                let kind = if index == 0 {
                    ChangeKind::Removed
                } else {
                    ChangeKind::Created
                };
                change(path, kind)
            })
            .collect(),
        EventKind::Modify(_) => event
            .paths
            .iter()
            .map(|path| change(path, ChangeKind::Modified))
            .collect(),
    };
    changes
        .into_iter()
        .filter(|change| !is_excluded_path(&change.path, roots))
        .collect()
}

/// One entry per path, in the order paths first appeared. A path that was
/// created and then written is still created; one that was removed and then
/// created is modified.
pub fn coalesce(changes: Vec<FileChange>) -> Vec<FileChange> {
    let mut merged: Vec<FileChange> = Vec::new();
    let mut index: HashMap<PathBuf, usize> = HashMap::new();
    for change in changes {
        match index.get(&change.path) {
            Some(&at) => {
                merged[at].kind = match (merged[at].kind, change.kind) {
                    (ChangeKind::Created, ChangeKind::Modified) => ChangeKind::Created,
                    (ChangeKind::Removed, ChangeKind::Created) => ChangeKind::Modified,
                    (_, kind) => kind,
                };
            }
            None => {
                index.insert(change.path.clone(), merged.len());
                merged.push(change);
            }
        }
    }
    merged
}

type Roots = Arc<Mutex<Vec<PathBuf>>>;

/// A file watcher. One lives per app and watches the root of every open
/// project. Events are filtered by the default exclusions, gathered into
/// batches on a thread of their own, and handed to the callback, which runs
/// on that thread and so must not block. Dropping the watcher ends the
/// thread.
pub struct FileWatcher {
    watcher: RecommendedWatcher,
    roots: Roots,
}

impl FileWatcher {
    /// Starts the watcher and its batching thread. Nothing is watched until
    /// `watch` is called.
    pub fn new(on_batch: impl Fn(Vec<FileChange>) + Send + 'static) -> io::Result<Self> {
        let (sender, receiver) = mpsc::channel();
        let watcher = notify::recommended_watcher(sender).map_err(io::Error::other)?;
        let roots: Roots = Arc::default();
        let thread_roots = Arc::clone(&roots);
        thread::Builder::new()
            .name("storm-watch".into())
            .spawn(move || run_batches(receiver, thread_roots, on_batch))?;
        Ok(Self { watcher, roots })
    }

    /// Watches `path`: a directory with everything below it when
    /// `recursive`, otherwise only its direct entries. Event paths start with
    /// `path` exactly as it is given here.
    pub fn watch(&mut self, path: &Path, recursive: bool) -> io::Result<()> {
        let mode = if recursive {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        self.watcher.watch(path, mode).map_err(io::Error::other)?;
        let mut roots = self.roots.lock().unwrap_or_else(PoisonError::into_inner);
        if !roots.iter().any(|root| root == path) {
            roots.push(path.to_path_buf());
        }
        Ok(())
    }

    pub fn unwatch(&mut self, path: &Path) -> io::Result<()> {
        match self.watcher.unwatch(path) {
            // The backend can drop a watch while its directory is being removed.
            Ok(()) => {}
            Err(error) if matches!(error.kind, notify::ErrorKind::WatchNotFound) => {}
            Err(error) => return Err(io::Error::other(error)),
        }
        self.roots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|root| root != path);
        Ok(())
    }
}

/// Reads raw events until the sender is dropped and delivers them in
/// batches: a batch closes after `DEBOUNCE` of quiet, or at the latest after
/// `MAX_BATCH_WAIT`, so a build writing thousands of files cannot starve the
/// consumer or grow one batch without bound.
fn run_batches(
    receiver: mpsc::Receiver<notify::Result<Event>>,
    roots: Roots,
    on_batch: impl Fn(Vec<FileChange>),
) {
    let collect = |event: notify::Result<Event>, into: &mut Vec<FileChange>| {
        let Ok(event) = event else { return };
        let roots = roots.lock().unwrap_or_else(PoisonError::into_inner);
        into.extend(changes_from_event(&event, &roots));
    };
    while let Ok(first) = receiver.recv() {
        let started = Instant::now();
        let mut changes = Vec::new();
        collect(first, &mut changes);
        let mut disconnected = false;
        while changes.len() < MAX_BATCH_CHANGES {
            let left = MAX_BATCH_WAIT.saturating_sub(started.elapsed());
            if left.is_zero() {
                break;
            }
            match receiver.recv_timeout(left.min(DEBOUNCE)) {
                Ok(event) => collect(event, &mut changes),
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        let batch = coalesce(changes);
        if !batch.is_empty() {
            on_batch(batch);
        }
        if disconnected {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::mpsc::channel;

    use notify::event::{CreateKind, DataChange, EventAttributes, MetadataKind, RemoveKind};

    use super::*;

    fn event(kind: EventKind, paths: &[&str]) -> Event {
        Event {
            kind,
            paths: paths.iter().map(PathBuf::from).collect(),
            attrs: EventAttributes::default(),
        }
    }

    fn roots() -> Vec<PathBuf> {
        vec![PathBuf::from("/p")]
    }

    fn change(path: &str, kind: ChangeKind) -> FileChange {
        FileChange {
            path: PathBuf::from(path),
            kind,
        }
    }

    #[test]
    fn events_under_node_modules_are_dropped() {
        let write = EventKind::Modify(ModifyKind::Data(DataChange::Content));
        for path in [
            "/p/node_modules/react/index.js",
            "/p/packages/app/node_modules/x.js",
            "/p/dist/a.js",
            "/p/build/a.js",
            "/p/.next/a.js",
            "/p/coverage/a.json",
            "/p/.turbo/log",
            "/p/.git/index",
        ] {
            assert!(
                changes_from_event(&event(write, &[path]), &roots()).is_empty(),
                "{path}"
            );
        }
        // A mixed event keeps only the paths outside the exclusions.
        let kept = changes_from_event(
            &event(write, &["/p/node_modules/a.js", "/p/src/a.ts"]),
            &roots(),
        );
        assert_eq!(kept, [change("/p/src/a.ts", ChangeKind::Modified)]);
    }

    #[test]
    fn a_root_inside_an_excluded_name_still_reports() {
        // Only directories below the watched root count.
        let roots = vec![PathBuf::from("/home/me/build/proj")];
        let write = EventKind::Modify(ModifyKind::Data(DataChange::Any));
        let changes = changes_from_event(&event(write, &["/home/me/build/proj/a.ts"]), &roots);
        assert_eq!(
            changes,
            [change("/home/me/build/proj/a.ts", ChangeKind::Modified)]
        );
    }

    #[test]
    fn a_file_named_like_an_excluded_directory_is_kept() {
        let create = EventKind::Create(CreateKind::File);
        let changes = changes_from_event(&event(create, &["/p/build", "/p/src/dist"]), &roots());
        assert_eq!(
            changes,
            [
                change("/p/build", ChangeKind::Created),
                change("/p/src/dist", ChangeKind::Created)
            ]
        );
    }

    #[test]
    fn renames_become_a_removal_and_a_creation() {
        let both = EventKind::Modify(ModifyKind::Name(RenameMode::Both));
        let from = EventKind::Modify(ModifyKind::Name(RenameMode::From));
        let to = EventKind::Modify(ModifyKind::Name(RenameMode::To));

        assert_eq!(
            changes_from_event(&event(both, &["/p/a.ts", "/p/b.ts"]), &roots()),
            [
                change("/p/a.ts", ChangeKind::Removed),
                change("/p/b.ts", ChangeKind::Created)
            ]
        );
        assert_eq!(
            changes_from_event(&event(from, &["/p/a.ts"]), &roots()),
            [change("/p/a.ts", ChangeKind::Removed)]
        );
        assert_eq!(
            changes_from_event(&event(to, &["/p/b.ts"]), &roots()),
            [change("/p/b.ts", ChangeKind::Created)]
        );
        // Moving a file out of node_modules only reports where it landed.
        assert_eq!(
            changes_from_event(&event(both, &["/p/node_modules/a.js", "/p/a.js"]), &roots()),
            [change("/p/a.js", ChangeKind::Created)]
        );
    }

    #[test]
    fn reads_and_metadata_changes_are_ignored() {
        use notify::event::{AccessKind, AccessMode};
        let read = EventKind::Access(AccessKind::Open(AccessMode::Read));
        let meta = EventKind::Modify(ModifyKind::Metadata(MetadataKind::Permissions));
        assert!(changes_from_event(&event(read, &["/p/a.ts"]), &roots()).is_empty());
        assert!(changes_from_event(&event(meta, &["/p/a.ts"]), &roots()).is_empty());
        let remove = EventKind::Remove(RemoveKind::File);
        assert_eq!(
            changes_from_event(&event(remove, &["/p/a.ts"]), &roots()),
            [change("/p/a.ts", ChangeKind::Removed)]
        );
    }

    #[test]
    fn a_batch_has_one_entry_per_path() {
        let merged = coalesce(vec![
            change("/p/a.ts", ChangeKind::Created),
            change("/p/b.ts", ChangeKind::Modified),
            change("/p/a.ts", ChangeKind::Modified),
            change("/p/c.ts", ChangeKind::Removed),
            change("/p/c.ts", ChangeKind::Created),
            change("/p/b.ts", ChangeKind::Removed),
        ]);
        assert_eq!(
            merged,
            [
                change("/p/a.ts", ChangeKind::Created),
                change("/p/b.ts", ChangeKind::Removed),
                change("/p/c.ts", ChangeKind::Modified),
            ]
        );
    }

    /// A fresh directory under the system temp dir, removed on drop. The
    /// path is canonical because macOS temp dirs sit behind a symlink.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("openstorm-watch-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir.canonicalize().unwrap())
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_real_write_is_reported_in_a_batch_and_node_modules_is_not() {
        let dir = TempDir::new("real-write");
        fs::create_dir_all(dir.0.join("node_modules/react")).unwrap();
        let (sender, receiver) = channel();
        let mut watcher = FileWatcher::new(move |batch| {
            let _ = sender.send(batch);
        })
        .unwrap();
        watcher.watch(&dir.0, true).unwrap();

        fs::write(dir.0.join("node_modules/react/index.js"), "x").unwrap();
        let target = dir.0.join("a.ts");
        fs::write(&target, "let a;\n").unwrap();

        let mut seen = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !seen.iter().any(|change: &FileChange| change.path == target) {
            let left = deadline.saturating_duration_since(Instant::now());
            let batch = receiver
                .recv_timeout(left)
                .expect("a batch with the write arrives");
            seen.extend(batch);
        }
        // Give a late batch the chance to carry the excluded write.
        while let Ok(batch) = receiver.recv_timeout(Duration::from_millis(300)) {
            seen.extend(batch);
        }

        // FSEvents may replay creation of the directory itself when the watch starts.
        // Its parent listing should be refreshed, while events below it are excluded.
        let excluded = dir.0.join("node_modules");
        assert!(
            seen.iter()
                .all(|change| change.path == excluded || !change.path.starts_with(&excluded)),
            "{seen:?}"
        );
        assert!(
            seen.iter()
                .any(|change| change.path == target && change.kind != ChangeKind::Removed),
            "{seen:?}"
        );
    }

    #[test]
    fn a_watch_removed_by_the_backend_can_be_reopened() {
        let dir = TempDir::new("reopen-watch");
        let mut watcher = FileWatcher::new(|_| {}).unwrap();
        for _ in 0..3 {
            watcher.watch(&dir.0, true).unwrap();
            // Remove the native registration before the app drops its own record.
            notify::Watcher::unwatch(&mut watcher.watcher, &dir.0).unwrap();
            watcher.unwatch(&dir.0).unwrap();
            assert!(watcher.roots.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn a_missing_directory_cannot_be_watched() {
        let dir = TempDir::new("missing-watch");
        let mut watcher = FileWatcher::new(|_| {}).unwrap();
        assert!(watcher.watch(&dir.0.join("none"), true).is_err());
        watcher.watch(&dir.0, false).unwrap();
        watcher.unwatch(&dir.0).unwrap();
    }
}
