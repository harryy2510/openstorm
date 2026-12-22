//! Opt-in release smoke. The harness owns the deadline and observes both processes
//! while this window is still open, before and after the normal Stop action.
use std::cell::Cell;
use std::io::{self, Write as _};
use std::path::Path;
use std::time::{Duration, Instant};

use gpui_kit::{App, AppContext as _, AsyncApp, Context, Keystroke, Window, WindowHandle};

use super::{
    AddDebugWatch, DebugContinue, DebugCurrentFile, DebugPanel, DebugStatus, DebugStepOver,
    MainWindow, Slot, StopDebugging, Tab, ToggleBreakpoint,
};
use crate::BufferPoint;

const WATCH: &str = "answer + 1";
type Handle = WindowHandle<MainWindow>;

pub(crate) fn run(handle: Handle, cx: &mut App) {
    cx.spawn(async move |cx| {
        if let Err(error) = exercise(handle, cx).await {
            eprintln!("packaged_debug: {error}");
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
}

async fn exchange(cx: &AsyncApp, evidence: String, command: &'static str) -> io::Result<()> {
    cx.background_spawn(async move {
        writeln!(io::stdout(), "packaged_debug {evidence}")?;
        io::stdout().flush()?;
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        if line.trim() != command {
            return Err(io::Error::other(format!("expected {command}")));
        }
        Ok(())
    })
    .await
}

async fn wait(
    handle: Handle,
    cx: &AsyncApp,
    step: &str,
    ready: impl Fn(&mut MainWindow, &mut Window, &mut Context<MainWindow>) -> bool,
) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let done = cx.update(|cx| {
            handle.update(cx, |view, window, cx| {
                if let Some((panel, _)) = &view.debug.panel {
                    let panel = panel.read(cx);
                    if let DebugStatus::Failed(message) = &panel.state.status {
                        return Err(io::Error::other(message.clone()));
                    }
                    if let Some(message) = &panel.error {
                        return Err(io::Error::other(message.clone()));
                    }
                }
                Ok(ready(view, window, cx))
            })
        });
        if done.map_err(io::Error::other)?? {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(io::Error::other(format!("timed out waiting for {step}")));
        }
        cx.background_executor()
            .timer(Duration::from_millis(25))
            .await;
    }
}

fn mounted<'a>(view: &MainWindow, cx: &'a App) -> Option<&'a DebugPanel> {
    if view.dock.as_ref()?.read(cx).state().panel(Slot::Bottom) != Some("debug") {
        return None;
    }
    Some(view.debug.panel.as_ref()?.0.read(cx))
}

fn at_line(view: &MainWindow, cx: &App, path: &Path, line: u32) -> bool {
    view.tabs().active_path() == Some(path)
        && view.editor().is_some_and(|editor| {
            let editor = editor.read(cx);
            editor.path() == Some(path)
                && editor.buffer().offset_to_point(editor.caret()).line + 1 == line as usize
        })
}

fn position(view: &MainWindow, line: usize, cx: &mut App) {
    if let Some(editor) = view.editor() {
        editor.update(cx, |editor, cx| {
            let offset = editor.buffer().point_to_offset(BufferPoint::new(line, 0));
            editor.select_to(offset, false, cx);
        });
    }
}

fn source_step(
    view: &MainWindow,
    window: &mut Window,
    cx: &mut Context<MainWindow>,
    source: &Path,
    previous: &Cell<Option<(bool, bool, bool)>>,
) -> bool {
    let line = at_line(view, cx, source, 1);
    let active = window.is_window_active();
    let action = window.is_action_available(&ToggleBreakpoint, cx);
    if !line || !active || !action {
        let state = Some((line, active, action));
        if previous.replace(state) != state {
            eprintln!("packaged_debug: source line={line} active={active} action={action}");
            // The initial key-window request can precede the start handshake.
            // Request activation on the mounted window, then wait for GPUI.
            if !active {
                cx.activate(true);
                window.activate_window();
            }
        }
        return false;
    }
    position(view, 1, cx);
    window.dispatch_action(Box::new(ToggleBreakpoint), cx);
    true
}

