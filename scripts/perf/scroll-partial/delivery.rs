//! Single-editor foreground probe for disposable builds. Install before the
//! first request. Move the finished tape to a worker for decoding and export.
use std::cell::RefCell;
use std::ops::Range;

const MAX_BOUNDARIES: usize = 8192;
const LIMIT: usize = 2004;
const REGIONS: usize = 40;
const MAX_FILE: usize = 8 << 20;
const MAX_QUERY: usize = 256 << 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source { S, P, M }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub launch: u64,
    pub source: Source,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultKind { Success, Cancelled, Error }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome { Accepted, Retained, Stale, Disabled }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason { Complete, Partial, Replace, Stale, Cancelled, Evicted, Error }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Windows {
    bytes: [(usize, usize); REGIONS],
    len: usize,
}

impl Windows {
    pub fn capture(input: impl IntoIterator<Item = Range<usize>>) -> Self {
        let mut out = Self { bytes: [(0, 0); REGIONS], len: 0 };
        for r in input {
            if out.len == REGIONS {
                out.len += 1; // Poison the whole tape. Never truncate as evidence.
                break;
            }
            out.bytes[out.len] = (r.start, r.end);
            out.len += 1;
        }
        out
    }

    pub fn ranges(&self) -> Option<&[(usize, usize)]> {
        self.bytes.get(..self.len)
    }

    fn valid(&self, size: usize) -> bool {
        self.ranges().is_some_and(|w| {
            w.iter().all(|&(a, b)| a <= b && b <= size)
                && w.windows(2).all(|p| p[0].1 <= p[1].0)
        })
    }

    fn covers(&self, view: &Self) -> bool {
        view.ranges().unwrap().iter().all(|&(a, b)| {
            self.ranges().unwrap().iter().any(|&(x, y)| x <= a && b <= y)
        })
    }

    fn overlaps(&self, view: &Self) -> bool {
        view.ranges().unwrap().iter().any(|&(a, b)| {
            self.ranges().unwrap().iter().any(|&(x, y)| a.max(x) < b.min(y))
        })
    }

