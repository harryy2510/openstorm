//! Separate Mac controls. Nothing here participates in D15.
use std::collections::HashSet;

use serde::Deserialize;
use serde_json::{Value, json};

const ORDER: [&str; 8] = ["A", "B", "B", "A", "A", "A", "B", "B"];
type Stamp = [u64; 3];
type Phases = Vec<Option<PhasesForKey>>;

#[derive(Clone, Copy, Debug, PartialEq)]
enum PhasesForKey {
    Reentrant(Stamp, Stamp),
    Deferred(Stamp, Stamp),
}

use PhasesForKey::{Deferred, Reentrant};

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Key {
    ordinal: usize,
    start: Stamp,
    returned: Stamp,
    paint_before_return: bool,
    paint: Option<Stamp>,
    d14_ns: Option<u64>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Frames {
    event: String,
    samples_us: Vec<u64>,
    missed: usize,
}

impl Frames {
    fn valid(&self) -> bool {
        self.event == "keystrokes"
            && !self.samples_us.is_empty()
            && self.missed.checked_add(self.samples_us.len()) == Some(1000)
    }
}

fn delta(a: Stamp, b: Stamp) -> Option<Stamp> {
    Some([
        b[0].checked_sub(a[0])?,
        b[1].checked_sub(a[1])?,
        b[2].checked_sub(a[2])?,
    ])
}

fn reconcile(keys: &[Key], frames: &Frames) -> Option<Phases> {
    if keys.len() != 1000 || !frames.valid() {
        return None;
    }
    let mut previous = [0; 3];
    let mut samples = frames.samples_us.iter();
    let mut phases = Vec::new();
    let mut missed = 0;
    for (i, key) in keys.iter().enumerate() {
        if key.ordinal != i {
            return None;
        }
        delta(previous, key.start)?;
        let dispatch = delta(key.start, key.returned)?;
        previous = key.returned;
        match (key.paint, key.d14_ns) {
            (Some(paint), Some(ns)) => {
                let phases_for_key = if key.paint_before_return {
                    let to_paint = delta(key.start, paint)?;
                    let to_return = delta(paint, key.returned)?;
                    if dispatch[0].checked_sub(to_return[0])? != ns {
                        return None;
                    }
                    Reentrant(to_paint, to_return)
                } else {
                    let to_paint = delta(key.returned, paint)?;
                    if dispatch[0].checked_add(to_paint[0])? != ns {
                        return None;
                    }
                    previous = paint;
                    Deferred(dispatch, to_paint)
                };
                if *samples.next()? != ns / 1000 {
                    return None;
                }
                phases.push(Some(phases_for_key));
            }
            (None, None) if !key.paint_before_return => {
                missed += 1;
                phases.push(None);
            }
            _ => return None,
        }
    }
    (missed == frames.missed && samples.next().is_none()).then_some(phases)
}

#[test]
fn type_trace_reconcile() {
    let mut keys = Vec::new();
    let mut frames = Frames {
        event: "keystrokes".into(),
        samples_us: Vec::new(),
        missed: 2,
    };
    for ordinal in 0..1000 {
        let base = ordinal as u64 * 10_000;
        let ns = (ordinal != 1 && ordinal != 999).then_some(1998 + ordinal as u64 * 2);
        if let Some(total) = ns {
            frames.samples_us.push(total / 1000);
        }
        keys.push(Key {
            ordinal,
            start: [base; 3],
            returned: [base + 950, base, base + 3000],
            paint_before_return: false,
            paint: ns.map(|n| [base + n, base + 500, base + 6000]),
            d14_ns: ns,
        });
    }
    assert_eq!(&frames.samples_us[..2], &[1, 2]);
    let valid = |keys: &[Key]| reconcile(keys, &frames).is_some();
    let phases = reconcile(&keys, &frames).unwrap();
    assert_eq!(phases[0], Some(Deferred([950, 0, 3000], [1048, 500, 3000])));
    assert_eq!(phases[1], None);
    assert_eq!(phases[2], Some(Deferred([950, 0, 3000], [1052, 500, 3000])));
    assert_eq!(phases[999], None);
    assert!(!valid(&keys[1..]));
    let reject = |change: fn(&mut Vec<Key>)| {
        let mut bad = keys.clone();
        change(&mut bad);
        assert!(!valid(&bad));
    };
    reject(|k| k[2].ordinal = 3);
    reject(|k| k[2].ordinal = 1);
    reject(|k| k.swap(2, 3));
    reject(|k| k[0].d14_ns = Some(1999));
    reject(|k| k[1].d14_ns = Some(0));
    reject(|k| k[1].start[2] = 0);
    reject(|k| k[2].returned[1] = 0);
    reject(|k| k[2].paint.as_mut().unwrap()[2] = 0);
    reject(|k| k[2].returned[0] = u64::MAX);
    reject(|k| k[2].paint.as_mut().unwrap()[0] = 0);
    reject(|k| k[1].paint_before_return = true);
    reject(|k| k[2].paint_before_return = true);

    let mut sync = keys.clone();
    sync[0].paint_before_return = true;
    sync[0].returned = [3000, 700, 8000];
    assert_eq!(
        reconcile(&sync, &frames).unwrap()[0],
        Some(Reentrant([1998, 500, 6000], [1002, 200, 2000]))
    );
    for (clock, paint) in sync[0].paint.unwrap().into_iter().enumerate() {
        let mut bad = sync.clone();
        bad[0].returned[clock] = paint - 1;
        assert!(!valid(&bad));
        let mut bad = sync.clone();
        bad[1].start[clock] = sync[0].returned[clock] - 1;
        assert!(!valid(&bad));
    }
    sync[0].d14_ns = Some(1999);
    assert!(!valid(&sync));
    let mut altered = frames.clone();
    altered.missed = usize::MAX;
    assert!(reconcile(&keys, &altered).is_none());
    altered.missed = 3;
    assert!(reconcile(&keys, &altered).is_none());
    frames.samples_us.swap(0, 1);
    assert!(reconcile(&keys, &frames).is_none());
}

// Keep the original process identity and bytes until all eight processes exit.
struct Slot {
    index: usize,
    mode: &'static str,
    pid: u32,
    frames: Value,
    trace: Option<Value>,
}

fn ordered(slots: &[Slot]) -> bool {
    let mut seen = HashSet::new();
    let (slot_pairs, _) = slots.as_chunks::<2>();
    let pairs = slot_pairs
        .iter()
        .map(|pair| [pair[0].mode, pair[1].mode].concat());
    slots.len() == 8
        && pairs.eq(["AB", "BA", "AA", "BB"])
        && slots.iter().enumerate().all(|(i, s)| {
            s.index == i
                && matches!(s.mode, "A" | "B")
                && seen.insert(s.pid)
                && s.trace.is_some() == (s.mode == "A")
                && s.trace.as_ref().is_none_or(|t| t["pid"] == s.pid)
                && slots[..i].iter().all(|other| {
                    let same_keys = match (&s.trace, &other.trace) {
                        (Some(a), Some(b)) => a["keys"] == b["keys"],
                        _ => false,
                    };
                    !same_keys && other.frames != s.frames
                })
        })
}

fn comparisons(traces: &[(usize, Phases)]) -> Vec<Value> {
    let mut rows = Vec::new();
    for ordinal in 0..1000 {
        let mut late = Vec::new();
        let mut on_time = Vec::new();
        for (slot, keys) in traces {
            if let Some(phases) = keys[ordinal] {
                let (elapsed, row) = match phases {
                    Reentrant(to_paint, to_return) => (
                        to_paint[0],
                        json!({
                            "slot": slot, "start_to_paint_ns": to_paint,
                            "paint_to_return_ns": to_return,
                        }),
                    ),
                    Deferred(dispatch, to_paint) => (
                        dispatch[0] + to_paint[0],
                        json!({"slot": slot, "dispatch_ns": dispatch, "to_paint_ns": to_paint}),
                    ),
                };
                if elapsed > 8_000_000 {
                    late.push(row);
                } else {
                    on_time.push(row);
                }
            }
        }
        if !late.is_empty() {
            rows.push(json!({"ordinal": ordinal, "late": late, "on_time": on_time}));
        }
    }
    rows
}

#[test]
fn type_trace_evidence() {
    let slot = |index: usize, mode: &'static str| Slot {
        index,
        mode,
        pid: index as u32 + 1,
        frames: json!({"samples_us": [index]}),
        trace: (mode == "A").then(|| json!({"pid": index + 1, "keys": [index]})),
    };
    let mut slots: Vec<_> = ORDER
        .into_iter()
        .enumerate()
        .map(|(index, mode)| slot(index, mode))
        .collect();
    assert!(ordered(&slots));
    // Repeat AB instead of BA with unique evidence at the correct indices.
    slots[2] = slot(2, "A");
    slots[3] = slot(3, "B");
    assert!(!ordered(&slots));
    slots[2] = slot(2, "B");
    slots[3] = slot(3, "A");
    assert!(ordered(&slots));
    assert!(!ordered(&slots[..7]));
    slots.swap(0, 1);
    assert!(!ordered(&slots));
    slots.swap(0, 1);
    slots[1].mode = "A";
    assert!(!ordered(&slots));
    slots[1].mode = "B";
    slots[4].trace = slots[0].trace.clone();
    assert!(!ordered(&slots));
    slots[4].trace = Some(json!({"pid": 5, "keys": [0]}));
    assert!(!ordered(&slots));
    slots[4].trace = Some(json!({"pid": 5, "keys": [4]}));
    slots[7].frames = slots[6].frames.clone();
    assert!(!ordered(&slots));
    slots[7].frames = json!({"samples_us": [7]});
    slots[7].pid = slots[6].pid;
    assert!(!ordered(&slots));

    let mut a = vec![None; 1000];
    let mut b = a.clone();
    a[2] = Some(Deferred([7_000_001, 1, 2], [1_000_000, 3, 4]));
    b[2] = Some(Deferred([7_000_000, 5, 6], [1_000_000, 7, 8]));
    b[1] = b[2];
    let mut c = vec![None; 1000];
    c[2] = Some(Reentrant([8_000_000, 9, 10], [500, 11, 12]));
    let rows = comparisons(&[(0, a), (4, b), (5, c)]);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["ordinal"], 2);
    assert_eq!(rows[0]["late"][0]["slot"], 0);
    assert_eq!(rows[0]["on_time"][0]["slot"], 4);
    let sync = &rows[0]["on_time"][1];
    assert_eq!(sync["start_to_paint_ns"], json!([8_000_000, 9, 10]));
    assert_eq!(sync["paint_to_return_ns"], json!([500, 11, 12]));
    let draw = &rows[0]["on_time"][0]["to_paint_ns"];
    assert_eq!(*draw, json!([1000000, 7, 8]));
}

