use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};

use gpui_kit::{App, AsyncApp, Window, WindowHandle};
use storm_run::{Configuration, Target};

use crate::{
    MainWindow,
    git_panel::ToggleGit,
    run_panel::{StopRun, ToggleRun},
};

use super::{Session, emit, start_editor};

const READY: Duration = Duration::from_secs(20);

async fn wait_for(
    cx: &AsyncApp,
    duration: Duration,
    name: &str,
    ready: impl Fn(&mut App) -> bool,
) -> io::Result<()> {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        if cx.update(&ready) {
            return Ok(());
        }
        cx.background_executor()
            .timer(Duration::from_millis(100))
            .await;
    }
    Err(io::Error::other(format!("timed out waiting for {name}")))
}

pub(super) fn run(session: Session, handle: WindowHandle<MainWindow>, cx: &mut App) {
    cx.spawn(async move |cx| {
        if let Err(error) = prepare(session, handle, cx).await {
            eprintln!("openstorm: Git and Run workload: {error}");
            cx.update(|cx| {
                let _ = handle.update(cx, |view, window, cx| view.stop_run(&StopRun, window, cx));
            });
            emit(r#"{"event":"error","message":"tools workload failed; see session log"}"#);
            return;
        }
        cx.update(|cx| start_editor(session, handle, cx));
    })
    .detach();
}

async fn prepare(
    session: Session,
    handle: WindowHandle<MainWindow>,
    cx: &AsyncApp,
) -> io::Result<()> {
    cx.update(|cx| {
        handle.update(cx, |view, window, cx| {
            let Some(root) = view.tree().map(|tree| tree.root().to_path_buf()) else {
                return false;
            };
            view.open_file(root.join("editor.ts"), cx);
            view.start_run(
                Configuration {
                    name: "Performance fixture".into(),
                    cwd: Default::default(),
                    target: Target::Node {
                        file: "fixture.mjs".into(),
                    },
                    arguments: Vec::new(),
                },
                window,
                cx,
            );
            view.toggle_git(&ToggleGit, window, cx);
            true
        })
    })
    .map_err(io::Error::other)?
    .then_some(())
    .ok_or_else(|| io::Error::other("the workload needs a project folder"))?;

    wait_for(cx, READY, "Git status and running output", |cx| {
        handle
            .update(cx, |view, _, cx| {
                view.editor().is_some()
                    && view.perf_run_ready(cx)
                    && view.perf_compare_worktree(Path::new("change.ts"), cx)
            })
            .unwrap_or(false)
    })
    .await?;
    wait_for(cx, READY, "side-by-side Git diff", |cx| {
        handle
            .update(cx, |view, _, cx| view.perf_worktree_diff_ready(cx, "after"))
            .unwrap_or(false)
    })
    .await?;
    cx.update(|cx| {
        handle.update(cx, |view, window, cx| {
            if session == Session::ToolType {
                view.toggle_run(&ToggleRun, window, cx);
            }
            view.focus_active(window, cx);
        })
    })
    .map_err(io::Error::other)
}

pub(super) fn finish(window: &mut Window, cx: &mut App) {
    let Some(handle) = window.window_handle().downcast::<MainWindow>() else {
        emit(r#"{"event":"error","message":"tools window disappeared"}"#);
        return;
    };
    cx.spawn(async move |cx| {
        let refreshed = wait_for(cx, READY, "Git refresh during process output", |cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.perf_run_ready(cx) && view.perf_worktree_diff_ready(cx, "refreshed")
                })
                .unwrap_or(false)
        })
        .await;
        cx.update(|cx| {
            let _ = handle.update(cx, |view, window, cx| view.stop_run(&StopRun, window, cx));
        });
        let stopped = wait_for(cx, READY, "workload process to stop", |cx| {
            handle
                .update(cx, |view, _, cx| view.perf_run_stopped(cx))
                .unwrap_or(false)
        })
        .await;
        if let Err(error) = refreshed.and(stopped) {
            eprintln!("openstorm: Git and Run workload: {error}");
            emit(r#"{"event":"error","message":"tools workload failed; see session log"}"#);
        } else {
            emit(r#"{"event":"end"}"#);
        }
    })
    .detach();
}
