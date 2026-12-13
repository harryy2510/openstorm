//! Go to File on a 50,000-file list: 100 queries, time to the first batch of
//! results against the 30 ms budget. Run with `cargo bench -p storm-search
//! --bench files`. Prints one JSON line for the perf harness.

use std::path::PathBuf;
use std::time::Instant;

use storm_search::{Cancel, FileIndex, search};

const FILES: usize = 50_000;
const QUERIES: usize = 100;
const LIMIT: usize = 50;
const BUDGET_MS: f64 = 30.0;

fn main() {
    let paths = (0..FILES).map(|n| {
        PathBuf::from(format!(
            "packages/pkg{}/src/feature{}/Component{n}.tsx",
            n % 40,
            n % 250
        ))
    });
    let index = FileIndex::from_relative_paths(paths);
    assert_eq!(index.len(), FILES);
    let snapshot = index.snapshot();

    let words = [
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
    let mut first_ms = Vec::with_capacity(QUERIES);
    let mut full_ms = Vec::with_capacity(QUERIES);
    for n in 0..QUERIES {
        let query = words[n % words.len()];
        let start = Instant::now();
        let mut first = None;
        let last = search(&snapshot, query, LIMIT, &Cancel::new(), |batch| {
            if !batch.matches.is_empty() || batch.is_done() {
                first.get_or_insert_with(|| start.elapsed().as_secs_f64() * 1000.0);
            }
        })
        .expect("not cancelled");
        full_ms.push(start.elapsed().as_secs_f64() * 1000.0);
        first_ms.push(first.expect("at least one batch"));
        assert_eq!(last.scanned, FILES);
    }

    first_ms.sort_by(f64::total_cmp);
    full_ms.sort_by(f64::total_cmp);
    let p99 = first_ms[QUERIES * 99 / 100 - 1];
    println!(
        "{{\"bench\":\"go_to_file\",\"files\":{FILES},\"queries\":{QUERIES},\"first_median_ms\":{:.2},\"first_p99_ms\":{:.2},\"full_median_ms\":{:.2},\"budget_ms\":{BUDGET_MS},\"within_budget\":{}}}",
        first_ms[QUERIES / 2],
        p99,
        full_ms[QUERIES / 2],
        p99 < BUDGET_MS
    );
}
