//! One launch, shared by its editor and worker. Allocate before timing.
//! Hand Frozen to a background task and decode the emitted rows with timeline.py.
use std::collections::HashMap;
use std::io::{self, Write};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};
use std::thread::{self, ThreadId};
use std::time::Instant;

#[derive(Clone, Copy)]
pub enum Phase { Sync, Preparation, Native, Raster }

#[derive(Clone, Copy)]
pub enum Outcome { Accepted, Stale, Cancelled }

pub enum Event {
    Request(u64, u64, usize, usize, u64),
    Start(u64),
    Finish(u64, bool), // true for a successful worker result, even if stale
    Cancel(u64),
    Receive(u64, u64, Option<Arc<[[u32; 3]]>>),
    Decision(u64, u64, Outcome, bool),
    Resync(u64, u64, Outcome, Arc<OnceLock<bool>>),
    Invalidate(u64, bool),
    Initial([u64; 6]),
    Dispatch,
    Prepaint,
    Enter(Phase),
    Leave(Phase),
    Paint,
    Painted([u64; 6]),
    Miss,
    Clamp(u64),
}

use Event::*;

// One atomic modification both claims a slot and publishes the next boundary.
// Bits 0..19 hold the count, 19..29 the step, 29..32 the stage.
const COUNT: u64 = (1 << 19) - 1;
const STEP: u64 = 1 << 19;
const STAGE: u64 = 1 << 29;
const INITIAL: u64 = 0;
const GAP: u64 = 1;
const DISPATCH: u64 = 2;
const PREPAINT: u64 = 3;
const PAINT: u64 = 4;
const END: u64 = 5;
const CLOSED: u64 = 6;
const FAILED: u64 = 7;

struct Row {
    boundary: u64,
    event: Event,
    stamp: Option<Instant>,
    cpu: Option<u64>,
    thread: ThreadId,
}

pub struct Recorder {
    enabled: bool,
    origin: Option<Instant>,
    foreground: ThreadId,
    cursor: AtomicU64,
    jobs: AtomicUsize,
    spans: AtomicUsize,
    slots: Box<[OnceLock<Row>]>,
}

pub struct Frozen(Arc<Recorder>, usize);

fn charge(counter: &AtomicUsize, n: usize, cap: usize) -> bool {
    counter.fetch_update(Relaxed, Relaxed, |old| {
        old.checked_add(n).filter(|&v| v <= cap)
    }).is_ok()
}

impl Recorder {
    pub fn new(enabled: bool, origin: Instant) -> Arc<Self> {
        Self::launch(enabled, Some(origin))
    }

    pub fn launch(enabled: bool, origin: Option<Instant>) -> Arc<Self> {
        assert!(!enabled || origin.is_some());
        Arc::new(Self {
            enabled, origin, foreground: thread::current().id(),
            cursor: AtomicU64::new(0),
            jobs: AtomicUsize::new(0),
            spans: AtomicUsize::new(0),
            slots: (0..500_000).map(|_| OnceLock::new()).collect(),
        })
    }

    fn reserve(&self, event: &Event) -> Option<u64> {
        let mut accepted = false;
        let old = self.cursor.fetch_update(Relaxed, Relaxed, |word| {
            let stage = word / STAGE;
            if stage >= END {
                return None;
            }
            let step = (word % STAGE) / STEP;
            let count = word & COUNT;
            let next = match event {
                Initial(_) if stage == INITIAL => GAP,
                Dispatch if stage == GAP && step < 1001 => DISPATCH,
                Prepaint if stage == DISPATCH => PREPAINT,
                Paint if stage == PREPAINT => PAINT,
                Painted(_) if stage == PAINT => GAP,
                Miss if matches!(stage, DISPATCH | PREPAINT) && step <= 1000 => GAP,
                Clamp(_) if stage == GAP && step == 1001 => END,
                Initial(_) | Dispatch | Prepaint | Paint | Painted(_) | Miss | Clamp(_) => FAILED,
                _ => stage,
            };
            accepted = next != FAILED && count < self.slots.len() as u64;
            if !accepted {
                return Some(FAILED * STAGE);
            }
            let advance = u64::from(matches!(event, Dispatch));
            Some(next * STAGE + (step + advance) * STEP + count + 1)
        }).ok()?;
        accepted.then_some(old)
    }

    /// Pass the original D14 instants for measured dispatch and painted.
    /// The other callbacks read their clocks lazily, only in traced mode.
    pub fn record(
        &self, event: Event, endpoint: Option<Instant>,
        wall: impl FnOnce() -> Option<Instant>, cpu: impl FnOnce() -> Option<u64>,
    ) -> bool {
        if !self.enabled && matches!(event,
            Enter(Phase::Sync | Phase::Native | Phase::Raster)
            | Leave(Phase::Sync | Phase::Native | Phase::Raster))
        {
            return self.cursor.load(Relaxed) / STAGE < END;
        }
        let Some(boundary) = self.reserve(&event) else { return false };
        let step = (boundary % STAGE) / STEP;
        let measured = match &event {
            Dispatch => step < 1000,
            Painted(_) => step <= 1000,
            _ => false,
        };
        // Any failure after reservation leaves an unpublishable hole.
        if measured != endpoint.is_some() {
            return false;
        }
        match &event {
            Request(_, _, a, b, _) => {
                if a >= b || b - a > 256 << 10 || !charge(&self.jobs, 1, 2004) {
                    return false;
                }
            }
            Receive(_, _, Some(runs)) if !charge(&self.spans, runs.len(), 1_000_000) => {
                return false;
            }
            _ => {}
        }
        let stamp = if self.enabled && !measured {
            let Some(t) = wall() else { return false };
            Some(t)
        } else {
            endpoint
        };
        let cpu = if self.enabled {
            let Some(t) = cpu() else { return false };
            Some(t)
        } else {
            None
        };
        let row = Row { boundary, event, stamp, cpu, thread: thread::current().id() };
        self.slots[(boundary & COUNT) as usize].set(row).is_ok()
    }

