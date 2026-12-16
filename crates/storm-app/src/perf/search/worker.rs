//! One Find in Files session per process. Track worker lifetimes even before
//! the query begins, without retaining a history or waiting for jobs to finish.

use std::io;
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

use rustix::time::{ClockId, clock_gettime};

use super::Session;

static JOBS: LazyLock<Mutex<Jobs>> = LazyLock::new(Mutex::default);
static RECORD: OnceLock<Record> = OnceLock::new();

pub(crate) enum Scan {
    Index,
    Git,
}

// Production observes the process session. Tests can drive these same worker
// boundaries without setting process-wide environment variables.
#[derive(Default)]
pub(crate) struct Observer {
    #[cfg(test)]
    isolated: Option<std::sync::Arc<tests::Timeline>>,
}

impl Observer {
    fn jobs(&self) -> Option<&Mutex<Jobs>> {
        #[cfg(test)]
        if let Some(timeline) = &self.isolated {
            return Some(&timeline.jobs);
        }
        if Session::from_env() == Some(Session::FindInFiles) {
            Some(&JOBS)
        } else {
            None
        }
    }

    fn now(&self) -> Instant {
        #[cfg(test)]
        if let Some(timeline) = &self.isolated {
            return timeline.now();
        }
        Instant::now()
    }
}

impl Scan {
    pub(crate) fn start(self, observer: &Observer) -> Option<impl Drop> {
        Some(enter(observer.jobs()?, self, move || observer.now()))
    }
}

#[derive(Default)]
struct Jobs {
    running: [usize; 2],
    last: Option<Instant>,
    overlap: [Overlap; 2],
}

#[derive(Clone, Copy, Default)]
struct Overlap {
    jobs: usize,
    busy: Duration,
}

impl Jobs {
    // At every boundary charge the preceding interval once per busy kind,
    // even if an old cancelled worker and its replacement ran together.
    fn advance(&mut self, now: Instant) {
        if let Some(last) = &mut self.last {
            for (count, overlap) in self.running.iter().zip(&mut self.overlap) {
                if *count > 0 {
                    overlap.busy += now - *last;
                }
            }
            *last = now;
        }
    }

    fn begin(&mut self, now: Instant) {
        self.last = Some(now);
        self.overlap = self.running.map(|jobs| Overlap {
            jobs,
            busy: Duration::ZERO,
        });
    }

    fn end(&mut self, now: Instant) -> [Overlap; 2] {
        self.advance(now);
        self.last = None;
        self.overlap
    }
}

struct Running<'a, F: Fn() -> Instant> {
    jobs: &'a Mutex<Jobs>,
    kind: usize,
    now: F,
}

fn enter(jobs: &Mutex<Jobs>, scan: Scan, now: impl Fn() -> Instant) -> impl Drop {
    let kind = scan as usize;
    let mut state = jobs.lock().unwrap();
    state.advance(now());
    state.running[kind] += 1;
    if state.last.is_some() {
        state.overlap[kind].jobs += 1;
    }
    Running { jobs, kind, now }
}

impl<F: Fn() -> Instant> Drop for Running<'_, F> {
    fn drop(&mut self) {
        let mut state = self.jobs.lock().unwrap();
        state.advance((self.now)());
        state.running[self.kind] -= 1;
    }
}

struct Reading {
    at: Instant,
    thread: Duration,
    process: Duration,
}

fn read() -> Reading {
    reading(Instant::now(), |id| {
        Duration::try_from(clock_gettime(id)).expect("nonnegative CPU time")
    })
}

fn reading(at: Instant, cpu: impl Fn(ClockId) -> Duration) -> Reading {
    Reading {
        at,
        thread: cpu(ClockId::ThreadCPUTime),
        process: cpu(ClockId::ProcessCPUTime),
    }
}

struct Record {
    elapsed: Duration,
    thread: Duration,
    process: Duration,
    overlap: [Overlap; 2],
}

