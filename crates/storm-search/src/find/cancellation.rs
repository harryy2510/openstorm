use std::cell::RefCell;

use super::*;
use crate::index::scan;
use crate::testutil::TempDir;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Event {
    Metadata(u64),
    Open,
    ReadSource,
    Lookahead,
    Stream,
    // grep-searcher owns both the open and the reads on this path.
    SearchPath,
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
}

thread_local! {
    static TRACE: RefCell<Option<Trace>> = const { RefCell::new(None) };
}

pub(super) fn observe(event: Event) {
    TRACE.with_borrow_mut(|trace| {
        if let Some(trace) = trace {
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
        let root = dir.path();
        let cancel = Cancel::new();
        let files = scan(root, &cancel).unwrap().snapshot();
        let mut options = FindOptions::new("(é)");
        options.regex = true;
        options.max_results = cap;
        CLOCK_READS.set(0);
        TRACE.set(Some(Trace {
            cancel: cancel.clone(),
            stop,
            events: Vec::new(),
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
                Ordinary => expected.push(SearchPath),
                Staged => expected.extend([Open, Stream]),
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
