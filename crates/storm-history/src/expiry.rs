use super::*;

fn limits() -> Limits {
    Limits {
        age: Duration::from_secs(60),
        ..Limits::default()
    }
}

// Write only the four original tables, without running any current store code.
fn legacy(path: &Path, rows: impl Iterator<Item = (String, u64)>) -> Result<()> {
    let db = Database::create(path)?;
    let txn = db.begin_write()?;
    {
        let mut versions = txn.open_table(VERSIONS)?;
        let mut paths = txn.open_table(BY_PATH)?;
        let mut blobs = txn.open_table(BLOBS)?;
        let mut bytes = 0;
        let mut id = 0;
        for (name, time) in rows {
            let key = name.as_bytes();
            let hash = Sha256::digest(key);
            id += 1;
            bytes += key.len() as u64;
            versions.insert(id, (key, time, Some(hash.as_slice())))?;
            paths.insert((key, id), ())?;
            blobs.insert(hash.as_slice(), (1, key))?;
        }
        txn.open_table(META)?.insert((), (id, bytes))?;
    }
    txn.commit()?;
    Ok(())
}

fn three(path: &Path) -> Result<History> {
    NOW.set(Some(100));
    let history = History::open(path, limits())?;
    for (name, time, id) in [("a", 100, 1), ("b", 90, 2), ("c", 101, 3)] {
        NOW.set(Some(time));
        let saved = history.saved(Path::new(name), name.as_bytes())?.unwrap();
        assert_eq!((saved.id, saved.timestamp), (id, time));
    }
    Ok(history)
}

fn survivors(history: &History, expected: &[(u64, u64)]) -> Result<()> {
    let read = history.db.begin_read()?;
    let paths = read.open_table(BY_PATH)?;
    let versions = read.open_table(VERSIONS)?;
    let blobs = read.open_table(BLOBS)?;
    assert_eq!(versions.len()?, expected.len() as u64);
    assert_eq!(paths.len()?, versions.len()?);
    assert_eq!(blobs.len()?, versions.len()?);
    let times = read.open_table(BY_TIME)?;
    assert_eq!(times.len()?, versions.len()?);
    for &(id, time) in expected {
        assert!(times.get((time, id))?.is_some());
        let name = ["", "a", "b", "c", "d"][id as usize];
        let path = Path::new(name);
        let rows = history.versions(path, 10)?;
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].id, rows[0].timestamp), (id, time));
        assert_eq!(history.content(path, id)?.unwrap(), name.as_bytes());
    }
    assert!(history.versions(Path::new("b"), 10)?.is_empty());
    assert_eq!(history.content(Path::new("b"), 2)?, None);
    assert!(paths.get((b"b".as_slice(), 2))?.is_none());
    assert!(blobs.get(Sha256::digest(b"b").as_slice())?.is_none());
    Ok(())
}

#[test]
fn history_clock_reversal() -> Result<()> {
    for mode in ["reopen", "write", "legacy"] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("history");
        let history = if mode == "legacy" {
            let rows = [("a", 100), ("b", 90), ("c", 101)];
            legacy(&path, rows.into_iter().map(|(s, t)| (s.to_owned(), t)))?;
            NOW.set(Some(160));
            History::open(&path, limits())?
        } else {
            let history = three(&path)?;
            NOW.set(Some(160));
            if mode == "write" {
                assert_eq!(history.deleted(Path::new("unrelated"))?, None);
                history
            } else {
                drop(history);
                History::open(&path, limits())?
            }
        };
        survivors(&history, &[(3, 101), (1, 100)])?;
        NOW.set(Some(161));
        history.saved(Path::new("d"), b"d")?.unwrap();
        survivors(&history, &[(4, 161), (3, 101)])?;
        assert_eq!(history.content(Path::new("a"), 1)?, None);
    }
    let dir = tempfile::tempdir()?;
    let history = three(&dir.path().join("history"))?;
    NOW.set(Some(160));
    history.saved(Path::new("d"), b"d")?.unwrap();
    survivors(&history, &[(4, 160), (3, 101), (1, 100)])?;
    Ok(())
}

#[test]
fn history_expiry_order_pressure() -> Result<()> {
    for byte_limit in [true, false] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("history");
        drop(three(&path)?);
        let mut limits = limits();
        if byte_limit {
            limits.bytes = 2;
        } else {
            limits.entries = 2;
        }
        NOW.set(Some(160));
        survivors(&History::open(&path, limits)?, &[(3, 101), (1, 100)])?;
    }
    Ok(())
}

