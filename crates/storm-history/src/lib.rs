//! Durable local file history for one project.

use std::{
    fmt::Write as _,
    fs::{self, OpenOptions},
    io,
    path::{Component, Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use redb::{
    ConcurrencyMode, Database, ReadableDatabase, ReadableTable, ReadableTableMetadata, Table,
    TableDefinition, WriteTransaction, backends::FileBackend,
};
use sha2::{Digest, Sha256};

type VersionRow<'a> = (&'a [u8], u64, Option<&'a [u8]>);
type BlobRow<'a> = (u64, &'a [u8]);
type PathKey<'a> = (&'a [u8], u64);

const VERSIONS: TableDefinition<u64, VersionRow<'static>> = TableDefinition::new("versions");
const INDEXED_ID: TableDefinition<(), u64> = TableDefinition::new("indexed_id");
const BY_TIME: TableDefinition<(u64, u64), ()> = TableDefinition::new("by_time");
// A deletion expired after this surviving ID, so it cannot stand for a current file.
const DELETED_AFTER: TableDefinition<u64, ()> = TableDefinition::new("deleted_after");
const BY_PATH: TableDefinition<PathKey<'static>, ()> = TableDefinition::new("paths");
const BLOBS: TableDefinition<&[u8], BlobRow<'static>> = TableDefinition::new("blobs");
const META: TableDefinition<(), (u64, u64)> = TableDefinition::new("meta");
pub const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub age: Duration,
    pub bytes: u64,
    pub entries: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            age: Duration::from_secs(30 * 24 * 60 * 60),
            bytes: 100 * 1024 * 1024,
            entries: 10_000,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Version {
    pub id: u64,
    pub timestamp: u64,
    pub deleted: bool,
}

/// One database per project, stored outside the project. Open and call it off the UI thread.
pub struct History {
    db: Database,
    limits: Limits,
}

