// Copied only into the diagnostic checkout's storm-perf integration tests.
use std::{env, fs, path::PathBuf, time::Duration};
use storm_perf::session::{Run, write_source};

#[test]
fn native_row_costs() {
    let dir = PathBuf::from(env::var_os("RUNNER_TEMP").unwrap());
    write_source(&dir, 10_000).unwrap();
    // Control completion requires the post-assertion marker. The app's exit
    // status alone would also accept an early, clean shutdown.
    let mut run = Run::start_with(
        &dir.join("A"),
        &[
            ("OPENSTORM_SCROLL_WORK".into(), "on".into()),
            ("OPENSTORM_SCROLL_OUTPUT".into(), dir.join("control.json").display().to_string()),
            ("NATIVE_ROW_CONTROL".into(), "1".into()),
        ],
        "scroll", Some(&dir.join("10000.ts")), &dir.join("control.log"),
    ).unwrap();
    run.expect_event("native_row_costs", Duration::from_secs(60)).unwrap();
}

#[test]
fn native_scroll_pairs() {
    let dir = PathBuf::from(env::var_os("RUNNER_TEMP").unwrap());
    let out = PathBuf::from(env::var_os("GITHUB_WORKSPACE").unwrap()).join("evidence");
    let source = dir.join("10000.ts");
    let mut order = Vec::new();
    for candidate in ["B", "C"] {
        for (pair, mode) in [
            ("AB", "on"), ("BB", "off"), ("AA", "on"), ("BA", "off"),
            ("BA", "on"), ("AA", "off"), ("BB", "on"), ("AB", "off"),
        ] {
            order.push((candidate, pair.replace('B', candidate), mode));
        }
    }
    fs::write(out.join("order.json"), serde_json::to_vec(&order).unwrap()).unwrap();
    let mut failed = Vec::new();
    for (i, (_, pair, mode)) in order.into_iter().enumerate() {
        for (slot, side) in pair.chars().enumerate() {
            let tag = format!("{i}-{slot}");
            let result = std::panic::catch_unwind(|| {
                let trace = dir.join(format!("{tag}.json"));
                let mut run = Run::start_with(
                    &dir.join(side.to_string()),
                    &[
                        ("OPENSTORM_SCROLL_WORK".into(), mode.into()),
                        ("OPENSTORM_SCROLL_OUTPUT".into(), trace.display().to_string()),
                    ],
                    "scroll", Some(&source), &dir.join(format!("{tag}.log")),
                ).unwrap();
                let timeout = Duration::from_secs(120);
                run.expect_event("first_highlight", timeout).unwrap();
                let frames = run.frames("scroll", timeout).unwrap();
                fs::write(out.join(format!("{tag}.frames")), serde_json::to_vec(&frames).unwrap()).unwrap();
            });
            if result.is_err() { failed.push(tag); }
        }
    }
    assert!(failed.is_empty(), "failed slots: {failed:?}");
}