    pub fn freeze(self: &Arc<Self>) -> Option<Frozen> {
        let word = self.cursor.swap(CLOSED * STAGE, Relaxed);
        (word / STAGE == END).then(|| Frozen(self.clone(), (word & COUNT) as usize))
    }
}

fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

impl Frozen {
    /// A failed write is never evidence. Keep the final count separate so
    /// consumers can reject truncation. OnceLock::get never waits for a writer.
    pub fn emit(self, mut out: impl Write) -> io::Result<usize> {
        let Self(rec, count) = self;
        if thread::current().id() == rec.foreground {
            return Err(invalid());
        }
        // Untimed launches use the first D14 dispatch as their zero.
        let mut origin = rec.origin;
        let mut previous = 0;
        let mut main_cpu = 0;
        let mut worker = None;
        let mut last_finish = HashMap::new();
        for (i, slot) in rec.slots[..count].iter().enumerate() {
            let row = slot.get().ok_or_else(invalid)?;
            let t = match row.stamp {
                Some(at) => at.checked_duration_since(*origin.get_or_insert(at)).ok_or_else(invalid)?
                    .as_nanos().try_into().map_err(|_| invalid())?,
                None => previous,
            };
            let delta = u64::checked_sub(t, previous).ok_or_else(invalid)?;
            previous = t;
            let cpu = row.cpu.unwrap_or_default();
            match &row.event {
                Start(id) if worker.is_none() && row.thread != rec.foreground => {
                    // A pending job may have no finish before clamp.
                    if last_finish.get(&row.thread).is_some_and(|&last| cpu < last) {
                        return Err(invalid());
                    }
                    worker = Some((*id, row.thread, cpu));
                }
                Finish(id, _) => {
                    let (job, thread, start) = worker.take().ok_or_else(invalid)?;
                    if job != *id || thread != row.thread || cpu < start {
                        return Err(invalid());
                    }
                    if rec.enabled {
                        last_finish.insert(thread, cpu);
                    }
                }
                Start(_) => return Err(invalid()),
                _ if row.thread != rec.foreground || cpu < main_cpu => return Err(invalid()),
                _ => main_cpu = cpu,
            }
            let step = (row.boundary % STAGE) / STEP;
            let stage = ["initial", "gap", "dispatch", "prepaint", "paint"]
                [(row.boundary / STAGE) as usize];
            if let Resync(_, _, _, child) = &row.event {
                child.get().ok_or_else(invalid)?;
            }
            let (kind, args) = row.event.fields();
            let reading = row.cpu.map_or_else(|| "null".into(), |v| v.to_string());
            writeln!(out, r#"[{i},{t},{delta},{step},"{stage}","{kind}",{reading},{args}]"#)?;
        }
        Ok(count)
    }
}

impl Event {
    fn fields(&self) -> (&'static str, String) {
        let result = |ok| if ok { "ok" } else { "stopped" };
        match self {
            Request(id, rev, a, b, parent) => ("request", format!("[{id},{rev},{a},{b},{parent}]")),
            Start(id) => ("start", format!("[{id}]")),
            Finish(id, ok) => ("finish", format!(r#"[{id},"{}"]"#, result(*ok))),
            Cancel(id) => ("cancel", format!("[{id}]")),
            Receive(id, rev, spans) => {
                let runs = spans.as_ref().map_or_else(|| "null".into(), |s| format!("{s:?}"));
                ("receive", format!(r#"[{id},{rev},"{}",{runs}]"#, result(spans.is_some())))
            }
            Resync(id, rev, outcome, child) =>
                Decision(*id, *rev, *outcome, *child.get().unwrap()).fields(),
            Decision(id, rev, outcome, child) => {
                let name = match outcome {
                    Outcome::Accepted => "accepted",
                    Outcome::Stale => "stale",
                    Outcome::Cancelled => "cancelled",
                };
                ("decision", format!(r#"[{id},{rev},"{name}",{child}]"#))
            }
            Invalidate(id, changed) => ("invalidate", format!("[{id},{}]", u8::from(*changed))),
            Initial(view) => ("initial", format!("{view:?}")),
            Dispatch => ("dispatch", "[]".into()),
            Prepaint => ("prepaint", "[]".into()),
            Enter(phase) | Leave(phase) => {
                let name = match phase {
                    Phase::Sync => "sync",
                    Phase::Preparation => "preparation",
                    Phase::Native => "native",
                    Phase::Raster => "raster",
                };
                (if matches!(self, Enter(_)) { "enter" } else { "leave" }, format!(r#"["{name}"]"#))
            }
            Paint => ("paint", "[]".into()),
            Painted(view) => ("painted", format!("{view:?}")),
            Miss => ("miss", "[]".into()),
            Clamp(id) => ("clamp", format!("[{id}]")),
        }
    }
}

#[cfg(test)]
impl Recorder {
    pub(crate) fn observed(&self) -> Vec<&Event> {
        self.slots.iter().map_while(|slot| slot.get().map(|r| &r.event)).collect()
    }
}