#[cfg(target_os = "macos")]
mod mac {
    use std::fs;
    use std::path::Path;
    use std::process::Command;
    use std::time::Duration;

    use storm_perf::percentile;
    use storm_perf::session::{Run, write_source};

    use super::*;

    fn read(path: impl AsRef<Path>) -> Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    fn digest(path: &Path) -> String {
        let mut command = Command::new("shasum");
        let output = command.args(["-a", "256"]).arg(path).output().unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    }

    fn ordinary() -> Vec<Value> {
        let index = fs::read_to_string("target/perf/editor-rounds.log").unwrap();
        let reports = [read("perf-report.json"), read("perf-main.json")];
        let mut offsets = [0; 2];
        let mut rows = Vec::new();
        for line in index.lines() {
            let entry: Value = serde_json::from_str(line).unwrap();
            if entry["session"] != "type" {
                continue;
            }
            let i = rows.len();
            let role = [0, 1, 1, 0, 0, 1][i];
            let report = &reports[role];
            assert_eq!(entry["role"], ["candidate", "baseline"][role]);
            for field in ["role", "revision", "run_id"] {
                assert_eq!(entry[field], report["idle"][field]);
            }
            assert_eq!(entry["success"], true);
            assert_eq!(entry["round"], i / 2 + 1);
            assert_eq!(entry["position"], i % 2 + 1);
            assert_eq!(entry["sample_index"], i / 2);
            assert_eq!(entry["frame_start"], offsets[role]);
            let end = entry["frame_end"].as_u64().unwrap() as usize;
            let pool = report["samples"]["keystroke_ms"].as_array().unwrap();
            let samples: Vec<_> = pool[offsets[role]..end]
                .iter()
                .map(|ms| ms.as_f64().unwrap())
                .collect();
            offsets[role] = end;
            let misses = &report["samples"]["keystroke_missed"];
            let missed = misses[i / 2].as_f64().unwrap();
            assert_eq!(samples.len() as f64 + missed, 1000.);
            let p99 = percentile(&samples, 0.99).unwrap();
            assert_eq!(report["samples"]["keystroke_p99_ms"][i / 2], p99);
            rows.push(json!({"source": entry, "p99_ms": p99, "missed": missed}));
        }
        assert_eq!(rows.len(), 6);
        for (report, end) in reports.iter().zip(offsets) {
            let pool = report["samples"]["keystroke_ms"].as_array().unwrap();
            assert_eq!(pool.len(), end);
        }
        rows
    }

