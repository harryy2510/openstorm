//! Actions only. Mount the disposable recorder with two controlled clocks.
mod recorder;
use recorder::{Event, Event::*, Outcome::*, Phase::*, Recorder};
use std::io::{self, Write};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

fn launch(enabled: bool, order: &str) {
    let early = order == "early";
    let origin = Instant::now();
    let at = |ns| origin + Duration::from_nanos(ns);
    let rec = Recorder::new(enabled, origin);
    let reads = AtomicUsize::new(0);
    let observe = |event, t, endpoint, worker, hold: Option<&dyn Fn()>| {
        let reading = match (order, &event) {
            ("reuse" | "tie" | "different", Start(1)) => 1,
            ("reuse" | "tie" | "different", Finish(1, _)) => 2,
            ("reuse" | "different", Start(2)) => 1,
            ("tie", Start(2)) => 2,
            ("reuse" | "tie" | "different", Finish(2, _)) => 3,
            ("pending", Start(5)) => 1,
            _ if worker => t / 4,
            _ => 100_000_000 + t / 2,
        };
        assert!(rec.record(event, endpoint, || {
            reads.fetch_add(1, Relaxed);
            if let Some(wait) = hold { wait(); }
            Some(at(t))
        }, || {
            reads.fetch_add(1, Relaxed);
            Some(reading)
        }));
    };
    thread::scope(|scope| {
        let (send, jobs) = mpsc::channel::<(Event, u64)>();
        let (ready, done) = mpsc::channel();
        let (resume, paused) = mpsc::channel();
        let callback = &observe;
        scope.spawn(move || {
            for (event, t) in jobs {
                if enabled && matches!(event, Start(2)) {
                    // Hold publication until the foreground has crossed into step 501.
                    callback(event, t, None, true, Some(&|| {
                        ready.send(()).unwrap();
                        paused.recv().unwrap();
                    }));
                } else {
                    callback(event, t, None, true, None);
                    ready.send(()).unwrap();
                }
            }
        });
        let worker = |event, t| {
            send.send((event, t)).unwrap();
            done.recv().unwrap();
        };
        let main = |event, t| observe(event, t, None, false, None);
        main(Request(1, 0, 0, 50, 0), 0);
        if order == "different" {
            scope.spawn(move || {
                callback(Start(1), 1, None, true, None);
                callback(Finish(1, true), 9, None, true, None);
            }).join().unwrap();
        } else {
            worker(Start(1), 1);
            worker(Finish(1, true), 9);
        }
        main(Receive(1, 0, Some(Arc::from([[2, 4, 3]]))), 10);
        main(Decision(1, 0, Accepted, false), 11);
        main(Invalidate(1, true), 12);
        let mut view = [1, 0, 50, 73, 0, 91];
        main(Initial(view), 13);
        for n in 1..=1001 {
            let t = n * 10_000;
            observe(Dispatch, t, (n <= 1000).then(|| at(t)), false, None);
            if n == 7 {
                main(Miss, t + 100);
                continue;
            }
            main(Prepaint, t + 100);
            if n <= 1000 {
                main(Enter(Sync), t + 150);
                if n == 500 {
                    main(Request(2, 0, 20, 70, 0), t + 175);
                }
                if n == 1000 {
                    main(Request(5, 2, 50, 100, 0), t + 175);
                    worker(Start(5), t + 180);
                }
                main(Leave(Sync), t + 200);
                if n == 500 { worker(Start(2), t + 300); }
                if n == 501 && enabled { resume.send(()).unwrap(); }
                let tied = |event| main(event, t + 400);
                if n == 502 {
                    tied(Cancel(3));
                    worker(Finish(3, false), t + 400);
                    tied(Receive(3, 0, None));
                    tied(Decision(3, 1, Cancelled, true));
                    tied(Enter(Sync));
                    tied(Request(4, 1, 30, 80, 3));
                    worker(Start(4), t + 400);
                    tied(Leave(Sync));
                    tied(Invalidate(3, false));
                    worker(Finish(4, true), t + 400);
                }
                let stale = || {
                    tied(Cancel(4));
                    tied(Receive(4, 1, Some(Arc::from([[40, 42, 4]]))));
                    tied(Decision(4, 2, Stale, false));
                    tied(Enter(Sync));
                    tied(Leave(Sync));
                    tied(Invalidate(4, false));
                };
                if n == 502 && early { stale(); }
                tied(Enter(Preparation));
                if n == 501 {
                    main(Enter(Native), t + 410);
                    main(Leave(Native), t + 420);
                }
                main(Leave(Preparation), t + if n == 502 { 400 } else { 500 });
                if n == 502 && !early { stale(); }
            }
            main(Paint, t + 600);
            if n == 501 {
                main(Enter(Raster), t + 700);
                main(Leave(Raster), t + 800);
            }
            let end = t + 1999;
            observe(Painted(view), end, (n <= 1000).then(|| at(end)), false, None);
            if n == 501 {
                worker(Finish(2, true), end);
                main(Receive(2, 0, Some(Arc::from([[22, 23, 5], [30, 40, 4]]))), end + 1);
                main(Decision(2, 0, Accepted, true), end + 2);
                main(Request(3, 0, 30, 80, 2), end + 3);
                main(Invalidate(2, true), end + 4);
                worker(Start(3), end + 5);
                view = [2, 20, 70, 83, 0, 92];
            }
        }
        main(Clamp(5), 10_013_000);
    });
    let frozen = rec.freeze().unwrap();
    assert!(rec.freeze().is_none());
    if matches!(order, "reuse" | "pending" | "tie" | "different") {
        let result = thread::spawn(move || frozen.emit(io::sink())).join().unwrap();
        match result {
            Ok(_) => println!("accepted"),
            Err(e) if e.kind() == io::ErrorKind::InvalidData => println!("rejected"),
            Err(e) => panic!("{e}"),
        }
        return;
    }
    let next = Recorder::new(false, origin);
    let late = rec.clone();
    thread::spawn(move || {
        assert!(!late.record(Finish(5, true), None, || panic!(), || panic!()));
    }).join().unwrap();
    assert!(next.record(Initial([1; 6]), None, || panic!(), || panic!()));
    for _ in 0..1000 {
        assert!(next.record(Dispatch, Some(origin), || panic!(), || panic!()));
        assert!(next.record(Miss, None, || panic!(), || panic!()));
    }
    for event in [Dispatch, Prepaint, Paint, Painted([1; 6]), Clamp(0)] {
        assert!(next.record(event, None, || panic!(), || panic!()));
    }
    let fresh = next.freeze().unwrap();
    assert_eq!(thread::spawn(move || fresh.emit(io::sink())).join().unwrap().unwrap(), 2006);
    let count = thread::spawn(move || {
        let mut out = io::BufWriter::new(io::stdout().lock());
        let count = frozen.emit(&mut out).unwrap();
        writeln!(out, "{count}").unwrap();
        out.flush().unwrap();
        count
    }).join().unwrap();
    assert_eq!(reads.load(Relaxed), if enabled { 2 * count - 1999 } else { 0 });
}

