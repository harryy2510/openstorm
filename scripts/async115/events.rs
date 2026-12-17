// One disposable process per trace. Retain all jobs, including initial color
// acquisition, through a foreground cutoff. Never wait for a job to finish.
use rustix::time::{ClockId, clock_gettime};
use std::sync::{LazyLock, Mutex, atomic::{AtomicUsize, Ordering}};
use std::time::{Duration, Instant};

pub type Row = (&'static str, usize, u64, u64, [usize; 6]);
const LIMIT: usize = 32768;
static ZERO: LazyLock<Instant> = LazyLock::new(Instant::now);
static EVENTS: LazyLock<Mutex<Option<Vec<Row>>>> =
    LazyLock::new(|| Mutex::new(Some(Vec::with_capacity(LIMIT))));
static NEXT: AtomicUsize = AtomicUsize::new(1);

pub fn id() -> usize {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    assert!(n <= 4096);
    n
}

pub fn cpu() -> u64 {
    Duration::try_from(clock_gettime(ClockId::ThreadCPUTime)).unwrap().as_nanos() as u64
}

pub fn at(name: &'static str, id: usize, time: Instant, fields: [usize; 6]) {
    let elapsed = time.checked_duration_since(*ZERO).unwrap().as_nanos() as u64;
    let used = cpu();
    if let Some(rows) = EVENTS.lock().unwrap().as_mut() {
        assert!(rows.len() < LIMIT);
        rows.push((name, id, elapsed, used, fields));
    }
}

pub fn mark(name: &'static str, id: usize, fields: [usize; 6]) {
    LazyLock::force(&ZERO);
    at(name, id, Instant::now(), fields);
}

pub fn close() -> Vec<Row> {
    let mut rows = EVENTS.lock().unwrap().take().unwrap();
    rows.push(("cut", 0, ZERO.elapsed().as_nanos() as u64, cpu(), [0; 6]));
    rows
}
