use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use futures::channel::mpsc;
use gpui_kit::{TestAppContext, WindowHandle};

use super::*;
use crate::{Buffer, ChangeKind, FileChange, MainWindow};

thread_local! {
    pub(super) static READS: Cell<usize> = const { Cell::new(0) };
}

fn text(window: WindowHandle<MainWindow>, cx: &mut TestAppContext) -> String {
    window
        .update(cx, |view, _, cx| {
            view.editor().unwrap().read(cx).buffer().rope().to_string()
        })
        .unwrap()
}

#[gpui_kit::test]
async fn find_watch_delivery(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let [a, b] = dirs.each_ref().map(|dir| {
        let root = dir.path().canonicalize().unwrap();
        let path = root.join("private.ts");
        std::fs::write(&path, "original").unwrap();
        let file = (path.clone(), Buffer::load(&path).unwrap());
        let open = cx.update(|cx| crate::open_window(Some(file), Some(root), cx));
        (open, path)
    });
    cx.run_until_parked();
    let left = a.0.await.unwrap();
    let right = b.0.await.unwrap();
    let change = FileChange {
        path: a.1.clone(),
        kind: ChangeKind::Modified,
    };
    let (send, receive) = mpsc::unbounded();
    cx.update(|cx| crate::dispatch_changes(receive, cx));
    cx.run_until_parked();

    READS.set(0);
    for (mode, body) in [(None, "normal"), (Some(Session::Search), "picker")] {
        assert!(observe(mode).is_none());
        std::fs::write(&a.1, body).unwrap();
        send.unbounded_send(vec![change.clone()]).unwrap();
        cx.run_until_parked();
        assert_eq!(text(left, cx), body);
        assert_eq!(READS.get(), 0);
    }

    let observation = observe(Some(Session::FindInFiles)).unwrap();
    let trace = &observation.trace;
    let events = || {
        trace.events[..trace.count.load(Ordering::SeqCst)]
            .iter()
            .map(|slot| slot.get().unwrap().1)
            .collect::<Vec<_>>()
    };
    std::fs::write(&a.1, "find").unwrap();
    std::fs::write(&b.1, "unrelated").unwrap();
    send.unbounded_send(vec![change]).unwrap();
    assert!(events().is_empty());
    assert_eq!(READS.get(), 0);
    assert_eq!(text(left, cx), "picker");
    cx.run_until_parked();
    assert_eq!(text(left, cx), "find");
    assert_eq!(text(right, cx), "original");
    let left_id = left.window_id().as_u64();
    let right_id = right.window_id().as_u64();
    use Event::*;
    let rows = events();
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0], Batch(1));
    assert_eq!((rows[2], rows[4]), (Return(1), Return(3)));
    assert!(rows.contains(&Enter(0, left_id)));
    assert!(rows.contains(&Enter(0, right_id)));
    right.update(cx, |_, w, _| w.remove_window()).unwrap();
    cx.run_until_parked();
    let flood = (0..4096)
        .map(|n| FileChange {
            path: b.1.with_file_name(format!("private-{n}")),
            kind: ChangeKind::Modified,
        })
        .collect();
    send.unbounded_send(flood).unwrap();
    assert_eq!(events(), rows);
    cx.run_until_parked();
    let remaining = [Batch(4096), Enter(5, left_id), Return(6)];
    assert_eq!(&events()[5..], &remaining);
    assert_eq!(READS.get(), 8);
    assert_eq!(text(left, cx), "find");
    drop(observation);
    assert!(arrival(1).is_none());
    assert_eq!(READS.get(), 8);
}

