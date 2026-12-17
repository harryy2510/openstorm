// Compiled only inside the disposable B checkout.
#[path = "../../../storm-perf/src/search_fixture.rs"]
mod search_fixture;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use storm_search::{Cancel, FindOptions, find_in_files_with_stages, scan};

fn main() {
    let parent = PathBuf::from(std::env::args_os().nth(1).unwrap());
    assert!(!parent.exists());
    let root = search_fixture::prepare(&parent).unwrap();
    let files = scan(&root, &Cancel::new()).unwrap().snapshot();
    assert_eq!(files.len(), search_fixture::FILES);
    let archived = std::fs::read_to_string("evidence/paths.txt").unwrap();
    let paths = archived.lines().collect::<Vec<_>>();
    assert_eq!(paths.len(), 2501);
    for (entry, path) in files.iter().zip(&paths) {
        assert_eq!(entry.as_str(), *path);
    }

    let plan = std::fs::read_to_string("evidence/plan.txt").unwrap();
    for (slot, line) in plan.lines().enumerate() {
        let (shift, mode) = line.split_once(' ').unwrap();
        let k: usize = shift.parse().unwrap();
        assert!(k < 19 && matches!(mode, "0" | "1"));
        let mut order = files.clone();
        Arc::make_mut(&mut order)[..2432].rotate_left(k * 128);
        visit_clock::prepare(mode == "1");
        let cancel = Cancel::new();
        let mut hit = None;
        let start = Instant::now();
        let (summary, stages) = find_in_files_with_stages(
            &root, &order, &FindOptions::new("NeedleToken"), &cancel, |found| {
                let elapsed = start.elapsed();
                cancel.cancel();
                assert!(hit.replace((found.path, elapsed)).is_none());
            },
        ).unwrap();
        let (path, elapsed) = hit.unwrap();
        assert_eq!(path, root.join(paths[2500]));
        assert!(summary.cancelled && !summary.truncated);
        assert_eq!(summary.total_results, 1);
        assert_eq!(summary.files_skipped, 0);
        assert_eq!(summary.files_searched, 2501);
        assert_eq!(stages.visited, 2501);
        assert_eq!(stages.bytes_read, 114494);
        assert_eq!(stages.streams, 0);
        for io in [&stages.open, &stages.initial_read, &stages.eof_check] {
            assert_eq!(io.count, 2501);
        }
        let rows = visit_clock::take();
        assert_eq!(rows.len(), 2501);
        assert_eq!(rows.iter().map(|r| r[1] as u128).sum::<u128>(), stages.open.total.as_nanos());
        println!("slot {slot} {k} {mode} {} {} {} {} {} {} {} {} {} {}",
                 elapsed.as_nanos(), stages.open.total.as_nanos(),
                 stages.initial_read.total.as_nanos(), stages.eof_check.total.as_nanos(),
                 stages.bytes_read, stages.visited, stages.open.count, stages.initial_read.count,
                 stages.eof_check.count, paths[2500]);
        for (entry, row) in order.iter().zip(rows) {
            println!("{} {row:?}", entry.as_str());
        }
    }
}
