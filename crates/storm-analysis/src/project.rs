use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use ignore::WalkBuilder;
use oxc_resolver::{ResolveOptions, Resolver, TsconfigDiscovery};
use oxc_span::SourceType;
use salsa::{DatabaseImpl, Setter};
use storm_workspace::{ChangeKind, FileChange, is_excluded_dir, is_excluded_path};

use crate::{Binding, FileFacts, Name, NavigationSnapshot, analyze};

const MAX_SOURCE_BYTES: u64 = 2 * 1024 * 1024;
type ProjectFacts = BTreeMap<PathBuf, Arc<FileFacts>>;

#[salsa::input]
struct SourceFile {
    #[returns(ref)]
    path: PathBuf,
    #[returns(ref)]
    text: String,
}

#[salsa::tracked]
fn file_facts(db: &dyn salsa::Database, file: SourceFile) -> Arc<FileFacts> {
    Arc::new(analyze(file.path(db), file.text(db)).unwrap_or_default())
}

#[derive(Debug)]
pub enum IndexError {
    Io(io::Error),
    Cancelled,
}

impl From<io::Error> for IndexError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl std::fmt::Display for IndexError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "{error}"),
            Self::Cancelled => formatter.write_str("analysis cancelled"),
        }
    }
}

impl std::error::Error for IndexError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedImport {
    pub specifier: Name,
    pub target: PathBuf,
}

/// One project index, owned by a background worker.
pub struct ProjectIndex {
    watched_root: PathBuf,
    root: PathBuf,
    db: DatabaseImpl,
    resolver: Resolver,
    files: BTreeMap<PathBuf, SourceFile>,
    facts: Arc<ProjectFacts>,
    outgoing: Arc<BTreeMap<PathBuf, Vec<ResolvedImport>>>,
    incoming: Arc<BTreeMap<PathBuf, BTreeSet<PathBuf>>>,
    file_revisions: BTreeMap<PathBuf, u64>,
    revision: u64,
}

