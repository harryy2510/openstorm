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
    pub cpu: [Duration; 3],
    pub delivery: [[u128; 3]; 2],
    pub colors: [[usize; 3]; 2],
    pub native: [[usize; 5]; 3],
    pub canvas: [f32; 2],
    /// In the preceding gap, then during the measured step.
    pub evictions: [usize; 2],
    pub rebuilds: [usize; 2],
    pub gap_layouts: usize,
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
    invalidated: bool,
    cpu: fn() -> Duration,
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
            invalidated: false,
            cpu: || Duration::ZERO,
        })))
    }

    pub fn use_cpu_clock(&self, clock: fn() -> Duration) {
        self.0.borrow_mut().cpu = clock;
    }

    pub(crate) fn evicted(&self) {
        let mut state = self.0.borrow_mut();
        if state.started {
            let slot = usize::from(state.previous.is_some());
            state.work.evictions[slot] += 1;
            state.invalidated = true;
        }
    }

    pub(crate) fn canvas(&self, width: f32, height: f32) {
        let mut state = self.0.borrow_mut();
        if state.invalidated {
            let slot = usize::from(state.previous.is_some());
            state.work.rebuilds[slot] += 1;
            state.invalidated = false;
        }
        if state.previous.is_some() {
            state.work.canvas = [width, height];
        }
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
        } else if state.started && !gutter {
            state.work.gap_layouts += 1;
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
        Some(Timer(probe.clone(), phase, (state.clock)(), (state.cpu)(), gpui_kit::t119_work()))
    }
}

pub struct Timer(Probe, Phase, Instant, Duration, [usize; 5]);

impl Drop for Timer {
    fn drop(&mut self) {
        let Self(probe, phase, start, cpu, before) = self;
        let after = gpui_kit::t119_work();
        let mut state = probe.0.borrow_mut();
        let used = (state.cpu)() - *cpu;
        state.work.cpu[*phase as usize] += used;
        for (i, end) in after.into_iter().enumerate() {
            state.work.native[*phase as usize][i] += end - before[i];
        }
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
    fn scroll_work_delivery_boundaries() {
        let probe = Probe::new(Instant::now);
        probe.begin(0..36);
        probe.take();
        probe.job(true);
        probe.evicted();
        probe.canvas(800., 550.);
        probe.row(1, false);
        probe.begin(10..46);
        probe.canvas(800., 550.);
        let first = probe.take();
        assert_eq!(first.gap, [0, 1]);
        assert_eq!(first.evictions, [1, 0]);
        assert_eq!(first.rebuilds, [1, 0]);
        assert_eq!(first.gap_layouts, 1);

        probe.job(true);
        probe.evicted();
        probe.begin(20..56);
        probe.canvas(810., 560.);
        let second = probe.take();
        assert_eq!(second.gap, [0, 1]);
        assert_eq!(second.evictions, [1, 0]);
        assert_eq!(second.rebuilds, [0, 1]);
        assert_eq!(second.canvas, [810., 560.]);
        assert_eq!(second.gap_layouts, 0);

        probe.begin(30..66);
        probe.job(true);
        probe.canvas(810., 560.);
        let last = probe.take();
        assert_eq!(last.jobs, [0, 1]);
        assert_eq!(last.evictions, [0, 0]);
        assert_eq!(last.rebuilds, [0, 0]);
    }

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
        thread_local! {
            static CPU: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
        }
        let observer = probe.as_ref().unwrap();
        observer.use_cpu_clock(|| {
            CPU.set(CPU.get() + 117);
            Duration::from_nanos(CPU.get())
        });
        drop(Probe::time(&probe, Phase::Paint));
        observer.begin(0..20);
        for phase in [Phase::Sync, Phase::Sync, Phase::Rows, Phase::Paint] {
            drop(Probe::time(&probe, phase));
        }
        let work = observer.take();
        assert_eq!(work.reads, 8);
        assert_eq!(work.cpu.map(|d| d.as_nanos()), [234, 117, 117]);
        assert_eq!(work.durations.map(|d| d.as_nanos()), [1022, 511, 511]);
        drop(Probe::time(&probe, Phase::Paint));
        assert_eq!(observer.take(), Work::default());
    }
}

impl Probe {
    pub(crate) fn stamp(&self) -> Duration {
        (self.0.borrow().cpu)()
    }

    // Separate CPU for finish, follow-up sync and invalidation/notification.
    pub(crate) fn delivery(&self, marks: [Duration; 4]) {
        let mut state = self.0.borrow_mut();
        if state.started {
            let slot = usize::from(state.previous.is_some());
            for (i, pair) in marks.windows(2).enumerate() {
                state.work.delivery[slot][i] += (pair[1] - pair[0]).as_nanos();
            }
        }
    }

    pub(crate) fn colors(&self, counts: [usize; 3]) {
        let mut state = self.0.borrow_mut();
        if state.started {
            let slot = usize::from(state.previous.is_some());
            for (dest, count) in state.work.colors[slot].iter_mut().zip(counts) {
                *dest += count;
            }
        }
    }
}

#[test]
fn scroll_work_delivery_cpu() {
    let probe = Probe::new(Instant::now);
    probe.begin(0..38);
    probe.take();
    probe.delivery([1, 3, 7, 8].map(Duration::from_nanos));
    probe.begin(10..48);
    probe.delivery([2, 5, 6, 8].map(Duration::from_nanos));
    probe.colors([7, 21, 0]);
    let work = probe.take();
    assert_eq!(work.delivery, [[2, 4, 1], [3, 1, 2]]);
    assert_eq!(work.colors, [[0; 3], [7, 21, 0]]);
    assert_eq!(probe.take().delivery, [[0; 3]; 2]);
}
