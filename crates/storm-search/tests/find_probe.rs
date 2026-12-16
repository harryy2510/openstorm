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

fn measure(root: &Path, files: &Snapshot, pair: usize, slot: usize, mode: Mode) -> Sample {
    let start = Instant::now();
    let cancel = Cancel::new();
    let options = FindOptions::new("NeedleToken");
    let mut first = None;
    let found = |file| {
        let elapsed = start.elapsed();
        cancel.cancel();
        assert!(first.replace((elapsed.as_nanos(), file)).is_none());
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

#[test]
#[ignore = "macOS Actions supplies the existing 50,000-file fixture after timed sessions"]
fn find_probe_pair() {
    let workspace = PathBuf::from(env::var_os("GITHUB_WORKSPACE").unwrap());
    let root = workspace.join("target/search-fixture/search-fixture-v1");
    let mut log = File::create(workspace.join("find-probe.txt")).unwrap();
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
            let sample = measure(&root, &files, pair, slot, mode);
            writeln!(log, "first_ns={} {sample:?}", sample.first_ns).unwrap();
            samples.push(sample);
        }
    }

    let expected = &samples[0].file;
    assert_eq!(expected.path, root.join(files[2_500].relative_path()));
    assert_eq!(expected.hits.len(), 1);
    let hit = &expected.hits[0];
    assert_eq!(&hit.preview[hit.highlight.clone()], "NeedleToken");
    assert!(complete(&samples, expected));
    writeln!(log, "complete").unwrap();
}

#[test]
fn find_probe_pair_order() {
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
                first_ns: 42,
                file: expected.clone(),
                summary: expected_summary(),
                counts: (mode == Stages).then_some((2_501, 114_494, 0)),
            });
        }
    }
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
