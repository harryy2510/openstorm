// Actions-only first-result experiment. Both arms share the same matcher and counters.
use super::*;
use std::sync::{Mutex, mpsc};
use std::thread;

const LANES: usize = 4;

// Lane k owns k, k+4, ... . A rendezvous holds at most one speculative
// prefix per lane, plus the consumer's file. Drop all receivers BEFORE the
// implicit joins, including on early return and panic.
fn ordered<T: Send>(
    count: usize,
    parallel: bool,
    cancel: &Cancel,
    read: impl Fn(usize) -> T + Sync,
    mut consume: impl FnMut(usize, T) -> bool,
) {
    if cancel.is_cancelled() {
        return;
    }
    if !parallel {
        for i in 0..count {
            if cancel.is_cancelled() || !consume(i, read(i)) {
                break;
            }
        }
        return;
    }
    thread::scope(|scope| {
        let read = &read;
        let mut lanes = Vec::new();
        for lane in 0..LANES {
            let (send, receive) = mpsc::sync_channel(0);
            lanes.push(receive);
            scope.spawn(move || {
                for i in (lane..count).step_by(LANES) {
                    if cancel.is_cancelled() || send.send(read(i)).is_err() {
                        break;
                    }
                }
            });
        }
        for i in 0..count {
            if cancel.is_cancelled() {
                break;
            }
            let Ok(item) = lanes[i % LANES].recv() else {
                assert!(cancel.is_cancelled(), "reader stopped unexpectedly");
                break;
            };
            if !consume(i, item) {
                break;
            }
        }
        drop(lanes);
    });
}

#[derive(Default, Debug, Clone, Copy)]
pub struct Work {
    pub metadata: usize,
    pub opens: usize,
    pub reads: usize,
    pub completed: usize,
    pub bytes: u64,
    pub read_ns: u128,
}

struct Prefix {
    file: fs::File,
    len: u64,
    bytes: Vec<u8>,
}

struct Prepared {
    prefix: Option<Prefix>,
    metadata: Duration,
    open_read: Duration,
}

fn prepare(path: &Path, max: u64, cancel: &Cancel, work: &Mutex<Work>) -> Prepared {
    let mut result = Prepared {
        prefix: None,
        metadata: Duration::ZERO,
        open_read: Duration::ZERO,
    };
    if cancel.is_cancelled() {
        return result;
    }
    work.lock().unwrap().metadata += 1;
    let start = Instant::now();
    let meta = fs::metadata(path);
    result.metadata = start.elapsed();
    let Ok(meta) = meta else { return result };
    if cancel.is_cancelled() || !meta.is_file() || meta.len() > max {
        return result;
    }
    work.lock().unwrap().opens += 1;
    let start = Instant::now();
    let len = meta.len();
    result.prefix = (|| {
        let mut file = fs::File::open(path).ok()?;
        let mut bytes = Vec::new();
        if len <= SMALL_FILE_BYTES as u64 {
            if cancel.is_cancelled() {
                return None;
            }
            bytes.resize(SMALL_FILE_BYTES + 1, 0);
            work.lock().unwrap().reads += 1;
            let at = Instant::now();
            let read = file.read(&mut bytes);
            let elapsed = at.elapsed();
            let mut counters = work.lock().unwrap();
            counters.completed += 1;
            counters.read_ns += elapsed.as_nanos();
            let n = read.ok()?;
            counters.bytes += n as u64;
            bytes.truncate(n);
        }
        Some(Prefix { file, len, bytes })
    })();
    result.open_read = start.elapsed();
    result
}

#[derive(Default, Debug)]
pub struct Evidence {
    pub at_callback: Work,
    pub final_work: Work,
    pub order_hash: u64,
    pub hit: Option<FileHits>,
}

