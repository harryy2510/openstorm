use super::*;
use super::super::{Session, on_window_open};
use gpui_kit::{Empty, TestAppContext, WindowHandle};
use std::cell::RefCell;
use std::time::Duration;

const WINDOW: &str = "openstorm-perf {\"event\":\"phase\",\"phase\":\"window\"}\n";
const FRAME: &str = "openstorm-perf {\"event\":\"phase\",\"phase\":\"frame1\"}\n";
const FIRST: &str = "openstorm-perf {\"event\":\"first_frame\"}\n";

struct Run {
    mode: Option<Session>,
    idle: bool,
    destination: Option<PathBuf>,
    now: Instant,
    reads: usize,
    stdout: Vec<u8>,
    flushes: usize,
    write_delay: u64,
    fail: Option<(usize, bool)>, // previous flush count, failure in flush vs write
}

thread_local! {
    static RUN: RefCell<Option<Run>> = const { RefCell::new(None) };
}

fn begin(mode: Option<Session>, idle: bool, path: Option<PathBuf>) {
    WINDOWS.set(0);
    RUN.replace(Some(Run {
        mode, idle, destination: path, now: Instant::now(), reads: 0,
        stdout: Vec::new(), flushes: 0, write_delay: 0, fail: None,
    }));
}

fn run<T>(f: impl FnOnce(&mut Run) -> T) -> T {
    RUN.with_borrow_mut(|r| f(r.as_mut().unwrap()))
}

pub(crate) fn active() -> bool {
    RUN.with_borrow(|r| r.is_some())
}

pub(crate) fn session() -> Option<Option<Session>> {
    active().then(|| run(|r| r.mode))
}

pub(crate) fn idle() -> Option<String> {
    run(|r| r.idle.then(|| "1".into()))
}

pub(super) fn settings() -> Option<Option<Destination>> {
    active().then(|| run(|r| Destination::parse(r.destination.clone()?, "153")))
}

pub(super) fn tick() -> Option<Instant> {
    active().then(|| run(|r| {
        r.reads += 1;
        r.now += Duration::from_nanos(1);
        r.now
    }))
}

pub(crate) struct Output;

impl io::Write for Output {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        run(|r| {
            if r.fail == Some((r.flushes, false)) {
                r.fail = None;
                return Err(io::Error::other("write"));
            }
            if r.flushes == 1 {
                r.now += Duration::from_nanos(std::mem::take(&mut r.write_delay));
            }
            r.stdout.extend_from_slice(data);
            Ok(data.len())
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        run(|r| {
            if r.fail == Some((r.flushes, true)) {
                r.fail = None;
                return Err(io::Error::other("flush"));
            }
            if r.flushes == 1 {
                r.now += Duration::from_nanos(5);
            } else if r.flushes == 2 {
                r.now += Duration::from_nanos(3);
            }
            r.flushes += 1;
            Ok(())
        })
    }
}

fn open(cx: &mut TestAppContext) -> WindowHandle<Empty> {
    cx.add_window(|window, _| {
        let startup = on_window_open(window);
        assert_eq!(startup.is_some(), run(|r| r.mode == Some(Session::Startup)));
        Empty
    })
}

fn step(cx: &mut TestAppContext, handle: WindowHandle<Empty>) {
    handle.update(cx, |_, w, cx| w.simulate_next_frame(cx)).unwrap();
    cx.run_until_parked();
}

fn stdout(lines: &[&str], reads: usize) {
    run(|r| {
        assert_eq!(r.stdout, lines.concat().as_bytes());
        assert_eq!(r.flushes, lines.len());
        assert_eq!(r.reads, reads);
    });
}

#[gpui_kit::test]
async fn startup_callback_order(cx: &mut TestAppContext) {
    for (delay, gap) in [(0, 0), (17, 0), (0, 71), (17, 71)] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("record");
        begin(Some(Session::Startup), false, Some(path.clone()));
        run(|r| r.write_delay = delay);
        let window = open(cx);
        stdout(&[WINDOW], 1);
        step(cx, window);
        stdout(&[WINDOW, FRAME], 5);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        run(|r| r.now += Duration::from_nanos(gap));
        step(cx, window);
        stdout(&[WINDOW, FRAME, FIRST], 8);
        let after = 8 + delay;
        let entry = after + 2 + gap;
        let expected = format!("[1,153,{},0,1,2,{after},{},{entry},{},{}]\n",
                               std::process::id(), after + 1, entry + 1, entry + 5);
        assert_eq!(fs::read(&path).unwrap(), expected.as_bytes());
        step(cx, window);
        stdout(&[WINDOW, FRAME, FIRST], 8);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
    for failure in [(1, false), (1, true), (2, false), (2, true)] {
        let dir = tempfile::tempdir().unwrap();
        begin(Some(Session::Startup), false, Some(dir.path().join("record")));
        run(|r| r.fail = Some(failure));
        let window = open(cx);
        step(cx, window);
        step(cx, window);
        assert_eq!(run(|r| r.reads), 8);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
    RUN.replace(None);
}

#[gpui_kit::test]
async fn startup_callback_isolation(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("record");
    let startup = Some(Session::Startup);
    // Off and warmup children both receive neither setting.
    for (mode, idle, configured) in [
        (startup, false, false), (startup, true, true),
        (Some(Session::Open), false, true), (None, false, true),
    ] {
        begin(mode, idle, configured.then(|| path.clone()));
        let window = open(cx);
        step(cx, window);
        step(cx, window);
        if idle {
            // Empty has no launcher root. The ordinary idle hook reports that error.
            stdout(&[WINDOW, FRAME, "openstorm-perf {\"event\":\"first_frame\",\"idle_focus\":true}\n",
                     "openstorm-perf {\"event\":\"error\",\"message\":\"startup window missing\"}\n"], 0);
        } else if mode == startup {
            stdout(&[WINDOW, FRAME, FIRST], 0);
        } else {
            stdout(&[], 0);
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
    begin(startup, false, Some(path.clone()));
    let first = open(cx);
    step(cx, first);
    let other = open(cx);
    step(cx, other);
    step(cx, other);
    stdout(&[WINDOW, FRAME, WINDOW, FRAME, FIRST], 5);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    step(cx, first);
    stdout(&[WINDOW, FRAME, WINDOW, FRAME, FIRST, FIRST], 8);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);

    begin(startup, false, Some(path.clone()));
    let only = open(cx);
    step(cx, only);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    step(cx, only);
    stdout(&[WINDOW, FRAME, FIRST], 8);
    let bytes = fs::read(&path).unwrap();
    assert!(bytes.len() <= 256);
    assert_eq!(bytes, format!("[1,153,{},0,1,2,8,9,10,11,15]\n", std::process::id()).as_bytes());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    for bad in ["", "+1", "0", "01", "18446744073709551616"] {
        assert!(Destination::parse(path.clone(), bad).is_none());
    }
    assert!(Destination::parse("relative".into(), "1").is_none());
    RUN.replace(None);
}
