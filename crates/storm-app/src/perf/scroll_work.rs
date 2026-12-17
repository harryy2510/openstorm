use std::ops::Range;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::App;
use serde_json::json;
use storm_editor::Editor;
use storm_editor::scroll_work::{Probe, Work};

use super::{Session, emit};

const LIMIT: usize = 1_000;

struct Record {
    index: usize,
    before: Range<usize>,
    after: Range<usize>,
    elapsed: Option<Duration>,
    work: Work,
    witness: Option<(u128, u64)>,
}

// Timed only after the driver captured elapsed. Its CPU cost can affect the
// next step. This serial arithmetic loop does not model memory or GPU stalls.
#[inline(never)]
fn witness() -> (u128, u64) {
    use rustix::time::{ClockId, clock_gettime};
    let now = || Duration::try_from(clock_gettime(ClockId::ThreadCPUTime)).unwrap();
    let start = now();
    let mut x = std::hint::black_box(123456789u64);
    for _ in 0..8192 {
        x = x.rotate_left(17).wrapping_mul(0x9e3779b97f4a7c15).wrapping_add(1);
    }
    let checksum = std::hint::black_box(x);
    ((now() - start).as_nanos(), checksum)
}

impl Record {
    fn json(self) -> serde_json::Value {
        let w = self.work;
        let phases = w.durations.map(|d| d.as_nanos());
        let residual = self.elapsed.map(|total| {
            total
                .checked_sub(w.durations.iter().sum())
                .expect("overlapping or out-of-sample phases")
                .as_nanos()
        });
        json!({
            "index": self.index,
            "before": [self.before.start, self.before.end],
            "after": [self.after.start, self.after.end],
            "elapsed_ns": self.elapsed.map(|d| d.as_nanos()),
            "delivery_cpu_ns": w.delivery, "same_changed_incompatible": w.colors,
            "native": w.native, "witness_ns_checksum": self.witness,
            "cpu_ns": w.cpu.map(|d| d.as_nanos()), "canvas": w.canvas,
            "evictions": w.evictions, "rebuilds": w.rebuilds, "gap_layouts": w.gap_layouts,
            "phases_ns": phases, "residual_ns": residual,
            "clock_reads": w.reads, "text": w.text, "gutter": w.gutter,
            "reused": w.reused, "jobs": w.jobs, "gap_jobs": w.gap,
        })
    }
}

pub(super) struct Trace {
    path: PathBuf,
    enabled: bool,
    probe: Probe,
    records: Vec<Record>,
    pending: Option<(Range<usize>, Range<usize>)>,
    clamp: Option<Range<usize>>,
    overflow: bool,
}

impl Trace {
    pub(super) fn from_env(session: Session) -> Option<Self> {
        if session != Session::Scroll {
            return None;
        }
        let path = std::env::var_os("OPENSTORM_SCROLL_OUTPUT")?;
        let enabled = std::env::var("OPENSTORM_SCROLL_WORK").ok()? == "on";
        let trace = Self::new(path.into(), enabled);
        trace.probe.use_cpu_clock(|| {
            use rustix::time::{ClockId, clock_gettime};
            Duration::try_from(clock_gettime(ClockId::ThreadCPUTime)).unwrap()
        });
        Some(trace)
    }

    fn new(path: PathBuf, enabled: bool) -> Self {
        Self {
            path,
            enabled,
            probe: Probe::new(Instant::now),
            records: Vec::with_capacity(LIMIT),
            pending: None,
            clamp: None,
            overflow: false,
        }
    }

    pub(super) fn attach(&self, editor: &mut Editor) {
        editor.configure_scroll_control(self.enabled.then(|| self.probe.clone()));
    }

    pub(super) fn begin(&mut self, before: Range<usize>) {
        assert!(self.pending.is_none() && self.clamp.is_none());
        if self.enabled {
            self.probe.begin(before.clone());
        }
        self.pending = Some((before, 0..0));
    }

    pub(super) fn moved(&mut self, after: Range<usize>, moved: bool) {
        if moved {
            self.pending.as_mut().unwrap().1 = after;
        } else {
            let (before, _) = self.pending.take().unwrap();
            assert_eq!(before, after);
            self.clamp = Some(after);
            self.probe.take();
        }
    }

    pub(super) fn finish(&mut self, elapsed: Option<Duration>) {
        let (before, after) = self.pending.take().unwrap();
        let work = self.probe.take();
        let index = self.records.len();
        if index == LIMIT {
            self.overflow = true;
            return;
        }
        self.records.push(Record {
            index,
            before,
            after,
            elapsed,
            work,
            witness: (self.enabled && elapsed.is_some()).then(witness),
        });
    }

