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
    reused: u64,
    jobs: [u64; 2],
    gap_jobs: [u64; 2],
}

impl Step {
    fn rows_accounted_for(&self) -> bool {
        let [start, end] = self.after;
        if end <= start || end > 10001 {
            return false;
        }
        // Every newly exposed row needs both calls. An overlapping row
        // either needs both again or supplied both objects from the cache.
        let overlap = end.min(self.before[1]).saturating_sub(start) as u64;
        let exposed = (end - start) as u64 - overlap;
        self.text == self.gutter
            && self.text[0] == exposed
            && self.text[1].checked_add(self.reused) == Some(overlap)
    }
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
                    || step.reused != 0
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
                || (self.enabled && (step.clock_reads < 6 || !step.rows_accounted_for()))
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
    trace.steps[1].reused = 1;
    assert!(!valid(&trace));
    trace.steps[1].reused = 0;
    trace.steps[1].phases_ns = [u64::MAX, 1, 0];
    assert!(!valid(&trace));
    trace.steps[1].phases_ns = [0; 3];
    trace.overflow = true;
    assert!(!valid(&trace));
    trace.overflow = false;
    trace.steps.pop();
    assert!(!valid(&trace));
}

#[test]
fn scroll_work_reuse_through_eof() {
    let range = |i: usize| [i * 10, (i * 10 + 36).min(10001)];
    let mut trace = Trace {
        enabled: true,
        clamp: range(1000),
        steps: (0..1000)
            .map(|index| {
                let (calls, reused) = match index {
                    0 => ([10, 26], 0),
                    1 => ([10, 4], 22),
                    996 => ([5, 0], 26),
                    997 => ([0, 0], 21),
                    998 => ([0, 0], 11),
                    999 => ([0, 0], 1),
                    _ => ([10, 0], 26),
                };
                Step {
                    index,
                    before: range(index),
                    after: range(index + 1),
                    elapsed_ns: Some(1999),
                    phases_ns: [100, 200, 300],
                    residual_ns: Some(1399),
                    clock_reads: 6,
                    text: calls,
                    gutter: calls,
                    reused,
                    ..Step::default()
                }
            })
            .collect(),
        ..Trace::default()
    };
    let valid = |t: &Trace| t.valid(&[0.001; 1000], 0.);
    assert!(valid(&trace));
    for (index, text, gutter, reused) in [
        (999, [0, 0], [0, 0], 0),
        (998, [0, 0], [0, 0], 10),
        (997, [0, 1], [0, 1], 21),
        (996, [0, 0], [0, 0], 31),
        (996, [5, 0], [4, 0], 26),
        (1, [10, 3], [10, 4], 22),
        (1, [10, 4], [10, 3], 22),
        (1, [10, 4], [10, 4], u64::MAX),
    ] {
        let original = trace.steps[index].clone();
        trace.steps[index].text = text;
        trace.steps[index].gutter = gutter;
        trace.steps[index].reused = reused;
        assert!(!valid(&trace), "step {index}");
        trace.steps[index] = original;
    }
    trace.steps[999].clock_reads = 5;
    assert!(!valid(&trace));
}

mod comparison {
    use std::fs;
    use std::path::Path;

    use serde_json::{Value, json};
    use storm_perf::{FRAME_MS_120HZ, Report};

    use super::{Step, Trace};

    const ORDER: [&str; 4] = ["on", "off", "off", "on"];

