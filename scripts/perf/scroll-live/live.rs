// One launch on the application thread. Workers retain only their own ticket.
use crate::recorder::{Event, Event::*, Frozen, Outcome, Phase, Recorder};
use std::cell::RefCell;
use std::ops::Range;
use std::sync::{Arc, OnceLock, atomic::AtomicBool};
use std::time::Instant;

type Runs = Option<Arc<[[u32; 3]]>>;
type View = [u64; 6];
type Source = (usize, Range<usize>);

#[derive(Clone)]
struct Sink {
    rec: Arc<Recorder>,
    wall: fn() -> Option<Instant>,
    cpu: fn() -> Option<u64>,
}

impl Sink {
    fn send(&self, event: Event, at: Option<Instant>) {
        // A late worker can finish after the clamp. Earlier failures leave
        // holes or a failed cursor, so freeze/emit cannot publish the launch.
        self.rec.record(event, at, self.wall, self.cpu);
    }
}

#[derive(Clone)]
pub(crate) struct Ticket {
    sink: Sink,
    id: u64,
    rev: u64,
    window: Range<usize>,
    flag: Arc<AtomicBool>,
    runs: Arc<OnceLock<Runs>>,
}

impl Ticket {
    pub fn start(&self) { self.sink.send(Start(self.id), None); }

    pub fn finish(&self, ok: bool, spans: impl FnOnce() -> Runs) {
        self.sink.send(Finish(self.id, ok), None);
        let runs = spans();
        assert_eq!(runs.is_some(), ok);
        self.runs.set(runs).unwrap();
    }
}

struct Launch {
    sink: Sink,
    serial: u64,
    active: Option<Ticket>,
    cancelled: bool,
    parent: u64,
    source: Option<Source>,
    step: usize,
    moving: bool,
    view: Option<View>,
}

thread_local! { static STATE: RefCell<Option<Launch>> = const { RefCell::new(None) }; }

pub fn install(on: bool, origin: Option<Instant>, wall: fn() -> Option<Instant>, cpu: fn() -> Option<u64>) {
    let sink = Sink { rec: Recorder::launch(on, origin), wall, cpu };
    assert!(STATE.replace(Some(Launch { sink, serial: 0, active: None, cancelled: false,
        parent: 0, source: None, step: 0, moving: false, view: None })).is_none());
}

fn with<T>(f: impl FnOnce(&mut Launch) -> T) -> T {
    STATE.with_borrow_mut(|s| f(s.as_mut().unwrap()))
}

pub fn installed() -> bool { STATE.with_borrow(Option::is_some) }

pub(crate) fn request(rev: u64, window: Range<usize>, flag: Arc<AtomicBool>) -> Ticket {
    with(|s| {
        s.serial += 1;
        s.cancelled = false;
        let id = s.serial;
        s.sink.send(Request(id, rev, window.start, window.end, s.parent), None);
        let ticket = Ticket { sink: s.sink.clone(), id, rev, window, flag, runs: Arc::default() };
        assert!(s.active.replace(ticket.clone()).is_none());
        ticket
    })
}

pub(crate) fn cancel(flag: &Arc<AtomicBool>) {
    if installed() {
        with(|s| {
            if let Some(t) = &s.active && Arc::ptr_eq(flag, &t.flag) && !s.cancelled {
                s.cancelled = true;
                s.sink.send(Cancel(t.id), None);
            }
        });
    }
}

pub(crate) fn receive(rev: u64, window: &Range<usize>) {
    with(|s| {
        let t = s.active.as_ref().unwrap();
        assert_eq!((t.rev, &t.window), (rev, window));
        s.sink.send(Receive(t.id, rev, t.runs.get().unwrap().clone()), None);
    });
}

pub(crate) fn resync(version: u64, changed: bool, sync: impl FnOnce()) {
    let child = Arc::new(OnceLock::new());
    with(|s| {
        let t = s.active.take().unwrap();
        let outcome = if changed {
            s.source = Some((t.id as usize, t.window));
            Outcome::Accepted
        } else if t.runs.get().unwrap().is_some() { Outcome::Stale } else { Outcome::Cancelled };
        s.parent = t.id;
        s.sink.send(Resync(t.id, version, outcome, child.clone()), None);
    });
    sync();
    with(|s| child.set(s.active.is_some()).unwrap());
}

