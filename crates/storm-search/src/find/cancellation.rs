use std::cell::RefCell;

use super::*;
use crate::index::scan;
use crate::testutil::TempDir;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Event {
    Metadata(u64),
    Open,
    Opened,
    ReadDone(usize),
    Attempt(usize, u64),
    Interrupted,
    Fingerprint,
    Slice,
    ReadSource,
    Lookahead,
    Stream,
    Preview(usize),
    Interpolate(usize),
    Collected(usize),
    Callback,
}

use Event::*;

struct Trace {
    cancel: Cancel,
    stop: Option<Event>,
    events: Vec<Event>,
    scripts: Vec<Vec<Step>>,
    opened: usize,
}

thread_local! {
    static TRACE: RefCell<Option<Trace>> = const { RefCell::new(None) };
}

pub(super) fn observe(event: Event) {
    TRACE.with_borrow_mut(|trace| {
        if let Some(trace) = trace {
            if matches!(event, Opened | ReadDone(_) | Fingerprint | Slice)
                && trace.scripts.is_empty()
                && !matches!(trace.stop, Some(Opened | ReadDone(_)))
            {
                return;
            }
            trace.events.push(event);
            if trace.stop == Some(event) {
                trace.cancel.cancel();
            }
        }
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Ordinary,
    Staged,
    Replace,
}

use Mode::*;

const MODES: [Mode; 3] = [Ordinary, Staged, Replace];

#[derive(Debug, PartialEq, Eq)]
enum Delivery {
    Hits(FileHits),
    Edits(FileEdits),
}

struct Run {
    summary: FindSummary,
    stages: FindStages,
    deliveries: Vec<Delivery>,
    events: Vec<Event>,
}

impl Mode {
    fn run(self, dir: &TempDir, stop: Option<Event>, cap: usize) -> Run {
        let mut options = FindOptions::new("(é)");
        options.regex = true;
        options.max_results = cap;
        self.scripted(dir, stop, options, Vec::new())
    }

    fn scripted(
        self,
        dir: &TempDir,
        stop: Option<Event>,
        options: FindOptions,
        scripts: Vec<Vec<Step>>,
    ) -> Run {
        let root = dir.path();
        let cancel = Cancel::new();
        let files = scan(root, &cancel).unwrap().snapshot();
        CLOCK_READS.set(0);
        TRACE.set(Some(Trace {
            cancel: cancel.clone(),
            stop,
            events: Vec::new(),
            scripts,
            opened: 0,
        }));
        let mut deliveries = Vec::new();
        let hits = |file| {
            deliveries.push(Delivery::Hits(file));
            observe(Callback);
        };
        let mut stages = FindStages::default();
        let summary = match self {
            Ordinary => find_in_files(root, &files, &options, &cancel, hits).unwrap(),
            Staged => {
                let result = find_in_files_with_stages(root, &files, &options, &cancel, hits);
                let (summary, costs) = result.unwrap();
                stages = costs;
                summary
            }
            Replace => {
                let edits = |file| {
                    deliveries.push(Delivery::Edits(file));
                    observe(Callback);
                };
                replace_in_files(root, &files, &options, "<$1>", &cancel, edits).unwrap()
            }
        };
        assert_eq!(CLOCK_READS.get() > 0, self == Staged);
        Run {
            summary,
            stages,
            deliveries,
            events: TRACE.take().unwrap().events,
        }
    }

    fn work(self, count: usize) -> Event {
        match self {
            Ordinary | Staged => Preview(count),
            Replace => Interpolate(count),
        }
    }

    fn first(self, dir: &TempDir, source: &str) -> Delivery {
        let path = dir.path().join("a.ts");
        let preview = source.lines().next().unwrap();
        let matches = preview.match_indices('é');
        match self {
            Ordinary | Staged => Delivery::Hits(FileHits {
                path,
                hits: matches
                    .map(|(start, text)| Hit {
                        line: 1,
                        column: preview[..start].chars().count() + 1,
                        preview: preview.to_owned(),
                        highlight: start..start + text.len(),
                    })
                    .collect(),
            }),
            Replace => Delivery::Edits(FileEdits {
                path,
                edits: matches
                    .map(|(start, text)| Edit {
                        line: 1,
                        start,
                        end: start + text.len(),
                        replacement: "<é>".into(),
                    })
                    .collect(),
                source: source_fingerprint(source),
            }),
        }
    }
}

#[test]
fn find_cancel_before_open() {
    let dir = TempDir::new("cancel-before-open");
    let small = SMALL_FILE_BYTES as u64;
    let max = MAX_FILE_BYTES;
    for len in [small, small + 1, max, max + 1] {
        let source = format!("é\n{}", "x".repeat(len as usize - 3));
        dir.file("a.ts", &source);
        for mode in MODES {
            let metadata = Metadata(len);
            if len <= max {
                let stopped = mode.run(&dir, Some(metadata), 10);
                assert_eq!(stopped.events, [metadata]);
                assert!(stopped.deliveries.is_empty());
                assert_eq!(
                    stopped.summary,
                    FindSummary {
                        cancelled: true,
                        ..FindSummary::default()
                    }
                );
                if mode == Staged {
                    assert_eq!(
                        stopped.stages,
                        FindStages {
                            visited: 1,
                            metadata: Duration::from_nanos(501),
                            ..FindStages::default()
                        }
                    );
                }
            }

            let run = mode.run(&dir, None, 10);
            if len > max {
                assert_eq!(run.events, [metadata]);
                assert!(run.deliveries.is_empty());
                assert_eq!(
                    run.summary,
                    FindSummary {
                        files_skipped: 1,
                        ..FindSummary::default()
                    }
                );
                continue;
            }
            let mut expected = vec![metadata];
            match mode {
                Replace => expected.extend([Open, ReadSource]),
                _ if len == small => expected.extend([Open, ReadSource, Lookahead]),
                Ordinary | Staged => expected.extend([Open, Stream]),
            }
            expected.extend([mode.work(1), Collected(1), Callback]);
            assert_eq!(run.events, expected);
            assert_eq!(run.deliveries, [mode.first(&dir, &source)]);
            assert_eq!(
                run.summary,
                FindSummary {
                    files_searched: 1,
                    total_results: 1,
                    ..FindSummary::default()
                }
            );
            if mode == Staged {
                assert_eq!(run.stages.bytes_read, len);
                assert_eq!(run.stages.open.count, 1);
                assert_eq!(run.stages.streams, usize::from(len > small));
            }
        }
    }
}

const FIRST: &str = "é é\n";

fn assert_first_only(run: &Run, dir: &TempDir, mode: Mode, truncated: bool) {
    assert_eq!(run.deliveries, [mode.first(dir, FIRST)]);
    assert_eq!(
        run.summary,
        FindSummary {
            files_searched: 1,
            files_skipped: 0,
            total_results: 2,
            truncated,
            cancelled: true,
        }
    );
}

#[test]
fn find_cancel_dense_line() {
    let dir = TempDir::new("cancel-dense");
    dir.file("a.ts", FIRST);
    dir.file("b.ts", &"é".repeat(10_000));
    for mode in MODES {
        let stop = mode.work(3);
        let run = mode.run(&dir, Some(stop), 20_000);
        assert_first_only(&run, &dir, mode, false);
        assert!(run.events.ends_with(&[mode.work(1), mode.work(2), stop]));
    }
}

#[test]
fn find_cancel_before_publish() {
    let dir = TempDir::new("cancel-before-publish");
    dir.file("a.ts", FIRST);
    dir.file("b.ts", "é");
    for mode in MODES {
        let run = mode.run(&dir, Some(Collected(1)), 10);
        assert!(run.events.ends_with(&[mode.work(1), Collected(1)]));
        assert_first_only(&run, &dir, mode, false);
    }
}

#[test]
fn find_cancel_last() {
    let dir = TempDir::new("cancel-last");
    dir.file("a.ts", FIRST);
    for mode in MODES {
        for cap in [2, 3] {
            let run = mode.run(&dir, Some(Callback), cap);
            assert!(run.events.ends_with(&[Collected(2), Callback]));
            assert_first_only(&run, &dir, mode, cap == 2);
        }
    }
}

// Observe the real handle, including reads made inside read_to_string.
pub(super) fn opened(file: impl Read) -> impl Read {
    let short = TRACE.with_borrow(|trace| {
        trace.as_ref().is_some_and(|trace| {
            trace.stop == Some(ReadDone(3)) && trace.events.contains(&Metadata(MAX_FILE_BYTES))
        })
    });
    observe(Opened);
    let steps = TRACE.with_borrow_mut(|trace| {
        let trace = trace.as_mut()?;
        if trace.scripts.is_empty() {
            return None;
        }
        let steps = std::mem::take(&mut trace.scripts[trace.opened]);
        trace.opened += 1;
        Some(steps.into_iter())
    });
    Controlled { file, short, steps }
}

#[derive(Clone, Copy)]
enum Step {
    Interrupt,
    Read,
}

struct Controlled<R> {
    steps: Option<std::vec::IntoIter<Step>>,
    file: R,
    short: bool,
}

impl<R: Read> Read for Controlled<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(steps) = &mut self.steps {
            observe(Attempt(buf.len(), CLOCK_READS.get()));
            if let Some(Step::Interrupt) = steps.next() {
                observe(Interrupted);
                return Err(io::ErrorKind::Interrupted.into());
            }
        }
        let n = if std::mem::take(&mut self.short) {
            assert!(buf.len() > 3);
            self.file.read(&mut buf[..3])?
        } else {
            self.file.read(buf)?
        };
        observe(ReadDone(n));
        Ok(n)
    }
}

