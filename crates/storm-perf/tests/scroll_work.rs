use serde::Deserialize;

#[derive(Clone, Default, Deserialize)]
struct Step {
    index: usize,
    before: [usize; 2],
    after: [usize; 2],
    elapsed_ns: Option<u64>,
    phases_ns: [u64; 3],
    residual_ns: Option<u64>,
    clock_reads: u64,
    text: [u64; 2],
    gutter: [u64; 2],
    jobs: [u64; 2],
    gap_jobs: [u64; 2],
}

#[derive(Default, Deserialize)]
struct Trace {
    enabled: bool,
    overflow: bool,
    clamp: [usize; 2],
    steps: Vec<Step>,
}

impl Trace {
    fn valid(&self, samples: &[f64], missed: f64) -> bool {
        if self.overflow || self.steps.len() != 1000 || self.clamp != [10000, 10001] {
            return false;
        }
        let mut next = self.steps[0].before;
        let mut frames = samples.iter();
        let mut misses = 0;
        for (i, step) in self.steps.iter().enumerate() {
            if step.index != i
                || step.before != next
                || step.before[0] != i * 10
                || step.before[1] <= step.before[0]
                || step.before[1] > 10001
                || step.after[0] != (i + 1) * 10
            {
                return false;
            }
            next = step.after;
            if !self.enabled
                && (step.clock_reads != 0
                    || step.phases_ns != [0; 3]
                    || step.text != [0; 2]
                    || step.gutter != [0; 2]
                    || step.jobs != [0; 2]
                    || step.gap_jobs != [0; 2])
            {
                return false;
            }
            let Some(ns) = step.elapsed_ns else {
                if step.residual_ns.is_some() {
                    return false;
                }
                misses += 1;
                continue;
            };
            let total = step
                .phases_ns
                .iter()
                .copied()
                .try_fold(step.residual_ns.unwrap_or(0), u64::checked_add);
            if step.residual_ns.is_none()
                || total != Some(ns)
                || frames.next().copied() != Some((ns / 1000) as f64 / 1000.)
                || (self.enabled && (step.clock_reads < 6 || step.text == [0; 2]))
            {
                return false;
            }
        }
        next == self.clamp && frames.next().is_none() && f64::from(misses) == missed
    }
}

#[test]
fn scroll_work_steps() {
    let range = |i: usize| [i * 10, (i * 10 + 30).min(10001)];
    let mut trace = Trace {
        clamp: range(1000),
        steps: (0..1000)
            .map(|index| Step {
                index,
                before: range(index),
                after: range(index + 1),
                elapsed_ns: Some(1999),
                residual_ns: Some(1999),
                ..Step::default()
            })
            .collect(),
        ..Trace::default()
    };
    trace.steps[4].elapsed_ns = None;
    trace.steps[4].residual_ns = None;
    let valid = |t: &Trace| t.valid(&[0.001; 999], 1.);
    assert!(valid(&trace));
    trace.steps[4].index = 3;
    assert!(!valid(&trace));
    trace.steps[4].index = 4;
    trace.steps[1].clock_reads = 1;
    assert!(!valid(&trace));
    trace.steps[1].clock_reads = 0;
    trace.steps[1].phases_ns = [u64::MAX, 1, 0];
    assert!(!valid(&trace));
    trace.steps[1].phases_ns = [0; 3];
    trace.overflow = true;
    assert!(!valid(&trace));
    trace.overflow = false;
    trace.steps.pop();
    assert!(!valid(&trace));
}

#[cfg(target_os = "macos")]
mod mac {
    use std::fs;
    use std::path::Path;
    use std::time::Duration;

    use serde_json::{Value, json};
    use storm_perf::session::{Run, write_source};
    use storm_perf::{FRAME_MS_120HZ, Report};

    use super::Trace;