impl ProjectIndex {
    pub fn build(root: &Path, cancelled: &AtomicBool) -> Result<Self, IndexError> {
        check_cancelled(cancelled)?;
        let watched_root = root.to_path_buf();
        let root = root.canonicalize()?;
        let paths = source_paths(&root, cancelled)?;
        let mut index = Self {
            watched_root,
            root,
            db: DatabaseImpl::default(),
            resolver: Resolver::new(resolve_options()),
            files: BTreeMap::new(),
            facts: Arc::default(),
            outgoing: Arc::default(),
            incoming: Arc::default(),
            file_revisions: BTreeMap::new(),
            revision: 0,
        };
        for path in paths {
            check_cancelled(cancelled)?;
            if let Some(text) = read_source(&path)? {
                let input = SourceFile::new(&index.db, path.clone(), text);
                Arc::make_mut(&mut index.facts)
                    .insert(path.clone(), file_facts(&index.db, input).clone());
                index.files.insert(path, input);
            }
        }
        // The snapshot shares the facts map. Both edge maps start empty.
        for (path, facts) in index.snapshot().iter() {
            check_cancelled(cancelled)?;
            index.add_imports(path, facts);
        }
        check_cancelled(cancelled)?;
        Ok(index)
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Changes when a file or one of its transitive imports changes.
    pub fn file_revision(&self, path: &Path) -> Option<u64> {
        let path = self.index_path(path)?;
        self.files
            .contains_key(&path)
            .then(|| self.file_revisions.get(&path).copied().unwrap_or_default())
    }

    pub fn facts(&self, path: &Path) -> Option<Arc<FileFacts>> {
        self.facts.get(&self.index_path(path)?).cloned()
    }

    /// Cheap immutable view for project search and file structure. A save
    /// publishes a new map while existing search jobs can finish against theirs.
    pub fn snapshot(&self) -> Arc<BTreeMap<PathBuf, Arc<FileFacts>>> {
        Arc::clone(&self.facts)
    }

    pub fn navigation(&self) -> NavigationSnapshot {
        NavigationSnapshot {
            files: self.facts.clone(),
            outgoing: self.outgoing.clone(),
            incoming: self.incoming.clone(),
        }
    }

    /// Search project-owned declarations without walking dependencies on disk.
    pub fn symbols(&self, name: &str) -> Vec<(PathBuf, Binding)> {
        self.facts
            .iter()
            .flat_map(|(path, facts)| {
                facts
                    .bindings
                    .iter()
                    .filter(|binding| binding.name.text == name)
                    .map(|binding| (path.clone(), binding.clone()))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    pub fn imports(&self, path: &Path) -> &[ResolvedImport] {
        self.index_path(path)
            .and_then(|path| self.outgoing.get(&path))
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    pub fn dependents(&self, path: &Path) -> impl Iterator<Item = &Path> {
        self.index_path(path)
            .and_then(|path| self.incoming.get(&path))
            .into_iter()
            .flatten()
            .map(PathBuf::as_path)
    }

    /// Gather a batch before mutating state so a cancelled read never publishes
    /// a half-applied batch. Resolution is refreshed after the files are loaded.
    pub fn apply_changes(
        &mut self,
        changes: &[FileChange],
        cancelled: &AtomicBool,
    ) -> Result<u64, IndexError> {
        let mut changed_files = BTreeSet::new();
        let mut rescan = false;
        let mut topology_changed = false;
        for change in changes {
            check_cancelled(cancelled)?;
            let Some(path) = self.index_path(&change.path) else {
                continue;
            };
            if is_excluded_path(&path, std::slice::from_ref(&self.root)) {
                continue;
            }
            if path.extension().is_some_and(|ext| ext == "json") {
                topology_changed = true;
            }
            // A deferred write can replace a create, and remove/create coalesces
            // to Modified. Only known sources can skip the membership walk.
            let source = SourceType::from_path(&path).is_ok();
            let needs_membership = source || change.kind != ChangeKind::Modified;
            if path
                .file_name()
                .is_some_and(|name| name == ".gitignore" || name == ".ignore")
                || (needs_membership && !self.files.contains_key(&path))
                || (change.kind == ChangeKind::Removed
                    && self
                        .files
                        .keys()
                        .any(|file| file.starts_with(&path) && file != &path))
            {
                rescan = true;
            }
            if source {
                changed_files.insert(path);
            }
        }

        let mut updates = BTreeMap::new();
        if rescan {
            let allowed = source_paths(&self.root, cancelled)?;
            updates.extend(
                self.files
                    .keys()
                    .filter(|path| !allowed.contains(*path))
                    .map(|path| (path.clone(), None)),
            );
            changed_files.retain(|path| allowed.contains(path));
            changed_files.extend(
                allowed
                    .into_iter()
                    .filter(|path| !self.files.contains_key(path)),
            );
        }
        for path in changed_files {
            check_cancelled(cancelled)?;
            let text = read_source(&path)?;
            let previous = self.files.get(&path);
            if previous.map(|file| file.text(&self.db)) == text.as_ref() {
                continue;
            }
            updates.insert(path, text);
        }
        topology_changed |= updates
            .iter()
            .any(|(path, text)| self.files.contains_key(path) != text.is_some());
        check_cancelled(cancelled)?;
        if updates.is_empty() && !topology_changed {
            return Ok(self.revision);
        }

        let mut affected = BTreeSet::new();
        if !topology_changed {
            let mut visit: Vec<_> = updates.keys().cloned().collect();
            while let Some(path) = visit.pop() {
                if affected.insert(path.clone())
                    && let Some(importers) = self.incoming.get(&path)
                {
                    visit.extend(importers.iter().cloned());
                }
            }
        }
        let facts = Arc::make_mut(&mut self.facts);
        for (path, text) in &mut updates {
            match (self.files.get(path).copied(), text.take()) {
                (Some(file), Some(text)) => {
                    file.set_text(&mut self.db).to(text);
                    facts.insert(path.clone(), file_facts(&self.db, file).clone());
                }
                (None, Some(text)) => {
                    let file = SourceFile::new(&self.db, path.clone(), text);
                    self.files.insert(path.clone(), file);
                    facts.insert(path.clone(), file_facts(&self.db, file).clone());
                }
                (_, None) => {
                    self.files.remove(path);
                    facts.remove(path);
                    self.file_revisions.remove(path);
                }
            }
        }
        if topology_changed {
            self.resolver.clear_cache();
            self.outgoing = Arc::default();
            self.incoming = Arc::default();
            for (path, facts) in self.snapshot().iter() {
                self.add_imports(path, facts);
            }
        } else {
            for path in updates.keys() {
                self.refresh_imports(path);
            }
        }
        self.revision += 1;
        if topology_changed {
            self.file_revisions
                .extend(self.files.keys().cloned().map(|path| (path, self.revision)));
        } else {
            self.file_revisions
                .extend(affected.into_iter().map(|path| (path, self.revision)));
        }
        Ok(self.revision)
    }

    pub(crate) fn index_path(&self, path: &Path) -> Option<PathBuf> {
        let relative = path
            .strip_prefix(&self.root)
            .or_else(|_| path.strip_prefix(&self.watched_root))
            .ok()?;
        relative
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
            .then(|| self.root.join(relative))
    }

    pub(crate) fn indexed_source(&self, path: &Path) -> Option<&str> {
        self.files
            .get(path)
            .map(|file| file.text(&self.db).as_str())
    }

    pub(crate) fn resolve_path(&self, importer: &Path, specifier: &str) -> Option<PathBuf> {
        let resolution = if matches!(
            importer.extension().and_then(|ext| ext.to_str()),
            Some("ts" | "tsx" | "mts" | "cts")
        ) {
            self.resolver
                .resolve_dts(importer, specifier)
                .or_else(|_| self.resolver.resolve_file(importer, specifier))
        } else {
            self.resolver.resolve_file(importer, specifier)
        };
        Some(resolution.ok()?.into_path_buf())
    }

    fn refresh_imports(&mut self, path: &Path) {
        for old in Arc::make_mut(&mut self.outgoing)
            .remove(path)
            .into_iter()
            .flatten()
        {
            let map = Arc::make_mut(&mut self.incoming);
            if let Some(incoming) = map.get_mut(&old.target) {
                incoming.remove(path);
                if incoming.is_empty() {
                    map.remove(&old.target);
                }
            }
        }
        if let Some(facts) = self.facts.get(path).cloned() {
            self.add_imports(path, &facts);
        }
    }

    fn add_imports(&mut self, path: &Path, facts: &FileFacts) {
        let imports: Vec<_> = facts
            .requests
            .iter()
            .filter_map(|request| {
                let target = self.resolve_path(path, &request.specifier.text)?;
                Arc::make_mut(&mut self.incoming)
                    .entry(target.clone())
                    .or_default()
                    .insert(path.to_path_buf());
                Some(ResolvedImport {
                    specifier: request.specifier.clone(),
                    target,
                })
            })
            .collect();
        if !imports.is_empty() {
            Arc::make_mut(&mut self.outgoing).insert(path.to_path_buf(), imports);
        }
    }
}

fn source_paths(root: &Path, cancelled: &AtomicBool) -> Result<BTreeSet<PathBuf>, IndexError> {
    let mut builder = WalkBuilder::new(root);
    builder
        .hidden(false)
        .require_git(false)
        .filter_entry(|entry| {
            entry.depth() == 0
                || !entry.file_type().is_some_and(|kind| kind.is_dir())
                || !is_excluded_dir(entry.file_name())
        });
    let mut paths = BTreeSet::new();
    for entry in builder.build() {
        check_cancelled(cancelled)?;
        let Ok(entry) = entry else { continue };
        if entry.file_type().is_some_and(|kind| kind.is_file())
            && SourceType::from_path(entry.path()).is_ok()
        {
            paths.insert(entry.into_path());
        }
    }
    Ok(paths)
}

fn resolve_options() -> ResolveOptions {
    ResolveOptions {
        tsconfig: Some(TsconfigDiscovery::Auto),
        extensions: [
            ".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs", ".json",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
        extension_alias: [
            (".js", [".ts", ".tsx", ".js"]),
            (".mjs", [".mts", ".d.mts", ".mjs"]),
            (".cjs", [".cts", ".d.cts", ".cjs"]),
        ]
        .into_iter()
        .map(|(from, to)| (from.to_owned(), to.map(str::to_owned).into()))
        .collect(),
        condition_names: ["types", "import", "require", "node"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        ..ResolveOptions::default()
    }
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), IndexError> {
    if cancelled.load(Ordering::Acquire) {
        return Err(IndexError::Cancelled);
    }
    Ok(())
}

fn read_source(path: &Path) -> io::Result<Option<String>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() || metadata.len() > MAX_SOURCE_BYTES {
        return Ok(None);
    }
    match File::open(path).and_then(|file| read_text(file, metadata.len() as usize)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        result => result,
    }
}

fn read_text(reader: impl Read, expected: usize) -> io::Result<Option<String>> {
    // Metadata sizes the first read. Only EOF or the limit ends it, even after a short read.
    let mut bytes = Vec::with_capacity(expected);
    let size = reader.take(MAX_SOURCE_BYTES + 1).read_to_end(&mut bytes)?;
    if size as u64 > MAX_SOURCE_BYTES {
        return Ok(None);
    }
    if bytes.starts_with(b"\xef\xbb\xbf") {
        bytes.drain(..3);
    }
    Ok(String::from_utf8(bytes).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_source_fits_in_one_data_read() {
        struct CountReads<'a> {
            source: &'a [u8],
            data_reads: usize,
        }

        impl Read for CountReads<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let size = self.source.read(buf)?;
                self.data_reads += usize::from(size != 0);
                Ok(size)
            }
        }

        let source = "export const message = 'hello';\n".repeat(4);
        let mut reader = CountReads {
            source: source.as_bytes(),
            data_reads: 0,
        };
        let text = read_text(&mut reader, source.len()).unwrap().unwrap();
        assert_eq!(text, source);
        assert_eq!(reader.data_reads, 1);
    }

    #[test]
    fn stale_source_size_never_truncates_or_bypasses_the_limit() {
        let first = b"\xef\xbb".as_slice();
        let rest = b"\xbfexport const value = 1;".as_slice();
        let text = read_text(first.chain(rest), first.len()).unwrap().unwrap();
        assert_eq!(text, "export const value = 1;");
        assert_eq!(read_text(first, 128).unwrap(), None);

        let mut growing = io::repeat(b'x').take(MAX_SOURCE_BYTES + 2);
        assert_eq!(read_text(&mut growing, 32).unwrap(), None);
        assert_eq!(growing.limit(), 1);
    }
}
