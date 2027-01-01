// Actions only. Use the same functions installed at the editor and driver sites.
mod selection {
    use std::{cell::RefCell, ops::Range};
    include!("../scroll-reuse/mounted.rs");
}
mod recorder;
mod live;
use live::*;
use std::io::{self, Write};
use std::sync::{Arc, OnceLock, atomic::{AtomicBool, AtomicU64, Ordering::Relaxed}};
use std::time::{Duration, Instant};

static ORIGIN: OnceLock<Instant> = OnceLock::new();
static NOW: AtomicU64 = AtomicU64::new(0);

fn at() -> Instant { *ORIGIN.get().unwrap() + Duration::from_nanos(NOW.load(Relaxed)) }
fn forbidden<T>() -> Option<T> { panic!("extra clock off") }

fn worker(t: Ticket, ok: bool) {
    std::thread::spawn(move || {
        t.start();
        t.finish(ok, || ok.then(|| Arc::from([[2, 4, 3], [6, 8, 1]])));
    }).join().unwrap();
}

fn deliver(rev: u64, version: u64, changed: bool, child: Option<Arc<AtomicBool>>) -> Option<Ticket> {
    receive(rev, &(0..50));
    let mut next = None;
    resync(version, changed, || {
        let _sync = sync();
        if let Some(flag) = child { next = Some(request(version, 0..50, flag)); }
    });
    invalidated(changed);
    next
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let on = args[1] == "on";
    let early = args[2] == "early";
    ORIGIN.set(Instant::now()).unwrap();
    install(on, on.then(at), if on { || Some(at()) } else { forbidden },
        if on { || Some(NOW.load(Relaxed)) } else { forbidden });
    let flag = || Arc::new(AtomicBool::new(false));
    worker(request(0, 0..50, flag()), true);
    deliver(0, 0, true, None);
    let source = prepare().unwrap();
    prepared();
    paint();
    consumed(source, 71, 0, 91);
    initial();
    let mut samples = Vec::new();
    let fourth = flag();
    for step in 1..=1001 {
        let tick = |n| NOW.store(step as u64 * 10000 + n, Relaxed);
        tick(999);
        let start = at();
        dispatch(start);
        assert!(moving());
        let rows = |k: usize| (k*10).min(10000)..(k*10+36).min(10001);
        movement(rows(step-1), rows(step), step <= 1000);
        if step == 7 { miss(); continue; }
        tick(1100);
        prepaint();
        {
            let _guard = sync();
            match step {
                500 => worker(request(0, 0..50, flag()), true),
                1001 => { request(2, 0..50, flag()); }
                _ => {}
            }
        }
        tick(1200);
        let deliver_stale = || {
            cancel(&fourth);
            worker(deliver(1, 2, false, Some(flag())).unwrap(), true);
        };
        if step == 502 && early { deliver_stale(); }
        let source = prepare().unwrap();
        prepared();
        if step == 502 && !early { deliver_stale(); }
        if step == 8 { miss(); continue; }
        if step == 1000 { deliver(2, 2, true, None); }
        tick(1500);
        paint();
        let reuse = selection::select(&rows(step-1), &rows(step));
        let overlap = rows(step-1).end - rows(step).start;
        consumed(source, 71, if reuse { overlap } else { 0 }, 91);
        if step == 1001 { painted(None); break; }
        tick(2998 + step as u64 % 3);
        let stop = at();
        painted(Some(stop));
        samples.push(stop.checked_duration_since(start).unwrap().as_micros());
        if step == 501 {
            let third = flag();
            let job = deliver(0, 0, true, Some(third.clone())).unwrap();
            cancel(&third);
            worker(job, false);
            worker(deliver(0, 1, false, Some(fourth.clone())).unwrap(), true);
        }
    }
    let [u, r] = selection::selection();
    assert!(if args[3] == "R" { u == 0 && r > 0 } else { u > 0 && r == 0 });
    let frozen = freeze();
    std::thread::spawn(move || {
        let mut out = io::BufWriter::new(io::stdout().lock());
        let count = frozen.emit(&mut out).unwrap();
        writeln!(out, "[{count},{samples:?}]").unwrap();
    }).join().unwrap();
}
