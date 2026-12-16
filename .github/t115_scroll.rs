// Compiled only in the temporary baseline checkout after the ordinary sessions.
// Reuse T121's trace decoder and its exact D14 reconciliation.
include!("scroll_work.rs");

#[test]
#[ignore = "one hosted Mac with both T121 binaries"]
fn paired_scroll() {
    use serde_json::json;
    use std::{fs, path::PathBuf, time::Duration};
    use storm_perf::session::{Run, write_source};

    let root = PathBuf::from(std::env::var_os("GITHUB_WORKSPACE").unwrap()).join("evidence/scroll");
    let temp = PathBuf::from(std::env::var_os("RUNNER_TEMP").unwrap());
    fs::create_dir_all(&root).unwrap();
    let source = write_source(&root, 10_000).unwrap();
    let mut previous = None;
    let mut order = Vec::new();
    for (index, mode) in ["on", "off", "off", "on"].into_iter().enumerate() {
        let sides = if index % 2 == 0 { ["pair", "main"] } else { ["main", "pair"] };
        for side in sides {
            let app = temp.join(side).join("target/release/openstorm-scroll-work");
            let path = root.join(format!("{index}-{side}-{mode}.json"));
            let env = [
                ("OPENSTORM_SCROLL_WORK".into(), mode.into()),
                ("OPENSTORM_SCROLL_OUTPUT".into(), path.display().to_string()),
            ];
            order.push(json!({"index": index, "side": side, "mode": mode}));
            fs::write(root.join("order.json"), json!(order).to_string()).unwrap();
            let log = path.with_extension("log");
            let mut run = Run::start_with(&app, &env, "scroll", Some(&source), &log).unwrap();
            let timeout = Duration::from_secs(120);
            run.expect_event("first_highlight", timeout).unwrap();
            let (samples, missed) = run.frames("scroll", timeout).unwrap();
            drop(run);
            let d14 = json!({"samples_ms": samples, "missed": missed});
            fs::write(path.with_extension("d14.json"), d14.to_string()).unwrap();
            let trace: Trace = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            assert_eq!(trace.enabled, mode == "on");
            assert!(trace.valid(&samples, missed));
            for step in &trace.steps {
                for [start, end] in [step.before, step.after] {
                    assert_eq!(end, (start + 36).min(10001));
                }
            }
            if trace.enabled {
                assert!(trace.steps.iter().any(|s| s.jobs[0] + s.gap_jobs[0] > 0));
                assert!(trace.steps.iter().any(|s| s.jobs[1] + s.gap_jobs[1] > 0));
            }
            let movement: Vec<_> = trace.steps.iter().map(|s| (s.before, s.after)).collect();
            if let Some(first) = &previous {
                assert_eq!(first, &movement);
            } else {
                previous = Some(movement);
            }
        }
    }
    assert_eq!(order.len(), 8);
}