#[test]
fn history_expiry_order() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("history");
    let a = Path::new("目录/α");
    let b = Path::new("目录/β");
    let c = Path::new("目录/γ");
    let shared = b"abc".as_slice();
    NOW.set(Some(100));
    let history = History::open(&path, limits())?;
    let first = history.saved(a, shared)?.unwrap();
    NOW.set(Some(90));
    history.deleted(a)?.unwrap();
    history.saved(c, shared)?.unwrap();
    NOW.set(Some(100));
    let other = history.saved(b, shared)?.unwrap();
    let newer = history.saved(b, b"defg")?.unwrap();
    history.deleted(b)?.unwrap();
    drop(history);

    NOW.set(Some(160));
    let history = History::open(&path, limits())?;
    assert_eq!(history.versions(a, 10)?, [first]);
    assert!(history.versions(c, 10)?.is_empty());
    assert_eq!(history.content(c, 3)?, None);
    assert_eq!(history.deleted(a)?, None);
    history.deleted_under(vec![Path::new("目录")], |_| panic!("already deleted"))?;
    drop(history);

    let history = History::open(&path, limits())?;
    let again = history.saved(a, shared)?.unwrap();
    assert_eq!(again.id, 7);
    assert_eq!(history.saved(a, shared)?, None);
    assert_eq!(history.versions(a, 10)?, [again, first]);
    let rows = history.versions(b, 10)?;
    assert!(rows[0].deleted);
    assert_eq!(rows[0].id, 6);
    assert_eq!(&rows[1..], &[newer, other]);
    let read = history.db.begin_read()?;
    let versions = read.open_table(VERSIONS)?;
    let paths = read.open_table(BY_PATH)?;
    assert_eq!(versions.len()?, 5);
    assert_eq!(paths.len()?, 5);
    let times = read.open_table(BY_TIME)?;
    assert_eq!(times.len()?, 5);
    for (file, id) in [(a, 1), (a, 7), (b, 4), (b, 5), (b, 6)] {
        let key = path_key(file)?;
        assert!(paths.get((key, id))?.is_some());
        assert_eq!(versions.get(id)?.unwrap().value().0, key);
        let timestamp = if id == 7 { 160 } else { 100 };
        assert!(times.get((timestamp, id))?.is_some());
        if id != 6 {
            let bytes = if id == 5 { b"defg".as_slice() } else { shared };
            assert_eq!(history.content(file, id)?.unwrap(), bytes);
        }
    }
    let blobs = read.open_table(BLOBS)?;
    assert_eq!(blobs.len()?, 2);
    for (bytes, count) in [(shared, 3), (b"defg".as_slice(), 1)] {
        let hash = Sha256::digest(bytes);
        assert_eq!(blobs.get(hash.as_slice())?.unwrap().value(), (count, bytes));
    }
    let meta = read.open_table(META)?;
    assert_eq!(meta.get(())?.unwrap().value(), (7, 7));
    Ok(())
}

#[test]
fn history_expiry_work() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("history");
    let rows = (0..10_000).map(|i| (i.to_string(), if i % 2 == 0 { 100 } else { 90 }));
    legacy(&path, rows)?;
    NOW.set(Some(101));
    EXPIRY_VISITS.set(0);
    let history = History::open(&path, limits())?;
    let initial = EXPIRY_VISITS.get();
    assert!((10_000..=10_010).contains(&initial), "{initial}");
    for i in 0..10 {
        EXPIRY_VISITS.set(0);
        let file = format!("new-{i}");
        history.saved(Path::new(&file), b"new")?.unwrap();
        let visits = EXPIRY_VISITS.get();
        assert!((1..=12).contains(&visits), "{visits}");
    }
    EXPIRY_VISITS.set(0);
    NOW.set(Some(160));
    history.saved(Path::new("last"), b"last")?.unwrap();
    let batch = EXPIRY_VISITS.get();
    assert!((4_995..=20_000).contains(&batch), "{batch}");
    let read = history.db.begin_read()?;
    assert_eq!(read.open_table(VERSIONS)?.len()?, 5_006);
    assert_eq!(read.open_table(BY_PATH)?.len()?, 5_006);
    assert_eq!(read.open_table(BY_TIME)?.len()?, 5_006);
    drop(read);
    drop(history);
    EXPIRY_VISITS.set(0);
    let history = History::open(&path, limits())?;
    assert_eq!(history.versions(Path::new("last"), 10)?.len(), 1);
    assert!((1..=4).contains(&EXPIRY_VISITS.get()));
    Ok(())
}

