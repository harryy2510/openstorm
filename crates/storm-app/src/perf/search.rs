//! M1 search sessions run the same file picker and grep engines as the app.

use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use gpui_kit::{App, BackgroundExecutor, WindowHandle};
use storm_search::{Cancel, FindOptions, FindStages, FindSummary, Snapshot};

use super::{Session, emit};
use crate::MainWindow;
use crate::search_picker::perf_first_file;

pub(crate) mod watch;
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
                let log = |line: String| eprintln!("{line}");
                measure(&poll, session, root, files, delay, log).await
            }
            Ok((_, files)) => Err(io::Error::other(format!(
                "expected {EXPECTED_FILES} project files, found {}",
                files.len(),
            ))),
            Err(error) => Err(error),
        };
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

async fn measure(
    executor: &BackgroundExecutor,
    session: Session,
    root: PathBuf,
    files: Snapshot,
    delay: Duration,
    mut log: impl FnMut(String) + Send + 'static,
) -> io::Result<Vec<u64>> {
    let observation = watch::observe(Some(session));
    let trace = observation.as_ref().map(|o| o.trace.clone());
    executor
        .spawn(async move {
            if session == Session::FindInFiles {
                let (result, record) = worker::measure(|| first_text_hit(&root, &files, delay));
                let (record, bounds) = record;
                log(record);
                let sample = result?;
                let time = sample.first_hit_us;
                let evidence = trace.unwrap().line(bounds, sample.query, time);
                sample.log(&mut log);
                log(evidence);
                Ok(vec![time])
            } else {
                file_queries(&root, &files, delay)
            }
        })
        .await
}

fn file_queries(root: &Path, files: &Snapshot, delay: Duration) -> io::Result<Vec<u64>> {
    QUERIES
        .iter()
        .cycle()
        .take(100)
        .map(|query| {
            let start = Instant::now();
            let first = perf_first_file(root, files, query, || {
                if !delay.is_zero() {
                    thread::sleep(delay);
                }
                micros(start)
            });
            first.ok_or_else(|| io::Error::other(format!("no matching file for {query:?}")))
        })
        .collect()
}

struct FindSample {
    query: [Instant; 2],
    first_hit_us: u64,
    summary: FindSummary,
    stages: FindStages,
}

fn first_text_hit(root: &Path, files: &Snapshot, delay: Duration) -> io::Result<FindSample> {
    let start = Instant::now();
    let cancel = Cancel::new();
    let mut first = None;
    // Keep the callback reading itself alongside the original whole-us sample.
    let micros = |start: Instant| {
        let hit = Instant::now();
        // Preserve the gated sample's elapsed() semantics. The observer
        // checks the raw pair separately and rejects reversed evidence.
        let elapsed = hit.duration_since(start).as_micros();
        (elapsed.try_into().unwrap_or(u64::MAX), hit)
    };
    let (summary, stages) = storm_search::find_in_files_with_stages(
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
    Ok(FindSample {
        query: [start, sample.1],
        first_hit_us: sample.0,
        summary,
        stages,
    })
}

fn micros(start: Instant) -> u64 {
    start.elapsed().as_micros().try_into().unwrap_or(u64::MAX)
}

impl FindSample {
    // Consume the sample once, after the worker clocks stop and before the result.
    fn log(self, mut log: impl FnMut(String)) {
        let Self {
            query: _,
            first_hit_us,
            summary,
            stages,
        } = self;
        log(format!(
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
        ));
        let mut line = format!("find_io first_hit_us={first_hit_us}");
        for (name, cost) in [
            ("open", stages.open),
            ("initial_read", stages.initial_read),
            ("eof_check", stages.eof_check),
        ] {
            use std::fmt::Write;

            write!(
                line,
                " {name}_count={} {name}_total_us={} {name}_max_us={} {name}_first_max_visit={}",
                cost.count,
                cost.total.as_micros(),
                cost.max.as_micros(),
                cost.first_max_visit,
            )
            .unwrap();
        }
        log(line);
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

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
        let time = sample.first_hit_us;
        let mut records = Vec::new();
        sample.log(|line| records.push(line));
        assert_eq!(records.len(), 2);
        let record = &records[0];
        assert!(record.starts_with(&format!(
            "find_stages first_hit_us={time} visited=2 searched=2 skipped=0 bytes_read=15 "
        )));
        assert!(record.ends_with(" streams=0 mixed_stream_us=0"));
        assert_eq!(record.lines().count(), 1);
    }

    #[gpui_kit::test]
    async fn find_io_log(cx: &mut TestAppContext) {
        use std::sync::{Arc, Mutex};

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_owned();
        let path = PathBuf::from("private.ts");
        let files = storm_search::FileIndex::from_relative_paths([path.clone()]).snapshot();
        let executor = &cx.background_executor;
        let lines = Arc::new(Mutex::new(Vec::new()));
        let writer = || {
            let lines = lines.clone();
            let worker = executor.clone();
            move |line: String| {
                assert!(!worker.is_main_thread());
                lines.lock().unwrap().push(line);
            }
        };
        let find = || {
            measure(
                executor,
                Session::FindInFiles,
                root.clone(),
                files.clone(),
                Duration::ZERO,
                writer(),
            )
        };
        assert!(find().await.is_err());
        assert_eq!(lines.lock().unwrap().len(), 1);
        lines.lock().unwrap().clear();
        std::fs::write(root.join(path), "NeedleToken").unwrap();
        let samples = find().await.unwrap();
        {
            let records = lines.lock().unwrap();
            assert_eq!(records.len(), 4);
            assert!(records[3].starts_with("find_watch "));
            assert!(records[0].starts_with("find_worker "));
            let sample = samples[0];
            assert!(records[1].starts_with(&format!("find_stages first_hit_us={sample} ")));
            let line = &records[2];
            assert!(line.len() < 1024);
            assert_eq!(line.lines().count(), 1);
            let mut fields = line.split_whitespace();
            assert_eq!(fields.next(), Some("find_io"));
            assert_eq!(fields.next().unwrap(), format!("first_hit_us={sample}"));
            for name in ["open", "initial_read", "eof_check"] {
                assert_eq!(fields.next().unwrap(), format!("{name}_count=1"));
                let mut duration = |kind: &str| {
                    let prefix = format!("{name}_{kind}_us=");
                    let value = fields.next().unwrap().strip_prefix(&prefix).unwrap();
                    value.parse::<u128>().unwrap()
                };
                assert_eq!(duration("total"), duration("max"));
                assert_eq!(fields.next().unwrap(), format!("{name}_first_max_visit=1"));
            }
            assert_eq!(fields.next(), None);
        }
        lines.lock().unwrap().clear();
        let paths = QUERIES.map(PathBuf::from);
        let files = storm_search::FileIndex::from_relative_paths(paths).snapshot();
        let result = measure(
            executor,
            Session::Search,
            root,
            files,
            Duration::ZERO,
            writer(),
        )
        .await;
        assert_eq!(result.unwrap().len(), 100);
        assert!(lines.lock().unwrap().is_empty());
    }
}
