use std::fs;

use futures::channel::oneshot;
use gpui_kit::{TestAppContext, WindowHandle};

use super::*;
use crate::project_runtime::on_memory_pressure;

type Handle = WindowHandle<MainWindow>;

async fn mount(cx: &mut TestAppContext, root: Option<PathBuf>) -> Handle {
    let open = cx.update(|cx| crate::open(root, cx));
    cx.run_until_parked();
    let handle = open.await.unwrap();
    activate(cx, handle);
    handle
}

fn activate(cx: &mut TestAppContext, handle: Handle) {
    handle
        .update(cx, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
}

fn assert_retired(cx: &mut TestAppContext, handle: Handle, active: bool) {
    handle
        .update(cx, |view, _, cx| {
            assert_eq!(view.runtime.active, active);
            assert!(view.tabs().is_empty());
            assert!(view.pending_opens.is_empty());
            assert!(view.editors.is_empty());
            let find = view.project_find.as_ref().unwrap().0.read(cx);
            assert!(find.inputs.is_none());
            assert!(find.task.is_none());
            assert!(find.cancel.is_cancelled());
            assert!(find.hits.is_empty());
            assert!(find.status.is_empty());
            assert_eq!(find.query.read(cx).item_count(), 0);
            assert_eq!(find.query.read(cx).query(), "need");
            assert_eq!(find.options.query, "need");
            if let Some(replace) = &find.replace {
                assert!(replace.cancel.is_cancelled());
                assert!(replace.task.is_none());
                assert!(replace.plans.is_none());
                assert!(replace.status.is_empty());
                assert!(!replace.applying);
                assert_fields(find, cx);
            }
        })
        .unwrap();
}

fn refocus_pending(cx: &mut TestAppContext, handle: Handle) -> oneshot::Sender<()> {
    let (release, hold) = oneshot::channel();
    handle
        .update(cx, |view, _, _| {
            assert!(view.project_find_inputs().unwrap().1.is_empty());
            view.search.hold_index = Some(hold);
        })
        .unwrap();
    activate(cx, handle);
    handle
        .update(cx, |view, _, _| {
            assert!(view.search.hold_index.is_none());
            assert!(view.perf_search_inputs().is_none());
        })
        .unwrap();
    assert_retired(cx, handle, true);
    release
}

#[gpui_kit::test]
async fn find_focus_rebuild(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let other = mount(cx, None).await;
    for removed in [false, true] {
        let root = crate::tests::temp_project(&format!("find-focus-{removed}"));
        let target = root.join("guide.md");
        fs::write(&target, "need old\n").unwrap();
        let handle = mount(cx, Some(root.clone())).await;
        cx.simulate_keystrokes(handle.into(), "shift-cmd-f n e e d");
        handle
            .update(cx, |view, _, cx| {
                assert!(view.editors.is_empty());
                let find = view.project_find.as_ref().unwrap().0.read(cx);
                assert_eq!(find.query.read(cx).selected(), 0);
                assert_eq!(find.query.read(cx).item_count(), 1);
                assert_eq!(find.hits, [(target.clone(), Point::new(0, 0))]);
                assert_eq!(&*find.status, "1 matches");
            })
            .unwrap();
        activate(cx, other);
        assert_retired(cx, handle, false);
        cx.update(on_memory_pressure);
        let source = if removed {
            "gone\n"
        } else {
            "intro\nλ😀 need fresh\n"
        };
        fs::write(&target, source).unwrap();
        let release = refocus_pending(cx, handle);
        let (loaded, _ready) = oneshot::channel();
        let (_finish, hold) = oneshot::channel();
        handle
            .update(cx, |view, _, _| {
                view.open_probe.hold = Some((loaded, hold));
            })
            .unwrap();
        cx.simulate_keystrokes(handle.into(), "enter");
        assert_retired(cx, handle, true);
        handle
            .update(cx, |view, _, _| {
                assert!(view.open_probe.hold.take().is_some());
            })
            .unwrap();

        release.send(()).unwrap();
        cx.run_until_parked();
        handle
            .update(cx, |view, _, cx| {
                let find = view.project_find.as_ref().unwrap().0.read(cx);
                assert_eq!(find.query.read(cx).query(), "need");
                if removed {
                    assert!(find.hits.is_empty());
                    assert_eq!(find.query.read(cx).item_count(), 0);
                    assert_eq!(&*find.status, "0 matches");
                } else {
                    assert_eq!(find.hits, [(target.clone(), Point::new(1, 3))]);
                    assert_eq!(find.query.read(cx).item_count(), 1);
                    assert_eq!(&*find.status, "1 matches");
                    let row = find.first_row.as_ref().unwrap();
                    assert_eq!(&*row.label, "guide.md:2:4  λ😀 need fresh");
                    assert_eq!(row.matches.len(), 1);
                    assert_eq!(&row.label[row.matches[0].clone()], "need");
                }
            })
            .unwrap();
        cx.simulate_keystrokes(handle.into(), "enter");
        handle
            .update(cx, |view, _, cx| {
                if removed {
                    assert!(view.project_find.is_some());
                    assert!(view.tabs().is_empty());
                    assert!(view.pending_opens.is_empty());
                } else {
                    assert!(view.project_find.is_none());
                    assert_eq!(view.tabs().active_path(), Some(target.as_path()));
                    assert_eq!(view.editor().unwrap().read(cx).caret(), 9);
                }
            })
            .unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

fn assert_fields(find: &ProjectFind, cx: &gpui_kit::App) {
    assert_eq!(find.query.read(cx).query(), "need");
    assert_eq!(find.options.query, "need");
    assert_eq!(find.mask.read(cx).query(), "guide.md");
    assert_eq!(find.options.file_mask, "guide.md");
    assert!(find.options.case_sensitive);
    assert!(find.options.whole_word);
    assert!(find.options.regex);
    let replace = find.replace.as_ref().unwrap();
    assert_eq!(replace.input.read(cx).query(), "want");
    assert_eq!(replace.text, "want");
}

#[gpui_kit::test]
async fn replace_focus_rebuild(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let other = mount(cx, None).await;
    for (pressure, pending) in [(true, false), (true, true), (false, false)] {
        let root = crate::tests::temp_project(&format!("replace-focus-{pressure}-{pending}"));
        let target = root.join("guide.md");
        let decoy = root.join("notes.md");
        fs::create_dir(root.join("sub")).unwrap();
        let second = root.join("sub/guide.md");
        fs::write(&second, "unrelated\n").unwrap();
        fs::write(&target, "need old\n").unwrap();
        fs::write(&decoy, "need\n").unwrap();
        let handle = mount(cx, Some(root.clone())).await;
        cx.simulate_keystrokes(
            handle.into(),
            "shift-cmd-r n e e d tab g u i d e . m d tab w a n t",
        );
        let panel = handle
            .update(cx, |view, _, _| {
                let (panel, _) = view.project_find.as_ref().unwrap();
                panel.clone()
            })
            .unwrap();
        let (release, hold) = oneshot::channel();
        panel.update(cx, |find, cx| {
            find.toggle(OptionField::Case, cx);
            find.toggle(OptionField::Word, cx);
            find.toggle(OptionField::Regex, cx);
            if pending {
                find.hold_preview = Some(hold);
            }
        });
        cx.run_until_parked();
        cx.simulate_keystrokes(handle.into(), "cmd-enter");
        let old = panel.update(cx, |find, cx| {
            assert_fields(find, cx);
            assert_eq!(find.hits, [(target.clone(), Point::new(0, 0))]);
            let replace = find.replace.as_mut().unwrap();
            if pending {
                assert!(replace.plans.is_none());
                // Keep the finished worker's continuation alive across cancellation.
                Some(replace.task.take().unwrap())
            } else {
                assert_eq!(replace.plans.as_ref().unwrap().len(), 1);
                None
            }
        });
        activate(cx, other);
        assert_retired(cx, handle, false);
        if pressure {
            cx.update(on_memory_pressure);
        }
        let source = "intro\nλ need need NEED needless\n";
        fs::write(&target, source).unwrap();
        fs::write(&second, source).unwrap();
        if pressure {
            let rebuild = refocus_pending(cx, handle);
            if let Some(old) = old {
                release.send(()).unwrap();
                cx.run_until_parked();
                old.await;
                assert_retired(cx, handle, true);
            }
            cx.simulate_keystrokes(handle.into(), "shift-cmd-enter");
            assert_retired(cx, handle, true);
            rebuild.send(()).unwrap();
            cx.run_until_parked();
        } else {
            activate(cx, handle);
        }
        cx.simulate_keystrokes(handle.into(), "shift-cmd-enter");
        handle
            .update(cx, |view, _, cx| {
                assert!(view.tabs().is_empty());
                assert!(view.editors.is_empty());
                let find = panel.read(cx);
                assert_fields(find, cx);
                assert_eq!(&*find.status, "4 matches");
                assert_eq!(find.query.read(cx).item_count(), 4);
                assert!(find.replace.as_ref().unwrap().plans.is_none());
            })
            .unwrap();
        cx.simulate_keystrokes(handle.into(), "cmd-enter");
        panel.update(cx, |find, _| {
            let replace = find.replace.as_ref().unwrap();
            assert_eq!(&*replace.status, "4 matches in 2 files");
            let plans = replace.plans.as_ref().unwrap();
            assert_eq!(plans.len(), 2);
            for path in [&target, &second] {
                let plan = plans.iter().find(|plan| plan.path == *path).unwrap();
                assert_eq!(plan.edits.len(), 2);
            }
        });
        cx.simulate_keystrokes(handle.into(), "shift-cmd-enter");
        handle
            .update(cx, |view, _, cx| {
                assert_eq!(view.editors.len(), 2);
                for path in [&target, &second] {
                    let buffer = view.editors[path].read(cx).buffer();
                    assert!(buffer.rope() == "intro\nλ want want NEED needless\n");
                    assert!(buffer.is_modified());
                    assert_eq!(fs::read_to_string(path).unwrap(), source);
                }
                for path in [&target, &second] {
                    view.editors[path].update(cx, |editor, cx| {
                        let version = editor.buffer().version();
                        assert!(editor.undo_replacements(version, cx));
                        assert!(editor.buffer().rope() == source);
                        assert!(!editor.buffer().can_undo());
                        assert!(!editor.buffer().is_modified());
                    });
                }
            })
            .unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), source);
        assert_eq!(fs::read_to_string(&second).unwrap(), source);
        assert_eq!(fs::read_to_string(&decoy).unwrap(), "need\n");
        fs::remove_dir_all(root).unwrap();
    }
}
