use std::fs;
use std::process::Command;

use storm_perf::{METRICS, Report, median};

// Paired macOS run 49465797978. Hold unrelated metrics constant to isolate the verdict.
fn report(cold: [f64; 3], find: [f64; 3]) -> Report {
    let mut report = Report::new();
    for metric in METRICS {
        report.metrics.insert(metric.name.into(), 0.);
    }
    for (name, samples) in [
        ("analysis_index_cold_ms", cold),
        ("find_in_files_first_ms", find),
    ] {
        report
            .metrics
            .insert(name.into(), median(&samples).unwrap());
        report.samples.insert(name.into(), samples.to_vec());
    }
    report
}

fn compare(name: &str, base: Report, now: Report, expected_exit: i32) -> String {
    let dir = std::env::temp_dir().join(format!("storm-perf-{name}-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("main.json"), serde_json::to_vec(&base).unwrap()).unwrap();
    fs::write(dir.join("now.json"), serde_json::to_vec(&now).unwrap()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_storm-perf"))
        .current_dir(&dir)
        .args([
            "compare",
            "--baseline",
            "main.json",
            "--report",
            "now.json",
            "--budgets",
            "show",
            "--summary",
            "summary.md",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(expected_exit), "{output:?}");
    let summary = fs::read_to_string(dir.join("summary.md")).unwrap();
    fs::remove_dir_all(dir).unwrap();
    summary
}

#[test]
fn cold_index_failure_explains_only_the_regressed_sessions_and_exits_one() {
    let base = report([264.509, 233.389, 262.924], [55.626, 55.764, 62.136]);
    let now = report([366.336, 291.008, 297.043], [123.088, 65.46, 118.941]);
    let summary = compare("cold-failure", base, now, 1);
    let heading = "\n\n**analysis_index_cold_ms sessions (ms)**";
    let (table, details) = summary.split_once(heading).unwrap();
    assert!(table.contains(
        "| analysis_index_cold_ms | 2000.00ms | 262.92ms | 297.04ms | +13.0% | REGRESSED |"
    ));
    assert!(table.contains("| analysis_saved_file_ms |"));
    assert_eq!(table.matches("REGRESSED").count(), 1);
    assert!(details.contains("Main [264.509, 233.389, 262.924]"));
    assert!(details.contains("Candidate [366.336, 291.008, 297.043]"));
    assert!(details.contains("291.008 ms exceeded slowest main 264.509 ms by 26.499 ms"));
    assert!(details.contains("5% threshold (13.225 ms) and the 25 ms floor"));
    assert!(!summary.contains("find_in_files_first_ms sessions"));
}

#[test]
fn one_find_session_within_the_floor_prevents_a_regression() {
    let cold = [264.509, 233.389, 262.924];
    let base = report(cold, [55.626, 55.764, 62.136]);
    let now = report(cold, [123.088, 65.46, 118.941]);
    let summary = compare("find-pass", base, now, 0);
    assert!(summary.contains("| find_in_files_first_ms |"));
    assert!(!summary.contains("sessions (ms)"));
}

#[test]
fn aggregate_regression_without_baseline_samples_still_fails_without_session_claims() {
    let find = [55.626, 55.764, 62.136];
    let mut base = report([264.509, 233.389, 262.924], find);
    base.samples.clear();
    let now = report([366.336, 291.008, 297.043], find);
    let summary = compare("aggregate-failure", base, now, 1);
    assert!(summary.contains("| +13.0% | REGRESSED |"));
    assert!(!summary.contains("sessions (ms)"));
}

#[test]
fn idle_gate_parity() {
    use storm_perf::idle::{Role, Sample};

    let dir = std::env::temp_dir().join(format!("idle-exit-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let write = |role, percent: f64| {
        let candidate = role == Role::Candidate;
        let revision = if candidate { "a" } else { "b" };
        let mut data = report([1.; 3], [1.; 3]);
        data.metrics.insert("idle_cpu_percent".into(), percent);
        data.idle = Some(Sample {
            role,
            revision: revision.repeat(40),
            run_id: if candidate { 101 } else { 102 },
            process_cpu_seconds: percent * 60. / 100.,
            sample_seconds: 60.,
            elapsed_seconds: 61.,
            active_at_start: candidate.then_some(false),
            active_throughout: candidate.then_some(false),
        });
        let file = if candidate { "now" } else { "main" };
        fs::write(dir.join(file), serde_json::to_vec(&data).unwrap()).unwrap();
    };
    let check = |mode: &str, expected| {
        let result = Command::new(env!("CARGO_BIN_EXE_storm-perf"))
            .current_dir(&dir)
            .args([
                "compare",
                "--report",
                "now",
                "--baseline",
                "main",
                "--require-idle",
                "--budgets",
                mode,
            ])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(expected), "{result:?}");
    };
    write(Role::Baseline, 0.);
    write(Role::Candidate, 0.);
    let legacy = fs::read_to_string(dir.join("main")).unwrap();
    assert!(!legacy.contains("active_at_start"));
    assert!(!legacy.contains("active_throughout"));
    check("show", 0);
    let with_flags = |flags: &str| {
        let json = legacy.replace(r#""idle":{"#, &format!(r#""idle":{{{flags},"#));
        fs::write(dir.join("main"), json).unwrap();
    };
    for flags in [
        r#""active_at_start":null"#,
        r#""active_throughout":null"#,
        r#""active_at_start":null,"active_throughout":null"#,
    ] {
        with_flags(flags);
        check("show", 2);
    }
    with_flags(r#""active_at_start":false,"active_throughout":false"#);
    check("show", 0);
    write(Role::Candidate, 0.151);
    check("show", 1);

    write(Role::Baseline, 10.);
    write(Role::Candidate, 10.5);
    check("show", 0);
    write(Role::Candidate, 10.51);
    check("show", 1);
    write(Role::Baseline, 0.);
    write(Role::Candidate, 0.15);
    check("show", 0);
    write(Role::Candidate, 0.151);
    check("show", 1);
    let raw = fs::read_to_string(dir.join("now")).unwrap();
    assert!(raw.contains(r#""active_throughout":false"#));
    assert!(raw.contains("process_cpu_seconds"));
    write(Role::Baseline, 0.49);
    write(Role::Candidate, 0.499);
    check("gate", 0);
    write(Role::Candidate, 0.5);
    check("gate", 1);
    check("show", 0);
    let mut base: Report = serde_json::from_slice(&fs::read(dir.join("main")).unwrap()).unwrap();
    let sample = base.idle.as_mut().unwrap();
    sample.revision = "a".repeat(40);
    sample.run_id = 101;
    fs::write(dir.join("main"), serde_json::to_vec(&base).unwrap()).unwrap();
    check("show", 2);
    write(Role::Baseline, 0.49);
    let invalid = raw.replace("active_at_start\":false", "active_at_start\":null");
    fs::write(dir.join("now"), invalid).unwrap();
    check("show", 2);
    fs::remove_dir_all(dir).unwrap();
}