async fn exercise(handle: Handle, cx: &AsyncApp) -> io::Result<()> {
    let source = cx
        .update(|cx| {
            handle.read_with(cx, |view, _| {
                let path = view.tabs().active_path()?;
                Some(path.to_owned())
            })
        })
        .map_err(io::Error::other)?
        .filter(|path| path.ends_with("fixture.ts"))
        .ok_or_else(|| io::Error::other("expected fixture.ts"))?;
    let program = source.with_extension("js");
    exchange(cx, "ready".into(), "start").await?;
    let previous = Cell::new(None);
    wait(handle, cx, "source editor", |view, window, cx| {
        source_step(view, window, cx, &source, &previous)
    })
    .await?;
    wait(handle, cx, "breakpoint", |view, window, cx| {
        if view
            .debug
            .breakpoints
            .get(&source)
            .is_none_or(|lines| !lines.contains(&2))
        {
            return false;
        }
        // Navigation must restore the increment line, even in an already open tab.
        position(view, 0, cx);
        window.dispatch_action(Box::new(AddDebugWatch), cx);
        true
    })
    .await?;
    wait(handle, cx, "watch input", |view, window, cx| {
        if view.search.picker().is_none() || !at_line(view, cx, &source, 1) {
            return false;
        }
        window.on_next_frame(|window, _| {
            window.on_next_frame(|window, cx| {
                for c in WATCH.chars() {
                    window.dispatch_keystroke(crate::perf::keystroke(c), cx);
                }
                window.dispatch_keystroke(Keystroke::parse("enter").expect("fixed key"), cx);
            });
        });
        true
    })
    .await?;
    wait(handle, cx, "watch", |view, _, cx| {
        if mounted(view, cx).is_none_or(|panel| panel.watches != [WATCH]) {
            return false;
        }
        view.open_file(program.clone(), cx);
        true
    })
    .await?;
    wait(handle, cx, "saved JavaScript", |view, window, cx| {
        if !at_line(view, cx, &program, 1)
            || view.focus_editor
            || !window.is_action_available(&DebugCurrentFile, cx)
        {
            return false;
        }
        window.dispatch_action(Box::new(DebugCurrentFile), cx);
        true
    })
    .await?;

    for (line, local, watch) in [(2, "40", "41"), (3, "42", "43")] {
        wait(handle, cx, "mapped pause", |view, _, cx| {
            let Some(panel) = mounted(view, cx) else {
                return false;
            };
            let state = &panel.state;
            state.status == DebugStatus::Paused
                && panel.tab == Tab::Variables
                && state.frames.first().is_some_and(|frame| {
                    frame.path() == Some(source.as_path()) && frame.line == line
                })
                && at_line(view, cx, &source, line)
                && state
                    .variables
                    .iter()
                    .any(|row| row.name == "answer" && row.value == local)
                && panel.watches == [WATCH]
                && state
                    .watches
                    .iter()
                    .any(|row| row.name == WATCH && row.value == watch)
        })
        .await?;
        let evidence = format!("{}:{line} answer={local} watch={watch}", source.display());
        exchange(cx, evidence, if line == 2 { "step" } else { "resume" }).await?;
        wait(handle, cx, "paused action", |view, window, cx| {
            if view.focus_editor || !window.is_action_available(&DebugStepOver, cx) {
                return false;
            }
            if line == 2 {
                window.dispatch_action(Box::new(DebugStepOver), cx);
            } else {
                window.dispatch_action(Box::new(DebugContinue), cx);
            }
            true
        })
        .await?;
    }
    wait(handle, cx, "console output", |view, _, cx| {
        mounted(view, cx).is_some_and(|panel| {
            panel.state.status == DebugStatus::Running
                && panel
                    .state
                    .console
                    .iter()
                    .any(|line| line.trim() == "fixture answer 42")
        })
    })
    .await?;
    exchange(cx, "fixture answer 42".into(), "stop").await?;
    wait(handle, cx, "running session", |view, window, cx| {
        if mounted(view, cx).is_none_or(|panel| panel.state.status != DebugStatus::Running) {
            return false;
        }
        window.dispatch_action(Box::new(StopDebugging), cx);
        true
    })
    .await?;
    wait(handle, cx, "Stopped", |view, _, cx| {
        mounted(view, cx).is_some_and(|panel| {
            panel.state.status == DebugStatus::Stopped && !panel.stopping && panel.session.is_none()
        })
    })
    .await?;
    exchange(cx, "Stopped".into(), "exit").await?;
    cx.background_spawn(async { writeln!(io::stdout(), "packaged_debug complete") })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;
    use std::collections::BTreeSet;

    #[gpui_kit::test]
    async fn packaged_debug_inactive_source(cx: &mut TestAppContext) {
        let root = crate::tests::temp_project("packaged-debug-inactive");
        let source = root.join("fixture.ts");
        std::fs::write(&source, "let answer = 40;\nanswer += 2;\n").unwrap();
        cx.update(crate::init);
        let target = cx.update(|cx| crate::open(Some(source.clone()), cx));
        cx.run_until_parked();
        let target = target.await.unwrap();
        let other = cx.update(|cx| crate::open_main_window(None, cx));
        cx.run_until_parked();
        let other = other.await.unwrap();
        other.update(cx, |_, w, _| w.activate_window()).unwrap();
        cx.run_until_parked();

        let previous = Cell::new(None);
        target
            .update(cx, |view, window, cx| {
                assert!(at_line(view, cx, &source, 1));
                assert!(window.is_action_available(&ToggleBreakpoint, cx));
                assert!(!window.is_window_active());
                assert!(!source_step(view, window, cx, &source, &previous));
            })
            .unwrap();
        cx.run_until_parked();
        target
            .update(cx, |view, window, cx| {
                assert!(window.is_window_active());
                assert!(view.debug.breakpoints.is_empty());
                assert!(at_line(view, cx, &source, 1));
                assert!(source_step(view, window, cx, &source, &previous));
            })
            .unwrap();
        cx.run_until_parked();
        target
            .update(cx, |view, _, cx| {
                assert!(at_line(view, cx, &source, 2));
                assert_eq!(view.debug.breakpoints[&source], BTreeSet::from([2]));
            })
            .unwrap();
        other
            .update(cx, |view, window, _| {
                assert!(!window.is_window_active());
                assert!(view.debug.breakpoints.is_empty());
            })
            .unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
}