#[test]
fn history_expiry_order_rollback() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("history");
    let file = Path::new("α");
    NOW.set(Some(110));
    let history = History::open(&path, limits())?;
    let first = history.saved(file, b"one")?.unwrap();
    NOW.set(Some(100));
    let second = history.saved(file, b"two")?.unwrap();
    NOW.set(Some(90));
    let deletion = history.deleted(file)?.unwrap();
    NOW.set(Some(160));
    let result = history.write(|store, _| {
        assert_eq!(store.versions.len()?, 2);
        assert!(store.deleted_after.get(second.id)?.is_some());
        Err::<(), _>(io::Error::other("abort after expiry").into())
    });
    assert!(result.is_err());
    assert_eq!(history.versions(file, 10)?, [deletion, second, first]);
    let read = history.db.begin_read()?;
    assert_eq!(read.open_table(BY_TIME)?.len()?, 3);
    assert!(read.open_table(DELETED_AFTER)?.is_empty()?);
    drop(read);
    drop(history);

    let history = History::open(&path, limits())?;
    assert_eq!(history.versions(file, 10)?, [second, first]);
    NOW.set(Some(161));
    let saved = history.saved(file, b"one")?.unwrap();
    assert_eq!(saved.id, 4);
    assert_eq!(history.versions(file, 10)?, [saved, first]);
    assert_eq!(history.saved(file, b"one")?, None);
    NOW.set(Some(171));
    history.deleted(Path::new("unrelated"))?;
    let read = history.db.begin_read()?;
    assert!(read.open_table(DELETED_AFTER)?.is_empty()?);
    assert_eq!(history.versions(file, 10)?, [saved]);
    Ok(())
}

// Simulate the old build pruning ID 1, optionally replacing it with ID 2.
// Both stores start with one-byte files whose names match their contents.
fn legacy_prune(path: &Path, replace: bool) -> Result<()> {
    let db = Database::open(path)?;
    let txn = db.begin_write()?;
    {
        let mut versions = txn.open_table(VERSIONS)?;
        let mut paths = txn.open_table(BY_PATH)?;
        let mut blobs = txn.open_table(BLOBS)?;
        let mut meta = txn.open_table(META)?;
        let (last, bytes) = meta.get(())?.unwrap().value();
        versions.remove(1)?.unwrap();
        paths.remove((b"a".as_slice(), 1))?.unwrap();
        blobs.remove(Sha256::digest(b"a").as_slice())?.unwrap();
        if replace {
            assert_eq!(last, 1);
            let name = b"b".as_slice();
            let hash = Sha256::digest(name);
            versions.insert(2, (name, 161, Some(hash.as_slice())))?;
            paths.insert((name, 2), ())?;
            blobs.insert(hash.as_slice(), (1, name))?;
            meta.insert((), (2, bytes))?;
        } else {
            meta.insert((), (last, bytes - 1))?;
        }
    }
    txn.commit()?;
    Ok(())
}

#[test]
fn history_expiry_legacy_replace() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("history");
    let file = Path::new("b");
    NOW.set(Some(100));
    let history = History::open(&path, limits())?;
    assert_eq!(history.saved(Path::new("a"), b"a")?.unwrap().id, 1);
    drop(history);

    NOW.set(Some(161));
    legacy_prune(&path, true)?;
    let history = History::open(&path, limits())?;
    let rows = history.versions(file, 10)?;
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].id, rows[0].timestamp), (2, 161));
    assert_eq!(history.content(file, 2)?.unwrap(), b"b");
    let read = history.db.begin_read()?;
    let times = read.open_table(BY_TIME)?;
    assert_eq!(times.len()?, 1);
    assert!(times.get((161, 2))?.is_some());
    drop(times);
    drop(read);
    drop(history);

    NOW.set(Some(222));
    let history = History::open(&path, limits())?;
    assert!(history.versions(file, 10)?.is_empty());
    assert_eq!(history.content(file, 2)?, None);
    survivors(&history, &[])?;
    Ok(())
}

#[test]
fn history_expiry_legacy_prune() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("history");
    let a = Path::new("a");
    let b = Path::new("b");
    NOW.set(Some(100));
    let history = History::open(&path, limits())?;
    history.saved(a, b"a")?.unwrap();
    NOW.set(Some(101));
    history.saved(b, b"b")?.unwrap();
    NOW.set(Some(90));
    history.deleted(a)?.unwrap();
    history.deleted(b)?.unwrap();
    NOW.set(Some(160));
    history.deleted(a)?;
    drop(history);

    NOW.set(Some(161));
    legacy_prune(&path, false)?;
    // Abort the repair before commit. Both old markers and time keys must remain.
    {
        let db = Database::open(&path)?;
        {
            let txn = db.begin_write()?;
            let store = Store::open(&txn)?;
            assert_eq!(store.times.len()?, 1);
            assert_eq!(store.deleted_after.len()?, 1);
        }
        let read = db.begin_read()?;
        assert_eq!(read.open_table(BY_TIME)?.len()?, 2);
        assert_eq!(read.open_table(DELETED_AFTER)?.len()?, 2);
    }
    let history = History::open(&path, limits())?;
    let read = history.db.begin_read()?;
    let markers = read.open_table(DELETED_AFTER)?;
    assert_eq!(markers.len()?, 1);
    assert!(markers.get(2)?.is_some());
    assert_eq!(read.open_table(BY_TIME)?.len()?, 1);
    assert_eq!(history.saved(b, b"b")?.unwrap().id, 5);
    Ok(())
}
