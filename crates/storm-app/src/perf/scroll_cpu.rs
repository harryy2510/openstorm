//! Outer wall and thread clocks surround the two D14 reads on the GPUI thread.
use std::fmt::Write as _;
use std::io::Write as _;
use std::time::{Duration, Instant};

use gpui_kit::App;
use rustix::time::{ClockId, Timespec, clock_getres, clock_gettime};

use super::{Session, emit};

const LIMIT: usize = 1000;
const TRACE: bool = cfg!(feature = "scroll-work") || cfg!(feature = "type-trace");
const CONTROL: bool = TRACE || cfg!(feature = "idle-journal");
type Paint = [Option<u64>; 3];

fn nanos(d: Duration) -> Option<u64> {
    d.as_nanos().try_into().ok()
}

fn cpu_ns(t: Timespec) -> Option<u64> {
    if !(0..1_000_000_000).contains(&t.tv_nsec) {
        return None;
    }
    nanos(Duration::try_from(t).ok()?)
}

pub(super) struct Recorder {
    rows: Vec<Option<Paint>>,
    overflow: bool,
    resolution: Option<u64>,
    opening: Option<(Instant, Option<u64>)>,
    wall: fn() -> Instant,
    cpu: fn() -> Option<u64>,
}

impl Recorder {
    pub(super) fn from_env(session: Session) -> Option<Self> {
        let enabled = || std::env::var("OPENSTORM_SCROLL_CPU").as_deref() == Ok("1");
        Self::new(Some(session), enabled)
    }

    fn new(session: Option<Session>, enabled: impl FnOnce() -> bool) -> Option<Self> {
        if session != Some(Session::Scroll) || CONTROL || !enabled() {
            return None;
        }
        let tick = clock_getres(ClockId::ThreadCPUTime);
        let resolution = cpu_ns(tick).filter(|&n| n != 0);
        Some(Self::with_resolution(resolution))
    }

    fn with_resolution(resolution: Option<u64>) -> Self {
        Self {
            rows: Vec::with_capacity(LIMIT),
            overflow: false,
            resolution,
            opening: None,
            wall: Instant::now,
            cpu: || cpu_ns(clock_gettime(ClockId::ThreadCPUTime)),
        }
    }

    pub(super) fn begin(&mut self) -> Instant {
        self.opening = Some(((self.wall)(), (self.cpu)()));
        (self.wall)()
    }

    pub(super) fn paint(&mut self, start: Instant) -> Duration {
        let stop = (self.wall)();
        let cpu = (self.cpu)();
        let end = (self.wall)();
        let (outer, first) = self.opening.take().unwrap();
        let elapsed = stop.checked_duration_since(start);
        let excess = start.checked_duration_since(outer).and_then(|before| {
            let after = end.checked_duration_since(stop)?;
            nanos(before.checked_add(after)?)
        });
        let delta = first.and_then(|t| cpu?.checked_sub(t));
        self.push(Some([elapsed.and_then(nanos), delta, excess]));
        // Match Instant::elapsed's D14 behavior, but retain an invalid wall as unknown above.
        elapsed.unwrap_or_default()
    }

    pub(super) fn miss(&mut self) {
        self.opening = None;
        self.push(None);
    }

    fn push(&mut self, row: Option<Paint>) {
        if self.rows.len() == LIMIT {
            self.overflow = true;
        } else {
            self.rows.push(row);
        }
    }

    fn line(&self) -> String {
        if self.overflow {
            return "scroll-cpu-v1 overflow\n".into();
        }
        let mut out = String::from("scroll-cpu-v1 ");
        let hex = |v: Option<u64>| v.map_or_else(|| "?".into(), |n| format!("{n:x}"));
        // Resolution in ns, then absolute error per reading. No accuracy guarantee on host.
        write!(out, "{} ?", hex(self.resolution)).unwrap();
        for (i, row) in self.rows.iter().enumerate() {
            write!(out, " {}", i + 1).unwrap();
            if let Some(fields) = row {
                for &field in fields {
                    write!(out, ":{}", hex(field)).unwrap();
                }
            }
        }
        out.push_str(" end\n");
        out
    }

