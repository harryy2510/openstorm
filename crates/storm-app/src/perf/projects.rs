use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use gpui_kit::{App, AppContext as _, AsyncApp, WindowHandle};

use crate::MainWindow;

const PROJECTS: usize = 5;

pub fn run_projects(root: Option<PathBuf>, cx: &mut App) {
    // On Linux the default is to quit immediately after the final window closes.
    // Keep only this fixture alive until the harness verifies server shutdown.
    cx.set_quit_mode(gpui_kit::QuitMode::Explicit);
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
    wait_for_continue(cx).await
}

async fn sample_server(
    cx: &AsyncApp,
    handle: WindowHandle<MainWindow>,
    event: &str,
) -> io::Result<()> {
    let pid = cx
        .update(|cx| handle.read_with(cx, |view, _| view.language.server_pid()))
        .map_err(io::Error::other)?
        .ok_or_else(|| io::Error::other("the focused project lost its server"))?;
    super::emit(&format!(r#"{{"event":"{event}","server":{pid}}}"#));
    wait_for_continue(cx).await
}

async fn wait_for_continue(cx: &AsyncApp) -> io::Result<()> {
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

async fn open_project(
    root: &Path,
    index: usize,
    cx: &AsyncApp,
) -> io::Result<WindowHandle<MainWindow>> {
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
                .update(cx, |view, window, _| {
                    window.is_window_active()
                        && view.runtime.active
                        && view.file_facts(&file).is_some()
                        && view.perf_search_inputs().is_some()
                        && view.language.live()
                })
                .unwrap_or(false)
        },
    )
    .await?;
    Ok(handle)
}

async fn wait_for_focus(
    cx: &AsyncApp,
    windows: &[WindowHandle<MainWindow>],
    focused: usize,
    timeout: Duration,
) -> io::Result<()> {
    wait_for(
        cx,
        timeout,
        "only the focused project to retain its server",
        |cx| {
            window_states(cx, windows).is_some_and(|states| {
                states.iter().enumerate().all(|(index, state)| {
                    let active = index == focused;
                    *state == (active, active, active)
                })
            })
        },
    )
    .await
}

// A user switching windows during either sample would invalidate the CPU number.
// Observe activation changes without polling while the app is supposed to be idle.
async fn sample_idle(
    cx: &AsyncApp,
    windows: &[WindowHandle<MainWindow>],
    event: &str,
) -> io::Result<()> {
    let changed = std::rc::Rc::new(std::cell::Cell::new(false));
    let _observers = cx.update(|cx| {
        windows
            .iter()
            .map(|handle| {
                let changed = changed.clone();
                handle
                    .update(cx, |_, window, cx| {
                        cx.observe_window_activation(window, move |_, _, _| changed.set(true))
                    })
                    .map_err(io::Error::other)
            })
            .collect::<io::Result<Vec<_>>>()
    })?;
    sample(cx, event).await?;
    if changed.get() {
        return Err(io::Error::other(format!("focus changed during {event}")));
    }
    Ok(())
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
        let handle = open_project(root, index, cx).await?;
        windows.push(handle);
        sample_server(cx, handle, "project_opened").await?;
    }
    cx.update(|cx| empty.update(cx, |_, window, _| window.remove_window()))
        .map_err(io::Error::other)?;
    wait_for_focus(cx, &windows, PROJECTS - 1, Duration::from_secs(330)).await?;
    sample_idle(cx, &windows, "projects_one_server").await?;

    // Exercise the real activation path before delivering the same callback as an OS warning.
    cx.update(|cx| windows[0].update(cx, |_, window, _| window.activate_window()))
        .map_err(io::Error::other)?;
    wait_for(
        cx,
        Duration::from_secs(30),
        "the first project to resume",
        |cx| {
            window_states(cx, &windows).is_some_and(|states| {
                states[0] == (true, true, true) && states[PROJECTS - 1] == (false, true, true)
            })
        },
    )
    .await?;
    cx.update(crate::project_runtime::on_memory_pressure);
    wait_for_focus(cx, &windows, 0, Duration::from_secs(30)).await?;
    sample_server(cx, windows[0], "projects_after_pressure").await?;

    // Keep the other windows open while the same root is closed and opened again.
    cx.update(|cx| windows[0].update(cx, |_, window, _| window.remove_window()))
        .map_err(io::Error::other)?;
    windows[0] = open_project(root, 0, cx).await?;
    cx.update(crate::project_runtime::on_memory_pressure);
    wait_for_focus(cx, &windows, 0, Duration::from_secs(30)).await?;
    sample_server(cx, windows[0], "project_reopened").await?;
    #[cfg(target_os = "macos")]
    cx.update(|cx| cx.hide());
    // Minimize the focused project last. Otherwise X11 can transfer focus to a
    // sibling while its own minimize request is still in flight.
    #[cfg(not(target_os = "macos"))]
    for handle in windows.iter().rev() {
        cx.update(|cx| handle.update(cx, |_, window, _| window.minimize_window()))
            .map_err(io::Error::other)?;
    }
    wait_for(
        cx,
        Duration::from_secs(10),
        "all project windows to become inactive",
        |cx| window_states(cx, &windows).is_some_and(|states| states.iter().all(|state| !state.0)),
    )
    .await?;
    cx.background_executor().timer(Duration::from_secs(2)).await;
    if !cx.update(|cx| {
        window_states(cx, &windows).is_some_and(|states| states.iter().all(|state| !state.0))
    }) {
        return Err(io::Error::other(
            "project regained focus before inactive CPU sample",
        ));
    }
    sample_idle(cx, &windows, "projects_inactive").await?;
    for handle in windows {
        cx.update(|cx| handle.update(cx, |_, window, _| window.remove_window()))
            .map_err(io::Error::other)?;
    }
    wait_for(
        cx,
        Duration::from_secs(10),
        "project windows to close",
        |cx| crate::open_windows(cx).is_empty(),
    )
    .await?;
    // Stay alive so the harness can distinguish project cleanup from process exit.
    sample(cx, "projects_closed").await?;
    super::emit(r#"{"event":"cleanup_confirmed"}"#);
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
                .update(cx, |view, window, _| {
                    (window.is_window_active() == view.runtime.active).then_some((
                        view.runtime.active,
                        view.language.live(),
                        view.language.has_work(),
                    ))
                })
                .ok()
                .flatten()
        })
        .collect()
}