    fn ordinary(root: &Path) -> Vec<Value> {
        let index = fs::read_to_string(root.join("target/perf/editor-rounds.log")).unwrap();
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
            let bytes = fs::read(root.join(path)).unwrap();
            let report: Report = serde_json::from_slice(&bytes).unwrap();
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
            let mut reused = 0_u128;
            let mut counts = [[0_u128; 2]; 4];
            for s in &group {
                for (sum, ns) in phases.iter_mut().zip(s.phases_ns) {
                    *sum += u128::from(ns);
                }
                phases[3] += u128::from(s.residual_ns.unwrap());
                reused += u128::from(s.reused);
                let pairs = [s.text, s.gutter, s.jobs, s.gap_jobs];
                for (sum, pair) in counts.iter_mut().zip(pairs) {
                    sum[0] += u128::from(pair[0]);
                    sum[1] += u128::from(pair[1]);
                }
            }
            json!({
                "frames": group.len(), "phase_totals_ns": phases,
                "counts": counts, "reused": reused,
            })
        });
        Value::from(totals)
    }

    fn save(root: &Path, dir: &Path, controls: &[(Trace, Vec<f64>, f64)]) {
        let sessions = ordinary(root);
        let mut diagnostics = Vec::new();
        for (index, (trace, samples, missed)) in controls.iter().enumerate() {
            diagnostics.push(json!({
                "index": index, "mode": ORDER[index], "missed": missed,
                "on_time_and_late": compare(trace, samples),
            }));
        }
        let comparison = json!({"ordinary": sessions, "diagnostics": diagnostics});
        fs::write(dir.join("comparison.json"), comparison.to_string()).unwrap();
        assert_eq!(sessions.len(), 6);
        assert_eq!(controls.len(), ORDER.len());
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires the separate Mac release binary and completed ordinary sessions"]
    fn scroll_work_trace() {
        use std::time::Duration;
        use storm_perf::session::{Run, write_source};

        std::env::set_current_dir(std::env::var_os("GITHUB_WORKSPACE").unwrap()).unwrap();
        let dir = Path::new("target/scroll-work").canonicalize().unwrap();
        let source = write_source(&dir, 10_000).unwrap();
        let app = Path::new("target/release/openstorm-scroll-work");
        fs::write(dir.join("order.json"), json!(ORDER).to_string()).unwrap();
        let mut previous = None;
        let mut controls = Vec::new();
        for (index, mode) in ORDER.into_iter().enumerate() {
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
            // The 550 px control includes a partial 36th row at the default 15.6 px pitch.
            for step in &trace.steps {
                for [start, end] in [step.before, step.after] {
                    assert_eq!(end, (start + 36).min(10001));
                }
            }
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
            controls.push((trace, samples, missed));
        }
        save(Path::new("."), &dir, &controls);
    }

    #[test]
    fn scroll_work_comparison() {
        let root = std::env::temp_dir().join(format!("scroll-work-{}", std::process::id()));
        let perf = root.join("target/perf");
        fs::create_dir_all(&perf).unwrap();
        for (file, samples) in [
            ("perf-report.json", vec![1., 9., 2., 3., 4., 10.]),
            ("perf-main.json", vec![11., 12., 5., 6., 13., 7., 8.]),
        ] {
            let mut report = Report::new();
            report.samples.insert("scroll_ms".into(), samples);
            fs::write(root.join(file), json!(report).to_string()).unwrap();
        }
        let mut index = String::from("{\"session\":\"type\"}\n");
        let mut expected = Vec::new();
        for case in [
            ("candidate", 1, 1, 0, 2, vec![1., 9.], 1, 1, 998),
            ("baseline", 1, 2, 0, 3, vec![11., 12., 5.], 2, 1, 997),
            ("baseline", 2, 1, 3, 5, vec![6., 13.], 1, 1, 998),
            ("candidate", 2, 2, 2, 5, vec![2., 3., 4.], 0, 3, 997),
            ("candidate", 3, 1, 5, 6, vec![10.], 1, 0, 999),
            ("baseline", 3, 2, 5, 7, vec![7., 8.], 0, 2, 998),
        ] {
            let (role, round, position, start, end, samples, late, on_time, missed) = case;
            let source = json!({
                "session": "scroll", "role": role, "round": round, "position": position,
                "frame_start": start, "frame_end": end,
            });
            index.push_str(&source.to_string());
            index.push('\n');
            expected.push(json!({
                "source": source, "samples_ms": samples, "late": late,
                "on_time": on_time, "missed": missed,
            }));
        }
        fs::write(perf.join("editor-rounds.log"), index).unwrap();

        let mut controls = Vec::new();
        let mut rows = Vec::new();
        for (index, mode) in ["on", "off", "off", "on"].into_iter().enumerate() {
            let enabled = mode == "on";
            let first = index as u64 + 1;
            let k = if enabled { first } else { 0 };
            let paint = |ms: u64, n: u64| Step {
                elapsed_ns: Some(ms * 1_000_000),
                phases_ns: [n, 2 * n, 3 * n],
                residual_ns: Some(ms * 1_000_000 - 6 * n),
                text: [n, 2 * n],
                gutter: [3 * n, 4 * n],
                reused: 9 * n,
                jobs: [5 * n, 6 * n],
                gap_jobs: [7 * n, 8 * n],
                ..Step::default()
            };
            let miss = Step {
                elapsed_ns: None,
                residual_ns: None,
                ..paint(1, 99 * k)
            };
            let trace = Trace {
                enabled,
                steps: vec![paint(first, k), miss, paint(9, 5 * k), paint(3, 2 * k)],
                ..Trace::default()
            };
            controls.push((trace, vec![first as f64, 9., 3.], 1.));
            let residual = (first + 3) * 1_000_000 - 18 * k;
            rows.push(json!({
                "index": index, "mode": mode, "missed": 1.0,
                "on_time_and_late": [
                    {
                        "frames": 2, "phase_totals_ns": [3*k, 6*k, 9*k, residual],
                        "reused": 27*k,
                        "counts": [[3*k, 6*k], [9*k, 12*k], [15*k, 18*k], [21*k, 24*k]],
                    },
                    {
                        "frames": 1, "phase_totals_ns": [5*k, 10*k, 15*k, 9_000_000 - 30*k],
                        "reused": 45*k,
                        "counts": [[5*k, 10*k], [15*k, 20*k], [25*k, 30*k], [35*k, 40*k]],
                    },
                ],
            }));
        }
        save(&root, &root, &controls);
        let bytes = fs::read(root.join("comparison.json")).unwrap();
        let saved: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(saved["ordinary"], json!(expected));
        assert_eq!(saved["diagnostics"], json!(rows));
        fs::remove_dir_all(root).unwrap();
    }
}