fn assert_stopped(run: &Run) {
    assert!(run.deliveries.is_empty());
    assert_eq!(
        run.summary,
        FindSummary {
            cancelled: true,
            ..FindSummary::default()
        }
    );
}

fn single_cost(ticks: u64) -> IoCost {
    let duration = Duration::from_nanos(501 * ticks);
    IoCost {
        count: 1,
        total: duration,
        max: duration,
        first_max_visit: 1,
    }
}

fn opened_stages() -> FindStages {
    FindStages {
        visited: 1,
        metadata: Duration::from_nanos(501),
        open_read: single_cost(3).total,
        open: single_cost(3),
        ..FindStages::default()
    }
}

#[test]
fn find_cancel_after_open() {
    let dir = TempDir::new("cancel-after-open");
    let small = SMALL_FILE_BYTES as u64;
    for len in [small, small + 1, MAX_FILE_BYTES] {
        dir.file("a.ts", &format!("é\n{}", "x".repeat(len as usize - 3)));
        for mode in MODES {
            let run = mode.run(&dir, Some(Opened), 10);
            assert_eq!(run.events, [Metadata(len), Open, Opened]);
            assert_stopped(&run);
            if mode == Staged {
                assert_eq!(run.stages, opened_stages());
            }
        }
    }
}