// Exercise the storage limits independently of the decoder's job semantics.
// Each accepted prefix must survive emission, including its very last slot.
fn storage(case: &str, over: bool) {
    let origin = Instant::now();
    let rec = Recorder::new(false, origin);
    let add = |event, endpoint| rec.record(event, endpoint, || panic!(), || panic!());
    let put = |event| assert!(add(event, None));
    match case {
        "jobs" => {
            for id in 1..=2004 { put(Request(id, 0, 0, 1, 0)); }
            if over { assert!(!add(Request(2005, 0, 0, 1, 0), None)); }
        }
        "spans" => {
            for id in 1..=4 {
                put(Receive(id, 0, Some(vec![[0, 1, 1]; 250_000].into())));
            }
            if over { assert!(!add(Receive(5, 0, Some(Arc::from([[0, 1, 1]]))), None)); }
        }
        "window" => {
            put(Request(1, 0, 20, 262164, 0));
            if over { assert!(!add(Request(2, 0, 20, 262165, 0), None)); }
        }
        "events" => {
            // Reserve 1 initial, 2,000 dispatch/miss, 4 clamp frame and 1 end.
            for _ in 0..497_994 { put(Cancel(1)); }
            if over { put(Cancel(1)); }
        }
        _ => unreachable!(),
    }
    put(Initial([1; 6]));
    for _ in 0..1000 {
        assert!(add(Dispatch, Some(origin)));
        put(Miss);
    }
    put(Dispatch);
    put(Prepaint);
    put(Paint);
    put(Painted([1; 6]));
    if case == "events" && over {
        assert!(!add(Clamp(0), None));
        assert!(rec.freeze().is_none());
        return;
    }
    put(Clamp(0));
    let frozen = rec.freeze().unwrap();
    let result = thread::spawn(move || frozen.emit(io::sink())).join().unwrap();
    assert_eq!(result.is_err(), over);
    if case == "events" { assert_eq!(result.unwrap(), 500_000); }
}

