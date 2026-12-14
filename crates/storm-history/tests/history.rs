use std::{path::Path, sync::Barrier, thread, time::Duration};

use storm_history::{History, Limits};

#[test]
fn saves_survive_restart_and_rename_and_delete_preserve_content() {
    let project = tempfile::tempdir().unwrap();
    let storage = project.path().join("history.redb");
    let source = Path::new("src/old.ts");
    let target = Path::new("src/new.ts");
    let bytes = b"\xef\xbb\xbfconst x = 1;\r\n";
    let history = History::open(&storage, Limits::default()).unwrap();
    let original = history.saved(source, bytes).unwrap().unwrap();
    assert!(history.saved(source, bytes).unwrap().is_none());
    history.renamed(source, target).unwrap().unwrap();
    history.deleted(target).unwrap().unwrap();
    assert!(history.deleted(target).unwrap().is_none());
    drop(history);

    let history = History::open(&storage, Limits::default()).unwrap();
    let old = history.versions(source, 10).unwrap();
    assert_eq!(old.len(), 2);
    assert!(old[0].deleted);
    assert_eq!(old[1], original);
    let new = history.versions(target, 10).unwrap();
    assert_eq!(new.len(), 2);
    assert!(new[0].deleted);
    assert_eq!(
        history.content(source, original.id).unwrap().unwrap(),
        bytes
    );
    assert_eq!(history.content(target, new[1].id).unwrap().unwrap(), bytes);
    assert_eq!(history.content(target, original.id).unwrap(), None);
    assert_eq!(history.content(target, new[0].id).unwrap(), None);
    assert!(history.saved(Path::new("../outside.ts"), bytes).is_err());
}

#[test]
fn simultaneous_saves_get_unique_revisions_across_database_handles() {
    let project = tempfile::tempdir().unwrap();
    let storage = project.path().join("history.redb");
    let path = Path::new("file.ts");
    let a = History::open(&storage, Limits::default()).unwrap();
    let b = History::open(&storage, Limits::default()).unwrap();
    let barrier = Barrier::new(2);
    thread::scope(|scope| {
        let first = scope.spawn(|| {
            barrier.wait();
            a.saved(path, b"one").unwrap().unwrap()
        });
        barrier.wait();
        let second = b.saved(path, b"two").unwrap().unwrap();
        assert_ne!(first.join().unwrap().id, second.id);
    });
    let versions = a.versions(path, 10).unwrap();
    let mut saved: Vec<_> = versions
        .iter()
        .map(|version| a.content(path, version.id).unwrap().unwrap())
        .collect();
    saved.sort();
    assert_eq!(saved, [b"one", b"two"]);
}

#[test]
fn byte_pruning_counts_shared_blobs_once_and_keeps_referenced_bytes() {
    let project = tempfile::tempdir().unwrap();
    let storage = project.path().join("history.redb");
    let history = History::open(
        &storage,
        Limits {
            bytes: 6,
            ..Limits::default()
        },
    )
    .unwrap();
    let a = Path::new("one.ts");
    let b = Path::new("two.ts");
    let c = Path::new("three.ts");
    let original = history.saved(a, b"abc").unwrap().unwrap();
    let shared = history.saved(b, b"abc").unwrap().unwrap();
    let fresh = history.saved(a, b"def").unwrap().unwrap();
    assert_eq!(history.versions(a, 10).unwrap().len(), 2);
    history.saved(c, b"new").unwrap().unwrap();
    assert_eq!(history.content(a, original.id).unwrap(), None);
    assert_eq!(history.content(b, shared.id).unwrap(), None);
    assert_eq!(history.content(a, fresh.id).unwrap().unwrap(), b"def");
    assert_eq!(history.saved(a, b"seven!!").unwrap(), None);
    drop(history);

    let history = History::open(
        &storage,
        Limits {
            age: Duration::ZERO,
            entries: 1,
            bytes: 6,
        },
    )
    .unwrap();
    assert_eq!(history.versions(a, 10).unwrap(), []);
}