    fn ordinary() -> Vec<Value> {
        let index = fs::read_to_string("target/perf/editor-rounds.log").unwrap();
        let mut rows = Vec::new();
        for line in index.lines() {
            let entry: Value = serde_json::from_str(line).unwrap();
            if entry["session"] != "scroll" {
                continue;
            }
            let path = match entry["role"].as_str().unwrap() {
                "candidate" => "perf-report.json",
                "baseline" => "perf-main.json",
                _ => panic!("unknown role"),
            };
            let report: Report = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            let start = entry["frame_start"].as_u64().unwrap() as usize;
            let end = entry["frame_end"].as_u64().unwrap() as usize;
            let samples = &report.samples["scroll_ms"][start..end];
            let late = samples.iter().filter(|&&ms| ms > FRAME_MS_120HZ).count();
            rows.push(json!({
                "source": entry, "late": late, "on_time": samples.len() - late,
                "missed": 1000 - samples.len(), "samples_ms": samples,
            }));
        }
        rows
    }

    fn compare(trace: &Trace, samples: &[f64]) -> Value {
        let mut groups = [Vec::new(), Vec::new()];
        let painted = trace.steps.iter().filter(|s| s.elapsed_ns.is_some());
        for (step, &ms) in painted.zip(samples) {
            groups[usize::from(ms > FRAME_MS_120HZ)].push(step);
        }
        let totals = groups.map(|group| {
            let mut phases = [0_u128; 4];
            let mut counts = [[0_u128; 2]; 4];
            for s in &group {
                for (sum, ns) in phases.iter_mut().zip(s.phases_ns) {
                    *sum += u128::from(ns);
                }
                phases[3] += u128::from(s.residual_ns.unwrap());
                let pairs = [s.text, s.gutter, s.jobs, s.gap_jobs];
                for (sum, pair) in counts.iter_mut().zip(pairs) {
                    sum[0] += u128::from(pair[0]);
                    sum[1] += u128::from(pair[1]);
                }
            }
            json!({"frames": group.len(), "phase_totals_ns": phases, "counts": counts})
        });
        Value::from(totals)
    }

    #[test]
    #[ignore = "requires the separate Mac release binary and completed ordinary sessions"]
    fn scroll_work_trace() {
        std::env::set_current_dir(std::env::var_os("GITHUB_WORKSPACE").unwrap()).unwrap();
        let dir = Path::new("target/scroll-work").canonicalize().unwrap();
        let source = write_source(&dir, 10_000).unwrap();
        let app = Path::new("target/release/openstorm-scroll-work");
        let order = ["on", "off", "off", "on"];
        fs::write(dir.join("order.json"), json!(order).to_string()).unwrap();
        let mut previous = None;
        let mut diagnostics = Vec::new();
        for (index, mode) in order.into_iter().enumerate() {
            let path = dir.join(format!("{index}-{mode}.json"));
            let env = [
                ("OPENSTORM_SCROLL_WORK".into(), mode.into()),
                ("OPENSTORM_SCROLL_OUTPUT".into(), path.display().to_string()),
            ];
            let log = path.with_extension("log");
            let mut run = Run::start_with(app, &env, "scroll", Some(&source), &log).unwrap();
            let timeout = Duration::from_secs(120);
            run.expect_event("first_highlight", timeout).unwrap();
            let (samples, missed) = run.frames("scroll", timeout).unwrap();
            drop(run);
            let d14 = json!({"samples_ms": samples, "missed": missed});
            fs::write(path.with_extension("d14.json"), d14.to_string()).unwrap();
            let trace: Trace = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            assert_eq!(trace.enabled, mode == "on");
            assert!(trace.valid(&samples, missed));
            let movement: Vec<_> = trace.steps.iter().map(|s| (s.before, s.after)).collect();
            if trace.enabled {
                assert!(trace.steps.iter().any(|s| s.jobs[0] + s.gap_jobs[0] > 0));
                assert!(trace.steps.iter().any(|s| s.jobs[1] + s.gap_jobs[1] > 0));
            }
            if let Some(first) = &previous {
                assert_eq!(first, &movement);
            } else {
                previous = Some(movement);
            }
            diagnostics.push(json!({
                "index": index, "mode": mode, "missed": missed,
                "on_time_and_late": compare(&trace, &samples),
            }));
        }
        let sessions = ordinary();
        let comparison = json!({"ordinary": sessions, "diagnostics": diagnostics});
        fs::write(dir.join("comparison.json"), comparison.to_string()).unwrap();
        assert_eq!(sessions.len(), 6);
    }
}
