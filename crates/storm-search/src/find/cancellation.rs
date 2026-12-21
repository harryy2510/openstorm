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
    Interrupted(usize),
    Failed,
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
            // In a scripted walk, stop only on the last planned handle.
            if trace.stop == Some(event) && trace.opened == trace.scripts.len() {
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
    Controlled {
        file,
        short,
        steps,
        interruptions: 0,
        growth: None,
    }
}

#[derive(Clone, Copy)]
enum Step {
    Interrupt,
    Read,
    Short(usize),
    Grow(&'static [u8]),
    Fail,
}

struct Controlled<R> {
    steps: Option<std::vec::IntoIter<Step>>,
    file: R,
    short: bool,
    interruptions: usize,
    growth: Option<&'static [u8]>,
}

impl<R: Read> Read for Controlled<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut size = buf.len();
        if let Some(steps) = &mut self.steps {
            observe(Attempt(size, CLOCK_READS.get()));
            match steps.next().unwrap_or(Step::Read) {
                Step::Interrupt => {
                    self.interruptions += 1;
                    observe(Interrupted(self.interruptions));
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Step::Fail => {
                    observe(Failed);
                    return Err(io::Error::other("permanent read failure"));
                }
                Step::Read => {}
                Step::Short(limit) => size = size.min(limit),
                Step::Grow(tail) => self.growth = Some(tail),
            }
        }
        let n = if std::mem::take(&mut self.short) {
            assert!(buf.len() > 3);
            self.file.read(&mut buf[..3])?
        } else if let Some(tail) = &mut self.growth {
            tail.read(&mut buf[..size])?
        } else {
            self.file.read(&mut buf[..size])?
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

use Step::{Fail, Grow, Interrupt, Read as Pass, Short};

fn needle(line: u64) -> Hit {
    Hit {
        line,
        column: 1,
        preview: "needle".into(),
        highlight: 0..6,
    }
}

fn delivered(dir: &TempDir, name: &str, hits: Vec<Hit>) -> Delivery {
    Delivery::Hits(FileHits {
        path: dir.path().join(name),
        hits,
    })
}

fn check_find(run: &Run, deliveries: &[Delivery], skipped: usize, cancelled: bool) {
    assert_eq!(run.deliveries, deliveries, "{:?}", run.events);
    assert_eq!(
        run.summary,
        FindSummary {
            files_searched: deliveries.len(),
            files_skipped: skipped,
            total_results: deliveries.len(),
            cancelled,
            truncated: false,
        }
    );
}

// Reconstruct the expected costs from the actual calls below Probe. Each
// new operation uses two clock reads. Stream reads share one outer timer.
fn check_costs(mode: Mode, run: &Run) {
    let mut expected = FindStages::default();
    let mut clock = 0;
    let mut phase = ReadSource;
    let mut request = 0;
    for &event in &run.events {
        let start = clock + 1;
        let elapsed = Duration::from_nanos(501 * start);
        let mut record = |cost: &mut IoCost| {
            cost.count += 1;
            cost.total += elapsed;
            // Each successive interval is strictly longer.
            cost.max = elapsed;
            cost.first_max_visit = expected.visited;
            expected.open_read += elapsed;
        };
        match event {
            Metadata(len) => {
                request = len as usize + 1;
                expected.visited += 1;
                expected.metadata += elapsed;
            }
            Open => record(&mut expected.open),
            ReadSource | Lookahead => {
                phase = event;
                if event == Lookahead {
                    request = 1;
                }
                continue;
            }
            Attempt(size, tick) => {
                let active = if phase == Stream { clock - 1 } else { start };
                assert_eq!(tick, if mode == Staged { active } else { 0 });
                if phase == Stream {
                    continue;
                }
                assert_eq!(size, request);
                if phase == ReadSource {
                    record(&mut expected.initial_read);
                } else {
                    record(&mut expected.eof_check);
                }
            }
            ReadDone(n) => {
                expected.bytes_read += n as u64;
                continue;
            }
            Stream => {
                phase = Stream;
                expected.streams += 1;
                expected.mixed_stream += elapsed;
            }
            Slice => expected.slice_match += elapsed,
            _ => continue,
        }
        clock += 2;
    }
    if mode == Staged {
        assert_eq!(CLOCK_READS.get(), clock);
        assert_eq!(run.stages, expected);
    } else {
        assert_eq!(CLOCK_READS.get(), 0);
    }
}

fn read_steps(initial: bool, eof: bool, last: Step) -> Vec<Step> {
    let mut steps = Vec::new();
    if initial {
        steps.extend([Interrupt, Interrupt]);
    }
    steps.push(Pass);
    if eof {
        steps.extend([Interrupt, Interrupt]);
    }
    steps.push(last);
    steps
}

#[test]
fn find_interrupted_reads() {
    let dir = TempDir::new("interrupted-reads");
    let boundary = format!("{}\nnee", "x".repeat(SMALL_FILE_BYTES - 4));
    let grow = Grow(b"dle\n");
    let edge = boundary.as_str();
    let cases = [("needle\n", Pass, 1), ("nee", grow, 1), (edge, grow, 2)];
    for (prefix, last, line) in cases {
        let names = ["a.ts", "b.ts"];
        for name in names {
            dir.file(name, prefix);
        }
        for mode in [Ordinary, Staged] {
            let sites = [(false, false), (true, false), (false, true), (true, true)];
            for (initial, eof) in sites {
                for stop in [false, true] {
                    let count = if stop { 1 } else { 2 };
                    let steps = read_steps(initial, eof, last);
                    let run = mode.scripted(
                        &dir,
                        stop.then_some(Callback),
                        FindOptions::new("needle"),
                        vec![steps; count],
                    );
                    let hits = names.map(|name| delivered(&dir, name, vec![needle(line)]));
                    check_find(&run, &hits[..count], 0, stop);
                    check_costs(mode, &run);
                    let mut files = run.events.split_inclusive(|&event| event == Callback);
                    for _ in 0..count {
                        let events = files.next().unwrap();
                        let len = prefix.len();
                        let opened = [Metadata(len as u64), Open, Opened, ReadSource];
                        assert!(events.starts_with(&opened));
                        let growing = prefix != "needle\n";
                        let end = if growing { Stream } else { Slice };
                        let reads = events.iter().take_while(|&&e| e != end);
                        let mut actual = Vec::new();
                        for &event in reads {
                            if let Attempt(size, _) = event {
                                actual.push(size);
                            }
                        }
                        let mut requests = vec![len + 1; if initial { 3 } else { 1 }];
                        requests.extend(vec![1; if eof { 3 } else { 1 }]);
                        assert_eq!(actual, requests);
                        let extra = ReadDone(usize::from(growing));
                        assert!(events.windows(2).any(|pair| pair == [extra, end]));
                        let bytes = events.iter().fold(0usize, |sum, e| match e {
                            ReadDone(n) => sum + n,
                            _ => sum,
                        });
                        assert_eq!(bytes, len + if growing { 4 } else { 0 });
                    }
                    assert!(files.next().is_none());
                }
            }
        }
    }
}

fn attempts(run: &Run) -> Vec<(usize, Event)> {
    run.events
        .windows(2)
        .filter_map(|pair| match *pair {
            [Attempt(size, _), result] => Some((size, result)),
            _ => None,
        })
        .collect()
}

fn check_prefix(
    mode: Mode,
    run: &Run,
    expected: &[Delivery],
    reads: &[(usize, Event)],
    bytes: usize,
    split: usize,
) {
    check_costs(mode, run);
    assert_eq!(run.deliveries, expected, "{:?}", run.events);
    assert_eq!(run.summary.total_results, 3);
    let actual = attempts(run);
    assert_eq!(actual[0], (bytes + 1, Interrupted(1)));
    assert_eq!(actual[1], (bytes + 1, Interrupted(2)));
    assert_eq!(actual[2], (bytes + 1, ReadDone(split)));
    let (stream, eof) = actual[3..].split_at(reads.len());
    assert_eq!(stream, reads);
    assert!(eof.iter().all(|&(_, result)| result == ReadDone(0)));
    let total: usize = actual
        .iter()
        .map(|&(_, event)| match event {
            ReadDone(n) => n,
            _ => 0,
        })
        .sum();
    assert_eq!(total, bytes);
    if mode == Staged {
        assert_eq!(run.stages.bytes_read, bytes as u64);
    }
}

#[test]
fn find_interrupted_prefix() {
    let dir = TempDir::new("interrupted-prefix");
    let source = "\u{feff}éneedle\r\nneedle\rneedle";
    let accented = Hit {
        line: 1,
        column: 2,
        preview: "éneedle".into(),
        highlight: 2..8,
    };
    for mode in [Ordinary, Staged] {
        for split in [1, 2] {
            dir.file("a.ts", source);
            let mut start = vec![Interrupt, Interrupt, Short(split)];
            start.extend([Interrupt, Short(3 - split)]);
            let mut steps = start.clone();
            // The decoder asks for three bytes even with sniffing off.
            // Keep the failing script: the fourth error is a regular read.
            steps.extend([Short(9), Interrupt, Pass]);
            let options = FindOptions::new("needle");
            let run = mode.scripted(&dir, None, options, vec![steps]);
            let hits = vec![accented.clone(), needle(2), needle(3)];
            let expected = [delivered(&dir, "a.ts", hits)];
            let common = |tail| {
                vec![
                    (tail, Interrupted(3)),
                    (tail, ReadDone(3 - split)),
                    (3, ReadDone(3)),
                ]
            };
            let mut reads = common(SMALL_FILE_BYTES + 1 - split);
            let free = 64 * 1024 - 3;
            reads.extend([(free, Interrupted(4)), (free, ReadDone(20))]);
            check_prefix(mode, &run, &expected, &reads, source.len(), split);

            // After "én", six bytes end at CR. Interrupt the LF lookahead
            // and then the next read while that LF is pending.
            let mut steps = start;
            steps.extend([Pass, Short(6), Interrupt, Pass, Interrupt, Short(9)]);
            let mut options = FindOptions::new("needle");
            options.max_file_bytes = source.len() as u64;
            let run = mode.scripted(&dir, None, options, vec![steps]);
            let mut reads = common(source.len() - split);
            reads.extend([
                (20, ReadDone(6)),
                (1, Interrupted(4)),
                (1, ReadDone(1)),
                (13, Interrupted(5)),
                (13, ReadDone(9)),
                (4, ReadDone(4)),
            ]);
            check_prefix(mode, &run, &expected, &reads, source.len(), split);
        }

        // Stale length one. The EOF byte is still part of the BOM. The
        // raw limit must include both it and the byte completed in stream.
        dir.bytes("a.ts", &source.as_bytes()[..1]);
        for trim in [0, 1] {
            let mut options = FindOptions::new("needle");
            options.max_file_bytes = (source.len() - trim) as u64;
            let steps = read_steps(true, true, Grow(&source.as_bytes()[1..]));
            let run = mode.scripted(&dir, None, options, vec![steps]);
            check_costs(mode, &run);
            let mut hits = vec![accented.clone(), needle(2), needle(3)];
            hits.truncate(3 - trim);
            let remaining = source.len() - trim - 2;
            assert_eq!(
                attempts(&run),
                [
                    (2, Interrupted(1)),
                    (2, Interrupted(2)),
                    (2, ReadDone(1)),
                    (1, Interrupted(3)),
                    (1, Interrupted(4)),
                    (1, ReadDone(1)),
                    (remaining, ReadDone(remaining)),
                ]
            );
            assert_eq!(run.deliveries, [delivered(&dir, "a.ts", hits)]);
            assert_eq!(run.summary.total_results, 3 - trim);
            if mode == Staged {
                assert_eq!(run.stages.bytes_read, (source.len() - trim) as u64);
            }
        }
    }
}

#[test]
fn find_interrupted_stream_stop() {
    let dir = TempDir::new("interrupted-stream-stop");
    dir.file("a.ts", "needle\n");
    dir.file("b.ts", "xyzneedle\r\nneedle");
    dir.file("c.ts", "needle\n");
    for mode in [Ordinary, Staged] {
        for (before, size) in [
            (vec![Short(3)], 7),
            (vec![Short(3), Short(7)], 1),
            (vec![Short(3), Short(7), Pass], 6),
        ] {
            for result in [Interrupted(2), ReadDone(size), Failed] {
                let mut steps = before.clone();
                steps.extend([Interrupt, Interrupt]);
                if result != Interrupted(2) {
                    steps.push(if result == Failed { Fail } else { Short(size) });
                }
                let failed = result == Failed;
                let mut scripts = vec![vec![], steps];
                let mut hits = vec![delivered(&dir, "a.ts", vec![needle(1)])];
                if failed {
                    scripts.push(vec![]);
                    hits.push(delivered(&dir, "c.ts", vec![needle(1)]));
                }
                let stop = (!failed).then_some(result);
                let run = mode.scripted(&dir, stop, FindOptions::new("needle"), scripts);
                check_find(&run, &hits, usize::from(failed), !failed);
                check_costs(mode, &run);
                let reads = attempts(&run);
                let first = reads.iter().position(|r| r.1 == Interrupted(1)).unwrap();
                let request = reads[first].0;
                assert_eq!(reads[first + 1], (request, Interrupted(2)));
                if result != Interrupted(2) {
                    assert_eq!(reads[first + 2], (request, result));
                }
                let end = run.events.iter().rposition(|&e| e == result).unwrap();
                if failed {
                    assert_eq!(run.events[end + 1], Metadata(7));
                } else {
                    assert_eq!(end + 1, run.events.len());
                }
            }
        }
    }
}

fn stopped_read(dir: &TempDir, mode: Mode, eof: bool, result: Event) {
    for name in ["a.ts", "b.ts", "c.ts"] {
        dir.file(name, "needle\n");
    }
    let mut steps = Vec::new();
    let mut events = vec![Metadata(7), Open, Opened, ReadSource];
    let mut tick = 15;
    let mut request = |size| {
        let start = tick;
        tick += 2;
        Attempt(size, if mode == Staged { start } else { 0 })
    };
    if eof {
        steps.push(Pass);
        events.extend([request(8), ReadDone(7), Lookahead]);
    }
    let size = if eof { 1 } else { 8 };
    for index in 1..=2 {
        steps.push(Interrupt);
        events.extend([request(size), Interrupted(index)]);
    }
    if result != Interrupted(2) {
        steps.push(match result {
            Failed => Fail,
            ReadDone(1) => Grow(b"x"),
            _ => Pass,
        });
        events.extend([request(size), result]);
    }
    let failed = result == Failed;
    let mut scripts = vec![vec![], steps];
    let mut hits = vec![delivered(dir, "a.ts", vec![needle(1)])];
    if failed {
        scripts.push(vec![]);
        hits.push(delivered(dir, "c.ts", vec![needle(1)]));
    }
    let stop = (!failed).then_some(result);
    let run = mode.scripted(dir, stop, FindOptions::new("needle"), scripts);
    check_find(&run, &hits, usize::from(failed), !failed);
    check_costs(mode, &run);
    let second = run.events.iter().position(|&e| e == Callback).unwrap() + 1;
    let tail = &run.events[second..];
    if failed {
        assert!(tail.starts_with(&events));
        assert_eq!(tail[events.len()], Metadata(7));
    } else {
        assert_eq!(tail, events);
    }
}

#[test]
fn find_interrupted_stop() {
    let dir = TempDir::new("interrupted-stop");
    for mode in [Ordinary, Staged] {
        for eof in [false, true] {
            stopped_read(&dir, mode, eof, Interrupted(2));
            stopped_read(&dir, mode, eof, Failed);
        }
    }
}

#[test]
fn find_retry_return_cancel() {
    let dir = TempDir::new("retry-return");
    for mode in [Ordinary, Staged] {
        stopped_read(&dir, mode, false, ReadDone(7));
        stopped_read(&dir, mode, true, ReadDone(0));
        stopped_read(&dir, mode, true, ReadDone(1));
    }
}

#[test]
fn find_interrupted_costs() {
    let dir = TempDir::new("interrupted-costs");
    for mode in [Ordinary, Staged] {
        dir.file("a.ts", "nee");
        let steps = read_steps(true, true, Grow(b"dle\n"));
        let options = FindOptions::new("needle");
        let run = mode.scripted(&dir, Some(Callback), options, vec![steps]);
        let hit = delivered(&dir, "a.ts", vec![needle(1)]);
        check_find(&run, &[hit], 0, true);
        check_costs(mode, &run);
        if mode == Staged {
            let ticks = |n: u64| Duration::from_nanos(501 * n);
            // Metadata 1, open 3, initial 5+7+9, EOF 11+13+15, stream 17.
            assert_eq!(run.stages.initial_read.total, ticks(21));
            assert_eq!(run.stages.eof_check.total, ticks(39));
            assert_eq!(run.stages.open_read, ticks(63));
            assert_eq!(run.stages.mixed_stream, ticks(17));
            assert_eq!(run.stages.bytes_read, 7);
        }
        for eof in [false, true] {
            for event in [Interrupted(2), Failed, ReadDone(if eof { 0 } else { 7 })] {
                stopped_read(&dir, mode, eof, event);
            }
        }
        stopped_read(&dir, mode, true, ReadDone(1));
    }
}
