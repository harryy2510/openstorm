// Copied only to the workflow checkout. Keep evidence as each fresh process exits.
use std::{env, fs, path::{Path, PathBuf}, process::Command, time::Duration};
use storm_perf::session::{Run, write_source};
use serde_json::json;

fn digest(path: &Path) -> String {
    let output = Command::new("shasum").args(["-a", "256"]).arg(path).output().unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()[..64].to_owned()
}

#[test]
fn scroll_isolation_slots() {
    let dir = PathBuf::from(env::var_os("RUNNER_TEMP").unwrap());
    let out = PathBuf::from(env::var_os("GITHUB_WORKSPACE").unwrap()).join("evidence");
    let source = write_source(&dir, 10_000).unwrap();
    fs::write(out.join("fixture.sha256"), digest(&source)).unwrap();
    let mut failures = Vec::new();
    let mut order = Vec::new();
    for block in 0..2 {
        let mut pairs = ["PM", "MP", "PP", "MM", "HM", "MH", "HH"];
        let mut modes = ["on", "off"];
        if block == 1 { pairs.reverse(); modes.reverse(); }
        for mode in modes {
            for pair in pairs {
                for (position, side) in pair.chars().enumerate() {
                    let tag = format!("{block}-{mode}-{pair}-{position}");
                    let exe = dir.join(side.to_string());
                    let binary = digest(&exe);
                    let fixture = digest(&source);
                    let trace = dir.join(format!("{tag}.json"));
                    assert!(!trace.exists());
                    let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let mut run = Run::start_with(&exe, &[
                            ("OPENSTORM_SCROLL_WORK".into(), mode.into()),
                            ("OPENSTORM_SCROLL_OUTPUT".into(), trace.display().to_string()),
                            ("SYNTAX_SLOT".into(), tag.clone()),
                        ], "scroll", Some(&source), &dir.join(format!("{tag}.log"))).unwrap();
                        let pid = run.pid();
                        order.push(json!([tag, side, pid, binary, fixture]));
                        fs::write(out.join("order.json"), serde_json::to_vec(&order).unwrap()).unwrap();
                        let timeout = Duration::from_secs(120);
                        let first = run.expect_event("first_highlight", timeout).unwrap();
                        assert_eq!(first.json, json!({"event": "first_highlight"}));
                        let frames = run.frames("scroll", timeout).unwrap();
                        let raw = fs::read(&trace).unwrap();
                        assert!(raw.len() <= 4_000_000);
                        fs::write(out.join(format!("{tag}.json")), &raw).unwrap();
                        fs::write(out.join(format!("{tag}.frames")), serde_json::to_vec(
                            &json!([tag, pid, first.json, frames, digest(&trace)])).unwrap()).unwrap();
                    }));
                    if attempt.is_err() {
                        if trace.metadata().is_ok_and(|m| m.len() <= 4_000_000) {
                            fs::copy(&trace, out.join(format!("{tag}.json"))).unwrap();
                        }
                        failures.push(tag);
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "failed slots: {failures:?}");
}
