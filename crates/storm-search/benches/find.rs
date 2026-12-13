//! Find in Files on a 50,000-file repo: time to the first file with hits
//! against the 300 ms budget. Run with `cargo bench -p storm-search --bench
//! find`. The fixture is written to the temp dir and removed afterwards.
//! Prints one JSON line for the perf harness.

use std::fs;
use std::time::Instant;

use storm_search::{Cancel, FindOptions, find_in_files, scan};

const FILES: usize = 50_000;
const RUNS: usize = 5;
const BUDGET_MS: f64 = 300.0;

fn main() {
    let root = std::env::temp_dir().join(format!("storm-search-bench-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    for n in 0..FILES {
        let dir = root.join(format!("packages/pkg{}/src/dir{}", n % 50, n % 400));
        if n < 400 {
            fs::create_dir_all(&dir).unwrap();
        }
        // About one file in 500 holds the search text, spread over the list.
        let body = if n % 500 == 250 {
            "export const value = computeNeedleToken(42);\n"
        } else {
            "export const value = compute(42); // filler line\n"
        };
        let text = body.repeat(20);
        fs::write(dir.join(format!("file{n}.ts")), text).unwrap();
    }

    let scan_start = Instant::now();
    let index = scan(&root, &Cancel::new()).unwrap();
    let scan_ms = scan_start.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(index.len(), FILES);
    let snapshot = index.snapshot();

    let mut first_ms = Vec::with_capacity(RUNS);
    let mut full_ms = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        let start = Instant::now();
        let mut first = None;
        let summary = find_in_files(
            &root,
            &snapshot,
            &FindOptions::new("NeedleToken"),
            &Cancel::new(),
            |_| {
                first.get_or_insert_with(|| start.elapsed().as_secs_f64() * 1000.0);
            },
        )
        .unwrap();
        full_ms.push(start.elapsed().as_secs_f64() * 1000.0);
        first_ms.push(first.expect("a file with hits"));
        assert_eq!(summary.files_searched, FILES);
    }
    let _ = fs::remove_dir_all(&root);

    first_ms.sort_by(f64::total_cmp);
    full_ms.sort_by(f64::total_cmp);
    let median = first_ms[RUNS / 2];
    println!(
        "{{\"bench\":\"find_in_files\",\"files\":{FILES},\"scan_ms\":{scan_ms:.1},\"first_median_ms\":{median:.1},\"full_median_ms\":{:.1},\"budget_ms\":{BUDGET_MS},\"within_budget\":{}}}",
        full_ms[RUNS / 2],
        median < BUDGET_MS
    );
}
