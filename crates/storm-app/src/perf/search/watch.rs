//! Foreground-only writer. The worker takes a bounded snapshot after its
//! final clock reading, even if a window is still inside apply_changes.

use std::cell::RefCell;
use std::fmt::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use super::Session;

const CAP: usize = 96;

thread_local! {
    static ACTIVE: RefCell<Option<Arc<Trace>>> = const { RefCell::new(None) };
}

pub(super) struct Observation {
    pub(super) trace: Arc<Trace>,
}

pub(super) fn observe(session: Option<Session>) -> Option<Observation> {
    if session != Some(Session::FindInFiles) {
        return None;
    }
    let trace = Arc::new(Trace {
        count: AtomicUsize::new(0),
        events: [const { OnceLock::new() }; CAP],
    });
    ACTIVE.set(Some(trace.clone()));
    Some(Observation { trace })
}

impl Drop for Observation {
    fn drop(&mut self) {
        ACTIVE.set(None);
    }
}

pub(super) struct Trace {
    count: AtomicUsize,
    events: [OnceLock<(Instant, Event)>; CAP],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Batch(usize),
    Enter(usize, u64),
    Return(usize),
}

pub(crate) struct Arrival(Arc<Trace>, usize);

pub(crate) fn arrival(size: usize) -> Option<Arrival> {
    ACTIVE.with_borrow(|active| {
        let trace = active.as_ref()?;
        let index = trace.push(Event::Batch(size), now);
        Some(Arrival(trace.clone(), index))
    })
}

pub(crate) struct Entry<'a>(&'a Trace, usize);

impl Arrival {
    pub(crate) fn enter(&self, window: u64) -> Entry<'_> {
        Entry(&self.0, self.0.push(Event::Enter(self.1, window), now))
    }
}

impl Entry<'_> {
    pub(crate) fn returned(self) {
        self.0.push(Event::Return(self.1), now);
    }
}

fn now() -> Instant {
    #[cfg(test)]
    tests::READS.set(tests::READS.get() + 1);
    Instant::now()
}

impl Trace {
    // Reserve before reading the clock. An unpublished reservation is lost
    // evidence, never a zero. After overflow even the clock reads stop.
    fn push(&self, event: Event, clock: impl FnOnce() -> Instant) -> usize {
        let index = self.count.fetch_add(1, Ordering::SeqCst);
        if let Some(slot) = self.events.get(index) {
            let _ = slot.set((clock(), event));
        }
        index
    }

    pub(super) fn line(&self, worker: [Instant; 2], query: [Instant; 2], sample: u64) -> String {
        let count = self.count.load(Ordering::SeqCst);
        let prefix = format!("find_watch first_hit_us={sample}");
        let failure = if count > CAP {
            "overflow"
        } else if let Some(details) = self.details(worker, query, count) {
            return format!("{prefix} complete=1 {details}");
        } else {
            "lost_or_reversed"
        };
        format!("{prefix} complete=0 reason={failure}")
    }

    fn details(&self, worker: [Instant; 2], query: [Instant; 2], count: usize) -> Option<String> {
        let [start, end] = worker;
        let [begin, hit] = query;
        let begin_ns = begin.checked_duration_since(start)?.as_nanos();
        hit.checked_duration_since(begin)?;
        end.checked_duration_since(hit)?;
        let hit_ns = hit.checked_duration_since(start)?.as_nanos();
        let end_ns = end.checked_duration_since(start)?.as_nanos();
        let mut whole = Coverage::new(worker);
        let mut first = Coverage::new(query);
        let mut rows = String::new();
        let mut previous = None;
        let mut returns = [None; CAP];
        let events = &self.events[..count];
        for (i, slot) in events.iter().enumerate() {
            let &(at, event) = slot.get()?;
            if let Some(last) = previous.replace(at) {
                at.checked_duration_since(last)?;
            }
            if let Event::Return(entry) = event {
                let (_, Event::Enter(..)) = events[..i].get(entry)?.get()? else {
                    return None;
                };
                if returns[entry].replace(at).is_some() {
                    return None;
                }
            }
        }

        for (i, slot) in events.iter().enumerate() {
            let &(at, event) = slot.get()?;
            match event {
                Event::Batch(size) => {
                    whole.arrive(at, size)?;
                    first.arrive(at, size)?;
                    if whole.contains(at) {
                        write!(rows, " b={i},{size},{}", offset(start, at)?).ok()?;
                    }
                }
                Event::Enter(batch, window) => {
                    let &(arrival, Event::Batch(size)) = events[..i].get(batch)?.get()? else {
                        return None;
                    };
                    let returned = returns[i];
                    let w = whole.include(at, returned)?;
                    let q = first.include(at, returned)?;
                    if w != 0 {
                        let stop = match returned {
                            Some(stop) => offset(start, stop)?.to_string(),
                            None => "open".to_owned(),
                        };
                        write!(
                            rows,
                            " h={batch},{size},{},{window},{},{stop},{w},{q}",
                            offset(start, arrival)?,
                            offset(start, at)?,
                        )
                        .ok()?;
                    }
                }
                Event::Return(_) => {}
            }
        }
        Some(format!(
            "worker_ns={end_ns} query_start_ns={begin_ns} hit_ns={hit_ns} {} {}{rows}",
            whole.fields("worker"),
            first.fields("query"),
        ))
    }
}

fn offset(start: Instant, at: Instant) -> Option<i128> {
    if at < start {
        Some(-(start.checked_duration_since(at)?.as_nanos() as i128))
    } else {
        Some(at.checked_duration_since(start)?.as_nanos() as i128)
    }
}

struct Coverage {
    start: Instant,
    end: Instant,
    through: Instant,
    batches: usize,
    changes: usize,
    handlers: usize,
    busy: u128,
}

impl Coverage {
    fn new([start, end]: [Instant; 2]) -> Self {
        Self {
            start,
            end,
            through: start,
            batches: 0,
            changes: 0,
            handlers: 0,
            busy: 0,
        }
    }

    fn contains(&self, at: Instant) -> bool {
        self.start <= at && at < self.end
    }

    fn arrive(&mut self, at: Instant, size: usize) -> Option<()> {
        if self.contains(at) {
            self.batches += 1;
            self.changes = self.changes.checked_add(size)?;
        }
        Some(())
    }

    // Entries arrive in time order. Only charge the suffix not already
    // covered by an earlier handler, including when dispatch nests.
    fn include(&mut self, at: Instant, returned: Option<Instant>) -> Option<u8> {
        let stop = returned.unwrap_or(self.end);
        if at >= self.end || (at < self.start && stop <= self.start) || self.start == self.end {
            return Some(0);
        }
        self.handlers += 1;
        let left = self.through.max(at);
        let right = stop.min(self.end);
        if right > left {
            self.busy += right.checked_duration_since(left)?.as_nanos();
            self.through = right;
        }
        let before = at < self.start;
        let after = returned.is_none() || stop > self.end;
        Some(1 | (u8::from(before) << 1) | (u8::from(after) << 2))
    }

    fn fields(&self, name: &str) -> String {
        format!(
            "{name}_batches={} {name}_changes={} {name}_handlers={} {name}_busy_ns={}",
            self.batches, self.changes, self.handlers, self.busy
        )
    }
}

#[cfg(test)]
mod tests;
