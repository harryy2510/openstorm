//! Single focused launch only. No timer, logging or allocation on the event path.
use core_foundation_sys::{base::CFRelease, runloop::*};
use std::{ffi::c_void, io::Write, ptr, sync::{Mutex, OnceLock, atomic::{AtomicBool, AtomicUsize, Ordering}}};

struct Edge {
    id: i32,
    depth: usize,
    before: u64,
    after: u64,
    cpu: i64,
    tid: u64,
    main: i32,
}

#[derive(Default)]
struct Lane {
    depth: usize,
    rows: Vec<Edge>,
}

static LANES: OnceLock<Vec<Mutex<Lane>>> = OnceLock::new();
static ON: AtomicBool = AtomicBool::new(false);
static NEXT: AtomicUsize = AtomicUsize::new(0);
static LOST: AtomicUsize = AtomicUsize::new(0);
thread_local! { static SLOT: usize = NEXT.fetch_add(1, Ordering::Relaxed); }

fn identity() -> (u64, i32) {
    let mut tid = 0;
    // SAFETY: the calling pthread is live and tid is writable.
    unsafe {
        if libc::pthread_threadid_np(libc::pthread_self(), &mut tid) != 0 { tid = 0; }
        (tid, libc::pthread_main_np())
    }
}

pub fn mark(id: i32) {
    if !ON.load(Ordering::Acquire) { return; }
    let Some(lane) = LANES.get().and_then(|v| v.get(SLOT.with(|s| *s))) else {
        LOST.fetch_add(1, Ordering::Relaxed);
        return;
    };
    let mut lane = lane.lock().unwrap_or_else(|e| e.into_inner());
    if !ON.load(Ordering::Acquire) { return; }
    if lane.rows.len() == lane.rows.capacity() {
        LOST.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let (tid, main) = identity();
    // SAFETY: Mach time takes no pointers and the clock writes one valid timespec.
    let (before, cpu, after) = unsafe {
        let before = libc::mach_absolute_time();
        let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        let cpu = if libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) == 0 {
            t.tv_sec * 1_000_000_000 + t.tv_nsec
        } else { -1 };
        (before, cpu, libc::mach_absolute_time())
    };
    if id < 0 { lane.depth = lane.depth.saturating_sub(1); }
    let depth = lane.depth;
    lane.rows.push(Edge {id, depth, before, after, cpu, tid, main});
    if matches!(id, 1..=9 | 13..=15) { lane.depth += 1; }
}

pub struct Span(i32);
impl Drop for Span {
    fn drop(&mut self) { mark(-self.0); }
}

pub fn span(id: i32) -> Span {
    mark(id);
    Span(id)
}

extern "C" fn activity(_: CFRunLoopObserverRef, phase: CFRunLoopActivity, _: *mut c_void) {
    mark(100 + phase as i32);
}

pub fn init() {
    if std::env::var("OPENSTORM_PERF_IDLE_FOCUS").as_deref() != Ok("1") { return; }
    let (tid, main) = identity();
    assert_eq!(main, 1);
    let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v0>::uninit();
    // SAFETY: v0 matches the output allocation. Read only on success.
    let start = unsafe {
        assert_eq!(libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V0, usage.as_mut_ptr().cast()), 0);
        usage.assume_init().ri_proc_start_abstime
    };
    eprintln!("native_start {} {tid} {start}", std::process::id());
    LANES.get_or_init(|| (0..128).map(|i| Mutex::new(Lane {
        depth: 0, rows: Vec::with_capacity(if i == 0 { 65536 } else { 2048 }),
    })).collect());
    ON.store(true, Ordering::Release);
    mark(12);
    // SAFETY: static callback on the main run loop, no context. Adding retains the observer.
    unsafe {
        let mask = kCFRunLoopEntry | kCFRunLoopExit | kCFRunLoopBeforeTimers |
            kCFRunLoopBeforeSources | kCFRunLoopAfterWaiting | kCFRunLoopBeforeWaiting;
        let obs = CFRunLoopObserverCreate(ptr::null(), mask, 1, 0, activity, ptr::null_mut());
        assert!(!obs.is_null());
        CFRunLoopAddObserver(CFRunLoopGetMain(), obs, kCFRunLoopCommonModes);
        CFRelease(obs.cast());
    }
}

pub fn dump() {
    let Some(lanes) = LANES.get() else { return };
    mark(11);
    ON.store(false, Ordering::Release);
    let mut out = std::io::BufWriter::new(std::io::stderr().lock());
    let mut count = 0;
    for lane in lanes {
        let lane = lane.lock().unwrap_or_else(|e| e.into_inner());
        for r in &lane.rows {
            writeln!(out, "native {} {} {} {} {} {} {}", r.id, r.depth,
                     r.before, r.after, r.cpu, r.tid, r.main).unwrap();
        }
        count += lane.rows.len();
    }
    writeln!(out, "native_end {count} {}", LOST.load(Ordering::Relaxed)).unwrap();
    out.flush().unwrap();
}
