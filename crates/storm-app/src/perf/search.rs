//! M1 search sessions run the same file picker and grep engines as the app.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use gpui_kit::{App, WindowHandle};
use storm_search::{Cancel, FindOptions, FindStages, FindSummary, Snapshot};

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
                if session == Session::FindInFiles
                    && let Some(record) = stage_record(samples[0])
                {
                    eprintln!("{record}");
                }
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
    let stages = storm_search::find_in_files_with_stages(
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
    let sample = first.ok_or_else(|| io::Error::other("no matching text found in the fixture"))?;
    *FIND_STAGES.lock().unwrap() = Some(stages);
    Ok(sample)
}

fn micros(start: Instant) -> u64 {
    start.elapsed().as_micros().try_into().unwrap_or(u64::MAX)
}

// One search session per process. Buffer only numbers until the worker has
// finished, then use the exact sample going into search_results.
static FIND_STAGES: Mutex<Option<(FindSummary, FindStages)>> = Mutex::new(None);

fn stage_record(first_hit_us: u64) -> Option<String> {
    let (summary, stages) = FIND_STAGES.lock().unwrap().take()?;
    Some(format!(
        concat!(
            "find_stages first_hit_us={} visited={} searched={} skipped={} bytes_read={} ",
            "metadata_us={} open_read_us={} slice_match_us={} streams={} mixed_stream_us={}"
        ),
        first_hit_us,
        stages.visited,
        summary.files_searched,
        summary.files_skipped,
        stages.bytes_read,
        stages.metadata.as_micros(),
        stages.open_read.as_micros(),
        stages.slice_match.as_micros(),
        stages.streams,
        stages.mixed_stream.as_micros(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_stage_costs_first_hit() {
        let dir = tempfile::tempdir().unwrap();
        let paths = ["a.ts", "b.ts", "c.ts"].map(PathBuf::from);
        for (path, body) in paths.iter().zip(["miss", "NeedleToken", "NeedleToken"]) {
            std::fs::write(dir.path().join(path), body).unwrap();
        }
        let files = storm_search::FileIndex::from_relative_paths(paths).snapshot();
        let sample = first_text_hit(dir.path(), &files, Duration::ZERO).unwrap();
        let record = stage_record(sample).unwrap();
        assert!(record.starts_with(&format!(
            "find_stages first_hit_us={sample} visited=2 searched=2 skipped=0 bytes_read=15 "
        )));
        assert!(record.ends_with(" streams=0 mixed_stream_us=0"));
        assert_eq!(record.lines().count(), 1);
        assert!(stage_record(sample).is_none());
    }
}
