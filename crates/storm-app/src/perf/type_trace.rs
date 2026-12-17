//! Type-only diagnostic. Missing paints stay null when Driver::next retires the key.
use std::cell::RefCell;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::App;
use rustix::time::{ClockId, clock_gettime};
use serde_json::{Value, json};

use super::{Driver, KEYSTROKES, Session, emit};

#[derive(Clone, Copy)]
pub(super) struct Stamp {
    pub(super) wall: Instant,
    thread: Duration,
    process: Duration,
}

impl Stamp {
    fn read() -> Self {
        #[cfg(test)]
        tests::READS.set(tests::READS.get() + 1);
        Self::reading(Instant::now(), |id| {
            Duration::try_from(clock_gettime(id)).expect("nonnegative CPU time")
        })
    }

    fn reading(wall: Instant, cpu: impl Fn(ClockId) -> Duration) -> Self {
        Self {
            wall,
            thread: cpu(ClockId::ThreadCPUTime),
            process: cpu(ClockId::ProcessCPUTime),
        }
    }

    fn nanos(self, origin: Instant) -> [u64; 3] {
        let wall = self.wall.checked_duration_since(origin).unwrap();
        [wall, self.thread, self.process].map(|d| d.as_nanos().try_into().unwrap())
    }
}

struct Key {
    ordinal: usize,
    start: Stamp,
    returned: Option<Stamp>,
    paint_before_return: bool,
    paint: Option<(Stamp, Duration)>,
}

pub(super) struct Trace {
    path: PathBuf,
    clock: fn() -> Stamp,
    keys: Vec<Key>,
}

impl Trace {
    pub(super) fn from_env(session: Session) -> Option<Self> {
        let output = || std::env::var_os("OPENSTORM_TYPE_TRACE").map(PathBuf::from);
        Self::new(session, output)
    }

    fn new(session: Session, output: impl FnOnce() -> Option<PathBuf>) -> Option<Self> {
        if session != Session::Type {
            return None;
        }
        let path = output().filter(|p| !p.as_os_str().is_empty())?;
        Some(Self {
            path,
            clock: Stamp::read,
            keys: Vec::with_capacity(KEYSTROKES),
        })
    }

    pub(super) fn stamp(&self) -> Stamp {
        (self.clock)()
    }

    pub(super) fn paint(&mut self, stamp: Stamp, elapsed: Duration, before_return: bool) {
        let key = self.keys.last_mut().unwrap();
        key.paint_before_return = before_return;
        key.paint = Some((stamp, elapsed));
    }

    fn data(&self) -> Value {
        let origin = self.keys[0].start.wall;
        let keys: Vec<_> = self
            .keys
            .iter()
            .map(|key| {
                json!({
                    "ordinal": key.ordinal,
                    "start": key.start.nanos(origin),
                    "returned": key.returned.unwrap().nanos(origin),
                    "paint_before_return": key.paint_before_return,
                    "paint": key.paint.map(|(stamp, _)| stamp.nanos(origin)),
                    "d14_ns": key.paint.map(|(_, elapsed)| elapsed.as_nanos()),
                })
            })
            .collect();
        json!({"pid": std::process::id(), "path": self.path, "keys": keys})
    }
}

// Release the driver borrow before calling GPUI.
pub(super) fn dispatch<T>(driver: &RefCell<Driver>, send: impl FnOnce() -> T) -> T {
    let recording = {
        let mut driver = driver.borrow_mut();
        let typed = driver.typed;
        if let Some(trace) = &mut driver.typing {
            let start = (trace.clock)();
            let index = trace.keys.len();
            trace.keys.push(Key {
                ordinal: typed - 1,
                start,
                returned: None,
                paint_before_return: false,
                paint: None,
            });
            let clock = trace.clock;
            driver.pending = Some(start.wall);
            Some((index, clock))
        } else {
            driver.pending = Some(Instant::now());
            None
        }
    };
    let result = send();
    if let Some((index, read)) = recording {
        let returned = read();
        driver.borrow_mut().typing.as_mut().unwrap().keys[index].returned = Some(returned);
    }
    result
}