#[test]
fn find_watch_intervals() {
    use Event::*;

    let origin = Instant::now();
    let t = |n| origin + Duration::from_nanos(n);
    let worker = [t(100), t(900)];
    let query = [t(200), t(700)];
    let observation = observe(Some(Session::FindInFiles)).unwrap();
    let trace = &observation.trace;
    let push = |n, event| trace.push(event, || t(n));
    let before = push(0, Batch(2));
    let old = push(10, Enter(before, 11));
    push(100, Return(old));
    let start = push(100, Batch(3));
    let left = push(110, Enter(start, 12));
    let nested = push(200, Batch(4));
    let inner = push(205, Enter(nested, 13));
    push(240, Return(inner));
    push(250, Return(left));
    let tie = push(250, Enter(start, 14));
    push(250, Return(tie));
    let spanning = push(600, Enter(start, 15));
    push(710, Return(spanning));
    let tail = push(720, Batch(5));
    push(750, Enter(tail, 16));
    let line = trace.line(worker, query, 0);
    assert_eq!(
        line,
        "find_watch first_hit_us=0 complete=1 worker_ns=800 query_start_ns=100 hit_ns=600 \
         worker_batches=3 worker_changes=12 worker_handlers=5 worker_busy_ns=400 \
         query_batches=1 query_changes=4 query_handlers=4 query_busy_ns=150 \
         b=3,3,0 h=3,3,0,12,10,150,1,3 b=5,4,100 h=5,4,100,13,105,140,1,1 \
         h=3,3,0,14,150,150,1,1 h=3,3,0,15,500,610,1,5 \
         b=13,5,620 h=13,5,620,16,650,open,5,0"
    );
    let line = trace.line([t(210), t(220)], [t(211), t(212)], 0);
    assert!(line.contains("worker_batches=0 worker_changes=0 worker_handlers=2 worker_busy_ns=10"));
    assert!(line.contains("query_batches=0 query_changes=0 query_handlers=2 query_busy_ns=1"));
    assert!(line.contains("h=3,3,-110,12,-100,40,7,7"));
    assert!(line.contains("h=5,4,-10,13,-5,30,7,7"));
    let line = trace.line([t(250), t(600)], [t(250), t(250)], 0);
    assert!(line.contains("worker_batches=0 worker_changes=0 worker_handlers=1 worker_busy_ns=0"));
    assert!(line.contains("query_batches=0 query_changes=0 query_handlers=0 query_busy_ns=0"));
    assert!(!line.contains(" b="));
    for (w, q) in [
        ([t(900), t(100)], query),
        (worker, [t(199), t(198)]),
        (worker, [t(99), t(450)]),
        (worker, [t(700), t(901)]),
    ] {
        assert!(trace.line(w, q, 0).contains("complete=0"));
    }
    push(749, Return(14));
    assert!(trace.line(worker, query, 0).contains("complete=0"));
}

#[test]
fn find_watch_log_limits() {
    let t = Instant::now();
    let bounds = [t, t + Duration::from_nanos(1)];
    for lost in [true, false] {
        let observation = observe(Some(Session::FindInFiles)).unwrap();
        let trace = &observation.trace;
        if lost {
            trace.count.store(1, Ordering::SeqCst);
        } else {
            trace.push(Event::Return(0), || t);
        }
        let line = trace.line(bounds, bounds, 0);
        assert_eq!(
            line,
            "find_watch first_hit_us=0 complete=0 reason=lost_or_reversed"
        );
    }
    let observation = observe(Some(Session::FindInFiles)).unwrap();
    let trace = &observation.trace;
    for _ in 0..CAP {
        trace.push(Event::Batch(4096), || t);
    }
    let line = trace.line(bounds, bounds, 0);
    assert!(line.contains("complete=1"));
    assert_eq!(line.matches(" b=").count(), CAP);
    assert!(line.len() < 16 * 1024);
    for _ in 0..4096 {
        trace.push(Event::Batch(1), || panic!("read past capacity"));
    }
    assert_eq!(
        trace.line(bounds, bounds, 0),
        "find_watch first_hit_us=0 complete=0 reason=overflow"
    );
}

#[gpui_kit::test]
async fn find_watch_log(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let paths = ["private.ts", "another.ts"].map(PathBuf::from);
    for path in &paths {
        std::fs::write(dir.path().join(path), "NeedleToken").unwrap();
    }
    let files = storm_search::FileIndex::from_relative_paths(paths).snapshot();
    let lines = Arc::new(Mutex::new(Vec::new()));
    let output = lines.clone();
    let samples = super::super::measure(
        &cx.background_executor,
        Session::FindInFiles,
        dir.path().to_owned(),
        files,
        Duration::ZERO,
        move |line| output.lock().unwrap().push(line),
    )
    .await
    .unwrap();
    let rows = lines.lock().unwrap();
    assert_eq!(samples.len(), 1);
    let sample = samples[0];
    assert_eq!(rows.len(), 4);
    assert!(rows[0].starts_with("find_worker "));
    assert!(rows[1].contains("visited=1 searched=1 skipped=0 bytes_read=11 "));
    assert!(rows[2].starts_with(&format!("find_io first_hit_us={sample} ")));
    let line = &rows[3];
    assert!(line.starts_with(&format!("find_watch first_hit_us={sample} complete=1 ")));
    let zeros = "worker_batches=0 worker_changes=0 worker_handlers=0 worker_busy_ns=0 \
                 query_batches=0 query_changes=0 query_handlers=0 query_busy_ns=0";
    assert!(line.ends_with(zeros));
    assert_eq!(line.lines().count(), 1);
    assert!(!line.contains(".ts"));
    assert!(!line.contains(dir.path().to_string_lossy().as_ref()));
    let value = |line: &str, name: &str| {
        line.split_whitespace()
            .find_map(|field| field.strip_prefix(name))
            .unwrap()
            .parse::<u128>()
            .unwrap()
    };
    let start = value(line, "query_start_ns=");
    let hit = value(line, "hit_ns=");
    assert_eq!((hit - start) / 1000, u128::from(sample));
    let elapsed = value(&rows[0], "elapsed_us=");
    assert_eq!(value(line, "worker_ns=") / 1000, elapsed);
}
