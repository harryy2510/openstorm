//! Diagnostics only. Never feed an observer result back into the paired gate.
use std::fs;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use storm_perf::session::Run;
use storm_perf::{FRAME_MS_120HZ, percentile};

// A bound e on EACH wall and CPU reading gives 2e on the CPU delta plus
// 4e on the two wall gaps. Resolution alone supplies no such guarantee.
fn bounds(wall: u64, cpu: u64, excess: u64, error: Option<u64>) -> Option<[u64; 2]> {
    let e = error?;
    let allowance = e.checked_mul(6)?;
    // The full outer interval uses only two wall endpoints and two CPU reads.
    let outer = wall.checked_add(excess)?;
    if cpu > outer.checked_add(e.checked_mul(4)?)? {
        return None;
    }
    let lower = cpu.saturating_sub(excess.checked_add(allowance)?);
    Some([lower, cpu.checked_add(allowance)?])
}

#[test]
fn scroll_cpu_bounds() {
    assert_eq!(bounds(100, 50, 5, Some(1)), Some([39, 56]));
    assert_eq!(bounds(100, 0, 0, Some(10)), Some([0, 60]));
    assert_eq!(bounds(100, 50, 5000, Some(1)), Some([0, 56]));
    assert_eq!(bounds(100, 105, 0, Some(1)), None);
    assert_eq!(bounds(100, 50, 0, None), None);
    assert_eq!(bounds(u64::MAX, 1, 1, Some(0)), None);
    assert_eq!(bounds(1, 1, 1, Some(u64::MAX)), None);
    assert_eq!(bounds(u64::MAX - 4, u64::MAX, 0, Some(1)), None);
}

fn hex(field: &str) -> Option<Option<u64>> {
    if field == "?" {
        return Some(None);
    }
    let n = u64::from_str_radix(field, 16).ok()?;
    (field == format!("{n:x}")).then_some(Some(n))
}

fn reconcile(log: &str, ms: &[f64], drops: f64) -> Option<Value> {
    let lines = log.split_inclusive('\n');
    let mut records = lines.filter(|s| s.contains("scroll-cpu-"));
    let line = records.next()?.strip_suffix(" end\n")?;
    if records.next().is_some() || log.contains("[stderr truncated]") || ms.is_empty() {
        return None;
    }
    let mut tokens = line.strip_prefix("scroll-cpu-v1 ")?.split(' ');
    let resolution = hex(tokens.next()?)?;
    // V1 has no independently established host accuracy. Reject invented guarantees.
    let error = hex(tokens.next()?)?;
    if error.is_some() {
        return None;
    }
    let mut samples = ms.iter();
    let mut rows = Vec::new();
    let mut missed = 0;
    let mut late = 0;
    for ordinal in 1..=1000 {
        let mut fields = tokens.next()?.split(':');
        let expected = ordinal.to_string();
        if fields.next()? != expected {
            return None;
        }
        let Some(ns) = fields.next() else {
            missed += 1;
            rows.push(Value::Null);
            continue;
        };
        let wall = hex(ns)??;
        let delta = hex(fields.next()?)?;
        let excess = hex(fields.next()?)?;
        let sample = (wall / 1000) as f64 / 1000.;
        if fields.next().is_some() || *samples.next()? != sample {
            return None;
        }
        let over = sample > FRAME_MS_120HZ;
        late += usize::from(over);
        let clocks = delta.zip(excess);
        let range = clocks.and_then(|(d, x)| bounds(wall, d, x, error));
        rows.push(json!({
            "move": ordinal, "late": over, "wall_ns": wall,
            "cpu_delta_ns": delta, "outer_excess_ns": excess, "cpu_range_ns": range,
        }));
    }
    if tokens.next().is_some() || samples.next().is_some() || drops != (missed + late) as f64 {
        return None;
    }
    Some(json!({
        "resolution_ns": resolution, "accuracy_ns": error,
        "missed": missed, "late": late, "drops": drops, "rows": rows,
    }))
}

// Individual ties and failed readings are valid. A whole enabled launch must
// show that the thread clock advanced, even when its accuracy is unknown.
fn observed_cpu(evidence: &Value) -> bool {
    let Some(rows) = evidence["rows"].as_array() else {
        return false;
    };
    rows.iter()
        .any(|row| row["cpu_delta_ns"].as_u64().is_some_and(|n| n > 0))
}

fn matched(sessions: &[Value]) -> Vec<Value> {
    let mut comparisons = Vec::new();
    for i in 0..1000 {
        let mut late = Vec::new();
        let mut on_time = Vec::new();
        for (index, session) in sessions.iter().enumerate() {
            let paint = &session["evidence"]["rows"][i];
            let row = json!({"session": index, "paint": paint});
            match paint["late"].as_bool() {
                Some(true) => late.push(row),
                Some(false) => on_time.push(row),
                None => {}
            }
        }
        if !late.is_empty() && !on_time.is_empty() {
            comparisons.push(json!({"move": i + 1, "late": late, "on_time": on_time}));
        }
    }
    comparisons
}