// Temporary diagnostic only. Use the same source, reader, dispatch and movement
// count as D14. Each pair starts two new processes on the same hosted Mac.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires four pinned release binaries from the diagnostic workflow"]
fn t119_isolated_scroll() {
    use serde_json::{Value, json};
    use std::fs;
    use std::path::PathBuf;
    use std::time::Duration;
    use storm_perf::session::{Run, write_source};

    let root = PathBuf::from(std::env::var_os("GITHUB_WORKSPACE").unwrap());
    std::env::set_current_dir(&root).unwrap();
    let dir = root.join("evidence");
    let bin = PathBuf::from(std::env::var_os("RUNNER_TEMP").unwrap());
    let source = write_source(&dir, 10_000).unwrap();
    let order = [
        ("trace", "AB"),
        ("ordinary", "BA"),
        ("trace", "AA"),
        ("ordinary", "BB"),
        ("trace", "BB"),
        ("ordinary", "AA"),
        ("trace", "BA"),
        ("ordinary", "AB"),
        ("ordinary", "BA"),
        ("trace", "BA"),
        ("ordinary", "AA"),
        ("trace", "BB"),
        ("ordinary", "BB"),
        ("trace", "AA"),
        ("ordinary", "AB"),
        ("trace", "AB"),
    ];
    fs::write(dir.join("order.json"), json!(order).to_string()).unwrap();
    let mut failures = Vec::new();
    for (pair, (mode, sides)) in order.into_iter().enumerate() {
        for (slot, side) in sides.chars().enumerate() {
            let tag = format!("{pair:02}-{slot}-{side}-{mode}");
            // Retain every other slot even if one launch or reconciliation fails.
            let result = std::panic::catch_unwind(|| {
                let app = bin.join(format!("{side}-{mode}"));
                let trace_path = dir.join(format!("{tag}.json"));
                let mut env = Vec::new();
                if mode == "trace" {
                    env = vec![
                        ("OPENSTORM_SCROLL_WORK".into(), "on".into()),
                        (
                            "OPENSTORM_SCROLL_OUTPUT".into(),
                            trace_path.display().to_string(),
                        ),
                        ("T119_NATIVE_PANE".into(), "1".into()),
                    ];
                }
                println!("{tag}");
                let log = dir.join(format!("{tag}.log"));
                let mut run = Run::start_with(&app, &env, "scroll", Some(&source), &log).unwrap();
                let timeout = Duration::from_secs(120);
                run.expect_event("first_highlight", timeout).unwrap();
                let (samples, missed) = run.frames("scroll", timeout).unwrap();
                drop(run);
                let d14 = json!({
                    "pair": pair, "slot": slot, "build": app.file_name().unwrap().to_str().unwrap(),
                    "revision": std::env::var(side.to_string()).unwrap(),
                    "samples_ms": samples, "missed": missed,
                });
                fs::write(dir.join(format!("{tag}.d14.json")), d14.to_string()).unwrap();
                if mode == "ordinary" {
                    assert!(!trace_path.exists());
                    return;
                }
                let bytes = fs::read(trace_path).unwrap();
                let trace: Trace = serde_json::from_slice(&bytes).unwrap();
                assert!(trace.enabled && trace.valid(&samples, missed), "{tag}");
                let raw: Value = serde_json::from_slice(&bytes).unwrap();
                for (record, step) in raw["steps"].as_array().unwrap().iter().zip(&trace.steps) {
                    if step.elapsed_ns.is_none() {
                        continue;
                    }
                    let cpu = record["cpu_ns"].as_array().unwrap();
                    assert_eq!(cpu.len(), 3);
                    assert!(cpu.iter().all(Value::is_u64));
                    assert!(record["canvas"][0].as_f64().unwrap() > 0.);
                    assert!(record["canvas"][1].as_f64().unwrap() > 0.);
                    if side == 'A' {
                        assert_eq!(step.reused, 0);
                        assert_eq!(record["evictions"], json!([0, 0]));
                        assert_eq!(record["rebuilds"], json!([0, 0]));
                    }
                }
            });
            if result.is_err() {
                failures.push(tag);
            }
        }
    }
    assert!(failures.is_empty(), "incomplete slots: {failures:?}");
}