// Only the Find performance session calls this. The consumer owns all
// matching, streaming tails, result delivery and cancellation.
pub fn first_ordered(
    root: &Path,
    files: &Snapshot,
    options: &FindOptions,
    cancel: &Cancel,
    parallel: bool,
    mut on_file: impl FnMut(&FileHits),
) -> Result<(FindSummary, FindStages, Evidence), FindError> {
    if options.query.is_empty() {
        return Err(FindError::EmptyQuery);
    }
    let matcher = build_matcher(options)?;
    let mask = build_mask(root, &options.file_mask)?;
    let mut searcher = build_searcher(options);
    let mut summary = FindSummary::default();
    let mut stages = FindStages::default();
    let mut evidence = Evidence::default();
    let mut order = DefaultHasher::new();
    let work = Mutex::new(Work::default());
    ordered(
        files.len(),
        parallel,
        cancel,
        |i| {
            let relative = files[i].relative_path();
            mask_allows(mask.as_ref(), relative)
                .then(|| prepare(&root.join(relative), options.max_file_bytes, cancel, &work))
        },
        |i, prepared| {
            if cancel.is_cancelled() {
                return false;
            }
            let Some(prepared) = prepared else { return true };
            let relative = files[i].relative_path();
            relative.hash(&mut order);
            stages.visited += 1;
            stages.metadata += prepared.metadata;
            stages.open_read += prepared.open_read;
            let Some(Prefix { file, len, bytes }) = prepared.prefix else {
                summary.files_skipped += 1;
                return true;
            };
            let mut sink = Collector {
                matcher: &matcher,
                cancel,
                replacement: None,
                regex: options.regex,
                capture_budget: 0,
                remaining_replacement_bytes: MAX_REPLACEMENT_BYTES,
                replacement_too_large: false,
                preview_width: options.preview_width,
                cap: options.max_results.max(1),
                hits: Vec::new(),
                edits: Vec::new(),
                binary: false,
                cancelled: false,
            };
            stages.bytes_read += bytes.len() as u64;
            let start = Instant::now();
            let result = if bytes.len() as u64 == len {
                let found = searcher.search_slice(&matcher, &bytes, &mut sink);
                stages.slice_match += start.elapsed();
                found
            } else {
                let mut tail = Counted { file, bytes: 0 };
                let found = searcher.search_reader(
                    &matcher,
                    bytes.as_slice().chain(&mut tail),
                    &mut sink,
                );
                stages.mixed_stream += start.elapsed();
                stages.streams += 1;
                stages.bytes_read += tail.bytes;
                found
            };
            if cancel.is_cancelled() || sink.cancelled {
                return false;
            }
            if result.is_err() || sink.binary {
                summary.files_skipped += 1;
                return true;
            }
            summary.files_searched += 1;
            if sink.hits.is_empty() {
                return true;
            }
            summary.total_results = sink.hits.len();
            summary.truncated = summary.total_results >= options.max_results.max(1);
            let found = FileHits { path: root.join(relative), hits: sink.hits };
            if cancel.is_cancelled() {
                return false;
            }
            on_file(&found);
            evidence.at_callback = *work.lock().unwrap();
            evidence.hit = Some(found);
            false
        },
    );
    summary.cancelled = cancel.is_cancelled() && !summary.truncated;
    evidence.order_hash = order.finish();
    evidence.final_work = work.into_inner().unwrap();
    Ok((summary, stages, evidence))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FileIndex, testutil::TempDir};

    #[test]
    fn ordered_matches_stock_first_callback() {
        let dir = TempDir::new("ordered-parity");
        dir.file("a.js", "needle");
        dir.bytes("b.ts", b"needle\0");
        dir.file("c.ts", &"x".repeat(12_000));
        dir.file("d.ts", &"a".repeat(9000));
        dir.file("f.ts", "café needle needle\r\nneedle");
        dir.file("g.ts", "needle");
        let files = FileIndex::from_relative_paths(
            ["g.ts", "f.ts", "e.ts", "d.ts", "c.ts", "b.ts", "a.js"].map(PathBuf::from),
        ).snapshot();
        for query in ["nee.le", "absent", "[", ""] {
            let mut opts = FindOptions::new(query);
            opts.regex = true;
            opts.file_mask = "*.ts".into();
            opts.max_file_bytes = 10_000;
            let mut expected = Vec::new();
            let cancel = Cancel::new();
            let stock = find_in_files(dir.path(), &files, &opts, &cancel, |hit| {
                expected.push(hit);
                cancel.cancel();
            });
            if query == "nee.le" {
                assert_eq!(expected[0].path, dir.path().join("f.ts"));
                assert_eq!(expected[0].hits.len(), 3);
            }
            for parallel in [false, true] {
                let cancel = Cancel::new();
                let mut actual = Vec::new();
                let result = first_ordered(dir.path(), &files, &opts, &cancel, parallel, |hit| {
                    actual.push(hit.clone());
                    cancel.cancel();
                });
                assert_eq!(result.map(|v| v.0), stock);
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    fn ordered_callback_releases_blocked_speculation() {
        let (ready, started) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let wait = Mutex::new(wait);
        let cancel = Cancel::new();
        let mut seen = Vec::new();
        let timeout = Duration::from_secs(10);
        ordered(
            50_000, true, &cancel,
            |i| {
                ready.send(i).unwrap();
                if i == 1 {
                    wait.lock().unwrap().recv_timeout(timeout).unwrap();
                }
                i
            },
            |i, item| {
                assert_eq!((i, item), (0, 0));
                for _ in 0..=LANES {
                    seen.push(started.recv_timeout(timeout).unwrap());
                }
                cancel.cancel();
                release.send(()).unwrap();
                false
            },
        );
        seen.sort_unstable();
        assert_eq!(seen, [0, 1, 2, 3, 4]);
        assert!(started.try_recv().is_err());
    }

    #[test]
    fn ordered_no_stale_hit_or_extra_admission() {
        let dir = TempDir::new("ordered-cancel");
        let files = FileIndex::from_relative_paths(
            (0..100).map(|i| PathBuf::from(format!("{i:03}.ts"))),
        ).snapshot();
        for i in 0..100 {
            dir.file(&format!("{i:03}.ts"), "hit");
        }
        let cancel = Cancel::new();
        let opts = FindOptions::new("hit");
        let (_, stages, evidence) = first_ordered(dir.path(), &files, &opts, &cancel, true, |hit| {
            assert_eq!(hit.path, dir.path().join("000.ts"));
            cancel.cancel();
        }).unwrap();
        assert_eq!(stages.visited, 1);
        assert!((1..=LANES + 1).contains(&evidence.final_work.metadata));
        assert_eq!(evidence.final_work.bytes, 3 * evidence.final_work.completed as u64);
        let (_, _, stopped) = first_ordered(dir.path(), &files, &opts, &cancel, true, |_| {
            panic!("delivered after cancellation")
        }).unwrap();
        assert_eq!(stopped.final_work.metadata, 0);
    }
}
