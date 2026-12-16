//! Release smoke driven by scripts/release/test-packaged-lint.py.
//! Each acknowledgement separates the child observations for two snapshots.

use std::io::{self, Read as _, Write as _};
use std::{cell::Cell, path::Path, rc::Rc, time::Duration};

use gpui_kit::{AppContext as _, AsyncApp, QuitMode, WindowHandle};
use storm_editor::PaintedView;
use storm_ui::Slot;

use super::{FileProblems, MainWindow, ProblemsPanel, Source, ToggleProblems, status};

const SAVED: &str = "export async function build() { await Promise.resolve(); }\n";
const CALL: &str = "build();\n";
const RULE: &str = "typescript(no-floating-promises)";
const POLL: Duration = Duration::from_millis(20);

pub async fn run_packaged_lint(handle: WindowHandle<MainWindow>, missing: bool, cx: &AsyncApp) {
    let path = cx.update(|cx| {
        cx.set_quit_mode(QuitMode::Explicit);
        handle
            .update(cx, |view, window, cx| {
                let path = view.tree().unwrap().root().join("source.ts");
                window.activate_window();
                view.open_file(path.clone(), cx);
                view.toggle_problems(&ToggleProblems, window, cx);
                path
            })
            .unwrap()
    });
    snapshot(handle, &path, missing, false, cx).await;
    checkpoint("saved", cx).await;
    edit(handle, true, cx);
    snapshot(handle, &path, missing, true, cx).await;
    let result = if missing { "missing" } else { "reported" };
    checkpoint(result, cx).await;
    edit(handle, false, cx);
    snapshot(handle, &path, missing, false, cx).await;
    checkpoint("removed", cx).await;
    cx.update(|cx| handle.update(cx, |_, window, _| window.remove_window()))
        .unwrap();
    // Stay alive until the harness has confirmed child shutdown.
    checkpoint("closed", cx).await;
    println!("packaged-lint complete");
    cx.update(|cx| cx.quit());
}

async fn checkpoint(name: &'static str, cx: &AsyncApp) {
    cx.background_spawn(async move {
        println!("packaged-lint {name}");
        io::stdout().flush().unwrap();
        let mut reply = [0; 9];
        io::stdin().read_exact(&mut reply).unwrap();
        assert_eq!(&reply, b"continue\n");
    })
    .await;
}

fn edit(handle: WindowHandle<MainWindow>, insert: bool, cx: &AsyncApp) {
    cx.update(|cx| {
        handle.update(cx, |view, _, cx| {
            view.editor().unwrap().update(cx, |editor, cx| {
                let source = editor.buffer().rope().clone();
                let text = if insert { CALL } else { "" };
                let edits = vec![(SAVED.len()..source.len_chars(), text.to_owned())];
                assert!(editor.apply_replacements(&source, edits, cx));
            });
        })
    })
    .unwrap();
}

async fn snapshot(
    handle: WindowHandle<MainWindow>,
    path: &Path,
    missing: bool,
    inserted: bool,
    cx: &AsyncApp,
) {
    let painted = Rc::new(Cell::new(None));
    let status = missing.then(status::Probe::default);
    let version = loop {
        let ready = cx.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    let file = view.problems.files.get(path)?;
                    let editor = view.editor()?;
                    assert_eq!(editor, &view.editors[path]);
                    let buffer = editor.read(cx).buffer();
                    assert_eq!(file.version, buffer.version());
                    assert!(buffer.rope().is_instance(&file.source));
                    let suffix = if inserted { CALL } else { "" };
                    assert_eq!(file.source, format!("{SAVED}{suffix}"));
                    if inserted {
                        assert!(buffer.is_modified());
                    }
                    drop(buffer);
                    let panel = &view.problems.panel.as_ref().unwrap().0;
                    let dock = view.dock.as_ref().unwrap().read(cx);
                    assert_eq!(dock.state().panel(Slot::Bottom), Some("problems"));
                    check_panel(file, panel.read(cx), path, missing, inserted);
                    if let Some(probe) = &status {
                        panel.update(cx, |panel, cx| {
                            panel.status_probe = Some(probe.clone());
                            cx.notify();
                        });
                    }
                    // Demand a fresh paint after publication, including for clearing.
                    let frame = painted.clone();
                    editor.update(cx, |editor, cx| {
                        editor.set_view_probe(Rc::new(move |view| frame.set(Some(view))));
                        cx.notify();
                    });
                    Some(file.version)
                })
                .unwrap()
        });
        if let Some(version) = ready {
            break version;
        }
        cx.background_executor().timer(POLL).await;
    };
    loop {
        if let Some(frame) = painted.get()
            && status.as_ref().is_none_or(status::Probe::painted)
        {
            check_marker(frame, version, inserted && !missing);
            return;
        }
        cx.background_executor().timer(POLL).await;
    }
}

fn check_marker(frame: PaintedView, version: u64, reported: bool) {
    assert_eq!(frame.version, version);
    assert_eq!(frame.problem_count, usize::from(reported));
    assert_eq!(frame.last_problem, reported.then_some((1, true)));
}

fn check_panel(
    file: &FileProblems,
    panel: &ProblemsPanel,
    path: &Path,
    missing: bool,
    inserted: bool,
) {
    if missing {
        assert_eq!(panel.status, status::missing_error());
        assert_eq!(file.lint_error.as_ref(), Some(&panel.status));
    } else {
        assert!(file.lint_error.is_none(), "{}", panel.status);
    }
    if missing || !inserted {
        assert!(file.problems.is_empty());
        assert!(panel.rows.is_empty());
        if !missing {
            assert_eq!(panel.status, "0 in open files");
        }
        return;
    }
    assert_eq!(panel.status, "1 in open files");
    assert_eq!(file.problems.len(), 1);
    let problem = &file.problems[0];
    assert!(problem.source == Source::Oxlint && problem.error);
    assert_eq!(problem.code, RULE);
    let start = SAVED.len();
    assert_eq!(problem.range, start..start + "build()".len());
    assert_eq!(panel.rows.len(), 1);
    let row = &panel.rows[0];
    assert_eq!(row.path, "source.ts:2");
    assert_eq!(
        row.detail,
        "Oxlint typescript(no-floating-promises) · Fix available"
    );
    assert!(row.error && !row.message.is_empty());
    assert_eq!(row.target.path, path);
    assert_eq!(row.target.offset, start);
    assert_eq!(row.target.version, file.version);
    assert!(row.target.source.is_instance(&file.source));
}
