//! M1 search sessions run the same file picker and grep engines as the app.

use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use gpui_kit::{App, WindowHandle};
use storm_search::{Cancel, FindOptions, Snapshot};

use super::{Session, emit};
use crate::MainWindow;
use crate::search_picker::perf_first_file;

pub(crate) mod worker;

const EXPECTED_FILES: usize = 50_000;
const QUERIES: [&str; 10] = [
    "comp",
    "feat comp",
    "pkg3 feat",
    "Component4",
    "f12",
    "src/c1",
    "tsx",
    "pkg39 c49",
    "feature7",
    "pkg3",
];

pub(super) fn run(session: Session, handle: WindowHandle<MainWindow>, cx: &mut App) {
    // An older binary ignores the session name and never emits this marker. Once a binary
    // has announced support, every subsequent timeout or error is a failed measurement.
    emit(r#"{"event":"search_supported"}"#);
    let delay = std::env::var("OPENSTORM_PERF_SEARCH_DELAY_US")
        .ok()
        .and_then(|value| value.parse().ok())
        .map_or(Duration::ZERO, Duration::from_micros);
    cx.spawn(async move |cx| {
        let poll = cx.background_executor().clone();
        let deadline = Instant::now() + Duration::from_secs(30);
        let inputs = loop {
            match handle.update(cx, |view, _, _| view.perf_search_inputs()) {
                Ok(Some(inputs)) => break Ok(inputs),
                Ok(None) if Instant::now() < deadline => {
                    poll.timer(Duration::from_millis(10)).await;
                }
                _ => break Err(io::Error::other("the fixture index did not finish")),
            }
        };
        let result = match inputs {
            Ok((root, files)) if files.len() == EXPECTED_FILES => {
                poll.spawn(async move { measure(session, root, files, delay) })
                    .await
            }
            Ok((_, files)) => Err(io::Error::other(format!(
                "expected {EXPECTED_FILES} project files, found {}",
                files.len(),
            ))),
            Err(error) => Err(error),
        };
        if session == Session::FindInFiles {
            worker::emit_record();
        }
        match result {
            Ok(samples) => {
                emit(&format!(
                    r#"{{"event":"search_results","samples_us":{samples:?}}}"#
                ));
            }
            Err(error) => {
                eprintln!("openstorm search performance: {error}");
                emit(r#"{"event":"error","message":"the search session failed; see its log"}"#);
            }
        }
    })
    .detach();
}

fn measure(
    session: Session,
    root: PathBuf,
    files: Snapshot,
    delay: Duration,
) -> io::Result<Vec<u64>> {
    if session == Session::FindInFiles {
        let time = worker::measure(|| first_text_hit(&root, &files, delay))?;
        return Ok(vec![time]);
    }
    QUERIES
        .iter()
        .cycle()
        .take(100)
        .map(|query| {
            let start = Instant::now();
            let first = perf_first_file(&root, &files, query, || {
                if !delay.is_zero() {
                    thread::sleep(delay);
                }
                micros(start)
            });
            first.ok_or_else(|| io::Error::other(format!("no matching file for {query:?}")))
        })
        .collect()
}

fn first_text_hit(root: &Path, files: &Snapshot, delay: Duration) -> io::Result<u64> {
    let start = Instant::now();
    let cancel = Cancel::new();
    let mut first = None;
    storm_search::find_in_files(
        root,
        files,
        &FindOptions::new("NeedleToken"),
        &cancel,
        |_| {
            if !delay.is_zero() {
                thread::sleep(delay);
            }
            first = Some(micros(start));
            cancel.cancel();
        },
    )
    .map_err(io::Error::other)?;
    first.ok_or_else(|| io::Error::other("no matching text found in the fixture"))
}

fn micros(start: Instant) -> u64 {
    start.elapsed().as_micros().try_into().unwrap_or(u64::MAX)
}
