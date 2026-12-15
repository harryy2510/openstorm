use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use gpui_kit::{App, AppContext as _, AsyncApp, WindowHandle};

use crate::MainWindow;

const PROJECTS: usize = 5;

pub fn run_projects(root: Option<PathBuf>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let result = match root {
            Some(root) => measure(&root, cx).await,
            None => Err(io::Error::other("the fixture root is required")),
        };
        if let Err(error) = result {
            eprintln!("openstorm: lifecycle benchmark: {error}");
            super::emit(
                r#"{"event":"error","message":"project resource session failed; see session log"}"#,
            );
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
}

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

async fn sample(cx: &AsyncApp, event: &str) -> io::Result<()> {
    super::emit(&format!(r#"{{"event":"{event}"}}"#));
    cx.background_spawn(async move {
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        if line.trim() == "continue" {
            Ok(())
        } else {
            Err(io::Error::other(
                "expected a continue command from storm-perf",
            ))
        }
    })
    .await
}

async fn measure(root: &Path, cx: &AsyncApp) -> io::Result<()> {
    let empty = cx
        .update(|cx| crate::open(None, cx))
        .await
        .map_err(io::Error::other)?;
    cx.background_executor().timer(Duration::from_secs(2)).await;
    sample(cx, "projects_baseline").await?;
    let mut windows = Vec::new();
    for index in 0..PROJECTS {
        let directory = root.join(format!("project-{index}"));
        let file = directory.join("entry.ts");
        let handle = cx
            .update(|cx| crate::open(Some(directory), cx))
            .await
            .map_err(io::Error::other)?;
        cx.update(|cx| {
            handle.update(cx, |view, window, cx| {
                window.activate_window();
                view.open_file(file.clone(), cx);
            })
        })
        .map_err(io::Error::other)?;
        wait_for(
            cx,
            Duration::from_secs(30),
            "project index and TypeScript session",
            |cx| {
                handle
                    .update(cx, |view, _, _| {
                        view.runtime.active
                            && view.file_facts(&file).is_some()
                            && view.perf_search_inputs().is_some()
                            && view.language.live()
                    })
                    .unwrap_or(false)
            },
        )
        .await?;
        windows.push(handle);
        sample(cx, "project_opened").await?;
    }
    cx.update(|cx| empty.update(cx, |_, window, _| window.remove_window()))
        .map_err(io::Error::other)?;
    wait_for(
        cx,
        Duration::from_secs(330),
        "background TypeScript sessions to stop",
        |cx| {
            window_states(cx, &windows).is_some_and(|states| {
                states.last() == Some(&(true, true, true))
                    && states[..PROJECTS - 1]
                        .iter()
                        .all(|state| *state == (false, false, false))
            })
        },
    )
    .await?;
    sample(cx, "projects_one_server").await?;
    cx.update(|cx| {
        #[cfg(target_os = "macos")]
        cx.hide();
        #[cfg(not(target_os = "macos"))]
        for handle in &windows {
            let _ = handle.update(cx, |_, window, _| window.minimize_window());
        }
    });
    wait_for(
        cx,
        Duration::from_secs(10),
        "all project windows to become inactive",
        |cx| window_states(cx, &windows).is_some_and(|states| states.iter().all(|state| !state.0)),
    )
    .await?;
    cx.background_executor().timer(Duration::from_secs(2)).await;
    sample(cx, "projects_inactive").await?;
    Ok(())
}

fn window_states(
    cx: &mut App,
    windows: &[WindowHandle<MainWindow>],
) -> Option<Vec<(bool, bool, bool)>> {
    windows
        .iter()
        .map(|handle| {
            handle
                .update(cx, |view, _, _| {
                    (
                        view.runtime.active,
                        view.language.live(),
                        view.language.has_work(),
                    )
                })
                .ok()
        })
        .collect()
}
