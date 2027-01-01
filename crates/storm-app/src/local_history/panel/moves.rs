use gpui_kit::{TestAppContext, VisualTestContext, WindowHandle};

use super::*;

const FROM: &str = "lib/value.ts";
const TO: &str = "deep/renamed.ts";
const DISK: &str = "\u{feff}import { helper } from './helper';\r\nexport const value = helper;\r\n";
const ENTRY: &str = "export { value } from './lib/value.js';\n";
const EARLIER: &[u8] = b"export const value = 0;\n";

fn versions(history: &LocalHistory, path: &str, expected: &[Option<&[u8]>]) {
    let path = Path::new(path);
    history
        .with_history(|stored| {
            let versions = stored.versions(path, 10)?;
            assert_eq!(versions.len(), expected.len(), "{path:?}");
            for (version, bytes) in versions.iter().zip(expected) {
                assert_eq!(version.deleted, bytes.is_none());
                assert_eq!(stored.content(path, version.id)?.as_deref(), *bytes);
            }
            Ok(())
        })
        .unwrap();
}

async fn mount(
    cx: &mut TestAppContext,
    history: &Arc<LocalHistory>,
) -> (WindowHandle<MainWindow>, VisualTestContext) {
    let root = &history.root;
    fs::create_dir_all(root.join("lib")).unwrap();
    fs::create_dir(root.join("deep")).unwrap();
    fs::write(root.join(FROM), DISK).unwrap();
    fs::write(root.join("lib/helper.ts"), "export const helper = 1;\n").unwrap();
    fs::write(root.join("main.ts"), ENTRY).unwrap();
    history
        .with_history(|stored| stored.saved(Path::new(FROM), EARLIER))
        .unwrap();

    cx.update(crate::init);
    let task = cx.update(|cx| crate::open(Some(root.clone()), cx));
    cx.run_until_parked();
    let window = task.await.unwrap();
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    window
        .update(&mut cx, |view, _, cx| {
            view.local_history = Some(history.clone());
            view.open_file(root.join(FROM), cx);
        })
        .unwrap();
    cx.run_until_parked();
    (window, cx)
}

fn preview(window: WindowHandle<MainWindow>, cx: &mut VisualTestContext) {
    preview_to(window, cx, TO);
}

