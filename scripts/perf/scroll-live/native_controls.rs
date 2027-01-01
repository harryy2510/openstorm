// Actions only. Use the same elapsed and CPU sources for T126 and T181.
mod native;
mod live;
mod recorder;
use live::*;
use std::io::Write;
use std::sync::{Arc, OnceLock, atomic::{AtomicBool, AtomicU64, Ordering::Relaxed}};
use std::time::{Duration, Instant};

static BASE: OnceLock<Instant> = OnceLock::new();
static N: AtomicU64 = AtomicU64::new(0);
static TIED: AtomicBool = AtomicBool::new(false);
fn tick(ns: u64) { if !TIED.load(Relaxed) { N.fetch_add(ns, Relaxed); } }
fn now() -> Instant { *BASE.get().unwrap() + Duration::from_nanos(N.load(Relaxed)) }
fn cpu() -> u64 { N.load(Relaxed) / 2 }
fn forbidden<T>() -> Option<T> { panic!("clock off") }

fn prepare_lane(on: bool, lane: usize, n: usize) {
    use native::*;
    for i in 0..n {
        let _row = row(on, lane, 0);
        if i > 0 {
            count(21 + i%2, 1);
            continue;
        }
        let platform = start(1);
        let inner = start(2);
        let attr = start(10);
        mark(12, ("row", "x", 1));
        attributed("x", 0, 1, "Menlo", 14);
        tabs(32);
        drop(start(3));
        drop(attr);
        let line = start(4);
        drop(start(7));
        let extract = start(8);
        resolved("Menlo", 14, 1);
        drop(extract);
        let convert = start(9);
        emitted(7, 0, 0, 0, 0, false);
        tick(10);
        drop(convert);
        drop(start(8));
        drop(line);
        drop(inner);
        drop(platform);
        for j in 29..=31 { count(j, 1); }
    }
}

include!("native_paint.rs");

fn paint_lane(on: bool, lane: usize, n: usize, change: &str) {
    for i in 0..n {
        let _batch = native::row(on, lane, 5);
        let clipped = if change == "clip" { 4 } else { 3 };
        Window { next_frame: Frame { scene: Scene(i != clipped) } }.paint(i, change);
        tick(1);
    }
}

#[test]
fn callbacks() {
    BASE.set(Instant::now()).unwrap();
    let mode = std::env::var("CASE").unwrap();
    if mode == "reverse" {
        tick(7);
        native::begin_live(cpu, native_phase);
        let row = native::row(true, 0, 0);
        N.fetch_sub(1, Relaxed);
        drop(row);
        panic!("accepted reversed wall");
    }
    let on = mode != "off";
    let change = std::env::var("CHANGE").unwrap();
    install(on, on.then(now),
        if mode == "wall" { || (N.load(Relaxed) != 16).then(now) }
        else if on { || Some(now()) } else { forbidden },
        if mode == "cpu" { || (N.load(Relaxed) != 16).then(cpu) }
        else if on { || Some(cpu()) } else { forbidden });
    let job = || request(0, 0..50, Arc::new(AtomicBool::new(false)));
    let first = job();
    std::thread::spawn(move || {
        first.start();
        first.finish(true, || Some(Arc::from([[2, 4, 3]])));
    }).join().unwrap();
    receive(0, &(0..50));
    resync(0, true, || drop(sync()));
    invalidated(true);
    let src = prepare().unwrap();
    prepared();
    paint();
    consumed(src, 71, 0, 91);
    initial();
    if mode == "limits" || mode == "overflow" {
        dispatch(now());
        prepaint();
        { let _guard = sync(); job(); }
        let _ = prepare();
        native::begin_live(cpu, native_phase);
        // Initial seven, eight through the first miss, 999 dispatch/miss
        // pairs, and five for the clamp leave 497,982 native boundaries.
        for _ in 0..248_991 + usize::from(mode == "overflow") {
            let _row = native::row(true, 0, 0);
            drop(native::start(1));
        }
        native::finish_live();
        prepared();
        miss();
        for _ in 1..1000 { dispatch(now()); miss(); }
        dispatch(now());
        prepaint();
        let src = prepare().unwrap();
        prepared();
        paint();
        consumed(src, 71, 0, 91);
        painted(None);
        if mode == "overflow" {
            assert!(std::panic::catch_unwind(freeze).is_err());
        } else {
            let frozen = freeze();
            assert_eq!(std::thread::spawn(move || frozen.emit(std::io::sink()))
                .join().unwrap().unwrap(), 500_000);
        }
        return;
    }
    let mut out = std::io::BufWriter::new(std::fs::File::create_new("steps").unwrap());
    for i in 1usize..=1001 {
        TIED.store(i == 2, Relaxed);
        let start = now();
        dispatch(start);
        if i == 1001 {
            prepaint();
            let src = prepare().unwrap();
            prepared();
            paint();
            consumed(src, 71, 0, 91);
            painted(None);
            break;
        }
        if on { native::begin_live(cpu, native_phase); }
        let lo = 10*i;
        let hi = (lo+36).min(10001);
        prepaint();
        {
            let _sync = sync();
            if i == 1 {
                let pending = job();
                std::thread::spawn(move || pending.start()).join().unwrap();
            }
            tick(6);
        }
        let src = prepare().unwrap();
        // Another window has no observed row. Its platform call must do nothing.
        drop(native::row(false, 0, 0));
        drop(native::start(1));
        native::count(21, 100);
        for lane in 0..2 { prepare_lane(on, lane, hi-lo); }
        tick(4);
        prepared();
        let elapsed = if i == 8 {
            miss();
            "null".to_owned()
        } else {
            tick(5);
            paint();
            for lane in 0..2 {
                let variant = if i == 1 { change.strip_prefix(&lane.to_string()).unwrap_or("") } else { "" };
                paint_lane(on, lane, hi-lo, variant);
            }
            geometry([0., 0., 800., 550., 2.], lo..hi);
            consumed(src, 71, 0, 91);
            tick(1900);
            let stop = now();
            painted(Some(stop));
            stop.checked_duration_since(start).unwrap().as_nanos().to_string()
        };
        let (v, d, ink) = if on { native::finish_live() } else { Default::default() };
        let canvas = take_geometry().map_or_else(|| "null".into(),
            |(c, span)| format!("[{c:?},{span:?}]"));
        writeln!(out, "[{elapsed},{v:?},{d:?},{ink:?},{canvas}]").unwrap();
    }
    let frozen = freeze();
    std::thread::spawn(move || {
        if mode == "wall" || mode == "cpu" {
            assert!(frozen.emit(std::io::sink()).is_err());
            return;
        }
        let mut f = std::fs::File::create_new("journal").unwrap();
        let count = frozen.emit(&mut f).unwrap();
        writeln!(f, "{count}").unwrap();
    }).join().unwrap();
}