#[cfg(test)]
thread_local! {
    static NOW: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    static EXPIRY_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static INDEX_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static COMMITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl History {
    /// Path for a project whose root has already been canonicalized.
    pub fn database_path(directory: &Path, root: &Path) -> PathBuf {
        let project = Sha256::digest(root.as_os_str().as_encoded_bytes());
        let mut name = String::with_capacity(project.len() * 2 + ".redb".len());
        for byte in project {
            write!(name, "{byte:02x}").expect("writing to a string cannot fail");
        }
        name.push_str(".redb");
        directory.join(name)
    }

    pub fn open(path: &Path, limits: Limits) -> Result<Self> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent)?;
        }
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let file = options.open(path)?;
        let db = Database::builder()
            .set_concurrency_mode(ConcurrencyMode::MultiWriter)
            .create_with_backend(FileBackend::new(file))?;
        let history = Self { db, limits };
        history.write(|_, _| Ok(()))?;
        Ok(history)
    }

    /// Record the bytes captured by a successful save, including its original newline and BOM.
    pub fn saved(&self, path: &Path, bytes: &[u8]) -> Result<Option<Version>> {
        let path = path_key(path)?;
        if !self.accepts(bytes) {
            return Ok(None);
        }
        let digest = Sha256::digest(bytes);
        self.write(|store, now| store.save(path, &digest, bytes, now))
    }

    fn accepts(&self, bytes: &[u8]) -> bool {
        self.limits.entries > 0
            && bytes.len() <= MAX_FILE_BYTES
            && bytes.len() as u64 <= self.limits.bytes
    }

    pub fn deleted(&self, path: &Path) -> Result<Option<Version>> {
        let path = path_key(path)?;
        self.write(|store, now| store.delete(path, now))
    }

    /// Reconcile one watcher batch in a single transaction. The caller checks
    /// disk and pending moves only for live, tracked paths under these roots.
    pub fn deleted_under(
        &self,
        mut roots: Vec<&Path>,
        mut missing_on_disk: impl FnMut(&Path) -> bool,
    ) -> Result<()> {
        for root in &roots {
            path_key(root)?;
        }
        // Path orders by components. After dropping nested roots, only the
        // nearest preceding root can contain a given path.
        roots.sort_unstable();
        roots.dedup_by(|next, previous| next.starts_with(*previous));
        self.write(|store, now| {
            let mut deleted = Vec::new();
            let mut previous = Vec::new();
            // The reverse path index puts each path's newest revision first.
            for item in store.paths.iter()?.rev() {
                #[cfg(test)]
                INDEX_VISITS.set(INDEX_VISITS.get() + 1);
                let (key, _) = item?;
                let (bytes, id) = key.value();
                if previous == bytes {
                    continue;
                }
                bytes.clone_into(&mut previous);
                #[cfg(unix)]
                let path = {
                    use std::os::unix::ffi::OsStrExt as _;
                    Path::new(std::ffi::OsStr::from_bytes(bytes))
                };
                #[cfg(not(unix))]
                let path = Path::new(std::str::from_utf8(bytes)?);
                let end = roots.partition_point(|root| *root <= path);
                if end == 0 || !path.starts_with(roots[end - 1]) {
                    continue;
                }
                path_key(path)?;
                let row = store.versions.get(id)?.ok_or_else(missing)?;
                if row.value().2.is_some()
                    && store.deleted_after.get(id)?.is_none()
                    && missing_on_disk(path)
                {
                    deleted.push(bytes.to_vec());
                }
            }
            for path in deleted {
                store.append(&path, None, now)?;
            }
            Ok(())
        })
    }

    /// Commit the eligible ends of a move using the verified disk snapshot.
    /// Check for removal after recording the snapshot, before committing.
    pub fn moved(
        &self,
        source: Option<&Path>,
        destination: Option<(&Path, &[u8])>,
        removed: impl FnOnce() -> bool,
    ) -> Result<()> {
        self.write(|store, now| {
            if let Some(path) = source {
                store.delete(path_key(path)?, now)?;
                // The tombstone can evict the snapshot that save would reuse.
                store.prune(now, self.limits)?;
            }
            if let Some((path, bytes)) = destination
                && self.accepts(bytes)
            {
                let key = path_key(path)?;
                store.save(key, &Sha256::digest(bytes), bytes, now)?;
                if removed() {
                    store.delete(key, now)?;
                }
            }
            Ok(())
        })
    }

    /// Preserve the source's earlier revisions and carry its current content to the new path.
    pub fn renamed(&self, source: &Path, target: &Path) -> Result<Option<Version>> {
        let source = path_key(source)?;
        let target = path_key(target)?;
        if source == target {
            return Ok(None);
        }
        self.write(|store, now| {
            let Some(Some(digest)) = store.previous(source)? else {
                return Ok(None);
            };
            if store.previous(target)?.flatten().as_deref() != Some(&digest) {
                store.retain_blob(&digest)?;
                store.append(target, Some(&digest), now)?;
            }
            store.append(source, None, now).map(Some)
        })
    }

    pub fn versions(&self, path: &Path, limit: usize) -> Result<Vec<Version>> {
        let path = path_key(path)?;
        let read = self.db.begin_read()?;
        let by_path = read.open_table(BY_PATH)?;
        let versions = read.open_table(VERSIONS)?;
        let mut result = Vec::new();
        for item in by_path
            .range((path, 0)..=(path, u64::MAX))?
            .rev()
            .take(limit)
        {
            let (key, _) = item?;
            let (_, id) = key.value();
            let row = versions.get(id)?.ok_or_else(missing)?;
            let (_, timestamp, blob) = row.value();
            result.push(Version {
                id,
                timestamp,
                deleted: blob.is_none(),
            });
        }
        Ok(result)
    }

    pub fn content(&self, path: &Path, id: u64) -> Result<Option<Vec<u8>>> {
        let path = path_key(path)?;
        let read = self.db.begin_read()?;
        let versions = read.open_table(VERSIONS)?;
        let Some(row) = versions.get(id)? else {
            return Ok(None);
        };
        let (stored_path, _, blob) = row.value();
        let Some(blob) = blob.filter(|_| stored_path == path) else {
            return Ok(None);
        };
        let blobs = read.open_table(BLOBS)?;
        let bytes = blobs.get(blob)?.ok_or_else(missing)?;
        Ok(Some(bytes.value().1.to_vec()))
    }

    fn write<T>(&self, update: impl FnOnce(&mut Store<'_>, u64) -> Result<T>) -> Result<T> {
        let transaction = self.db.begin_write()?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        #[cfg(test)]
        let now = NOW.get().unwrap_or(now);
        let result = {
            let mut store = Store::open(&transaction)?;
            store.prune(now, self.limits)?;
            let result = update(&mut store, now)?;
            store.prune(now, self.limits)?;
            store.meta.insert((), (store.next_id, store.bytes))?;
            store.indexed_id.insert((), store.next_id)?;
            result
        };
        transaction.commit()?;
        #[cfg(test)]
        COMMITS.set(COMMITS.get() + 1);
        Ok(result)
    }
}