impl Record {
    fn line(&self) -> String {
        let [index, git] = self.overlap;
        format!(
            "find_worker elapsed_us={} thread_cpu_us={} process_cpu_us={} \
             index_jobs={} index_overlap_us={} git_jobs={} git_overlap_us={}",
            self.elapsed.as_micros(),
            self.thread.as_micros(),
            self.process.as_micros(),
            index.jobs,
            index.busy.as_micros(),
            git.jobs,
            git.busy.as_micros(),
        )
    }
}

fn bracket<T>(
    jobs: &Mutex<Jobs>,
    mut clock: impl FnMut() -> Reading,
    search: impl FnOnce() -> T,
) -> (T, Record) {
    // Serialize the endpoint readings with scan transitions only. No lock is
    // held while searching or doing project work.
    let start = {
        let mut state = jobs.lock().unwrap();
        let start = clock();
        state.begin(start.at);
        start
    };
    let result = search();
    let mut state = jobs.lock().unwrap();
    let end = clock();
    let record = Record {
        elapsed: end.at - start.at,
        thread: end.thread.saturating_sub(start.thread),
        process: end.process.saturating_sub(start.process),
        overlap: state.end(end.at),
    };
    (result, record)
}

pub(super) fn measure(search: impl FnOnce() -> io::Result<u64>) -> io::Result<u64> {
    let (result, record) = bracket(&JOBS, read, search);
    let _ = RECORD.set(record);
    result
}

