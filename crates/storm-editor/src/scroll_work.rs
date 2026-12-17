//! Foreground work for one editor. No global observer or background clock.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub enum Phase {
    Sync,
    Rows,
    Paint,
}

#[derive(Default, Debug, PartialEq)]
pub struct Work {
    pub reads: usize,
    pub durations: [Duration; 3],
    /// Each pair is exposed, overlapping.
    pub text: [usize; 2],
    pub gutter: [usize; 2],
    /// Overlapping rows served from the viewport with both text and number.
    pub reused: usize,
    /// Launches and accepted deliveries during dispatch to paint.
    pub jobs: [usize; 2],
    /// Same counts in the gap since the preceding sample.
    pub gap: [usize; 2],
}

struct State {
    clock: fn() -> Instant,
    previous: Option<Range<usize>>,
    work: Work,
    running: bool,
    started: bool,
}

#[derive(Clone)]
pub struct Probe(Rc<RefCell<State>>);

impl Probe {
    pub fn new(clock: fn() -> Instant) -> Self {
        Self(Rc::new(RefCell::new(State {
            clock,
            previous: None,
            work: Work::default(),
            running: false,
            started: false,
        })))
    }

    pub fn begin(&self, before: Range<usize>) {
        let mut state = self.0.borrow_mut();
        assert!(state.previous.replace(before).is_none());
        state.started = true;
    }

    pub fn take(&self) -> Work {
        let mut state = self.0.borrow_mut();
        assert!(!state.running);
        state.previous = None;
        std::mem::take(&mut state.work)
    }

    pub(crate) fn job(&self, delivery: bool) {
        let mut state = self.0.borrow_mut();
        if state.previous.is_some() {
            state.work.jobs[usize::from(delivery)] += 1;
        } else if state.started {
            state.work.gap[usize::from(delivery)] += 1;
        }
    }

    pub(crate) fn row(&self, display: usize, gutter: bool) {
        let mut state = self.0.borrow_mut();
        if let Some(previous) = &state.previous {
            let index = usize::from(previous.contains(&display));
            if gutter {
                state.work.gutter[index] += 1;
            } else {
                state.work.text[index] += 1;
            }
        }
    }

    pub(crate) fn reused(&self, display: usize) {
        let mut state = self.0.borrow_mut();
        if let Some(previous) = &state.previous
            && previous.contains(&display)
        {
            state.work.reused += 1;
        }
    }

    pub fn time(probe: &Option<Self>, phase: Phase) -> Option<Timer> {
        let probe = probe.as_ref()?;
        let mut state = probe.0.borrow_mut();
        state.previous.as_ref()?;
        assert!(!state.running);
        state.running = true;
        state.work.reads += 1;
        Some(Timer(probe.clone(), phase, (state.clock)()))
    }
}

pub struct Timer(Probe, Phase, Instant);

impl Drop for Timer {
    fn drop(&mut self) {
        let Self(probe, phase, start) = self;
        let mut state = probe.0.borrow_mut();
        let elapsed = (state.clock)().checked_duration_since(*start).unwrap();
        state.work.reads += 1;
        state.work.durations[*phase as usize] += elapsed;
        state.running = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_work_steps_clock() {
        thread_local! {
            static TICK: RefCell<Instant> = RefCell::new(Instant::now());
        }
        let probe = Some(Probe::new(|| {
            TICK.with_borrow_mut(|time| {
                *time += Duration::from_nanos(511);
                *time
            })
        }));
        let observer = probe.as_ref().unwrap();
        drop(Probe::time(&probe, Phase::Paint));
        observer.begin(0..20);
        for phase in [Phase::Sync, Phase::Sync, Phase::Rows, Phase::Paint] {
            drop(Probe::time(&probe, phase));
        }
        let work = observer.take();
        assert_eq!(work.reads, 8);
        assert_eq!(work.durations.map(|d| d.as_nanos()), [1022, 511, 511]);
        drop(Probe::time(&probe, Phase::Paint));
        assert_eq!(observer.take(), Work::default());
    }
}
