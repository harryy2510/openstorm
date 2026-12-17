//! Idle-only, bounded trace. No in-process sampling timer.
use core_foundation_sys::{base::CFRelease, runloop::*};
use std::{ffi::c_void, io::Write, panic::Location, ptr, sync::{Mutex, OnceLock}};

struct Row {
    source: &'static str,
    site: Option<&'static Location<'static>>,
    tick: u64,
    cpu: i64,
    end: u64,
    end_cpu: i64,
    pthread: usize,
    thread_id: u64,
    main: bool,
    named: i32,
}

const LIMIT: usize = 32768;
static TRACE: OnceLock<Mutex<(Vec<Row>, usize)>> = OnceLock::new();

fn stamp() -> (u64, i64) {
    // SAFETY: Mach time takes no pointers. The thread clock writes a valid timespec.
    unsafe {
        let tick = libc::mach_absolute_time();
        let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        let cpu = if libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) == 0 {
            ts.tv_sec * 1_000_000_000 + ts.tv_nsec
        } else { -1 };
        (tick, cpu)
    }
}

fn record(source: &'static str, site: Option<&'static Location<'static>>, start: Option<(u64, i64)>) {
    let (end, end_cpu) = stamp();
    let (tick, cpu) = start.unwrap_or((end, end_cpu));
    // SAFETY: both calls query the current thread without any pointer arguments.
    let (pthread, main) = unsafe { (libc::pthread_self() as usize, libc::pthread_main_np() != 0) };
    let mut thread_id = 0;
    // SAFETY: the current pthread is live and the output is a writable u64.
    if unsafe { libc::pthread_threadid_np(libc::pthread_self(), &mut thread_id) } != 0 {
        thread_id = 0;
    }
    let named = if site.is_some() {
        let mut name = [0; 64];
        // SAFETY: the name buffer is writable for its whole length and the thread is live.
        let rc = unsafe { libc::pthread_getname_np(libc::pthread_self(), name.as_mut_ptr(), name.len()) };
        if rc != 0 { -1 } else { i32::from(name[0] != 0) }
    } else { -1 };
    if let Some(trace) = TRACE.get() {
        let mut rows = trace.lock().unwrap_or_else(|e| e.into_inner());
        if rows.0.len() < LIMIT {
            rows.0.push(Row {source, site, tick, cpu, end, end_cpu, pthread, thread_id, main, named});
        } else {
            rows.1 += 1;
        }
    }
}

pub fn mark(source: &'static str) {
    if TRACE.get().is_some() { record(source, None, None); }
}

pub(crate) fn begin() -> Option<(u64, i64)> { TRACE.get().map(|_| stamp()) }

pub(crate) fn done(site: &'static Location<'static>, start: Option<(u64, i64)>) {
    if start.is_some() { record("dispatch", Some(site), start); }
}

extern "C" fn activity(_: CFRunLoopObserverRef, phase: CFRunLoopActivity, _: *mut c_void) {
    mark(if phase == kCFRunLoopAfterWaiting { "awake" } else { "sleep" });
}

pub fn boundary(label: &'static str) {
    if TRACE.get().is_none() { return; }
    mark(label);
    let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v0>::uninit();
    let tick = stamp().0;
    // SAFETY: the public v0 flavor matches the allocated buffer and only this process is read.
    let rc = unsafe { libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V0, usage.as_mut_ptr().cast()) };
    let end = stamp().0;
    if rc == 0 {
        // SAFETY: proc_pid_rusage initialized the v0 record on success.
        let u = unsafe { usage.assume_init() };
        eprintln!("age_rusage {label} {tick} {end} {} {} {} {} {}", u.ri_proc_start_abstime,
                  u.ri_interrupt_wkups, u.ri_pkg_idle_wkups, u.ri_user_time, u.ri_system_time);
    } else {
        eprintln!("age_rusage {label} unavailable {rc}");
    }
}

pub fn init() {
    if std::env::var("OPENSTORM_PERF_IDLE_FOCUS").as_deref() != Ok("1") { return; }
    eprintln!("age_pid {}", std::process::id());
    let _ = TRACE.set(Mutex::new((Vec::with_capacity(LIMIT), 0)));
    boundary("main");
    // SAFETY: called on the main thread, with default allocator and no context.
    // The main run loop retains the observer and the callback has static lifetime.
    unsafe {
        let obs = CFRunLoopObserverCreate(ptr::null(), kCFRunLoopAfterWaiting | kCFRunLoopBeforeWaiting,
                                          1, 0, activity, ptr::null_mut());
        assert!(!obs.is_null());
        CFRunLoopAddObserver(CFRunLoopGetMain(), obs, kCFRunLoopCommonModes);
        CFRelease(obs.cast());
    }
}

pub fn dump() {
    let Some(trace) = TRACE.get() else { return };
    boundary("finish");
    let (rows, lost) = {
        let mut state = trace.lock().unwrap_or_else(|e| e.into_inner());
        (std::mem::take(&mut state.0), state.1)
    };
    let mut out = std::io::BufWriter::new(std::io::stderr().lock());
    for r in &rows {
        write!(out, "age {} {} {} {} {} {} {} {} {} ", r.source, r.tick, r.cpu, r.end, r.end_cpu,
               r.pthread, r.main, r.named, r.thread_id).unwrap();
        if let Some(site) = r.site { write!(out, "{site}").unwrap(); }
        writeln!(out).unwrap();
    }
    writeln!(out, "age_end {} {lost}", rows.len()).unwrap();
    out.flush().unwrap();
}