pub(super) fn write(driver: &mut Driver, cx: &App) -> bool {
    let Some(trace) = driver.typing.take() else {
        return false;
    };
    let report = driver.report();
    cx.background_executor()
        .spawn(async move {
            let data = trace.data();
            if let Err(error) = std::fs::write(&trace.path, data.to_string()) {
                eprintln!("type trace: {error}");
                emit(r#"{"event":"error"}"#);
                return;
            }
            emit(&report);
            emit(r#"{"event":"end"}"#);
        })
        .detach();
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::perf::{Painted, Step, typing::frame};
    use gpui_kit::TestAppContext;
    use std::cell::Cell;

    thread_local! {
        pub(super) static READS: Cell<usize> = const { Cell::new(0) };
        static NOW: Cell<Option<(Instant, u64, u64)>> = const { Cell::new(None) };
    }

    #[gpui_kit::test]
    fn type_trace_phases(cx: &mut TestAppContext) {
        let origin = Instant::now();
        let set = |wall, thread, process| {
            let at = origin + Duration::from_nanos(wall);
            NOW.set(Some((at, thread, process)));
        };
        let mut driver = Driver::new(Session::Type);
        let mut trace = Trace::new(Session::Type, || Some("trace".into())).unwrap();
        trace.clock = || {
            let (wall, thread, process) = NOW.take().expect("unexpected clock read");
            Stamp::reading(wall, |id| match id {
                ClockId::ThreadCPUTime => Duration::from_nanos(thread),
                ClockId::ProcessCPUTime => Duration::from_nanos(process),
                _ => panic!("unexpected CPU clock"),
            })
        };
        driver.typing = Some(trace);
        driver.text.truncate(7);
        let driver = RefCell::new(driver);
        assert_eq!(driver.borrow_mut().next(), Step::Wait);
        driver.borrow_mut().painted(Painted { highlighted: true });
        for i in 0..7 {
            let Step::Type(c) = driver.borrow_mut().next() else {
                panic!("expected key");
            };
            let caret = i as usize;
            driver.borrow_mut().expect_key(Some((i, caret)), c);
            let paint = || {
                driver
                    .borrow_mut()
                    .view(frame(i + 1, caret + 1, c), || panic!("ordinary clock"));
            };
            let base = i * 100_000;
            set(base, base + 10, base + 20);
            dispatch(&driver, || {
                assert!(NOW.get().is_none());
                driver.borrow_mut().painted(Painted { highlighted: true });
                driver.borrow_mut().view(frame(i, caret, c), Instant::now);
                // Key five paints inside dispatch but is ultimately unhandled.
                if matches!(i, 0 | 3 | 5) {
                    set(base + 950, base + 10, base + 2020);
                    paint();
                    paint();
                }
                // Delay and dispatch pass without charging the UI thread.
                set(base + 1500, base + 10, base + 3020);
            });
            assert!(NOW.get().is_none());
            driver
                .borrow_mut()
                .confirm_key(i != 5, Some((i + 1, caret + 1)));
            if i == 2 || i == 4 {
                set(base + 2700, base + 810, base + 5020);
                paint();
                paint();
            }
        }
        let mut driver = driver.into_inner();
        assert_eq!(driver.next(), Step::Done);
        assert_eq!(driver.missed, 3);
        assert_eq!(driver.samples_us, [0, 2, 0, 2]);
        let data = driver.typing.unwrap().data();
        let keys = data["keys"].as_array().unwrap();
        assert_eq!(keys.len(), 7);
        for (i, key) in keys.iter().enumerate() {
            assert_eq!(key["ordinal"], i);
            let delta = |a: &str, b: &str| {
                let ns = |name: &str, j: usize| key[name][j].as_u64().unwrap();
                [0, 1, 2].map(|j| ns(b, j) - ns(a, j))
            };
            assert_eq!(delta("start", "returned"), [1500, 0, 3000]);
            assert_eq!(key["paint_before_return"], i == 0 || i == 3);
            if i == 0 || i == 3 {
                assert_eq!(delta("start", "paint"), [950, 0, 2000]);
                assert_eq!(delta("paint", "returned"), [550, 0, 1000]);
                assert_eq!(key["d14_ns"], 950);
            } else if i == 2 || i == 4 {
                assert_eq!(delta("returned", "paint"), [1200, 800, 2000]);
                assert_eq!(key["d14_ns"], 2700);
            } else {
                assert!(key["paint"].is_null() && key["d14_ns"].is_null());
            }
        }

        READS.set(0);
        for session in [Session::Type, Session::ToolType, Session::Scroll] {
            let mut off = Driver::new(session);
            off.typing = Trace::new(session, || {
                assert_eq!(session, Session::Type);
                Some(PathBuf::new())
            });
            if session != Session::Scroll {
                off.expect_key(Some((0, 0)), 'x');
            }
            let off = RefCell::new(off);
            dispatch(&off, || {});
            let mut off = off.into_inner();
            off.painted(Painted { highlighted: true });
            off.confirm_key(true, Some((1, 1)));
            off.view(frame(1, 1, 'x'), Instant::now);
            assert!(off.typing.is_none());
            assert!(!cx.update(|cx| write(&mut off, cx)));
            assert_eq!(off.samples_us.len(), 1);
            assert_eq!(READS.get(), 0);
        }
    }
}