    #[test]
    #[ignore = "requires the separate Mac release binary and completed ordinary sessions"]
    fn type_trace_pairs() {
        std::env::set_current_dir(std::env::var_os("GITHUB_WORKSPACE").unwrap()).unwrap();
        let root = Path::new("target/type-trace").canonicalize().unwrap();
        let source = write_source(&root, 5000).unwrap();
        let app = Path::new("target/release/openstorm-type-trace");
        let timeout = Duration::from_secs(120);
        let hash = fs::read_to_string(root.join("binary.sha256")).unwrap();
        let mut slots = Vec::new();
        let order = json!({"pairs": ["AB", "BA", "AA", "BB"], "modes": ORDER});
        fs::write(root.join("order.json"), order.to_string()).unwrap();
        for (index, mode) in ORDER.into_iter().enumerate() {
            let dir = root.join(index.to_string());
            fs::create_dir(&dir).unwrap();
            let path = dir.join("trace.json");
            let output = if mode == "A" {
                path.display().to_string()
            } else {
                String::new()
            };
            let env = [("OPENSTORM_TYPE_TRACE".into(), output)];
            let log = dir.join("stderr.log");
            assert_eq!(digest(app), hash);
            let mut run = Run::start_with(app, &env, "type", Some(&source), &log).unwrap();
            let pid = run.pid();
            let launch = json!({
                "index": index, "mode": mode, "pid": pid, "binary_sha256": hash,
            });
            fs::write(dir.join("launch.json"), launch.to_string()).unwrap();
            run.expect_event("first_highlight", timeout).unwrap();
            let frames = run.expect_event("keystrokes", timeout).unwrap().json;
            fs::write(dir.join("d14.json"), frames.to_string()).unwrap();
            let end = run.expect_event("end", timeout).unwrap();
            assert_eq!(end.json, json!({"event": "end"}));
            drop(run);
            slots.push(Slot {
                index,
                mode,
                pid,
                frames,
                trace: path.try_exists().unwrap().then(|| read(&path)),
            });
        }

        assert_eq!(read(root.join("order.json")), order);
        assert!(ordered(&slots));
        let mut controls = Vec::new();
        let mut traces = Vec::new();
        for slot in slots {
            let dir = root.join(slot.index.to_string());
            let launch = read(dir.join("launch.json"));
            assert_eq!(launch["binary_sha256"], hash);
            assert_eq!(launch["pid"], slot.pid);
            assert_eq!(launch["index"], slot.index);
            assert_eq!(launch["mode"], slot.mode);
            assert!(dir.join("stderr.log").is_file());
            assert_eq!(read(dir.join("d14.json")), slot.frames);
            let frames: Frames = serde_json::from_value(slot.frames).unwrap();
            assert!(frames.valid());
            let path = dir.join("trace.json");
            assert_eq!(path.try_exists().unwrap(), slot.trace.is_some());
            if let Some(trace) = slot.trace {
                assert_eq!(read(&path), trace);
                assert_eq!(trace["path"], path.to_str().unwrap());
                for key in trace["keys"].as_array().unwrap() {
                    assert!(key.get("paint").is_some() && key.get("d14_ns").is_some());
                }
                let keys: Vec<Key> = serde_json::from_value(trace["keys"].clone()).unwrap();
                traces.push((slot.index, reconcile(&keys, &frames).unwrap()));
            }
            let samples = &frames.samples_us;
            let ms: Vec<_> = samples.iter().map(|&us| us as f64 / 1000.).collect();
            controls.push(json!({
                "launch": launch, "missed": frames.missed, "p99_ms": percentile(&ms, 0.99),
            }));
        }
        let comparison = json!({
            "controls": controls, "ordinary": ordinary(), "matched": comparisons(&traces),
        });
        fs::write(root.join("comparison.json"), comparison.to_string()).unwrap();
    }

