use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ignore::WalkBuilder;
use storm_workspace::is_excluded_dir;

use crate::Cancel;

/// One file of the project. The path is relative to the project root. The
/// display text is lossy for non-UTF-8 names, so ranking works on any path.
#[derive(Debug, PartialEq, Eq)]
pub struct FileEntry {
    path: PathBuf,
    text: Box<str>,
    name_start: usize,
}

impl FileEntry {
    pub fn new(relative: PathBuf) -> Self {
        let text: Box<str> = relative.to_string_lossy().into_owned().into_boxed_str();
        let name_start = text.rfind('/').map_or(0, |at| at + 1);
        Self {
            path: relative,
            text,
            name_start,
        }
    }

    /// The path relative to the project root, exactly as on disk.
    pub fn relative_path(&self) -> &Path {
        &self.path
    }

    /// The relative path as text, for ranking and display.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The last path segment as text.
    pub fn file_name(&self) -> &str {
        &self.text[self.name_start..]
    }
}

/// A change reported by the file watcher, with absolute paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileEvent {
    Created(PathBuf),
    Removed(PathBuf),
}

/// An immutable view of the list. Cloning it copies one pointer, so a search
/// job can hold it while the index keeps taking events.
pub type Snapshot = Arc<Vec<Arc<FileEntry>>>;

/// The files of a project, sorted by relative path. An update copies the list
/// only while a search still holds a snapshot of it (the entries are shared).
#[derive(Clone, Debug, Default)]
pub struct FileIndex {
    files: Snapshot,
}