    fn fits(&self) -> bool {
        self.ranges().unwrap().iter()
            .try_fold(MAX_QUERY, |left, &(a, b)| left.checked_sub(b - a)).is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub id: usize,
    pub revision: u64,
    pub windows: Windows,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Input {
    pub revision: u64,
    pub size: usize,
    pub current: bool,
    pub full: bool,
    pub visible: Windows,
    pub previous: Windows,
    pub result: ResultKind,
}

#[derive(Clone, Debug)]
pub struct Record {
    pub binding: Binding,
    pub boundary: usize,
    pub job: Request,
    pub input: Input,
    pub actual: Option<Outcome>,
    pub invalidated: bool,
    pub follow: Option<Request>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Boundary { Dispatch, Enter, Leave, Paint, Miss, Clamp }

pub struct Tape {
    binding: Binding,
    boundaries: Vec<Boundary>,
    count: usize,
    standalone: Vec<usize>,
    running: Option<Request>,
    closing: bool,
    overflow: bool,
    pub records: Vec<Record>,
}

thread_local! {
    static TAPE: RefCell<Option<Tape>> = const { RefCell::new(None) };
}

pub fn start(binding: Binding) {
    TAPE.with(|slot| {
        assert!(slot.borrow().is_none());
        slot.replace(Some(Tape {
            binding, boundaries: Vec::with_capacity(MAX_BOUNDARIES),
            count: 0, running: None, closing: false,
            standalone: Vec::with_capacity(LIMIT),
            overflow: false, records: Vec::with_capacity(LIMIT),
        }));
    });
}

pub fn take() -> Option<Tape> {
    TAPE.with(|slot| slot.take())
}

fn observe(f: impl FnOnce(&mut Tape)) {
    TAPE.with(|slot| {
        if let Some(tape) = &mut *slot.borrow_mut() {
            if !tape.overflow { f(tape); }
        }
    });
}

// T162 calls this at each dispatch, preparation entry/exit, paint, miss
// and clamp. Receipts in gaps retain the preceding boundary ordinal.
pub fn boundary(kind: Boundary) {
    observe(|t| {
        if t.closing || t.boundaries.len() >= MAX_BOUNDARIES { t.overflow = true; }
        else { t.boundaries.push(kind); }
    });
}

pub fn request(revision: u64, windows: Windows) {
    observe(|t| {
        if t.running.is_some() || t.count == LIMIT || !windows.valid(MAX_FILE) {
            t.overflow = true;
            return;
        }
        t.count += 1;
        t.running = Some(Request { id: t.count, revision, windows });
        if t.closing {
            t.records.last_mut().unwrap().follow = t.running;
        } else {
            // Stamp launches immediately, even if they never finish before clamp.
            t.standalone.push(t.boundaries.len());
        }
    });
}

pub fn before(revision: u64, incoming: Windows, input: Input) {
    observe(|t| {
        let Some(job) = t.running.take() else { t.overflow = true; return };
        if t.closing || job.revision != revision || job.windows != incoming
            || t.records.len() >= LIMIT {
            t.overflow = true;
            return;
        }
        t.closing = true;
        t.records.push(Record {
            binding: t.binding, boundary: t.boundaries.len(), job, input,
            actual: None, invalidated: false, follow: None,
        });
    });
}

pub fn outcome(actual: Outcome) {
    observe(|t| {
        if !t.closing || t.records.last_mut().unwrap().actual.replace(actual).is_some() {
            t.overflow = true;
        }
    });
}

pub fn notify() {
    observe(|t| {
        if !t.closing || std::mem::replace(&mut t.records.last_mut().unwrap().invalidated, true) {
            t.overflow = true;
        }
    });
}

pub struct Completion;

impl Drop for Completion {
    fn drop(&mut self) {
        observe(|t| {
            if !t.closing { t.overflow = true; }
            t.closing = false;
        });
    }
}

// Offline side. Project these events from the independent live journal.
// A receipt includes its synchronous child request, if any. Dispatch 0
// is the initial frame. Dispatch moves + 1 is the unmoved clamp.
#[derive(Clone, Debug)]
pub enum Event {
    Request(Request),
    Delivery {
        id: usize, input: Input,
        invalidated: bool, follow: Option<Request>,
    },
    Dispatch(usize),
    Enter,
    Leave,
    Paint(Option<usize>),
    Miss,
    Clamp,
}

impl Record {
    pub fn classify(&self) -> Option<Reason> {
        use Outcome::*;
        let i = self.input;
        let incoming = self.job.windows;
        if !i.previous.valid(i.size) || !i.visible.valid(i.size)
            || !incoming.valid(MAX_FILE) || incoming.len == 0 || !incoming.fits()
            || self.job.revision > i.revision || (i.full && i.current)
            || (self.job.revision == i.revision && !incoming.valid(i.size)) {
            return None;
        }
        let eligible = i.current && i.size <= MAX_FILE && i.visible.len != 0;
        let (expected, reason) = match i.result {
            ResultKind::Error => (Disabled, Reason::Error),
            ResultKind::Cancelled => (Stale, Reason::Cancelled),
            _ if i.full => (Stale, Reason::Evicted),
            _ if self.job.revision != i.revision => (Stale, Reason::Stale),
            _ if eligible && i.previous.covers(&i.visible) => (Retained, Reason::Complete),
            _ if eligible && self.binding.source == Source::M
                && i.previous.overlaps(&i.visible) && !incoming.overlaps(&i.visible) =>
                    (Retained, Reason::Partial),
            _ => (Accepted, Reason::Replace),
        };
        let covered = match expected {
            Accepted => incoming.covers(&i.visible),
            Retained => i.previous.covers(&i.visible),
            Stale => !i.full && self.job.revision == i.revision && i.previous.covers(&i.visible),
            Disabled => false,
        };
        let need = expected != Disabled && i.size <= MAX_FILE && i.visible.len > 0
            && i.visible.fits() && !covered;
        if let Some(child) = self.follow {
            if child.id != self.job.id.checked_add(1)? || child.revision != i.revision
                || !child.windows.valid(i.size) || !child.windows.fits()
                || !child.windows.covers(&i.visible) { return None; }
        }
        (self.actual == Some(expected) && self.invalidated == matches!(expected, Accepted | Disabled)
            && self.follow.is_some() == need).then_some(reason)
    }
}

impl Tape {
    pub fn decode(&self, binding: Binding, moves: usize, events: &[Event]) -> Option<Vec<Reason>> {
        if binding != self.binding || self.overflow || self.closing || moves > 1000
            || events.len() > 16384 { return None; }
        let mut rows = self.records.iter();
        let mut launches = self.standalone.iter();
        let mut disabled = false;
        let mut decisions = Vec::new();
        let (mut tick, mut next, mut stage, mut jobs) = (0, 0, 0, 0);
        let mut running: Option<Request> = None;
        let mut accepted: Option<Request> = None;
        let mut prepared = None;
        let mut revision = 0;
        for event in events {
            let kind = match *event {
                Event::Request(job) if !disabled && running.is_none() && stage <= 1 => {
                    if *launches.next()? != tick { return None; }
                    if job.id != jobs + 1 || job.revision < revision
                        || !job.windows.valid(MAX_FILE) || !job.windows.fits()
                        || job.windows.len == 0 { return None; }
                    revision = job.revision;
                    jobs += 1;
                    running = Some(job);
                    continue;
                }
                Event::Delivery { id, input, invalidated, follow }
                    if stage != 2 && stage != 4 => {
                    let row = rows.next()?;
                    let rev = input.revision;
                    if row.binding != binding || row.boundary != tick || running.take()? != row.job
                        || row.job.id != id || row.input != input || rev < revision
                        || row.invalidated != invalidated
                        || row.follow != follow { return None; }
                    if row.input.current {
                        let prev = accepted?;
                        if prev.revision != rev || prev.windows != row.input.previous { return None; }
                    } else if accepted.is_some_and(|p| p.revision == rev) && !row.input.full {
                        return None;
                    }
                    revision = rev;
                    decisions.push(row.classify()?);
                    if row.actual == Some(Outcome::Accepted) { accepted = Some(row.job); }
                    disabled = row.actual == Some(Outcome::Disabled);
                    if row.input.full || disabled
                        || row.input.size > MAX_FILE { accepted = None; }
                    running = follow;
                    jobs += usize::from(follow.is_some());
                    continue;
                }
                Event::Dispatch(k) if stage == 0 && k == next && k <= moves + 1 => {
                    next += 1;
                    stage = 1;
                    Boundary::Dispatch
                }
                Event::Enter if stage == 1 => {
                    prepared = accepted.map(|j| j.id);
                    stage = 2;
                    Boundary::Enter
                }
                Event::Leave if stage == 2 => {
                    stage = 3;
                    Boundary::Leave
                }
                Event::Paint(id) if stage == 3 && id == prepared => {
                    stage = 0;
                    Boundary::Paint
                }
                Event::Miss if matches!(stage, 1 | 3) && next > 1 && next <= moves + 1 => {
                    stage = 0;
                    Boundary::Miss
                }
                Event::Clamp if stage == 0 && next == moves + 2 => {
                    stage = 4;
                    Boundary::Clamp
                }
                _ => return None,
            };
            if *self.boundaries.get(tick)? != kind { return None; }
            tick += 1;
        }
        (stage == 4 && tick == self.boundaries.len() && rows.next().is_none()
            && launches.next().is_none() && jobs == self.count && running == self.running).then_some(decisions)
    }
}

#[cfg(test)]
#[path = "delivery_tests.rs"]
mod tests;
