use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ignore::WalkBuilder;

/// Directories the project tree never lists (SPEC "Default exclusions"):
/// `node_modules` is never indexed whole, build output is noise, and `.git`
/// is Git's own data.
pub const EXCLUDED_DIRS: &[&str] = &[
    "node_modules",
    "dist",
    "build",
    ".next",
    "coverage",
    ".turbo",
    ".git",
];

/// Whether a directory with this name is excluded. Files with these names
/// are not.
pub fn is_excluded_dir(name: &OsStr) -> bool {
    EXCLUDED_DIRS
        .iter()
        .any(|excluded| OsStr::new(excluded) == name)
}

/// One file or directory in a listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: OsString,
    pub is_dir: bool,
    pub path: PathBuf,
}

/// Lists one directory level: no recursion, `.gitignore` (also from parent
/// directories) and the default exclusions applied, dot files kept.
/// Directories come first, then files, each sorted by name ignoring case.
/// Run it on a background thread: a directory can hold 50,000 entries.
pub fn read_dir(dir: &Path) -> io::Result<Vec<Entry>> {
    // The walk reports a missing directory as an entry error that the loop
    // below skips, so fail here first.
    let _listing = fs::read_dir(dir)?;
    let walk = WalkBuilder::new(dir)
        .max_depth(Some(1))
        .hidden(false)
        .require_git(false)
        .filter_entry(|entry| {
            entry.depth() == 0
                || !(entry.file_type().is_some_and(|kind| kind.is_dir())
                    && is_excluded_dir(entry.file_name()))
        })
        .build();
    let mut entries = Vec::new();
    for result in walk {
        let Ok(entry) = result else { continue };
        if entry.depth() == 0 {
            continue;
        }
        entries.push(Entry {
            name: entry.file_name().to_os_string(),
            is_dir: is_dir_entry(&entry),
            path: entry.into_path(),
        });
    }
    entries
        .sort_by_cached_key(|entry| (!entry.is_dir, entry.name.to_string_lossy().to_lowercase()));
    Ok(entries)
}

/// A symlink to a directory is shown as a directory. Links are not followed
/// during the walk, so one cannot loop.
fn is_dir_entry(entry: &ignore::DirEntry) -> bool {
    match entry.file_type() {
        Some(kind) if kind.is_dir() => true,
        Some(kind) if kind.is_symlink() => {
            fs::metadata(entry.path()).is_ok_and(|meta| meta.is_dir())
        }
        _ => false,
    }
}

/// One visible line of the tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// Shared with the listing, so building a row copies no path.
    pub entry: Arc<Entry>,
    pub depth: usize,
    /// For a directory: whether it is open.
    pub expanded: bool,
}

/// The expanded state and the listings loaded so far. A directory is listed
/// only when it is expanded, never ahead of time, and the caller runs the
/// listing off the main thread and hands it back with `set_children`.
#[derive(Clone, Debug)]
pub struct ProjectTree {
    root: PathBuf,
    listings: HashMap<PathBuf, Vec<Arc<Entry>>>,
    expanded: HashSet<PathBuf>,
}