pub(crate) fn invalidated(notified: bool) {
    with(|s| {
        s.sink.send(Invalidate(s.parent, notified), None);
        s.parent = 0;
    });
}

pub fn dispatch(start: Instant) {
    with(|s| {
        s.step += 1;
        s.moving = true;
        s.view = None;
        s.sink.send(Dispatch, (s.step <= 1000).then_some(start));
    });
}

pub fn movement(before: Range<usize>, after: Range<usize>, moved: bool) {
    with(|s| {
        assert_eq!(before.start, (s.step - 1) * 10);
        assert_eq!(after.start, (s.step * 10).min(10000));
        assert_eq!(moved, s.step <= 1000);
        if !moved { assert_eq!(before, 10000..10001); assert_eq!(before, after); }
    });
}

pub fn prepaint() { with(|s| if s.moving { s.sink.send(Prepaint, None); }); }

pub fn phase(enter: bool, phase: Phase) {
    with(|s| if s.moving && s.step <= 1000 {
        s.sink.send(if enter { Enter(phase) } else { Leave(phase) }, None);
    });
}

pub fn prepare() -> Option<Source> {
    phase(true, Phase::Preparation);
    with(|s| s.source.clone())
}

pub fn prepared() { phase(false, Phase::Preparation); }

pub fn paint() { with(|s| if s.moving { s.sink.send(Paint, None); }); }

pub fn consumed(source: Source, palette: u64, borrowed: usize, output: u64) {
    let (id, w) = source;
    with(|s| s.view = Some([id as u64, w.start as u64, w.end as u64, palette, borrowed as u64, output]));
}

pub fn initial() { with(|s| s.sink.send(Initial(s.view.take().unwrap()), None)); }

pub fn painted(stop: Option<Instant>) {
    with(|s| {
        assert!(s.moving);
        s.sink.send(Painted(s.view.take().unwrap()), stop);
        s.moving = false;
    });
}

pub fn miss() {
    with(|s| {
        s.sink.send(Miss, None);
        s.moving = false;
    });
}

pub fn freeze() -> Frozen {
    with(|s| {
        s.sink.send(Clamp(s.active.as_ref().map_or(0, |t| t.id)), None);
        s.sink.rec.freeze().unwrap()
    })
}

pub fn moving() -> bool { with(|s| s.moving) }

pub struct SyncGuard;
pub fn sync() -> SyncGuard { phase(true, Phase::Sync); SyncGuard }
impl Drop for SyncGuard {
    fn drop(&mut self) { phase(false, Phase::Sync); }
}

#[cfg(test)]
mod controls {
    use super::*;
    use std::sync::atomic::Ordering::Relaxed;
    use std::task::{Poll, Waker};

    #[derive(Default)]
    pub struct Gate(AtomicBool, OnceLock<Waker>);

    thread_local! { static HOLD: RefCell<Option<Arc<Gate>>> = const { RefCell::new(None) }; }
    pub fn hold_worker() -> Option<Arc<Gate>> { HOLD.take() }

    impl Gate {
        pub fn arm() -> Arc<Self> {
            let gate = Arc::new(Self::default());
            HOLD.set(Some(gate.clone()));
            gate
        }
        pub async fn wait(&self) {
            std::future::poll_fn(|cx| {
                let _ = self.1.set(cx.waker().clone());
                if self.0.load(Relaxed) { Poll::Ready(()) } else { Poll::Pending }
            }).await
        }
        pub fn release(&self) {
            self.0.store(true, Relaxed);
            self.1.get().unwrap().wake_by_ref();
        }
    }

    pub fn inspect(f: impl FnOnce(Vec<&Event>)) {
        with(|s| f(s.sink.rec.observed()));
    }
    pub fn take_view() -> Option<View> { with(|s| s.view.take()) }
    pub fn view() -> View { with(|s| s.view.unwrap()) }
}
#[cfg(test)]
pub(crate) use controls::*;