#[test]
fn scroll_cpu_log() {
    use std::fmt::Write as _;
    let mut log = String::from("other log\nscroll-cpu-v1 3e8 ?");
    let mut ms = Vec::new();
    for i in 1..=1000 {
        write!(log, " {i}").unwrap();
        if i != 2 && i != 1000 {
            let ns = if i == 3 { 8_334_000 } else { 8_333_999 };
            write!(log, ":{ns:x}:2:1").unwrap();
            ms.push(if i == 3 { 8.334 } else { 8.333 });
        }
    }
    log.push_str(" end\n");
    let good = reconcile(&log, &ms, 3.).unwrap();
    assert!(observed_cpu(&good));
    assert!(good["accuracy_ns"].is_null());
    let unknown = log.replace(":2:1", ":?:?");
    let joined = reconcile(&unknown, &ms, 3.).unwrap();
    assert_eq!(joined["rows"].as_array().unwrap().len(), 1000);
    assert!(!observed_cpu(&joined));
    assert!(!observed_cpu(&Value::Null));
    let partial = unknown.replacen(":?:?", ":2:1", 1);
    let joined = reconcile(&partial, &ms, 3.).unwrap();
    assert!(observed_cpu(&joined));
    assert!(joined["rows"][0]["cpu_range_ns"].is_null());
    assert!(joined["rows"][2]["cpu_delta_ns"].is_null());
    assert_eq!(good["resolution_ns"], 1000);
    assert_eq!(good["late"], 1);
    assert_eq!(good["missed"], 2);
    assert_eq!(good["rows"][0]["late"], false);
    assert_eq!(good["rows"][2]["late"], true);
    assert_eq!(good["rows"][2]["cpu_delta_ns"], 2);
    assert!(good["rows"][2]["cpu_range_ns"].is_null());
    assert!(good["rows"][1].is_null() && good["rows"][999].is_null());
    for bad in [
        log.replace(" 2 3:", " 2 2:"),
        log.replace(" 2 3:", " 3 2:"),
        log.replace(" 1000 end", " end"),
        log.trim_end().into(),
        log.clone() + &log,
        log.clone() + "[stderr truncated]\n",
        "scroll-cpu-v1 overflow\n".into(),
        String::new(),
    ] {
        assert!(reconcile(&bad, &ms, 3.).is_none());
    }
    assert!(reconcile(&log, &ms, 2.).is_none());
    ms.swap(0, 1);
    assert!(reconcile(&log, &ms, 3.).is_none());
    let mut other = good.clone();
    other["rows"][2]["late"] = json!(false);
    let sessions = [
        json!({"evidence": good}),
        json!({"evidence": other}),
        Value::Null,
    ];
    let rows = matched(&sessions);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["move"], 3);
    assert_eq!(rows[0]["late"][0]["session"], 0);
    assert_eq!(rows[0]["on_time"][0]["session"], 1);
}

fn ordinary(revisions: [&str; 2], runs: [u64; 2]) -> Vec<Value> {
    let read = |file| serde_json::from_slice::<Value>(&fs::read(file).unwrap()).unwrap();
    let reports = [read("perf-report.json"), read("perf-main.json")];
    let mut offsets = [0; 2];
    let mut sessions = Vec::new();
    let index = fs::read_to_string("target/perf/editor-rounds.log").unwrap();
    for line in index.lines() {
        let entry: Value = serde_json::from_str(line).unwrap();
        if entry["session"] != "scroll" {
            continue;
        }
        let i = sessions.len();
        let role = [0, 1, 1, 0, 0, 1][i];
        let round = i / 2 + 1;
        let report = &reports[role]["samples"];
        let folder = ["pr", "main"][role];
        let file = format!("{folder}/scroll-{round}.log");
        assert_eq!(entry["log"], file);
        assert_eq!(entry["success"], true);
        assert_eq!(entry["role"], ["candidate", "baseline"][role]);
        assert_eq!(entry["round"], round);
        assert_eq!(entry["position"], i % 2 + 1);
        assert_eq!(entry["sample_index"], i / 2);
        assert_eq!(entry["revision"], revisions[role]);
        assert_eq!(entry["run_id"], runs[role]);
        for key in ["role", "revision", "run_id"] {
            assert_eq!(entry[key], reports[role]["idle"][key]);
        }
        let start = offsets[role];
        assert_eq!(entry["frame_start"], start);
        let end = entry["frame_end"].as_u64().unwrap() as usize;
        let pool = report["scroll_ms"].as_array().unwrap();
        let slice = &pool[start..end];
        let ms: Vec<_> = slice.iter().map(|n| n.as_f64().unwrap()).collect();
        offsets[role] = end;
        let counts = report["scroll_frames_over_budget"].as_array().unwrap();
        assert_eq!(counts.len(), 3);
        let drops = counts[i / 2].as_f64().unwrap();
        let raw = fs::read(format!("target/perf/{file}")).unwrap_or_default();
        let log = String::from_utf8_lossy(&raw);
        let evidence = reconcile(&log, &ms, drops);
        sessions.push(json!({"source": entry, "evidence": evidence}));
    }
    assert_eq!(sessions.len(), 6);
    for (report, end) in reports.iter().zip(offsets) {
        let pool = report["samples"]["scroll_ms"].as_array().unwrap();
        assert_eq!(pool.len(), end);
    }
    sessions
}