fn preview_to(window: WindowHandle<MainWindow>, cx: &mut VisualTestContext, input: &str) {
    cx.simulate_keystrokes("f6");
    window
        .update(cx, |view, window, cx| {
            view.build_move_preview(input, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |view, _, _| assert!(view.has_refactor_preview()))
        .unwrap();
}

#[gpui_kit::test]
async fn history_move_undo(cx: &mut TestAppContext) {
    let fixture = crate::tests::temp_project("history-move-undo");
    let root = fixture.join("project");
    let directory = fixture.join("history");
    let history = Arc::new(LocalHistory::new(&root, &directory));
    let (window, mut cx) = mount(cx, &history).await;
    window
        .update(&mut cx, |view, window, cx| {
            view.split_right(&crate::editor_panes::SplitVertically, window, cx);
        })
        .unwrap();
    preview(window, &mut cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(fs::read(root.join(TO)).unwrap(), DISK.as_bytes());
    assert_eq!(fs::read_to_string(root.join("main.ts")).unwrap(), ENTRY);
    cx.dispatch_action(ShowLocalHistory);
    cx.run_until_parked();
    window
        .update(&mut cx, |view, _, cx| {
            let session = view.local_history_panel.as_ref().unwrap();
            assert_eq!(session.path, root.join(TO));
            let panel = session.view.read(cx);
            assert_eq!(panel.versions.len(), 1);
            let id = panel.versions[0].id;
            assert_eq!(
                view.panes
                    .all_tabs()
                    .filter(|tabs| tabs.contains(&root.join(TO)))
                    .count(),
                2
            );
            assert_eq!(
                view.editors[&root.join(TO)].read(cx).buffer().rope(),
                "import { helper } from '../lib/helper';\r\nexport const value = helper;\r\n"
            );
            assert_eq!(
                view.editors[&root.join("main.ts")].read(cx).buffer().rope(),
                "export { value } from './deep/renamed.js';\n"
            );
            view.compare_local_history(id, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |view, window, cx| {
            let panel = view.local_history_panel.as_ref().unwrap().view.read(cx);
            assert_eq!(panel.restore.as_ref().unwrap().text, &DISK[3..]);
            view.close_local_history(cx);
            view.focus_active(window, cx);
        })
        .unwrap();
    versions(&history, FROM, &[None, Some(EARLIER)]);
    versions(&history, TO, &[Some(DISK.as_bytes())]);
    versions(&history, "main.ts", &[]);

    cx.simulate_keystrokes("ctrl-cmd-z");
    cx.run_until_parked();
    assert!(!root.join(TO).exists());
    assert_eq!(fs::read(root.join(FROM)).unwrap(), DISK.as_bytes());
    window
        .update(&mut cx, |view, _, cx| {
            assert_eq!(
                view.panes
                    .all_tabs()
                    .filter(|tabs| tabs.contains(&root.join(FROM)))
                    .count(),
                2
            );
            let source = view.editors[&root.join(FROM)].read(cx);
            let entry = view.editors[&root.join("main.ts")].read(cx);
            assert_eq!(source.buffer().rope(), &DISK[3..]);
            assert_eq!(entry.buffer().rope(), ENTRY);
        })
        .unwrap();
    // Reopen independently without a read that could flush a pending write.
    let mut state = history.state.lock().unwrap();
    assert!(state.pending.is_none());
    state.history = None;
    drop(state);
    let reopened = LocalHistory::new(&root, &directory);
    let disk = Some(DISK.as_bytes());
    versions(&reopened, FROM, &[disk, None, Some(EARLIER)]);
    versions(&reopened, TO, &[None, Some(DISK.as_bytes())]);
    versions(&reopened, "main.ts", &[]);
    drop(reopened);
    fs::remove_dir_all(fixture).unwrap();
}

fn rename(history: &LocalHistory, movement: &FileMove, disk: Snapshot) -> FileIdentity {
    let verify = || Ok(((), disk));
    history.prepare_move(movement, verify).unwrap().1
}

#[test]
fn history_move_order() {
    let root = crate::tests::temp_project("history-move-order");
    let history = LocalHistory::new(&root, &root.join("history"));
    let source = root.join("from.ts");
    fs::write(&source, DISK).unwrap();
    let movement = FileMove::new(&root, source.clone(), "to.ts").unwrap();
    history
        .with_history(|stored| stored.saved(Path::new("from.ts"), EARLIER))
        .unwrap();
    let disk = Buffer::load(&source).unwrap().text_snapshot();
    // A pre-rename absence and its delayed duplicate are both stale.
    let stale = std::slice::from_ref(&movement.to);
    history.removed(stale).unwrap();
    rename(&history, &movement, disk);
    history.removed(stale).unwrap();
    let removed = std::slice::from_ref(&source);
    history.removed(removed).unwrap();
    versions(&history, "from.ts", &[Some(EARLIER)]);
    versions(&history, "to.ts", &[]);

    history.committed.store(true, Ordering::Release);
    // The later save worker wins the race against the scheduled history flush.
    let later = b"export const value = 2;\n";
    let save = Buffer::from_bytes(later).unwrap().text_snapshot();
    save.save(&movement.to).unwrap();
    history.saved(&save, &movement.to).unwrap();
    history.removed(removed).unwrap();
    history.removed(removed).unwrap();
    versions(&history, "from.ts", &[None, Some(EARLIER)]);
    versions(&history, "to.ts", &[Some(later), Some(DISK.as_bytes())]);
    fs::remove_dir_all(root).unwrap();
}

#[gpui_kit::test]
async fn history_move_queued_save(cx: &mut TestAppContext) {
    let fixture = crate::tests::temp_project("history-move-save");
    let root = fixture.join("project");
    let history = Arc::new(LocalHistory::new(&root, &fixture.join("history")));
    let (window, mut cx) = mount(cx, &history).await;
    preview(window, &mut cx);
    window
        .update(&mut cx, |view, window, cx| {
            view.confirm_refactor_preview(window, cx);
            assert!(view.file_move_pending());
            view.editors[&root.join(FROM)].update(cx, Editor::save);
        })
        .unwrap();
    cx.run_until_parked();
    let saved = fs::read(root.join(TO)).unwrap();
    assert_ne!(saved, DISK.as_bytes());
    versions(&history, TO, &[Some(&saved), Some(DISK.as_bytes())]);
    versions(&history, FROM, &[None, Some(EARLIER)]);
    fs::remove_dir_all(fixture).unwrap();
}

#[gpui_kit::test]
async fn history_move_guards(cx: &mut TestAppContext) {
    let fixture = crate::tests::temp_project("history-move-guards");
    let root = fixture.join("project");
    let directory = fixture.join("history");
    let history = Arc::new(LocalHistory::new(&root, &directory));
    let (window, mut cx) = mount(cx, &history).await;
    let unchanged = || {
        assert_eq!(fs::read(root.join(FROM)).unwrap(), DISK.as_bytes());
        assert!(history.state.lock().unwrap().pending.is_none());
        versions(&history, FROM, &[Some(EARLIER)]);
        versions(&history, TO, &[]);
    };

    preview(window, &mut cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    unchanged();
    preview(window, &mut cx);
    fs::write(root.join(TO), "occupied").unwrap();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(fs::read_to_string(root.join(TO)).unwrap(), "occupied");
    unchanged();
    cx.simulate_keystrokes("escape");
    fs::remove_file(root.join(TO)).unwrap();

    preview(window, &mut cx);
    window
        .update(&mut cx, |view, window, cx| {
            view.confirm_refactor_preview(window, cx);
            assert!(view.file_move_pending());
            // Invalidate the preview before the rename completion can commit.
            view.dismiss_refactor_preview();
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |view, _, _| assert!(!view.file_move_pending()))
        .unwrap();
    assert!(!root.join(TO).exists());
    unchanged();
    cx.simulate_keystrokes("escape");

    history.state.lock().unwrap().history = None;
    fs::remove_dir_all(&directory).unwrap();
    fs::write(&directory, "not a directory").unwrap();
    assert!(history.with_history(|_| Ok(())).is_err());
    preview(window, &mut cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(fs::read(root.join(TO)).unwrap(), DISK.as_bytes());
    assert!(!root.join(FROM).exists());
    cx.simulate_keystrokes("ctrl-cmd-z");
    cx.run_until_parked();
    assert_eq!(fs::read(root.join(FROM)).unwrap(), DISK.as_bytes());
    assert!(!root.join(TO).exists());
    fs::remove_dir_all(fixture).unwrap();
}

#[test]
fn history_move_limits() {
    let root = crate::tests::temp_project("history-move-limits");
    let history = LocalHistory::new(&root, &root.join("history"));
    let record = |from: &str, to: &str, bytes: &[u8]| {
        let movement = FileMove::new(&root, root.join(from), to).unwrap();
        fs::create_dir_all(movement.to.parent().unwrap()).unwrap();
        fs::write(&movement.from, bytes).unwrap();
        let disk = Buffer::from_bytes(bytes).unwrap().text_snapshot();
        rename(&history, &movement, disk);
        history.committed.store(true, Ordering::Release);
        drop(history.serialized());
    };
    record("src.ts", "dist/ignored.ts", DISK.as_bytes());
    versions(&history, "dist/ignored.ts", &[]);
    let mut bytes = vec![b'x'; MAX_FILE_BYTES];
    bytes[..3].copy_from_slice(b"\xef\xbb\xbf");
    record("dist/ignored.ts", "exact.ts", &bytes);
    versions(&history, "exact.ts", &[Some(&bytes)]);
    bytes.push(b'x');
    record("src.ts", "large.ts", &bytes);
    versions(&history, "large.ts", &[]);
    fs::remove_dir_all(root).unwrap();
}

#[gpui_kit::test]
async fn history_move_contended_apply(cx: &mut TestAppContext) {
    contended_move(cx, false).await;
}

#[gpui_kit::test]
async fn history_move_contended_undo(cx: &mut TestAppContext) {
    contended_move(cx, true).await;
}

async fn contended_move(cx: &mut TestAppContext, undo: bool) {
    use std::{sync::mpsc, thread, time::Duration};

    let fixture = crate::tests::temp_project(&format!("history-move-contended-{undo}"));
    let root = fixture.join("project");
    let history = Arc::new(LocalHistory::new(&root, &fixture.join("history")));
    let (window, mut cx) = mount(cx, &history).await;
    preview(window, &mut cx);
    let (from, to, keys) = if undo {
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        versions(&history, TO, &[Some(DISK.as_bytes())]);
        (TO, FROM, "ctrl-cmd-z")
    } else {
        (FROM, TO, "enter")
    };
    let source = root.join(from);
    let external = b"export const value = 42;\n";
    let (waiting, move_started) = mpsc::channel();
    history.move_waiting.set(waiting).unwrap();
    let (locked, ready) = mpsc::channel();
    thread::scope(|scope| {
        let store = &history;
        let path = &source;
        scope.spawn(move || {
            let _guard = store.state.lock().unwrap();
            locked.send(()).unwrap();
            move_started.recv_timeout(Duration::from_secs(10)).unwrap();
            fs::write(path, external).unwrap();
        });
        ready.recv().unwrap();
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
    });

    assert_eq!(fs::read(&source).unwrap(), external);
    assert!(!root.join(to).exists());
    assert!(history.state.lock().unwrap().pending.is_none());
    window
        .update(&mut cx, |view, _, _| {
            assert!(!view.file_move_pending());
            assert!(view.editors.contains_key(&source));
        })
        .unwrap();
    if undo {
        versions(&history, FROM, &[None, Some(EARLIER)]);
        versions(&history, TO, &[Some(DISK.as_bytes())]);
    } else {
        versions(&history, FROM, &[Some(EARLIER)]);
        versions(&history, TO, &[]);
    }
    fs::remove_dir_all(fixture).unwrap();
}

#[test]
fn history_move_destination_removed_before_commit() {
    for existing in [false, true] {
        let root = crate::tests::temp_project("history-move-removed");
        let history = LocalHistory::new(&root, &root.join("history"));
        let source = root.join("from.ts");
        fs::write(&source, DISK).unwrap();
        let movement = FileMove::new(&root, source.clone(), "to.ts").unwrap();
        if existing {
            history
                .with_history(|stored| stored.saved(Path::new("from.ts"), EARLIER))
                .unwrap();
        }
        let removed = [source.clone(), movement.to.clone()];
        let disk = Buffer::load(&source).unwrap().text_snapshot();
        let identity = rename(&history, &movement, disk.clone());
        history.removed(&removed).unwrap();
        movement.reversed().rename(Some(identity)).unwrap();
        history.removed(&removed).unwrap();
        history.cancel_move();
        history.removed(&removed).unwrap();
        assert_eq!(fs::read(&source).unwrap(), DISK.as_bytes());
        assert_eq!(history.database.is_file(), existing);
        if existing {
            versions(&history, "from.ts", &[Some(EARLIER)]);
            versions(&history, "to.ts", &[]);
        }

        rename(&history, &movement, disk);
        fs::remove_file(&movement.to).unwrap();
        history.removed(&removed).unwrap();
        history.removed(&removed).unwrap();
        assert_eq!(history.database.is_file(), existing);
        history.committed.store(true, Ordering::Release);
        drop(history.serialized());
        versions(&history, "to.ts", &[None, Some(DISK.as_bytes())]);
        history.removed(&removed).unwrap();
        history.removed(&removed).unwrap();
        versions(&history, "to.ts", &[None, Some(DISK.as_bytes())]);
        if existing {
            versions(&history, "from.ts", &[None, Some(EARLIER)]);
        } else {
            versions(&history, "from.ts", &[]);
        }
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn history_move_removed_before_queued_save() {
    for existing in [false, true] {
        let root = crate::tests::temp_project("history-move-recreated");
        let history = LocalHistory::new(&root, &root.join("history"));
        let source = root.join("from.ts");
        fs::write(&source, DISK).unwrap();
        let movement = FileMove::new(&root, source.clone(), "to.ts").unwrap();
        if existing {
            history
                .with_history(|stored| stored.saved(Path::new("from.ts"), EARLIER))
                .unwrap();
        }
        let removed = std::slice::from_ref(&movement.to);
        let disk = Buffer::load(&source).unwrap().text_snapshot();
        history.removed(removed).unwrap();
        let identity = rename(&history, &movement, disk.clone());
        movement.reversed().rename(Some(identity)).unwrap();
        history.removed(removed).unwrap();
        history.cancel_move();
        assert_eq!(history.database.is_file(), existing);
        assert!(history.state.lock().unwrap().pending.is_none());

        rename(&history, &movement, disk);
        fs::remove_file(&movement.to).unwrap();
        history.removed(removed).unwrap();
        history.removed(removed).unwrap();
        assert_eq!(history.database.is_file(), existing);

        // The editor writes before its observer can drain the committed move.
        history.committed.store(true, Ordering::Release);
        let later = b"export const value = 2;\n";
        let save = Buffer::from_bytes(later).unwrap().text_snapshot();
        save.save(&movement.to).unwrap();
        history.saved(&save, &movement.to).unwrap();
        let expected = [Some(later.as_slice()), None, Some(DISK.as_bytes())];
        versions(&history, "to.ts", &expected);
        history.removed(removed).unwrap();
        versions(&history, "to.ts", &expected);
        fs::remove_dir_all(root).unwrap();
    }
}

#[gpui_kit::test]
async fn history_move_repeated_separator(cx: &mut TestAppContext) {
    let fixture = crate::tests::temp_project("history-move-separator");
    let root = fixture.join("project");
    let directory = fixture.join("history");
    let history = Arc::new(LocalHistory::new(&root, &directory));
    let (window, mut cx) = mount(cx, &history).await;
    let reopen = || {
        let mut state = history.state.lock().unwrap();
        assert!(state.pending.is_none());
        state.history = None;
        LocalHistory::new(&root, &directory)
    };

    preview_to(window, &mut cx, "deep//renamed.ts");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let destination = root.join(TO);
    assert_eq!(fs::read(&destination).unwrap(), DISK.as_bytes());
    versions(&reopen(), TO, &[Some(DISK.as_bytes())]);
    window
        .update(&mut cx, |view, _, _| {
            let active = view.tabs().active_path().unwrap();
            assert_eq!(active.as_os_str(), destination.as_os_str());
        })
        .unwrap();

    cx.simulate_keystrokes("ctrl-cmd-z");
    cx.run_until_parked();
    assert!(!destination.exists());
    assert_eq!(fs::read(root.join(FROM)).unwrap(), DISK.as_bytes());
    versions(&reopen(), TO, &[None, Some(DISK.as_bytes())]);
    fs::remove_dir_all(fixture).unwrap();
}

#[gpui_kit::test]
async fn history_compare_move(cx: &mut TestAppContext) {
    let fixture = crate::tests::temp_project("history-compare-move");
    let root = fixture.join("project");
    let history = Arc::new(LocalHistory::new(&root, &fixture.join("history")));
    let (window, mut cx) = mount(cx, &history).await;
    let earlier = history
        .with_history(|stored| stored.saved(Path::new(FROM), b"\xef\xbb\xbfearlier\n"))
        .unwrap()
        .unwrap();
    cx.dispatch_action(crate::SplitVertically);
    cx.run_until_parked();
    let show = |cx: &mut VisualTestContext, path: &str, id: Option<u64>| {
        cx.dispatch_action(ShowLocalHistory);
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                let session = view.local_history_panel.as_ref().unwrap();
                assert_eq!(session.path, root.join(path));
                assert_eq!(session.relative, Path::new(path));
                let versions = &session.view.read(cx).versions;
                let id = id.unwrap_or_else(|| versions[0].id);
                assert!(versions.iter().any(|entry| entry.id == id));
                view.compare_local_history(id, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .read_with(cx, |view, cx| {
                let session = view.local_history_panel.as_ref().unwrap();
                let panel = session.view.read(cx);
                let text = match path {
                    FROM => "earlier\n",
                    _ => &DISK[3..],
                };
                assert_eq!(panel.restore.as_ref().unwrap().text, text);
                assert!(!panel.rows.is_empty());
                (session.view.clone(), session.cancel.clone())
            })
            .unwrap()
    };
    let retired = |cx: &VisualTestContext, old: Entity<HistoryPanel>, cancel: Arc<AtomicBool>| {
        assert!(cancel.load(Ordering::Acquire));
        old.read_with(cx, |panel, _| {
            assert!(panel.restore.is_none());
            assert!(panel.rows.is_empty());
            assert!(panel.versions.is_empty());
        });
        window
            .read_with(cx, |view, _| assert!(view.local_history_panel.is_none()))
            .unwrap();
    };

    let (old, cancel) = show(&mut cx, FROM, Some(earlier.id));
    preview(window, &mut cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    retired(&cx, old, cancel);
    let (moved, cancel) = show(&mut cx, TO, None);
    cx.dispatch_action(crate::git_panel::ToggleGit);
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-cmd-z");
    cx.run_until_parked();
    retired(&cx, moved, cancel);
    window
        .read_with(&cx, |view, cx| {
            let dock = view.dock.as_ref().unwrap().read(cx);
            assert_eq!(dock.state().panel(Slot::Bottom), Some("git"));
        })
        .unwrap();
    show(&mut cx, FROM, Some(earlier.id));
    fs::remove_dir_all(fixture).unwrap();
}

#[test]
fn history_move_atomic() {
    let root = crate::tests::temp_project("history-move-atomic");
    let directory = root.join("history");
    let history = LocalHistory::new(&root, &directory);
    let source = root.join(FROM);
    fs::create_dir(root.join("lib")).unwrap();
    fs::create_dir(root.join("deep")).unwrap();
    fs::write(&source, DISK).unwrap();
    let movement = FileMove::new(&root, source.clone(), TO).unwrap();
    history
        .with_history(|stored| {
            stored.saved(Path::new(FROM), EARLIER)?;
            stored.saved(Path::new(TO), ENTRY.as_bytes())?;
            Ok(())
        })
        .unwrap();
    let disk = Buffer::load(&source).unwrap().text_snapshot();
    rename(&history, &movement, disk);
    // Inject an invalid history key after the real rename. The alias still
    // names the same file, but the store must reject its parent component.
    {
        let mut state = history.state.lock().unwrap();
        let pending = state.pending.as_mut().unwrap();
        pending.movement.to = root.join("lib/../deep/renamed.ts");
    }
    history.committed.store(true, Ordering::Release);
    drop(history.serialized());
    assert!(history.state.lock().unwrap().pending.is_none());
    drop(history);
    assert!(!source.exists());
    assert_eq!(fs::read(root.join(TO)).unwrap(), DISK.as_bytes());
    let reopened = LocalHistory::new(&root, &directory);
    versions(&reopened, FROM, &[Some(EARLIER)]);
    versions(&reopened, TO, &[Some(ENTRY.as_bytes())]);
    fs::remove_dir_all(root).unwrap();
}

#[gpui_kit::test]
async fn history_move_commit(cx: &mut TestAppContext) {
    let fixture = crate::tests::temp_project("history-move-commit");
    let root = fixture.join("project");
    let directory = fixture.join("history");
    let history = Arc::new(LocalHistory::new(&root, &directory));
    let (window, mut cx) = mount(cx, &history).await;
    let disk = Some(DISK.as_bytes());
    // An identical destination snapshot must keep its original ID.
    let original = history
        .with_history(|stored| stored.saved(Path::new(TO), DISK.as_bytes()))
        .unwrap()
        .unwrap();
    let reopen = || {
        let mut state = history.state.lock().unwrap();
        assert!(state.pending.is_none());
        state.history = None;
        LocalHistory::new(&root, &directory)
    };
    let newest = |store: &LocalHistory, path: &str| {
        store
            .with_history(|db| Ok(db.versions(Path::new(path), 1)?[0].id))
            .unwrap()
    };

    preview(window, &mut cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(fs::read(root.join(TO)).unwrap(), DISK.as_bytes());
    window
        .read_with(&cx, |view, cx| {
            assert_eq!(
                view.editors[&root.join(TO)].read(cx).buffer().rope(),
                "import { helper } from '../lib/helper';\r\nexport const value = helper;\r\n"
            );
        })
        .unwrap();
    let applied = reopen();
    versions(&applied, FROM, &[None, Some(EARLIER)]);
    versions(&applied, TO, &[disk]);
    versions(&applied, "main.ts", &[]);
    assert_eq!(newest(&applied, TO), original.id);
    assert_eq!(newest(&applied, FROM), original.id + 1);
    drop(applied);

    cx.simulate_keystrokes("ctrl-cmd-z");
    cx.run_until_parked();
    assert_eq!(fs::read(root.join(FROM)).unwrap(), DISK.as_bytes());
    assert!(!root.join(TO).exists());
    let undone = reopen();
    versions(&undone, TO, &[None, disk]);
    versions(&undone, FROM, &[disk, None, Some(EARLIER)]);
    assert_eq!(newest(&undone, TO), original.id + 2);
    assert_eq!(newest(&undone, FROM), original.id + 3);
    drop(undone);

    preview(window, &mut cx);
    window
        .update(&mut cx, |view, window, cx| {
            view.confirm_refactor_preview(window, cx);
            assert!(view.file_move_pending());
            view.editors[&root.join(FROM)].update(cx, Editor::save);
        })
        .unwrap();
    cx.run_until_parked();
    let saved = DISK.replace("./helper", "../lib/helper");
    assert_eq!(fs::read(root.join(TO)).unwrap(), saved.as_bytes());
    let queued = reopen();
    versions(&queued, TO, &[Some(saved.as_bytes()), disk, None, disk]);
    versions(&queued, FROM, &[None, disk, None, Some(EARLIER)]);
    assert_eq!(newest(&queued, TO), original.id + 6);
    drop(queued);
    fs::remove_dir_all(fixture).unwrap();
}

#[test]
fn history_move_observes_missing_destination_without_watcher() {
    let root = crate::tests::temp_project("history-move-unobserved");
    let history = LocalHistory::new(&root, &root.join("history"));
    let source = root.join("from.ts");
    fs::write(&source, DISK).unwrap();
    let movement = FileMove::new(&root, source.clone(), "to.ts").unwrap();
    let disk = Buffer::load(&source).unwrap().text_snapshot();
    rename(&history, &movement, disk);
    fs::remove_file(&movement.to).unwrap();
    history.committed.store(true, Ordering::Release);
    drop(history.serialized());
    versions(&history, "to.ts", &[None, Some(DISK.as_bytes())]);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn history_folder_move_order() {
    for existing in [false, true] {
        let root = crate::tests::temp_project("history-folder-move");
        let history = LocalHistory::new(&root, &root.join("history"));
        let source = root.join(FROM);
        let lib = root.join("lib");
        let deep = root.join("deep");
        fs::create_dir(&lib).unwrap();
        fs::create_dir(&deep).unwrap();
        fs::write(&source, DISK).unwrap();
        let movement = FileMove::new(&root, source.clone(), TO).unwrap();
        let disk = Buffer::load(&source).unwrap().text_snapshot();
        if existing {
            history
                .with_history(|stored| stored.saved(Path::new(FROM), EARLIER))
                .unwrap();
        }

        let identity = rename(&history, &movement, disk.clone());
        fs::remove_dir(&lib).unwrap();
        history.removed(&[lib.clone(), lib.clone()]).unwrap();
        fs::create_dir(&lib).unwrap();
        movement.reversed().rename(Some(identity)).unwrap();
        history.removed(std::slice::from_ref(&deep)).unwrap();
        history.cancel_move();
        assert_eq!(history.database.is_file(), existing);
        if existing {
            versions(&history, FROM, &[Some(EARLIER)]);
            versions(&history, TO, &[]);
        }

        rename(&history, &movement, disk);
        fs::remove_dir_all(&deep).unwrap();
        for _ in 0..2 {
            history.removed(std::slice::from_ref(&deep)).unwrap();
        }
        assert_eq!(history.database.is_file(), existing);
        history.committed.store(true, Ordering::Release);
        fs::create_dir(&deep).unwrap();
        let later = b"export const value = 2;\n";
        let save = Buffer::from_bytes(later).unwrap().text_snapshot();
        save.save(&movement.to).unwrap();
        history.saved(&save, &movement.to).unwrap();
        let expected = [Some(later.as_slice()), None, Some(DISK.as_bytes())];
        versions(&history, TO, &expected);
        history.removed(&[lib, deep]).unwrap();
        versions(&history, TO, &expected);
        if existing {
            versions(&history, FROM, &[None, Some(EARLIER)]);
        } else {
            versions(&history, FROM, &[]);
        }
        fs::remove_dir_all(root).unwrap();
    }
}