    pub(super) fn write(self, cx: &App, report: String) {
        let Self {
            path,
            enabled,
            records,
            clamp,
            overflow,
            ..
        } = self;
        cx.background_executor()
            .spawn(async move {
                let steps = records.into_iter().map(Record::json).collect::<Vec<_>>();
                let data = json!({
                    "thread_instructions": null, "thread_cycles": null,
                    "hardware_status": "unavailable via supported public thread APIs",
                    "native_columns": ["misses", "bytes", "runs", "glyphs", "primitives"],
                    "phases": ["sync", "rows", "paint"],
                    "enabled": enabled, "overflow": overflow,
                    "clamp": clamp.map(|r| [r.start, r.end]), "steps": steps,
                });
                if let Err(error) = std::fs::write(path, data.to_string()) {
                    eprintln!("scroll work: {error}");
                    emit(r#"{"event":"error"}"#);
                    return;
                }
                emit(&report);
                emit(r#"{"event":"end"}"#);
            })
            .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::perf::{Driver, Painted, Step};
    use gpui_kit::{TestAppContext, px, size};
    use storm_buffer::Buffer;
    use storm_editor::scroll_work::Phase;

    #[gpui_kit::test]
    fn scroll_work_viewport(cx: &mut TestAppContext) {
        cx.update(storm_editor::init);
        for mode in [None, Some(true), Some(false), Some(false), Some(true)] {
            let buffer = Buffer::new(&"row\n".repeat(100));
            let (editor, window) = cx.add_window_view(|_, cx| Editor::new(buffer, None, cx));
            if let Some(enabled) = mode {
                let trace = Trace::new(PathBuf::new(), enabled);
                editor.update(window, |editor, cx| {
                    trace.attach(editor);
                    cx.notify();
                });
            }
            for (height, ordinary_rows) in [(570., 37), (585., 38)] {
                window.simulate_resize(size(px(1000.), px(height)));
                window.run_until_parked();
                editor.read_with(window, |editor, _| {
                    let layout = editor.layout();
                    let expected = if mode.is_some() { 36 } else { ordinary_rows };
                    assert_eq!(layout.visible_lines(), 0..expected);
                    assert_eq!(layout.viewport_height, mode.map_or(height, |_| 550.));
                });
            }
        }
    }

    #[test]
    fn scroll_work_steps() {
        let mut driver = Driver::new(Session::Scroll);
        driver.trace = Some(Trace::new(PathBuf::new(), true));
        driver.painted(Painted { highlighted: true });
        assert_eq!(driver.next(), Step::Scroll);
        let trace = driver.trace.as_mut().unwrap();
        thread_local! {
            static NOW: std::cell::Cell<Instant> = std::cell::Cell::new(Instant::now());
        }
        let start = NOW.get();
        trace.probe = Probe::new(|| NOW.get());
        trace.begin(0..30);
        trace.moved(10..40, true);
        let probe = Some(trace.probe.clone());
        let phases = [Phase::Sync, Phase::Rows, Phase::Paint];
        for (phase, ns) in phases.into_iter().zip([511, 1501, 999]) {
            let _timer = Probe::time(&probe, phase);
            NOW.set(NOW.get() + Duration::from_nanos(ns));
        }
        driver.pending = Some(start);
        driver.paint_time = Some(start + Duration::from_nanos(5003));
        driver.painted(Painted { highlighted: true });
        assert_eq!(driver.samples_us, [5]);
        driver.painted(Painted { highlighted: true });
        let trace = driver.trace.as_mut().unwrap();
        trace.begin(10..40);
        trace.moved(20..50, true);
        driver.pending = Some(Instant::now());
        assert_eq!(driver.next(), Step::Scroll);
        assert_eq!(driver.missed, 1);
        let trace = driver.trace.as_mut().unwrap();
        trace.begin(20..50);
        trace.moved(20..50, false);
        assert_eq!(trace.records.len(), 2);
        assert_eq!(trace.records[0].elapsed.unwrap().as_nanos(), 5003);
        let missed = trace.records.pop().unwrap().json();
        assert_eq!(missed["index"], 1);
        assert!(missed["elapsed_ns"].is_null() && missed["residual_ns"].is_null());
        let sample = trace.records.pop().unwrap().json();
        assert_eq!(sample["residual_ns"], 1992);
        assert_eq!(sample["phases_ns"], json!([511, 1501, 999]));
        let mut trace = Trace::new(PathBuf::new(), false);
        for i in 0..=LIMIT {
            trace.begin(i..i + 30);
            trace.moved(i + 10..i + 40, true);
            trace.finish(None);
        }
        assert!(trace.overflow);
        assert_eq!(trace.records.len(), LIMIT);
    }
}