    // Diagnostic branch only. Each block contains a pair in all three modes.
    // The second half mirrors the first, including its mode order.
    #[test]
    #[ignore = "requires pinned T120 and main Mac executables"]
    fn t120_matched() {
        std::env::set_current_dir(std::env::var_os("GITHUB_WORKSPACE").unwrap()).unwrap();
        let root = Path::new("evidence").canonicalize().unwrap();
        let source = write_source(&root, 5000).unwrap();
        let hashes = fs::read_to_string(root.join("binaries.sha256")).unwrap();
        let mut pids = HashSet::new();
        let mut rows = Vec::new();
        let mut traces = Vec::new();
        let mut seen = Vec::new();
        let mut plan = Vec::new();
        for (pair, modes) in [
            ("CM", "OAB"), ("MM", "ABO"), ("CC", "BOA"), ("MC", "OBA"),
            ("MC", "ABO"), ("CC", "AOB"), ("MM", "OBA"), ("CM", "BAO"),
        ] {
            for mode in modes.chars() {
                for role in pair.chars() {
                    plan.push((role.to_string(), mode.to_string()));
                }
            }
        }
        fs::write(root.join("plan.json"), json!(plan).to_string()).unwrap();
        for (slot, (role, mode)) in plan.iter().enumerate() {
            let app_name = if mode == "O" { "openstorm" } else { "openstorm-type-trace" };
            let app = Path::new("bin").join(role).join(app_name);
            let hash = digest(&app);
            assert!(hashes.lines().any(|line| line == hash.trim_end()));
            let dir = root.join(format!("{slot:02}"));
            fs::create_dir(&dir).unwrap();
            let path = dir.join("trace.json");
            let output = if mode == "A" { path.display().to_string() } else { String::new() };
            let env = [("OPENSTORM_TYPE_TRACE".into(), output)];
            let log = dir.join("stderr.log");
            let mut run = Run::start_with(&app, &env, "type", Some(&source), &log).unwrap();
            let pid = run.pid();
            let launch = json!({
                "slot": slot, "role": role, "mode": mode, "pid": pid,
                "revision": std::env::var(role).unwrap(), "binary": hash,
                "run": std::env::var("GITHUB_RUN_ID").unwrap(),
                "attempt": std::env::var("GITHUB_RUN_ATTEMPT").unwrap(),
            });
            fs::write(dir.join("launch.json"), launch.to_string()).unwrap();
            assert!(pids.insert(pid));
            let timeout = Duration::from_secs(120);
            run.expect_event("first_highlight", timeout).unwrap();
            let raw = run.expect_event("keystrokes", timeout).unwrap().json;
            fs::write(dir.join("d14.json"), raw.to_string()).unwrap();
            assert_eq!(run.expect_event("end", timeout).unwrap().json, json!({"event": "end"}));
            drop(run);
            assert_eq!(read(dir.join("launch.json")), launch);
            assert_eq!(read(dir.join("d14.json")), raw);
            assert!(log.is_file() && !seen.contains(&raw));
            seen.push(raw.clone());
            let frames: Frames = serde_json::from_value(raw).unwrap();
            assert!(frames.valid());
            assert_eq!(path.try_exists().unwrap(), mode == "A");
            if mode == "A" {
                let trace = read(&path);
                assert_eq!(trace["pid"], pid);
                assert_eq!(trace["path"], path.to_str().unwrap());
                for key in trace["keys"].as_array().unwrap() {
                    assert!(key.get("paint").is_some() && key.get("d14_ns").is_some());
                }
                let keys: Vec<Key> = serde_json::from_value(trace["keys"].clone()).unwrap();
                traces.push((slot, reconcile(&keys, &frames).unwrap()));
            }
            let ms: Vec<_> = frames.samples_us.iter().map(|&us| us as f64 / 1000.).collect();
            rows.push(json!({
                "launch": launch, "p99_ms": percentile(&ms, 0.99), "missed": frames.missed,
                "over_8ms": ms.iter().filter(|&&sample| sample > 8.).count(),
            }));
        }
        assert_eq!(rows.len(), 48);
        assert_eq!(traces.len(), 16);
        assert_eq!(read(root.join("plan.json")), json!(plan));
        let comparison = json!({"sessions": rows, "matched": comparisons(&traces)});
        fs::write(root.join("comparison.json"), comparison.to_string()).unwrap();
    }
}
