//! Separate sessions for each fixture, wrap mode and action. Even diagnostic runs need
//! all eight results, each followed by an end marker from the same process.
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{FRAME_MS_120HZ, SESSION_TIMEOUT, USAGE, flag, percentile, session::Run};

const ATTEMPTS: usize = 1_000;
const DISTANCE: usize = ATTEMPTS * 8;
const MIB: usize = 1024 * 1024;
const MANY: usize = 100 * MIB;
const SINGLE: usize = 5 * MIB;
const BLOCK: usize = 64 * 1024;
const ROW: usize = 32;
const LONG: usize = 4096;

// Two runs of short rows become long source lines. Typing starts on the first. Scrolling
// crosses both fixed-width text and the tab stops in the second before reaching short rows.
fn write_fixture(mut out: impl Write, bytes: usize, single: bool) -> io::Result<()> {
    let mut block = vec![b'a'; BLOCK];
    if !single {
        for row in block.as_chunks_mut::<ROW>().0 {
            row.fill(b' ');
            let code = b"const label = 'openstorm';";
            row[..code.len()].copy_from_slice(code);
            row[ROW - 1] = b'\n';
        }
        let mut first = block.clone();
        first[..LONG - 1].fill(b'a');
        first[2 * LONG..3 * LONG - 1].fill(b'b');
        for byte in first[2 * LONG..3 * LONG - 1].iter_mut().step_by(17) {
            *byte = b'\t';
        }
        out.write_all(&first)?;
    }
    for _ in usize::from(!single)..bytes / BLOCK {
        out.write_all(&block)?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
struct Case {
    bytes: usize,
    wrap: bool,
    action: &'static str,
}

impl Case {
    fn lines(self) -> usize {
        if self.bytes == SINGLE {
            1
        } else {
            MANY / ROW - 2 * (LONG / ROW - 1) + 1
        }
    }
}

fn matrix() -> Vec<Case> {
    let mut cases = Vec::new();
    for bytes in [MANY, SINGLE] {
        for wrap in [false, true] {
            let axis = if bytes == SINGLE && !wrap {
                "horizontal"
            } else {
                "vertical"
            };
            for action in ["type", axis] {
                cases.push(Case {
                    bytes,
                    wrap,
                    action,
                });
            }
        }
    }
    cases
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Reading {
    event: String,
    action: String,
    bytes: usize,
    lines: usize,
    wrap: bool,
    attempts: usize,
    missed: usize,
    row: usize,
    left: usize,
    caret: usize,
    samples_us: Vec<u64>,
}

fn session(events: &[Value], expected: Case) -> io::Result<Reading> {
    let [result, end] = events else {
        return Err(io::Error::other("expected one large result and one end"));
    };
    if !result.is_object() {
        return Err(io::Error::other("expected a large result object"));
    }
    let reading: Reading = serde_json::from_value(result.clone())?;
    let (row, left, caret) = (reading.row, reading.left, reading.caret);
    let moved = match expected.action {
        "horizontal" => (row, left, caret) == (0, DISTANCE, 0),
        "vertical" => (row, left, caret) == (DISTANCE, 0, 0),
        // Each ASCII insertion advances at most one visual row or column.
        "type" if expected.wrap => caret == ATTEMPTS && left == 0 && row <= caret,
        "type" => caret == ATTEMPTS && row == 0 && left <= caret,
        _ => false,
    };
    if *end != json!({"event": "end"})
        || reading.event != "large"
        || reading.action != expected.action
        || reading.bytes != expected.bytes
        || reading.lines != expected.lines()
        || reading.wrap != expected.wrap
        || !moved
        || reading.attempts != ATTEMPTS
        || reading.missed > ATTEMPTS
        || reading.samples_us.len() != ATTEMPTS
        || reading
            .samples_us
            .iter()
            .any(|&us| us == 0 || u128::from(us) > SESSION_TIMEOUT.as_micros())
    {
        return Err(io::Error::other(format!(
            "invalid session for {expected:?}"
        )));
    }
    Ok(reading)
}

fn report(sessions: &[Vec<Value>], gate: bool) -> io::Result<(Value, bool)> {
    let cases = matrix();
    if sessions.len() != cases.len() {
        return Err(io::Error::other("incomplete large-file matrix"));
    }
    let mut results = Vec::new();
    let mut passed = true;
    for (events, case) in sessions.iter().zip(cases) {
        let reading = session(events, case)?;
        let ms: Vec<_> = reading
            .samples_us
            .iter()
            .map(|&us| us as f64 / 1000.)
            .collect();
        let p99 = percentile(&ms, 0.99).ok_or_else(|| io::Error::other("empty session"))?;
        let late = ms.iter().filter(|&&ms| ms > FRAME_MS_120HZ).count();
        let within_budget = match case.action {
            "type" => p99 < 8.,
            _ => late == 0,
        };
        let ok = reading.missed == 0 && within_budget;
        passed &= ok;
        let missed = reading.missed;
        println!("{case:?} p99 {p99} ms, {missed} missed, {late} over 120 Hz");
        results.push(json!({
            "session": reading, "p99_ms": p99, "frames_over_budget": late, "budgets_passed": ok
        }));
    }
    let report = json!({"sessions": results, "budgets_passed": passed});
    Ok((report, passed || !gate))
}

fn measure_case(app: &Path, work: &Path, path: &Path, case: Case) -> io::Result<Vec<Value>> {
    let env = [
        ("OPENSTORM_LARGE_ACTION".to_owned(), case.action.to_owned()),
        ("OPENSTORM_LARGE_WRAP".to_owned(), case.wrap.to_string()),
    ];
    let label = format!("{}-{}-{}", case.bytes, case.wrap, case.action);
    let log = work.join(format!("{label}.log"));
    let mut run = Run::start_with(app, &env, "large", Some(path), &log)?;
    let mut events = Vec::new();
    let end = run
        .wait_for_with("end", SESSION_TIMEOUT, |event| {
            events.push(event.json.clone());
        })
        .map_err(|error| io::Error::other(format!("{label}: {error}")))?;
    events.push(end.json);
    session(&events, case)?;
    Ok(events)
}

pub(super) fn measure(args: &[String]) -> io::Result<bool> {
    let app = fs::canonicalize(flag(args, "--app").ok_or_else(|| io::Error::other(USAGE))?)?;
    let gate = match flag(args, "--budgets").unwrap_or("gate") {
        "gate" => true,
        "show" => false,
        _ => return Err(io::Error::other("--budgets must be gate or show")),
    };
    let work = Path::new(flag(args, "--work").unwrap_or("target/perf/large"));
    fs::create_dir_all(work)?;
    let work = work.canonicalize()?;
    let mut sessions = Vec::new();
    for bytes in [MANY, SINGLE] {
        let path = work.join(format!("large-{bytes}-{}.txt", std::process::id()));
        let file = File::create_new(&path)?;
        let result = write_fixture(file, bytes, bytes == SINGLE).and_then(|()| {
            for case in matrix().into_iter().filter(|case| case.bytes == bytes) {
                sessions.push(measure_case(&app, &work, &path, case)?);
            }
            Ok(())
        });
        fs::remove_file(&path)?;
        result?;
    }
    let (report, passed) = report(&sessions, gate)?;
    let out = flag(args, "--out").unwrap_or("large-report.json");
    fs::write(out, serde_json::to_string_pretty(&report)?)?;
    Ok(passed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn complete() -> Vec<Vec<Value>> {
        matrix()
            .into_iter()
            .map(|case| {
                let result = json!({
                    "event": "large", "action": case.action, "bytes": case.bytes,
                    "lines": case.lines(), "wrap": case.wrap, "attempts": ATTEMPTS,
                    "missed": 0, "samples_us": vec![100; ATTEMPTS],
                    "row": if case.action == "vertical" { DISTANCE } else { 0 },
                    "left": if case.action == "horizontal" { DISTANCE } else { 0 },
                    "caret": if case.action == "type" { ATTEMPTS } else { 0 },
                });
                vec![result, json!({"event": "end"})]
            })
            .collect()
    }

    #[test]
    fn fixtures_have_distinct_shapes_and_real_wrap_breaks() {
        for single in [true, false] {
            let mut data = Vec::new();
            write_fixture(&mut data, MIB, single).unwrap();
            assert_eq!(data.len(), MIB);
            let lines = data.iter().filter(|&&b| b == b'\n').count();
            if single {
                assert_eq!(lines, 0);
            } else {
                assert_eq!(lines, MIB / ROW - 2 * (LONG / ROW - 1));
                assert_eq!(data[LONG - 1], b'\n');
                assert!(data[2 * LONG..3 * LONG].contains(&b'\t'));
            }
        }
    }

    #[test]
    fn show_still_requires_the_full_matrix_and_end_markers() {
        let mut sessions = complete();
        assert_eq!(sessions.len(), 8);
        assert!(report(&sessions, true).unwrap().1);
        assert!(report(&sessions[..7], false).is_err());
        sessions[1] = sessions[0].clone();
        assert!(report(&sessions, false).is_err());
        let mut events = complete().remove(0);
        let case = matrix()[0];
        assert!(session(&events[..1], case).is_err());
        assert!(session(&events[1..], case).is_err());
        events.insert(0, events[0].clone());
        assert!(session(&events, case).is_err());
    }

    #[test]
    fn invalid_or_short_samples_and_wrong_motion_fail_even_in_show() {
        let mut sessions = complete();
        let good = sessions[5][0].clone();
        assert_eq!(good["action"], "horizontal");
        for (key, bad) in [
            ("action", json!("vertical")),
            ("wrap", json!(true)),
            ("bytes", json!(MANY)),
            ("lines", json!(2)),
            ("left", json!(0)),
            ("row", json!(8)),
            ("attempts", json!(999)),
            ("missed", json!(u64::MAX)),
            ("missed", Value::Null),
            ("samples_us", json!(vec![100; 999])),
        ] {
            sessions[5][0] = good.clone();
            sessions[5][0][key] = bad;
            assert!(report(&sessions, false).is_err(), "accepted {key}");
        }
        sessions[5][0] = good;
        for bad in [json!(-1), json!(0), json!(0.1), json!("1"), json!(u64::MAX)] {
            sessions[5][0]["samples_us"][0] = bad;
            assert!(report(&sessions, false).is_err());
        }
    }

    #[test]
    fn positional_results_fail_in_show_and_gate() {
        let mut sessions = complete();
        sessions[5][0] = json!([
            "large",
            "horizontal",
            SINGLE,
            1,
            false,
            ATTEMPTS,
            0,
            0,
            DISTANCE,
            0,
            vec![100; ATTEMPTS],
        ]);
        assert!(report(&sessions, false).is_err());
        assert!(report(&sessions, true).is_err());
    }

    #[test]
    fn typing_viewports_past_the_caret_fail_in_show_and_gate() {
        for (index, axis) in [(0, "left"), (2, "row"), (4, "left"), (6, "row")] {
            let mut sessions = complete();
            let result = &mut sessions[index][0];
            assert_eq!(result["action"], "type");
            assert_eq!(result["wrap"], axis == "row");
            result[axis] = json!(ATTEMPTS + 1);
            for gate in [false, true] {
                assert!(
                    report(&sessions, gate).is_err(),
                    "case {index}, gate {gate}"
                );
            }
        }
    }

    #[test]
    fn only_budget_failures_are_diagnostic_on_the_vm() {
        let mut sessions = complete();
        sessions[0][0]["samples_us"] = json!(vec![8000; ATTEMPTS]);
        assert!(!report(&sessions, true).unwrap().1);
        assert!(report(&sessions, false).unwrap().1);
        sessions[0][0]["samples_us"] = json!(vec![100; ATTEMPTS]);
        sessions[1][0]["samples_us"][12] = json!(8334);
        assert!(!report(&sessions, true).unwrap().1);
        sessions[1][0]["samples_us"][12] = json!(100);
        sessions[1][0]["missed"] = json!(1);
        let (data, passed) = report(&sessions, false).unwrap();
        assert!(passed);
        assert_eq!(data["budgets_passed"], false);
        assert!(!report(&sessions, true).unwrap().1);
    }
}
