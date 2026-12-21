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
        let result = {
            let mut store = Store::open(&transaction)?;
            store.prune(now, self.limits)?;
            let result = update(&mut store, now)?;
            store.prune(now, self.limits)?;
            store.meta.insert((), (store.next_id, store.bytes))?;
            result
        };
        transaction.commit()?;
        Ok(result)
    }
}

struct Store<'txn> {
    versions: Table<'txn, u64, VersionRow<'static>>,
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
        Ok(Self {
            versions: transaction.open_table(VERSIONS)?,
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
        let row = self.versions.get(key.value().1)?.ok_or_else(missing)?;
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

    fn prune(&mut self, now: u64, limits: Limits) -> Result<()> {
        let cutoff = now.saturating_sub(limits.age.as_secs());
        loop {
            let Some((key, row)) = self.versions.first()? else {
                break;
            };
            let (path, timestamp, digest) = row.value();
            if timestamp >= cutoff
                && self.bytes <= limits.bytes
                && self.versions.len()? <= limits.entries
            {
                break;
            }
            let id = key.value();
            let path = path.to_vec();
            let digest = digest.map(<[u8]>::to_vec);
            drop(row);
            drop(key);
            self.versions.remove(id)?;
            self.paths.remove((path.as_slice(), id))?;
            if let Some(digest) = digest {
                let (refs, bytes) = self.blob(&digest)?;
                if refs == 1 {
                    self.blobs.remove(digest.as_slice())?;
                    self.bytes -= bytes.len() as u64;
                } else {
                    self.blobs
                        .insert(digest.as_slice(), (refs - 1, bytes.as_slice()))?;
                }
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
mod tests {
    use super::*;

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