fn contrasts(x: [f64; 8]) -> Value {
    let (a, b) = (x[0] - x[1], x[3] - x[2]);
    let (on, off) = (x[5] - x[4], x[7] - x[6]);
    let drift = on.abs().max(off.abs());
    json!({
        "on_minus_off": [a, b], "second_minus_first": [on, off],
        "inconclusive": a * b <= 0. || a.abs().min(b.abs()) <= drift,
    })
}

#[test]
fn scroll_cpu_observer_drift() {
    let effect = contrasts([1., 3., 6., 3., 5., 4., 1., 2.]);
    assert_eq!(effect["on_minus_off"], json!([-2., -3.]));
    assert_eq!(effect["second_minus_first"], json!([-1., 1.]));
    assert_eq!(effect["inconclusive"], false);
    for b in [-3., 0., 1., 2.] {
        let result = contrasts([5., 1., 0., b, 5., 4., 1., 3.]);
        assert_eq!(result["inconclusive"], true);
    }
}

#[test]
#[ignore = "hosted Mac after ordinary measurements"]
fn scroll_cpu_observer() {
    let env = |name| std::env::var(name).unwrap();
    std::env::set_current_dir(env("GITHUB_WORKSPACE")).unwrap();
    let root = Path::new("target/scroll-cpu");
    let app = Path::new("target/release/openstorm");
    let source = Path::new("target/perf/10000.ts").canonicalize().unwrap();
    let merge = env("GITHUB_SHA");
    let main = env("BASE_REVISION");
    let run = env("GITHUB_RUN_ID").parse::<u64>().unwrap();
    let runs = [run, env("BASE_RUN_ID").parse().unwrap()];
    let sessions = ordinary([&merge, &main], runs);
    let order = ["on", "off", "off", "on", "on", "on", "off", "off"];
    let manifest = json!({
        "head": env("PR_HEAD"), "tested_merge": merge, "supplying_main": main,
        "run": run, "attempt": env("GITHUB_RUN_ATTEMPT"), "order": order,
        "sessions": sessions, "matched": matched(&sessions),
    });
    fs::write(root.join("ordinary.json"), manifest.to_string()).unwrap();
    let mut metrics = [[0.; 8]; 3];
    for (i, mode) in order.into_iter().enumerate() {
        let path = root.join(format!("{i}-{mode}.log"));
        let flag = if mode == "on" { "1" } else { "0" };
        let vars = [("OPENSTORM_SCROLL_CPU".into(), flag.into())];
        let mut child = Run::start_with(app, &vars, "scroll", Some(&source), &path).unwrap();
        let timeout = Duration::from_secs(120);
        child.expect_event("first_highlight", timeout).unwrap();
        let frames = child.expect_event("scroll", timeout).unwrap().json;
        let end = child.expect_event("end", timeout).unwrap();
        assert_eq!(end.json, json!({"event": "end"}));
        let pid = child.pid();
        drop(child);
        let samples = frames["samples_us"].as_array().unwrap();
        let missed = frames["missed"].as_u64().unwrap();
        assert_eq!(missed.checked_add(samples.len() as u64), Some(1000));
        let ms: Vec<_> = samples
            .iter()
            .map(|n| n.as_u64().unwrap() as f64 / 1000.)
            .collect();
        let late = ms.iter().filter(|&&n| n > FRAME_MS_120HZ).count();
        let drops = missed as f64 + late as f64;
        metrics[0][i] = percentile(&ms, 0.50).unwrap();
        metrics[1][i] = percentile(&ms, 0.99).unwrap();
        metrics[2][i] = drops;
        let raw = json!({
            "slot": i, "mode": mode, "pid": pid, "d14": frames,
            "drops": drops, "p50_ms": metrics[0][i], "p99_ms": metrics[1][i],
        });
        fs::write(path.with_extension("json"), raw.to_string()).unwrap();
        let bytes = fs::read(path).unwrap();
        let log = String::from_utf8_lossy(&bytes);
        if mode == "on" {
            let evidence = reconcile(&log, &ms, drops).expect("invalid observer log");
            assert!(observed_cpu(&evidence), "no CPU advance in slot {i}");
        } else {
            assert!(!log.contains("scroll-cpu-"));
        }
    }
    let [p50, p99, drops] = metrics.map(contrasts);
    let results = json!({"p50_ms": p50, "p99_ms": p99, "drops": drops});
    fs::write(root.join("contrasts.json"), results.to_string()).unwrap();
    // An older supplying main can lack the recorder. Require this PR to exercise it.
    for session in sessions {
        if session["source"]["role"] == "candidate" {
            let evidence = &session["evidence"];
            let round = &session["source"]["round"];
            assert!(observed_cpu(evidence), "no CPU advance in round {round}");
        }
    }
}