impl FileIndex {
    pub fn from_relative_paths(paths: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut files: Vec<Arc<FileEntry>> = paths
            .into_iter()
            .map(|path| Arc::new(FileEntry::new(path)))
            .collect();
        files.sort_by(|a, b| a.path.cmp(&b.path));
        files.dedup_by(|a, b| a.path == b.path);
        Self {
            files: Arc::new(files),
        }
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn snapshot(&self) -> Snapshot {
        Arc::clone(&self.files)
    }

    pub fn contains(&self, relative: &Path) -> bool {
        self.position(relative).is_ok()
    }

    /// Adds one file. Returns false if it was already listed.
    pub fn insert(&mut self, relative: PathBuf) -> bool {
        match self.position(&relative) {
            Ok(_) => false,
            Err(at) => {
                let entry = Arc::new(FileEntry::new(relative));
                Arc::make_mut(&mut self.files).insert(at, entry);
                true
            }
        }
    }

    /// Removes a file, or every file under a directory. Returns how many.
    pub fn remove(&mut self, relative: &Path) -> usize {
        let start = self
            .files
            .partition_point(|entry| entry.path.as_path() < relative);
        let mut end = start;
        while end < self.files.len() && self.files[end].path.starts_with(relative) {
            end += 1;
        }
        if end > start {
            Arc::make_mut(&mut self.files)
                .drain(start..end)
                .for_each(drop);
        }
        end - start
    }

    /// Applies one watcher event and returns how many files changed. Paths
    /// outside the root, under a default exclusion or ignored by `.gitignore` are skipped.
    /// Like the initial scan, this reads the filesystem on a background executor.
    pub fn apply(&mut self, root: &Path, event: &FileEvent) -> usize {
        self.apply_with_cancel(root, event, &Cancel::new())
            .unwrap_or_default()
    }

    /// Apply to a worker's private index. Discard it on interruption, since a directory
    /// may have been partly inserted. A vanished or unreadable path is still skipped.
    pub fn apply_with_cancel(
        &mut self,
        root: &Path,
        event: &FileEvent,
        cancel: &Cancel,
    ) -> io::Result<usize> {
        let path = match event {
            FileEvent::Created(path) | FileEvent::Removed(path) => path,
        };
        let Some(relative) = relative_to(root, path) else {
            return Ok(0);
        };
        if matches!(event, FileEvent::Removed(_)) {
            return Ok(self.remove(&relative));
        }
        let Ok(meta) = fs::symlink_metadata(path) else {
            return Ok(0);
        };
        let (start, depth) = if meta.is_file() {
            let Some(parent) = path.parent() else {
                return Ok(0);
            };
            (parent, Some(1))
        } else if meta.is_dir() && !path.file_name().is_some_and(is_excluded_dir) {
            (path.as_path(), None)
        } else {
            return Ok(0);
        };
        let files = match walk(root, start, depth, cancel) {
            Ok(files) => files,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => return Err(error),
            Err(_) => return Ok(0),
        };
        if meta.is_file() {
            let listed = files.contains(&relative);
            return Ok(usize::from(listed && self.insert(relative)));
        }
        self.insert_files(files, cancel)
    }

    fn insert_files(
        &mut self,
        files: impl IntoIterator<Item = PathBuf>,
        cancel: &Cancel,
    ) -> io::Result<usize> {
        let mut changed = 0;
        for file in files {
            if cancel.is_cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            changed += usize::from(self.insert(file));
        }
        Ok(changed)
    }

    fn position(&self, relative: &Path) -> Result<usize, usize> {
        self.files
            .binary_search_by(|entry| entry.path.as_path().cmp(relative))
    }
}

/// The path below `root`, or None when it is the root itself, outside it, or
/// inside an excluded directory.
fn relative_to(root: &Path, path: &Path) -> Option<PathBuf> {
    let relative = path.strip_prefix(root).ok()?;
    if relative.as_os_str().is_empty() {
        return None;
    }
    if relative.parent().is_some_and(|parent| {
        parent
            .components()
            .any(|part| is_excluded_dir(part.as_os_str()))
    }) {
        return None;
    }
    Some(relative.to_path_buf())
}

/// Lists the files of the project: `.gitignore` (also from parent
/// directories) and the SPEC default exclusions applied, dot files kept,
/// symlinks not followed. Run it on the background executor. A cancelled scan
/// returns `ErrorKind::Interrupted`.
pub fn scan(root: &Path, cancel: &Cancel) -> io::Result<FileIndex> {
    Ok(FileIndex::from_relative_paths(walk(
        root, root, None, cancel,
    )?))
}

fn walk(
    root: &Path,
    start: &Path,
    depth: Option<usize>,
    cancel: &Cancel,
) -> io::Result<Vec<PathBuf>> {
    // The walk reports a missing directory as an entry error that the loop
    // below skips, so fail here first.
    let _listing = fs::read_dir(start)?;
    let walker = WalkBuilder::new(start)
        .max_depth(depth)
        .hidden(false)
        .require_git(false)
        .filter_entry(|entry| {
            entry.depth() == 0
                || !(entry.file_type().is_some_and(|kind| kind.is_dir())
                    && is_excluded_dir(entry.file_name()))
        })
        .build();
    let mut found = Vec::new();
    for result in walker {
        if cancel.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "scan cancelled"));
        }
        let Ok(entry) = result else { continue };
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        if let Ok(relative) = entry.path().strip_prefix(root) {
            found.push(relative.to_path_buf());
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn listed(index: &FileIndex) -> Vec<String> {
        index
            .snapshot()
            .iter()
            .map(|entry| entry.as_str().to_string())
            .collect()
    }

    #[test]
    fn scan_applies_default_exclusions_at_any_depth() {
        let dir = TempDir::new("scan-exclusions");
        for excluded in storm_workspace::EXCLUDED_DIRS {
            dir.file(&format!("{excluded}/x.js"), "");
            dir.file(&format!("packages/app/{excluded}/y.js"), "");
        }
        dir.file("packages/app/index.ts", "");
        dir.file("src/a.ts", "");
        dir.file("src/build", "a file named like an excluded directory");

        let index = scan(dir.path(), &Cancel::new()).unwrap();

        assert_eq!(
            listed(&index),
            ["packages/app/index.ts", "src/a.ts", "src/build"]
        );
    }

    #[test]
    fn scan_respects_gitignore_and_keeps_dot_files() {
        let dir = TempDir::new("scan-gitignore");
        dir.file(".gitignore", "*.log\nout/\n!keep.log\n");
        dir.file("app.log", "");
        dir.file("keep.log", "");
        dir.file("out/a.js", "");
        dir.file(".env", "");
        dir.file("src/a.ts", "");

        let index = scan(dir.path(), &Cancel::new()).unwrap();

        assert_eq!(
            listed(&index),
            [".env", ".gitignore", "keep.log", "src/a.ts"]
        );
    }

    #[test]
    fn created_files_obey_gitignore_but_a_file_named_like_an_excluded_dir_is_kept() {
        let dir = TempDir::new("event-ignore");
        dir.file(".gitignore", "*.log\n");
        let mut index = scan(dir.path(), &Cancel::new()).unwrap();
        dir.file("src/output.log", "ignored");
        dir.file("src/build", "normal file");
        assert_eq!(
            index.apply(
                dir.path(),
                &FileEvent::Created(dir.path().join("src/output.log"))
            ),
            0
        );
        assert_eq!(
            index.apply(
                dir.path(),
                &FileEvent::Created(dir.path().join("src/build"))
            ),
            1
        );
        assert_eq!(
            index.apply(
                dir.path(),
                &FileEvent::Removed(dir.path().join("src/build"))
            ),
            1
        );
    }

    #[test]
    fn scan_lists_files_only_and_sorts_by_path() {
        let dir = TempDir::new("scan-sorted");
        dir.file("b/z.ts", "");
        dir.file("b/a.ts", "");
        dir.file("a.ts", "");
        fs::create_dir_all(dir.path().join("empty")).unwrap();

        let index = scan(dir.path(), &Cancel::new()).unwrap();

        assert_eq!(listed(&index), ["a.ts", "b/a.ts", "b/z.ts"]);
    }

    #[test]
    fn scan_of_a_missing_root_is_an_error() {
        let dir = TempDir::new("scan-missing");
        assert!(scan(&dir.path().join("none"), &Cancel::new()).is_err());
    }

    #[test]
    fn a_cancelled_scan_stops_with_interrupted() {
        let dir = TempDir::new("scan-cancelled");
        dir.file("a.ts", "");
        let cancel = Cancel::new();
        cancel.cancel();

        let error = scan(dir.path(), &cancel).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn an_update_after_a_create_event_lists_the_new_file() {
        let dir = TempDir::new("event-create");
        dir.file("src/a.ts", "");
        let mut index = scan(dir.path(), &Cancel::new()).unwrap();
        dir.file("src/b.ts", "");

        let changed = index.apply(dir.path(), &FileEvent::Created(dir.path().join("src/b.ts")));

        assert_eq!(changed, 1);
        assert_eq!(listed(&index), ["src/a.ts", "src/b.ts"]);
        let again = index.apply(dir.path(), &FileEvent::Created(dir.path().join("src/b.ts")));
        assert_eq!(again, 0, "a repeated event must not list the file twice");
    }

    #[test]
    fn an_update_after_a_delete_event_drops_the_file() {
        let dir = TempDir::new("event-delete");
        dir.file("src/a.ts", "");
        dir.file("src/b.ts", "");
        let mut index = scan(dir.path(), &Cancel::new()).unwrap();
        fs::remove_file(dir.path().join("src/a.ts")).unwrap();

        let changed = index.apply(dir.path(), &FileEvent::Removed(dir.path().join("src/a.ts")));

        assert_eq!(changed, 1);
        assert_eq!(listed(&index), ["src/b.ts"]);
    }

    #[test]
    fn deleting_a_directory_drops_every_file_below_it() {
        let dir = TempDir::new("event-delete-dir");
        dir.file("a/x.ts", "");
        dir.file("a/deep/y.ts", "");
        dir.file("a-b/z.ts", "");
        dir.file("a.ts", "");
        let mut index = scan(dir.path(), &Cancel::new()).unwrap();

        let changed = index.apply(dir.path(), &FileEvent::Removed(dir.path().join("a")));

        assert_eq!(changed, 2);
        assert_eq!(listed(&index), ["a-b/z.ts", "a.ts"]);
    }

    #[test]
    fn directory_events_propagate_walk_and_insertion_cancellation() {
        let dir = TempDir::new("event-interrupted");
        // An empty directory isolates the walk. No insertion can mask a missed cancel.
        fs::create_dir(dir.path().join("new")).unwrap();
        let event = FileEvent::Created(dir.path().join("new"));
        let mut index = FileIndex::default();
        let cancel = Cancel::new();
        cancel.cancel();
        let result = index.apply_with_cancel(dir.path(), &event, &cancel);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert!(index.is_empty());

        let cancel = Cancel::new();
        let files = ["new/one.ts", "new/two.ts"].into_iter().map(|file| {
            if file == "new/two.ts" {
                cancel.cancel();
            }
            PathBuf::from(file)
        });
        let result = index.insert_files(files, &cancel);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert_eq!(listed(&index), ["new/one.ts"]);
    }

    #[test]
    fn creating_a_directory_lists_the_files_inside_it() {
        let dir = TempDir::new("event-create-dir");
        dir.file("a.ts", "");
        let mut index = scan(dir.path(), &Cancel::new()).unwrap();
        dir.file("new/one.ts", "");
        dir.file("new/node_modules/pkg/index.js", "");

        index.apply(dir.path(), &FileEvent::Created(dir.path().join("new")));

        assert_eq!(listed(&index), ["a.ts", "new/one.ts"]);
    }

    #[test]
    fn events_in_excluded_directories_or_outside_the_root_are_ignored() {
        let dir = TempDir::new("event-ignored");
        dir.file("a.ts", "");
        dir.file("node_modules/pkg/index.js", "");
        let mut index = scan(dir.path(), &Cancel::new()).unwrap();

        let excluded = FileEvent::Created(dir.path().join("node_modules/pkg/index.js"));
        let outside = FileEvent::Created(PathBuf::from("/elsewhere/file.ts"));

        assert_eq!(index.apply(dir.path(), &excluded), 0);
        assert_eq!(index.apply(dir.path(), &outside), 0);
        assert_eq!(listed(&index), ["a.ts"]);
    }

    #[test]
    fn a_snapshot_taken_before_an_update_does_not_change() {
        let mut index = FileIndex::from_relative_paths([PathBuf::from("a.ts")]);
        let before = index.snapshot();

        index.insert(PathBuf::from("b.ts"));

        assert_eq!(before.len(), 1);
        assert_eq!(index.len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_non_utf8_index_entry_keeps_the_raw_path_and_displays_lossy_text() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let path = PathBuf::from(OsStr::from_bytes(b"src/caf\xe9.ts"));
        let index = FileIndex::from_relative_paths([path.clone()]);
        let snapshot = index.snapshot();
        assert_eq!(snapshot[0].relative_path(), path);
        assert_eq!(snapshot[0].as_str(), "src/caf\u{fffd}.ts");
        assert_eq!(snapshot[0].file_name(), "caf\u{fffd}.ts");
    }

    // The test requires a filesystem that accepts arbitrary filename bytes.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_non_utf8_file_name_is_listed_with_a_lossy_display() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let dir = TempDir::new("non-utf8");
        let name = OsStr::from_bytes(b"caf\xe9.ts");
        fs::write(dir.path().join(name), "").unwrap();

        let index = scan(dir.path(), &Cancel::new()).unwrap();

        let snapshot = index.snapshot();
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].relative_path(), Path::new(name));
        assert!(snapshot[0].as_str().contains('\u{fffd}'));
        assert!(snapshot[0].file_name().ends_with(".ts"));
    }
}