struct Store<'txn> {
    versions: Table<'txn, u64, VersionRow<'static>>,
    indexed_id: Table<'txn, (), u64>,
    times: Table<'txn, (u64, u64), ()>,
    deleted_after: Table<'txn, u64, ()>,
    paths: Table<'txn, PathKey<'static>, ()>,
    blobs: Table<'txn, &'static [u8], BlobRow<'static>>,
    meta: Table<'txn, (), (u64, u64)>,
    next_id: u64,
    bytes: u64,
}

impl<'txn> Store<'txn> {
    fn open(transaction: &'txn WriteTransaction) -> Result<Self> {
        let meta = transaction.open_table(META)?;
        let (next_id, bytes) = meta.get(())?.map(|row| row.value()).unwrap_or_default();
        let versions = transaction.open_table(VERSIONS)?;
        let mut times = transaction.open_table(BY_TIME)?;
        let indexed_id = transaction.open_table(INDEXED_ID)?;
        let mut deleted_after = transaction.open_table(DELETED_AFTER)?;
        // Older builds append with increasing IDs but may prune as many
        // rows as they add. Pruning alone changes only the row count.
        let indexed = indexed_id.get(())?.map(|row| row.value());
        if indexed != Some(next_id) || times.len()? != versions.len()? {
            times.retain(|_, _| false)?;
            for item in versions.iter()? {
                #[cfg(test)]
                EXPIRY_VISITS.set(EXPIRY_VISITS.get() + 1);
                let (key, row) = item?;
                times.insert((row.value().1, key.value()), ())?;
            }
            let mut orphans = Vec::new();
            for item in deleted_after.iter()? {
                #[cfg(test)]
                EXPIRY_VISITS.set(EXPIRY_VISITS.get() + 1);
                let id = item?.0.value();
                if versions.get(id)?.is_none() {
                    orphans.push(id);
                }
            }
            for id in orphans {
                deleted_after.remove(id)?;
            }
        }
        Ok(Self {
            versions,
            indexed_id,
            times,
            deleted_after,
            paths: transaction.open_table(BY_PATH)?,
            blobs: transaction.open_table(BLOBS)?,
            meta,
            next_id,
            bytes,
        })
    }

    fn previous(&self, path: &[u8]) -> Result<Option<Option<Vec<u8>>>> {
        let mut same_path = self.paths.range((path, 0)..=(path, u64::MAX))?;
        let Some((key, _)) = same_path.next_back().transpose()? else {
            return Ok(None);
        };
        let id = key.value().1;
        if self.deleted_after.get(id)?.is_some() {
            return Ok(Some(None));
        }
        let row = self.versions.get(id)?.ok_or_else(missing)?;
        Ok(Some(row.value().2.map(<[u8]>::to_vec)))
    }

    fn save(
        &mut self,
        path: &[u8],
        digest: &[u8],
        bytes: &[u8],
        now: u64,
    ) -> Result<Option<Version>> {
        if self.previous(path)?.flatten().as_deref() == Some(digest) {
            return Ok(None);
        }
        self.add_blob(digest, bytes)?;
        self.append(path, Some(digest), now).map(Some)
    }

    fn delete(&mut self, path: &[u8], now: u64) -> Result<Option<Version>> {
        if self.previous(path)?.flatten().is_none() {
            return Ok(None);
        }
        self.append(path, None, now).map(Some)
    }

    fn append(&mut self, path: &[u8], digest: Option<&[u8]>, timestamp: u64) -> Result<Version> {
        self.next_id = self.next_id.checked_add(1).ok_or_else(missing)?;
        let id = self.next_id;
        self.versions.insert(id, (path, timestamp, digest))?;
        self.paths.insert((path, id), ())?;
        self.times.insert((timestamp, id), ())?;
        Ok(Version {
            id,
            timestamp,
            deleted: digest.is_none(),
        })
    }