pub(super) fn emit_record() {
    if let Some(record) = RECORD.get() {
        eprintln!("{}", record.line());
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::Arc;
    use std::task::{Context, Waker};
    use std::thread;

    use gpui_kit::TestAppContext;

    use crate::git_panel::{SCAN_DELAY, git_worker};
    use crate::search_picker::index_worker;

    use super::*;

    fn us(value: u64) -> Duration {
        Duration::from_micros(value)
    }

    #[test]
    fn find_worker_clocks() {
        let worker = thread::current().id();
        let phase = Cell::new(0);
        let origin = Instant::now();
        let clock = || {
            assert_eq!(thread::current().id(), worker);
            let (elapsed, thread, process) = match phase.get() {
                0 => (10, 25, 100),
                2 => (85, 40, 211),
                _ => panic!("read outside the two worker endpoints"),
            };
            phase.set(phase.get() + 1);
            reading(origin + us(elapsed), |id| match id {
                ClockId::ThreadCPUTime => us(thread),
                ClockId::ProcessCPUTime => us(process),
                _ => panic!("unexpected CPU clock"),
            })
        };
        let (sample, record) = bracket(&Mutex::default(), clock, || {
            assert_eq!(thread::current().id(), worker);
            assert_eq!(phase.replace(2), 1);
            60
        });
        assert_eq!(phase.get(), 3);
        assert_eq!(sample, 60);
        assert_eq!(
            record.line(),
            "find_worker elapsed_us=75 thread_cpu_us=15 process_cpu_us=111 \
             index_jobs=0 index_overlap_us=0 git_jobs=0 git_overlap_us=0"
        );
    }

    #[test]
    fn find_real_clocks() {
        let before = read();
        for n in 0..100_000 {
            std::hint::black_box(n);
        }
        let after = read();
        assert!(after.at >= before.at);
        assert!(after.thread > before.thread);
        assert!(after.process > before.process);
    }

    pub(super) struct Timeline {
        pub(super) jobs: Mutex<Jobs>,
        time: Mutex<Instant>,
    }

    impl Timeline {
        fn observer(self: &Arc<Self>) -> Observer {
            Observer {
                isolated: Some(Arc::clone(self)),
            }
        }

        pub(super) fn now(&self) -> Instant {
            *self.time.lock().unwrap()
        }

        fn advance(&self, micros: u64) {
            *self.time.lock().unwrap() += us(micros);
        }

        fn sample(&self, work: impl FnOnce()) -> [(usize, Duration); 2] {
            let clock = || reading(self.now(), |_| Duration::ZERO);
            let (_, record) = bracket(&self.jobs, clock, work);
            record.overlap.map(|job| (job.jobs, job.busy))
        }
    }

    #[gpui_kit::test]
    async fn find_overlap_workers(cx: &mut TestAppContext) {
        let timeline = Arc::new(Timeline {
            jobs: Mutex::default(),
            time: Mutex::new(Instant::now()),
        });
        let idle = [(0, Duration::ZERO); 2];
        let executor = &cx.background_executor;
        let cancel = storm_search::Cancel::new();
        let index = Arc::clone(&timeline);
        let work = index_worker(executor, timeline.observer(), move || {
            index.advance(2);
            // A query starts during the scan. Cancellation does not end the
            // worker until it returns, even if the query ends first.
            let overlap = index.sample(|| {
                index.advance(3);
                cancel.cancel();
                index.advance(4);
            });
            assert_eq!(overlap, [(1, us(7)), (0, us(0))]);
            index.advance(5);
            assert!(cancel.is_cancelled());
            Err::<(), _>(io::ErrorKind::Interrupted)
        });
        assert_eq!(timeline.sample(|| timeline.advance(8)), idle);
        cx.run_until_parked();
        assert_eq!(work.await, Err(io::ErrorKind::Interrupted));
        assert_eq!(timeline.sample(|| timeline.advance(9)), idle);

        let git = Arc::clone(&timeline);
        let work = git_worker(executor, timeline.observer(), move || {
            assert_eq!(git.jobs.lock().unwrap().running, [0, 1]);
            git.advance(11);
            Err::<(), _>(storm_git::Error::NotRepository)
        });
        let mut work = std::pin::pin!(work);
        // Drive the foreground future separately so the timer can finish
        // without also polling the dispatched background scan.
        let mut poll = || work.as_mut().poll(&mut Context::from_waker(Waker::noop()));
        assert!(poll().is_pending());
        cx.run_until_parked();
        assert_eq!(timeline.sample(|| timeline.advance(10)), idle);
        executor.advance_clock(SCAN_DELAY);
        cx.run_until_parked();
        assert!(poll().is_pending());
        assert_eq!(timeline.sample(|| timeline.advance(12)), idle);
        let overlap = timeline.sample(|| {
            timeline.advance(13);
            cx.run_until_parked();
            timeline.advance(14);
        });
        assert_eq!(overlap, [(0, us(0)), (1, us(11))]);
        assert!(matches!(work.await, Err(storm_git::Error::NotRepository)));
        assert_eq!(timeline.sample(|| timeline.advance(15)), idle);
    }

    #[test]
    fn find_overlap() {
        let jobs = Mutex::default();
        let origin = Instant::now();
        let tick = Cell::new(0);
        let now = || origin + us(tick.get());
        let clock = || Reading {
            at: now(),
            thread: Duration::ZERO,
            process: Duration::ZERO,
        };
        let finished = enter(&jobs, Scan::Git, now);
        tick.set(2);
        drop(finished);
        let spanning = enter(&jobs, Scan::Index, now);
        tick.set(5);
        let (_, record) = bracket(&jobs, clock, || {
            tick.set(9);
            let cancelled = enter(&jobs, Scan::Git, now);
            tick.set(11);
            let replacement = enter(&jobs, Scan::Git, now);
            tick.set(12);
            drop(cancelled);
            tick.set(16);
            drop(replacement);
            tick.set(21);
        });
        tick.set(25);
        drop(spanning);
        assert_eq!(
            record.line(),
            "find_worker elapsed_us=16 thread_cpu_us=0 process_cpu_us=0 \
             index_jobs=1 index_overlap_us=16 git_jobs=2 git_overlap_us=7"
        );
        let (_, next) = bracket(&jobs, clock, || tick.set(30));
        assert!(next.overlap.iter().all(|job| job.jobs == 0));

        let interrupted = || -> io::Result<()> {
            let _scan = enter(&jobs, Scan::Index, now);
            tick.set(35);
            Err(io::ErrorKind::Interrupted.into())
        };
        let (_, record) = bracket(&jobs, clock, || {
            let error = interrupted().unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::Interrupted);
            tick.set(40);
        });
        assert_eq!(record.overlap[0].busy, us(5));
    }
}