#[test]
fn find_cancel_after_read() {
    let dir = TempDir::new("cancel-after-read");
    dir.file("a.ts", FIRST);
    let len = FIRST.len();
    for mode in [Ordinary, Staged] {
        for stop in [ReadDone(len), ReadDone(0)] {
            let run = mode.run(&dir, Some(stop), 10);
            let metadata = Metadata(len as u64);
            let mut events = vec![metadata, Open, Opened, ReadSource, ReadDone(len)];
            let mut stages = opened_stages();
            stages.bytes_read = len as u64;
            stages.initial_read = single_cost(5);
            stages.open_read += stages.initial_read.total;
            if stop == ReadDone(0) {
                events.extend([Lookahead, ReadDone(0)]);
                stages.eof_check = single_cost(7);
                stages.open_read += stages.eof_check.total;
            }
            assert_eq!(run.events, events);
            assert_stopped(&run);
            if mode == Staged {
                assert_eq!(run.stages, stages);
            }
        }
    }
}

#[test]
fn replace_cancel_chunks() {
    let dir = TempDir::new("cancel-chunks");
    dir.file("a.ts", FIRST);
    let tail = "x".repeat(MAX_FILE_BYTES as usize - 3);
    dir.file("b.ts", &format!("é\r{tail}"));
    let run = Replace.run(&dir, Some(ReadDone(3)), 10);
    assert_first_only(&run, &dir, Replace, false);
    let second = run.events.iter().position(|&e| e == Callback).unwrap() + 1;
    assert!(run.events[..second].contains(&Fingerprint));
    let metadata = Metadata(MAX_FILE_BYTES);
    assert_eq!(
        run.events[second..],
        [metadata, Open, Opened, ReadSource, ReadDone(3)]
    );
}

#[test]
fn replace_cancel_at_eof() {
    let dir = TempDir::new("replace-cancel-at-eof");
    let source = "é\rx";
    dir.file("a.ts", source);
    let run = Replace.run(&dir, Some(ReadDone(0)), 10);
    let metadata = Metadata(source.len() as u64);
    let data = ReadDone(source.len());
    assert_eq!(
        run.events,
        [metadata, Open, Opened, ReadSource, data, ReadDone(0)]
    );
    assert_stopped(&run);
}

#[test]
fn find_interrupted_reads() {
    use Step::{Interrupt, Read};

    let dir = TempDir::new("interrupted-reads");
    dir.file("a.ts", "needle\n");
    for mode in [Ordinary, Staged] {
        for steps in [
            vec![Interrupt, Interrupt],
            vec![Read, Interrupt, Interrupt],
            vec![Interrupt, Interrupt, Read, Interrupt, Interrupt],
        ] {
            let run = mode.scripted(&dir, None, FindOptions::new("needle"), vec![steps]);
            assert_eq!(run.summary.total_results, 1, "{:?}", run.events);
            assert_eq!(run.summary.files_skipped, 0);
        }
    }
}