fn fault(case: &str) {
    let origin = Instant::now();
    let rec = Recorder::new(true, origin);
    let at = origin + Duration::from_nanos(10);
    let put = |e, endpoint| assert!(rec.record(e, endpoint, || Some(at), || Some(100)));
    put(Request(1, 0, 0, 50, 0), None);
    let mut held = None;
    match case {
        "worker" => {
            let other = rec.clone();
            thread::spawn(move || {
                assert!(other.record(Start(1), None, || Some(at), || Some(4)));
                assert!(other.record(Finish(1, true), None, || Some(at), || Some(3)));
            }).join().unwrap();
        }
        "hole" => {
            let other = rec.clone();
            let (ready, reserved) = mpsc::channel();
            let (release, wait) = mpsc::channel();
            let writer = thread::spawn(move || {
                other.record(Start(1), None, || {
                    ready.send(()).unwrap();
                    wait.recv().unwrap();
                    Some(at)
                }, || Some(0))
            });
            reserved.recv().unwrap();
            held = Some((release, writer));
        }
        "cpu" => assert!(rec.record(Cancel(1), None, || Some(at), || Some(99))),
        "wall" => assert!(rec.record(Cancel(1), None, || Some(origin), || Some(100))),
        "origin" => put_at(&rec, origin - Duration::from_nanos(1)),
        "overflow" => put_at(&rec, origin + Duration::from_secs(u64::MAX / 1_000_000_000 + 1)),
        "missing wall" => assert!(!rec.record(Cancel(1), None, || None, || Some(100))),
        "missing cpu" => assert!(!rec.record(Cancel(1), None, || Some(at), || None)),
        "incomplete" => {
            assert!(rec.freeze().is_none());
            assert!(!rec.record(Initial([1; 6]), None, || Some(at), || Some(100)));
            return;
        }
        _ => unreachable!(),
    }
    put(Initial([1; 6]), None);
    for _ in 0..1000 {
        put(Dispatch, Some(at));
        put(Miss, None);
    }
    for event in [Dispatch, Prepaint, Paint, Painted([1; 6]), Clamp(0)] {
        put(event, None);
    }
    let frozen = rec.freeze().unwrap();
    assert!(thread::spawn(move || frozen.emit(io::sink())).join().unwrap().is_err());
    if let Some((release, writer)) = held {
        release.send(()).unwrap();
        writer.join().unwrap();
        assert!(rec.freeze().is_none());
    }
}

fn put_at(rec: &Recorder, t: Instant) {
    assert!(rec.record(Cancel(1), None, || Some(t), || Some(100)));
}

fn main() {
    match std::env::args().nth(1).unwrap().as_str() {
        "limits" => {
            for case in ["events", "jobs", "spans", "window"] {
                storage(case, false);
                storage(case, true);
            }
        }
        "faults" => {
            for case in ["worker", "cpu", "wall", "origin", "overflow",
                         "missing cpu", "missing wall", "incomplete", "hole"] {
                fault(case);
            }
        }
        mode => launch(mode == "on", &std::env::args().nth(2).unwrap()),
    }
}