    fn add_blob(&mut self, digest: &[u8], bytes: &[u8]) -> Result<()> {
        if self.blobs.get(digest)?.is_some() {
            self.retain_blob(digest)
        } else {
            self.blobs.insert(digest, (1, bytes))?;
            self.bytes += bytes.len() as u64;
            Ok(())
        }
    }

    fn retain_blob(&mut self, digest: &[u8]) -> Result<()> {
        let (refs, bytes) = self.blob(digest)?;
        self.blobs.insert(digest, (refs + 1, bytes.as_slice()))?;
        Ok(())
    }

    fn blob(&self, digest: &[u8]) -> Result<(u64, Vec<u8>)> {
        let row = self.blobs.get(digest)?.ok_or_else(missing)?;
        let (refs, bytes) = row.value();
        Ok((refs, bytes.to_vec()))
    }

    fn earliest(&self) -> Result<Option<(u64, u64)>> {
        Ok(self.times.first()?.map(|(key, _)| key.value()))
    }

    fn prune(&mut self, now: u64, limits: Limits) -> Result<()> {
        let cutoff = now.saturating_sub(limits.age.as_secs());
        // A clock reversal can put an expired timestamp behind a live ID.
        // Consume all expired rows before choosing any capacity victims.
        while let Some((timestamp, id)) = self.earliest()? {
            #[cfg(test)]
            EXPIRY_VISITS.set(EXPIRY_VISITS.get() + 1);
            if timestamp >= cutoff {
                break;
            }
            self.evict(id)?;
        }
        while self.bytes > limits.bytes || self.versions.len()? > limits.entries {
            let (key, row) = self.versions.first()?.ok_or_else(missing)?;
            #[cfg(test)]
            EXPIRY_VISITS.set(EXPIRY_VISITS.get() + 1);
            let id = key.value();
            drop(key);
            drop(row);
            self.evict(id)?;
        }
        Ok(())
    }

    fn evict(&mut self, id: u64) -> Result<()> {
        #[cfg(test)]
        EXPIRY_VISITS.set(EXPIRY_VISITS.get() + 1);
        let row = self.versions.remove(id)?.ok_or_else(missing)?;
        let (path, timestamp, digest) = row.value();
        self.times.remove((timestamp, id))?.ok_or_else(missing)?;
        self.paths.remove((path, id))?.ok_or_else(missing)?;
        // Preserve the deletion boundary even across reopen. If this row
        // carried a boundary itself, pass it to the next older survivor.
        let deleted_after = self.deleted_after.remove(id)?.is_some();
        if digest.is_none() || deleted_after {
            let mut older = self.paths.range((path, 0)..(path, id))?;
            if let Some((key, _)) = older.next_back().transpose()? {
                #[cfg(test)]
                EXPIRY_VISITS.set(EXPIRY_VISITS.get() + 1);
                self.deleted_after.insert(key.value().1, ())?;
            }
        }
        if let Some(digest) = digest {
            let digest = digest.to_vec();
            drop(row);
            let (refs, bytes) = self.blob(&digest)?;
            if refs == 1 {
                self.blobs.remove(digest.as_slice())?;
                self.bytes -= bytes.len() as u64;
            } else {
                self.blobs
                    .insert(digest.as_slice(), (refs - 1, bytes.as_slice()))?;
            }
        }
        Ok(())
    }
}

fn path_key(path: &Path) -> io::Result<&[u8]> {
    if path.as_os_str().is_empty()
        || !path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "history paths must be project-relative",
        ));
    }
    Ok(path.as_os_str().as_encoded_bytes())
}

fn missing() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "local history index is inconsistent",
    )
}