impl ProjectTree {
    /// A tree whose root is expanded but not listed yet: call
    /// `read_dir(tree.root())` and `set_children` with the result.
    pub fn new(root: PathBuf) -> Self {
        let expanded = HashSet::from([root.clone()]);
        Self {
            root,
            listings: HashMap::new(),
            expanded,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn is_expanded(&self, dir: &Path) -> bool {
        self.expanded.contains(dir)
    }

    pub fn is_loaded(&self, dir: &Path) -> bool {
        self.listings.contains_key(dir)
    }

    /// How many directories have been listed.
    pub fn loaded_count(&self) -> usize {
        self.listings.len()
    }

    /// Marks `dir` expanded. Returns whether it must be listed first.
    pub fn expand(&mut self, dir: &Path) -> bool {
        self.expanded.insert(dir.to_path_buf());
        !self.is_loaded(dir)
    }

    /// Closes `dir` and drops its listing and those of everything below it
    /// (their expanded state too, so a later expand lists them again and
    /// shows what changed on disk).
    pub fn collapse(&mut self, dir: &Path) {
        self.expanded.retain(|path| !path.starts_with(dir));
        self.listings.retain(|path, _| !path.starts_with(dir));
    }

    /// Stores the listing of `dir`. A listing for a directory that is not
    /// expanded (it was closed while the read ran) is dropped.
    pub fn set_children(&mut self, dir: PathBuf, entries: Vec<Entry>) {
        if !self.expanded.contains(&dir) {
            return;
        }
        let entries = entries.into_iter().map(Arc::new).collect();
        self.listings.insert(dir, entries);
    }

    /// The visible rows, top to bottom. An expanded directory whose listing
    /// has not arrived yet shows no children.
    pub fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        self.push_rows(&self.root, 0, &mut rows);
        rows
    }

    fn push_rows(&self, dir: &Path, depth: usize, rows: &mut Vec<Row>) {
        let Some(entries) = self.listings.get(dir) else {
            return;
        };
        for entry in entries {
            let expanded = entry.is_dir && self.expanded.contains(&entry.path);
            rows.push(Row {
                entry: Arc::clone(entry),
                depth,
                expanded,
            });
            if expanded {
                self.push_rows(&entry.path, depth + 1, rows);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh directory under the system temp dir, removed on drop. The
    /// path is canonical because macOS temp dirs sit behind a symlink.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("openstorm-ws-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir.canonicalize().unwrap())
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn file(&self, relative: &str, text: &str) {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn names(entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| entry.name.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn lists_one_level_with_directories_first() {
        let dir = TempDir::new("one-level");
        dir.file("b.ts", "");
        dir.file("A.ts", "");
        dir.file("src/deep/c.ts", "");
        dir.file("lib/d.ts", "");

        let entries = read_dir(dir.path()).unwrap();

        assert_eq!(names(&entries), ["lib", "src", "A.ts", "b.ts"]);
        assert!(entries[0].is_dir && entries[1].is_dir);
        assert!(!entries[2].is_dir);
        assert_eq!(entries[1].path, dir.path().join("src"));
    }

    #[test]
    fn a_missing_directory_is_an_error() {
        let dir = TempDir::new("missing");
        assert!(read_dir(&dir.path().join("none")).is_err());
    }

    #[test]
    fn dot_files_are_listed() {
        let dir = TempDir::new("dot-files");
        dir.file(".env", "");
        dir.file(".github/ci.yml", "");

        let entries = read_dir(dir.path()).unwrap();

        assert_eq!(names(&entries), [".github", ".env"]);
    }

    #[test]
    fn every_default_exclusion_is_hidden() {
        let dir = TempDir::new("exclusions");
        for excluded in EXCLUDED_DIRS {
            dir.file(&format!("{excluded}/x.js"), "");
        }
        dir.file("src/a.ts", "");

        let entries = read_dir(dir.path()).unwrap();

        assert_eq!(names(&entries), ["src"]);
    }

    #[test]
    fn the_spec_exclusions_are_in_the_list() {
        for name in [
            "node_modules",
            "dist",
            "build",
            ".next",
            "coverage",
            ".turbo",
        ] {
            assert!(is_excluded_dir(OsStr::new(name)), "{name}");
        }
        assert!(!is_excluded_dir(OsStr::new("src")));
        assert!(!is_excluded_dir(OsStr::new("node_modules2")));
    }

    #[test]
    fn exclusions_apply_at_any_depth_and_only_to_directories() {
        let dir = TempDir::new("nested-exclusions");
        dir.file("packages/app/node_modules/react/index.js", "");
        dir.file("packages/app/index.ts", "");
        dir.file("build", "a file named like an excluded directory");

        let top = read_dir(dir.path()).unwrap();
        let app = read_dir(&dir.path().join("packages/app")).unwrap();

        assert_eq!(names(&top), ["packages", "build"]);
        assert_eq!(names(&app), ["index.ts"]);
    }

    #[test]
    fn gitignore_is_respected_without_a_git_dir() {
        let dir = TempDir::new("gitignore");
        dir.file(".gitignore", "*.log\nout/\n!keep.log\n");
        dir.file("app.log", "");
        dir.file("keep.log", "");
        dir.file("out/a.js", "");
        dir.file("src/a.ts", "");

        let entries = read_dir(dir.path()).unwrap();

        assert_eq!(names(&entries), ["src", ".gitignore", "keep.log"]);
    }

    #[test]
    fn gitignore_of_a_parent_and_of_the_directory_apply_when_expanding() {
        let dir = TempDir::new("gitignore-nested");
        dir.file(".gitignore", "*.tmp\n");
        dir.file("src/.gitignore", "secret.ts\n");
        dir.file("src/a.tmp", "");
        dir.file("src/secret.ts", "");
        dir.file("src/main.ts", "");

        let entries = read_dir(&dir.path().join("src")).unwrap();

        assert_eq!(names(&entries), [".gitignore", "main.ts"]);
    }

    #[test]
    fn loading_the_root_does_not_list_subdirectories() {
        let dir = TempDir::new("lazy");
        dir.file("src/a.ts", "");
        dir.file("src/deep/b.ts", "");
        dir.file("README.md", "");
        let mut tree = ProjectTree::new(dir.path().to_path_buf());
        assert!(tree.is_expanded(dir.path()));
        assert!(tree.rows().is_empty());

        let root = tree.root().to_path_buf();
        tree.set_children(root, read_dir(dir.path()).unwrap());

        assert_eq!(tree.loaded_count(), 1);
        let rows = tree.rows();
        let shown: Vec<_> = rows
            .iter()
            .map(|row| {
                (
                    row.entry.name.to_string_lossy().into_owned(),
                    row.depth,
                    row.expanded,
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("src".to_string(), 0, false),
                ("README.md".to_string(), 0, false)
            ]
        );
        assert!(!tree.is_loaded(&dir.path().join("src")));
    }

    #[test]
    fn expanding_lists_that_directory_only() {
        let dir = TempDir::new("expand");
        dir.file("src/a.ts", "");
        dir.file("src/deep/b.ts", "");
        let src = dir.path().join("src");
        let mut tree = ProjectTree::new(dir.path().to_path_buf());
        tree.set_children(dir.path().to_path_buf(), read_dir(dir.path()).unwrap());

        assert!(tree.expand(&src), "an unlisted directory must be listed");
        // Expanded but not listed yet: no children are shown.
        assert_eq!(tree.rows().len(), 1);
        tree.set_children(src.clone(), read_dir(&src).unwrap());

        let rows = tree.rows();
        let shown: Vec<_> = rows
            .iter()
            .map(|row| (row.entry.name.to_string_lossy().into_owned(), row.depth))
            .collect();
        assert_eq!(
            shown,
            [
                ("src".to_string(), 0),
                ("deep".to_string(), 1),
                ("a.ts".to_string(), 1)
            ]
        );
        assert!(rows[0].expanded);
        assert_eq!(tree.loaded_count(), 2);
        assert!(!tree.is_loaded(&src.join("deep")));
    }

    #[test]
    fn collapsing_hides_children_and_the_next_expand_lists_again() {
        let dir = TempDir::new("collapse");
        dir.file("src/a.ts", "");
        let src = dir.path().join("src");
        let mut tree = ProjectTree::new(dir.path().to_path_buf());
        tree.set_children(dir.path().to_path_buf(), read_dir(dir.path()).unwrap());
        tree.expand(&src);
        tree.set_children(src.clone(), read_dir(&src).unwrap());
        assert_eq!(tree.rows().len(), 2);

        tree.collapse(&src);

        assert_eq!(tree.rows().len(), 1);
        assert!(!tree.is_expanded(&src));
        dir.file("src/b.ts", "");
        assert!(tree.expand(&src));
        tree.set_children(src.clone(), read_dir(&src).unwrap());
        assert_eq!(tree.rows().len(), 3);
    }

    #[test]
    fn collapsing_drops_the_listings_of_expanded_descendants() {
        let dir = TempDir::new("collapse-deep");
        dir.file("src/deep/b.ts", "");
        let src = dir.path().join("src");
        let deep = src.join("deep");
        let mut tree = ProjectTree::new(dir.path().to_path_buf());
        tree.set_children(dir.path().to_path_buf(), read_dir(dir.path()).unwrap());
        tree.expand(&src);
        tree.set_children(src.clone(), read_dir(&src).unwrap());
        tree.expand(&deep);
        tree.set_children(deep.clone(), read_dir(&deep).unwrap());
        assert_eq!(tree.loaded_count(), 3);

        tree.collapse(&src);

        assert_eq!(tree.loaded_count(), 1);
        assert!(!tree.is_loaded(&deep));
        assert!(!tree.is_expanded(&deep));
        // Opening src again must list deep again, not show it half open.
        assert!(tree.expand(&src));
        tree.set_children(src.clone(), read_dir(&src).unwrap());
        let rows = tree.rows();
        assert_eq!(rows.len(), 2);
        assert!(!rows[1].expanded);
    }

    #[test]
    fn a_listing_for_a_directory_that_is_no_longer_expanded_is_ignored() {
        let dir = TempDir::new("late-listing");
        dir.file("src/a.ts", "");
        let src = dir.path().join("src");
        let mut tree = ProjectTree::new(dir.path().to_path_buf());
        tree.set_children(dir.path().to_path_buf(), read_dir(dir.path()).unwrap());
        assert!(tree.expand(&src));
        tree.collapse(&src);

        tree.set_children(src.clone(), read_dir(&src).unwrap());

        assert!(!tree.is_loaded(&src));
        assert_eq!(tree.loaded_count(), 1);
    }

    #[test]
    fn rows_share_the_listing_entries() {
        let dir = TempDir::new("shared-rows");
        dir.file("a.ts", "");
        let mut tree = ProjectTree::new(dir.path().to_path_buf());
        tree.set_children(dir.path().to_path_buf(), read_dir(dir.path()).unwrap());

        let first = tree.rows();
        let second = tree.rows();

        assert!(Arc::ptr_eq(&first[0].entry, &second[0].entry));
    }
}
