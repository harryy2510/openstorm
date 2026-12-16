//! Measure both public paths in one release integration binary. The library's
//! unit tests use a synthetic clock, so this must stay outside src/find.rs.

use std::env;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use storm_search::{
    Cancel, FileHits, FindOptions, FindSummary, Hit, Snapshot, find_in_files,
    find_in_files_with_stages, scan,
};

use Mode::{Plain, Stages};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Plain,
    Stages,
}

const ORDERS: [[Mode; 2]; 4] = [
    [Plain, Stages],
    [Stages, Plain],
    [Plain, Plain],
    [Stages, Stages],
];
const PAIRS: usize = 3 * ORDERS.len();

#[derive(Clone, Debug)]
struct Sample {
    pair: usize,
    slot: usize,
    mode: Mode,
    first_ns: u128,
    file: FileHits,
    summary: FindSummary,
    // Visits, bytes and streams. A plain call has no stage counters.
    counts: Option<(usize, u64, usize)>,
}

fn record_first_callback(
    log: &mut impl Write,
    first: &mut Option<(u128, FileHits)>,
    ns: u128,
    file: FileHits,
) {
    assert!(first.is_none(), "duplicate NeedleToken callback");
    writeln!(log, "first_ns={ns}").unwrap();
    *first = Some((ns, file));
}

fn measure(
    root: &Path,
    files: &Snapshot,
    pair: usize,
    slot: usize,
    mode: Mode,
    log: &mut File,
) -> Sample {
    let start = Instant::now();
    let cancel = Cancel::new();
    let options = FindOptions::new("NeedleToken");
    let mut first = None;
    let found = |file| {
        let elapsed = start.elapsed();
        cancel.cancel();
        record_first_callback(log, &mut first, elapsed.as_nanos(), file);
    };
    let (summary, counts) = match mode {
        Plain => {
            let summary = find_in_files(root, files, &options, &cancel, found).unwrap();
            (summary, None)
        }
        Stages => {
            let (summary, stages) =
                find_in_files_with_stages(root, files, &options, &cancel, found).unwrap();
            let counts = (stages.visited, stages.bytes_read, stages.streams);
            (summary, Some(counts))
        }
    };
    let (first_ns, file) = first.expect("no NeedleToken callback");
    Sample {
        pair,
        slot,
        mode,
        first_ns,
        file,
        summary,
        counts,
    }
}

fn expected_summary() -> FindSummary {
    FindSummary {
        files_searched: 2_501,
        files_skipped: 0,
        total_results: 1,
        truncated: false,
        cancelled: true,
    }
}

fn complete(samples: &[Sample], expected: &FileHits) -> bool {
    samples.len() == PAIRS * 2
        && samples.iter().enumerate().all(|(index, sample)| {
            let pair = index / 2;
            let slot = index % 2;
            let mode = ORDERS[pair % ORDERS.len()][slot];
            sample.pair == pair
                && sample.slot == slot
                && sample.mode == mode
                && sample.file == *expected
                && sample.summary == expected_summary()
                && sample.counts == (mode == Stages).then_some((2_501, 114_494, 0))
        })
}

// Read back the artifact before certifying it. Derive the schedule independently
// of the written labels and compare each time with its measured callback.
fn evidence_matches(text: &str, header: &str, samples: &[Sample]) -> bool {
    let mut lines = text.lines();
    if lines.next() != Some(header) || samples.len() != PAIRS * 2 {
        return false;
    }
    for (index, sample) in samples.iter().enumerate() {
        let pair = index / 2;
        let slot = index % 2;
        let order = ORDERS[pair % ORDERS.len()];
        let mode = order[slot];
        let label = format!("pair={pair} order={order:?} slot={slot} mode={mode:?}");
        let time = format!("first_ns={}", sample.first_ns);
        let details = format!("{sample:?}");
        for field in [label, time, details] {
            if lines.next() != Some(field.as_str()) {
                return false;
            }
        }
    }
    lines.next().is_none()
}