#[cfg(test)]
mod expiry;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_folder_bounds() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("history.redb");
        let history = History::open(&path, Limits::default())?;
        history.write(|store, now| {
            for i in 0..5_000 {
                let folder = if i % 2 == 0 { "src" } else { "src-old" };
                let name = format!("{folder}/{i}/file");
                for bytes in [b"one", b"two"] {
                    store.save(name.as_bytes(), &Sha256::digest(bytes), bytes, now)?;
                }
            }
            Ok(())
        })?;
        let read = history.db.begin_read()?;
        assert_eq!(read.open_table(BY_PATH)?.len()?, 10_000);
        drop(read);
        let mut roots: Vec<_> = (0..4095)
            .map(|i| PathBuf::from(format!("src/{i}")))
            .collect();
        roots.push(PathBuf::from("src"));
        let mut probes = std::collections::HashSet::new();
        INDEX_VISITS.set(0);
        COMMITS.set(0);
        let removed = roots.iter().map(PathBuf::as_path).collect();
        history.deleted_under(removed, |file| {
            assert!(file.starts_with("src"));
            assert!(probes.insert(file.to_owned()));
            let error = fs::symlink_metadata(directory.path().join(file)).unwrap_err();
            error.kind() == io::ErrorKind::NotFound
        })?;
        assert_eq!(probes.len(), 2_500);
        assert!((2_500..=10_000).contains(&INDEX_VISITS.get()));
        assert_eq!(COMMITS.get(), 1);
        let removed = Path::new("src/4998/file");
        let kept = Path::new("src-old/4999/file");
        assert!(history.versions(removed, 1)?[0].deleted);
        assert!(!history.versions(kept, 1)?[0].deleted);
        drop(history);

        for limit in ["age", "bytes", "entries"] {
            let path = directory.path().join(limit);
            let mut history = History::open(&path, Limits::default())?;
            let a = Path::new("src/a");
            let b = Path::new("src/b");
            let shared = b"same".as_slice();
            let digest = Sha256::digest(shared);
            history.write(|store, now| {
                let time = if limit == "age" { now - 3600 } else { now };
                store.save(b"src/old", &Sha256::digest(b"old"), b"old", time)?;
                Ok(())
            })?;
            let first = history.saved(a, shared)?.unwrap();
            let second = history.saved(b, shared)?.unwrap();
            match limit {
                "age" => history.limits.age = Duration::from_secs(60),
                "bytes" => history.limits.bytes = 4,
                _ => history.limits.entries = 5,
            }
            let limits = history.limits;
            history.deleted_under(vec![Path::new("src")], |_| true)?;
            drop(history);

            let history = History::open(&path, limits)?;
            let read = history.db.begin_read()?;
            let paths = read.open_table(BY_PATH)?;
            let versions = read.open_table(VERSIONS)?;
            let blobs = read.open_table(BLOBS)?;
            let count = if limit == "entries" { 5 } else { 4 };
            assert_eq!(paths.len()?, count);
            assert_eq!(versions.len()?, count);
            assert_eq!(blobs.len()?, 1);
            assert_eq!(blobs.get(digest.as_slice())?.unwrap().value(), (2, shared));
            let meta = read.open_table(META)?;
            assert_eq!(meta.get(())?.unwrap().value(), (count + 1, 4));
            for (file, original) in [(a, first), (b, second)] {
                let rows = history.versions(file, 10)?;
                assert_eq!(rows.len(), 2);
                assert!(rows[0].deleted);
                assert_eq!(rows[1], original);
                let bytes = history.content(file, original.id)?;
                assert_eq!(bytes.as_deref(), Some(shared));
            }
            let old = history.versions(Path::new("src/old"), 10)?;
            if limit == "entries" {
                assert_eq!(old.len(), 1);
                assert!(old[0].deleted);
            } else {
                assert!(old.is_empty());
            }
        }
        Ok(())
    }

    #[test]
    fn history_move_atomic() -> Result<()> {
        let source = Path::new("source.ts");
        let target = Path::new("target.ts");
        let old = b"old".as_slice();
        let other = b"other".as_slice();
        let disk = b"\xef\xbb\xbfnew\r\n".as_slice();
        let limits = Limits {
            entries: 2,
            ..Limits::default()
        };
        for remaining in [1, 2] {
            let directory = tempfile::tempdir()?;
            let path = directory.path().join("history.redb");
            let history = History::open(&path, limits)?;
            let first = history.saved(source, old)?.unwrap();
            let second = history.saved(target, other)?.unwrap();
            // Exhaust the real ID allocator on the destination insert or
            // on its following deletion, after the source has been mutated.
            let last = u64::MAX - remaining;
            history.write(|store, _| {
                store.next_id = last;
                Ok(())
            })?;
            let mut inserted = false;
            let result = history.moved(Some(source), Some((target, disk)), || {
                inserted = true;
                true
            });
            assert!(result.is_err());
            assert_eq!(inserted, remaining == 2);
            drop(history);

            let history = History::open(&path, limits)?;
            assert_eq!(history.versions(source, 10)?, [first]);
            assert_eq!(history.versions(target, 10)?, [second]);
            let read = history.db.begin_read()?;
            let paths = read.open_table(BY_PATH)?;
            let blobs = read.open_table(BLOBS)?;
            let versions = read.open_table(VERSIONS)?;
            let meta = read.open_table(META)?;
            assert_eq!(paths.len()?, 2);
            assert_eq!(versions.len()?, 2);
            assert_eq!(blobs.len()?, 2);
            assert_eq!(meta.get(())?.unwrap().value(), (last, 8));
            for (file, version, bytes) in [(source, first, old), (target, second, other)] {
                let key = path_key(file)?;
                let digest = Sha256::digest(bytes);
                assert!(paths.get((key, version.id))?.is_some());
                assert_eq!(
                    versions.get(version.id)?.unwrap().value(),
                    (key, version.timestamp, Some(digest.as_slice()))
                );
                assert_eq!(blobs.get(digest.as_slice())?.unwrap().value(), (1, bytes));
                assert_eq!(history.content(file, version.id)?.as_deref(), Some(bytes));
            }
            assert!(blobs.get(Sha256::digest(disk).as_slice())?.is_none());

            let saved = history.saved(target, disk)?.unwrap();
            assert_eq!(saved.id, last + 1);
            assert!(history.versions(source, 10)?.is_empty());
            assert_eq!(history.versions(target, 10)?, [saved, second]);
            assert_eq!(history.content(target, saved.id)?.as_deref(), Some(disk));
            let read = history.db.begin_read()?;
            let blobs = read.open_table(BLOBS)?;
            assert_eq!(blobs.len()?, 2);
            assert!(blobs.get(Sha256::digest(old).as_slice())?.is_none());
            let meta = read.open_table(META)?;
            assert_eq!(meta.get(())?.unwrap().value(), (saved.id, 13));
        }
        Ok(())
    }

    #[test]
    fn history_move_reuses_only_surviving_snapshots() -> Result<()> {
        let source = Path::new("source.ts");
        let target = Path::new("target.ts");
        let disk = b"\xef\xbb\xbfnew\r\n".as_slice();
        for entries in [2, 3] {
            let directory = tempfile::tempdir()?;
            let path = directory.path().join("history.redb");
            let limits = Limits {
                entries,
                ..Limits::default()
            };
            let history = History::open(&path, limits)?;
            let original = history.saved(target, disk)?.unwrap();
            history.saved(source, b"old")?.unwrap();
            history.moved(Some(source), Some((target, disk)), || false)?;
            drop(history);

            let history = History::open(&path, limits)?;
            let deleted = history.versions(source, 1)?[0];
            assert!(deleted.deleted);
            let snapshots = history.versions(target, 10)?;
            assert_eq!(snapshots.len(), 1);
            let id = snapshots[0].id;
            if entries == 2 {
                assert!(id > deleted.id);
            } else {
                assert_eq!(id, original.id);
            }
            assert_eq!(history.content(target, id)?.as_deref(), Some(disk));
        }
        Ok(())
    }

    #[test]
    fn interrupted_update_rolls_back_blobs_and_metadata_together() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.redb");
        let history = History::open(&path, Limits::default()).unwrap();
        let expected = history.saved(Path::new("file"), b"good").unwrap().unwrap();
        let bad = Sha256::digest(b"bad");
        let result = history.write(|store, now| {
            store.add_blob(&bad, b"bad")?;
            store.append(b"file", Some(&bad), now)?;
            Err::<(), _>(io::Error::other("injected write failure").into())
        });
        assert!(result.is_err());
        drop(history);
        let history = History::open(&path, Limits::default()).unwrap();
        assert_eq!(history.versions(Path::new("file"), 10).unwrap(), [expected]);
        assert_eq!(
            history
                .content(Path::new("file"), expected.id)
                .unwrap()
                .unwrap(),
            b"good"
        );
        let read = history.db.begin_read().unwrap();
        assert!(
            read.open_table(BLOBS)
                .unwrap()
                .get(bad.as_slice())
                .unwrap()
                .is_none()
        );
    }
}