    pub(super) fn write(self, cx: &App, report: String) {
        cx.background_executor()
            .spawn(async move {
                // A failed or partial write leaves unknown evidence. Keep D14 stdout intact.
                let _ = std::io::stderr().lock().write_all(self.line().as_bytes());
                emit(&report);
                emit(r#"{"event":"end"}"#);
            })
            .detach();
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use gpui_kit::TestAppContext;
    use storm_buffer::Buffer;
    use storm_editor::Editor;

    use super::*;
    use crate::perf::{Driver, Painted, Step, attach, scroll};

    #[gpui_kit::test]
    fn scroll_cpu_steps(cx: &mut TestAppContext) {
        thread_local! {
            static NOW: Cell<Instant> = Cell::new(Instant::now());
            static CPU: Cell<u64> = const { Cell::new(0) };
        }
        CPU.set(0);
        let mut cpu = Recorder::with_resolution(Some(1));
        assert!(cpu.rows.capacity() >= LIMIT);
        cpu.wall = || NOW.get();
        cpu.cpu = || {
            NOW.set(NOW.get() + Duration::from_nanos(101));
            CPU.set(CPU.get() + 42);
            Some(CPU.get())
        };
        cx.update(storm_editor::init);
        let buffer = Buffer::new(&"row\n".repeat(40));
        let (editor, window) = cx.add_window_view(|_, cx| Editor::new(buffer, None, cx));
        let driver = Rc::new(RefCell::new(Driver::new(Session::Scroll)));
        driver.borrow_mut().cpu = Some(cpu);
        editor.update(window, |e, _| attach(e, &driver));
        window.update(|window, cx| {
            let draw = |w: &mut gpui_kit::Window, cx: &mut App| {
                w.refresh();
                w.draw(cx).clear(cx);
            };
            draw(window, cx);
            assert_eq!(driver.borrow_mut().next(), Step::Wait);
            driver.borrow_mut().painted(Painted { highlighted: true });
            for i in 1..=5 {
                assert_eq!(driver.borrow_mut().next(), Step::Scroll);
                scroll(&driver, &editor, cx, || {
                    NOW.set(NOW.get() + Duration::from_nanos(1999 * i));
                });
                if i == 1 || i == 3 {
                    draw(window, cx);
                    draw(window, cx);
                }
            }
            assert_eq!(driver.borrow_mut().next(), Step::Done);
        });
        let d = driver.borrow();
        let report = r#"{"event":"scroll","samples_us":[1,5],"missed":2}"#;
        assert_eq!(d.report(), report);
        let cpu = d.cpu.as_ref().unwrap();
        let expected = [
            Some([Some(1999), Some(42), Some(202)]),
            None,
            Some([Some(5997), Some(42), Some(202)]),
            None,
        ];
        assert_eq!(cpu.rows, expected);
        assert_eq!(CPU.get(), 7 * 42);
        let line = "scroll-cpu-v1 1 ? 1:7cf:2a:ca 2 3:176d:2a:ca 4 end\n";
        assert_eq!(cpu.line(), line);
    }

    #[test]
    fn scroll_cpu_isolation() {
        for session in [
            None,
            Some(Session::ToolScroll),
            Some(Session::Startup),
            Some(Session::Open),
            Some(Session::Type),
            Some(Session::ToolType),
            Some(Session::Search),
            Some(Session::FindInFiles),
            Some(Session::Large),
            Some(Session::PackagedDebug),
        ] {
            assert!(Recorder::new(session, || panic!("read opt-in")).is_none());
        }
        assert!(Recorder::new(Some(Session::Scroll), || false).is_none());
        let enabled = Recorder::new(Some(Session::Scroll), || true);
        let ordinary = !cfg!(feature = "scroll-work") && !cfg!(feature = "type-trace");
        let expected = ordinary && !cfg!(feature = "idle-journal");
        assert_eq!(enabled.is_some(), expected);
    }

    #[test]
    fn scroll_cpu_log() {
        let mut cpu = Recorder::with_resolution(Some(u64::MAX));
        for _ in 0..LIMIT {
            cpu.push(Some([Some(u64::MAX); 3]));
        }
        assert!(cpu.line().len() < 64 * 1024);
        cpu.miss();
        assert_eq!(cpu.rows.len(), LIMIT);
        assert_eq!(cpu.line(), "scroll-cpu-v1 overflow\n");
    }

    #[test]
    fn scroll_cpu_bounds() {
        let mut t = Timespec {
            tv_sec: -1,
            tv_nsec: 999_999_999,
        };
        assert_eq!(cpu_ns(t), None);
        t.tv_sec = 1;
        assert_eq!(cpu_ns(t), Some(1_999_999_999));
        t.tv_sec = i64::MAX;
        assert_eq!(cpu_ns(t), None);
        t.tv_sec = 1;
        t.tv_nsec = 1_000_000_000;
        assert_eq!(cpu_ns(t), None);
        let mut cpu = Recorder::with_resolution(None);
        thread_local! {
            static NOW: Cell<Instant> = Cell::new(Instant::now());
            static STALL: Cell<Duration> = const { Cell::new(Duration::ZERO) };
        }
        let now = NOW.get();
        let gap = Duration::from_secs(3);
        cpu.wall = || NOW.get();
        cpu.cpu = || {
            NOW.set(NOW.get() + STALL.get());
            Some(0)
        };
        for before in [true, false] {
            STALL.set(if before { gap } else { Duration::ZERO });
            let start = cpu.begin();
            STALL.set(if before { Duration::ZERO } else { gap });
            cpu.paint(start);
            let expected = [Some(0), Some(0), Some(3_000_000_000)];
            assert_eq!(cpu.rows.last(), Some(&Some(expected)));
        }
        NOW.set(now);
        cpu.opening = Some((now, Some(u64::MAX)));
        cpu.paint(now + gap);
        assert_eq!(cpu.rows[2].unwrap()[..2], [None, None]);
        cpu.opening = Some((NOW.get() + gap, Some(0)));
        cpu.paint(NOW.get());
        assert_eq!(cpu.rows[3].unwrap()[2], None);
    }
}