#[test]
#[ignore = "macOS Actions supplies the existing 50,000-file fixture after timed sessions"]
fn find_probe_pair() {
    let workspace = PathBuf::from(env::var_os("GITHUB_WORKSPACE").unwrap());
    let root = workspace.join("target/search-fixture/search-fixture-v1");
    let path = workspace.join("find-probe.txt");
    let mut log = File::create(&path).unwrap();
    let revision = env::var("GITHUB_SHA").unwrap();
    let run = env::var("GITHUB_RUN_ID").unwrap();
    let attempt = env::var("GITHUB_RUN_ATTEMPT").unwrap();
    writeln!(log, "revision={revision} run={run} attempt={attempt}").unwrap();
    let files = scan(&root, &Cancel::new()).unwrap().snapshot();
    assert_eq!(files.len(), 50_000);

    let mut samples = Vec::with_capacity(PAIRS * 2);
    for pair in 0..PAIRS {
        let order = ORDERS[pair % ORDERS.len()];
        for (slot, mode) in order.into_iter().enumerate() {
            writeln!(log, "pair={pair} order={order:?} slot={slot} mode={mode:?}").unwrap();
            let sample = measure(&root, &files, pair, slot, mode, &mut log);
            writeln!(log, "{sample:?}").unwrap();
            samples.push(sample);
        }
    }

    let expected = &samples[0].file;
    assert_eq!(expected.path, root.join(files[2_500].relative_path()));
    assert_eq!(expected.hits.len(), 1);
    let hit = &expected.hits[0];
    assert_eq!(&hit.preview[hit.highlight.clone()], "NeedleToken");
    assert!(complete(&samples, expected));
    let text = std::fs::read_to_string(path).unwrap();
    let header = format!("revision={revision} run={run} attempt={attempt}");
    assert!(evidence_matches(&text, &header, &samples));
    writeln!(log, "complete").unwrap();
}

fn example_samples() -> (FileHits, Vec<Sample>) {
    let expected = FileHits {
        path: "first.tsx".into(),
        hits: vec![Hit {
            line: 1,
            column: 1,
            preview: "NeedleToken".into(),
            highlight: 0..11,
        }],
    };
    let mut samples = Vec::new();
    for pair in 0..12 {
        let modes = match pair % 4 {
            0 => [Plain, Stages],
            1 => [Stages, Plain],
            2 => [Plain, Plain],
            _ => [Stages, Stages],
        };
        for (slot, mode) in modes.into_iter().enumerate() {
            samples.push(Sample {
                pair,
                slot,
                mode,
                first_ns: samples.len() as u128 + 42,
                file: expected.clone(),
                summary: expected_summary(),
                counts: (mode == Stages).then_some((2_501, 114_494, 0)),
            });
        }
    }
    (expected, samples)
}

#[test]
fn find_probe_pair_order() {
    let (expected, samples) = example_samples();
    assert!(complete(&samples, &expected));
    assert!(!complete(&samples[..22], &expected));
    assert!(!complete(&samples[..23], &expected));
    let reject = |change: fn(&mut Sample)| {
        let mut bad = samples.clone();
        change(&mut bad[1]);
        assert!(!complete(&bad, &expected));
    };
    reject(|s| s.pair = 1);
    reject(|s| s.slot = 0);
    reject(|s| {
        s.mode = Plain;
        s.counts = None;
    });
    reject(|s| s.file.path = "other.tsx".into());
    reject(|s| s.file.hits[0].column += 1);
    reject(|s| s.summary.files_searched -= 1);
    reject(|s| s.summary.files_skipped += 1);
    reject(|s| s.summary.cancelled = false);
    reject(|s| s.counts = Some((2_501, 114_493, 0)));
    reject(|s| s.counts = Some((2_501, 114_494, 1)));
    reject(|s| s.counts = None);
}

#[test]
fn find_probe_written_evidence() {
    let (_, samples) = example_samples();
    let header = "revision=abc run=123 attempt=2";
    let mut log = Vec::new();
    writeln!(log, "{header}").unwrap();
    for sample in &samples {
        let (pair, slot, mode) = (sample.pair, sample.slot, sample.mode);
        let order = ORDERS[pair % ORDERS.len()];
        writeln!(log, "pair={pair} order={order:?} slot={slot} mode={mode:?}").unwrap();
        record_first_callback(&mut log, &mut None, sample.first_ns, sample.file.clone());
        writeln!(log, "{sample:?}").unwrap();
    }
    let text = String::from_utf8(log).unwrap();
    assert!(evidence_matches(&text, header, &samples));
    for field in [
        "revision=abc",
        "run=123",
        "attempt=2",
        "pair=",
        "order=",
        "slot=",
        "mode=",
    ] {
        let bad = text.replacen(field, "", 1);
        assert!(!evidence_matches(&bad, header, &samples));
    }
    for sample in &samples {
        let time = format!("first_ns={}\n", sample.first_ns);
        for replacement in ["", "first_ns=0\n"] {
            let bad = text.replace(&time, replacement);
            assert!(!evidence_matches(&bad, header, &samples));
        }
    }
}

#[test]
fn find_probe_duplicate_callback_keeps_first_time() {
    let (file, _) = example_samples();
    let mut log = Vec::new();
    let mut first = None;
    record_first_callback(&mut log, &mut first, 42, file.clone());
    let duplicate = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        record_first_callback(&mut log, &mut first, 99, file);
    }));
    assert!(duplicate.is_err());
    assert_eq!(log, b"first_ns=42\n");
    assert_eq!(first.unwrap().0, 42);
}
