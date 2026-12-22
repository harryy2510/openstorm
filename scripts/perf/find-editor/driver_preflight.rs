#[cfg(test)]
#[test]
fn editor_driver_preflight() {
    use std::{fs, os::unix::fs::PermissionsExt};
    use serde_json::Value;

    let dir = std::env::temp_dir().canonicalize().unwrap()
        .join(format!("driver-preflight-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    // Hit the existing ready path without creating the diagnostic fixture.
    let last = dir.join("search-fixture-v1/packages/pkg39/src/feature249/Component49999.tsx");
    fs::create_dir_all(last.parent().unwrap()).unwrap();
    fs::write(last, "").unwrap();
    fs::write(dir.join("search-fixture-v1.ready"), "50000").unwrap();
    let app = dir.join("child");
    let script = r#"#!/bin/sh
set -eu
event() { echo "openstorm-perf $1"; }
if [ "$OPENSTORM_PERF" != find_in_files ]; then
    [ -z "${ISOLATED_TICKET+x}${ISOLATED_SIDECAR+x}${ISOLATED_MODE+x}" ] || exit 1
fi
case "$OPENSTORM_PERF" in
    startup) event '{"event":"first_frame"}' ;;
    open) event '{"event":"first_highlight"}' ;;
    type|scroll)
        event '{"event":"first_highlight"}'
        key=scroll
        if [ "$OPENSTORM_PERF" = type ]; then key=keystrokes; fi
        echo "openstorm-perf {\"event\":\"$key\",\"samples_us\":[15,20],\"missed\":998}"
        event '{"event":"end"}' ;;
    search)
        event '{"event":"search_supported"}'
        event '{"event":"search_results","samples_us":[QUERIES]}' ;;
    find_in_files)
        [ "$ISOLATED_MODE" = on ] && [ ! -e "$ISOLATED_SIDECAR" ] || exit 1
        echo "$$ $ISOLATED_TICKET" > "$ISOLATED_SIDECAR"
        event '{"event":"search_supported"}'
        echo "openstorm-perf {\"event\":\"search_results\",\"samples_us\":[$ISOLATED_TICKET]}" ;;
    *) exit 1 ;;
esac
"#;
    fs::write(&app, script.replace("QUERIES", &vec!["800"; 100].join(","))).unwrap();
    fs::set_permissions(&app, fs::Permissions::from_mode(0o700)).unwrap();
    for (condition, count) in [("S", 12), ("E", 86)] {
        let work = dir.join(condition);
        let mut args = vec!["--app", app.to_str().unwrap(), "--base", app.to_str().unwrap(),
            "--work", work.to_str().unwrap(), "--search-cache", dir.to_str().unwrap(),
            "--mode", "on", "--tickets", "11,12,13,14,15,16", "--invocation", "7",
            "--launches", "5", "--runs", "3"];
        if condition == "S" { args.push("--search-only"); }
        let mut argv: Vec<_> = args.into_iter().map(String::from).collect();
        let reports = [work.join("pr.json"), work.join("main.json")];
        for (flag, dest) in ["--out", "--base-out"].into_iter().zip(&reports) {
            argv.extend([flag.to_string(), dest.display().to_string()]);
        }
        assert!(run(&argv).unwrap());
        let events: Vec<Value> = fs::read_to_string(work.join("children.jsonl")).unwrap()
            .lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(events.len(), 1 + 2*count);
        assert_eq!(events[0]["condition"], condition);
        for (i, pair) in events[1..].chunks_exact(2).enumerate() {
            assert_eq!(pair[0]["sequence"], i+1);
            assert_eq!(pair[0]["pid"], pair[1]["pid"]);
            assert_eq!(pair[1]["success"], true);
        }
        for (i, slot) in events[events.len()-24..].chunks_exact(4).enumerate() {
            assert_eq!(slot[0]["session"], "search");
            assert_eq!(slot[1]["samples_ms"].as_array().unwrap().len(), 100);
            assert_eq!(slot[2]["session"], "find_in_files");
            let line = fs::read_to_string(work.join(format!("visits-{}.txt", i+1))).unwrap();
            assert_eq!(line, format!("{} {}\n", slot[2]["pid"], 11+i));
        }
        for (path, expected) in reports.iter().zip([[11,14,15], [12,13,16]]) {
            let report = read_report(path).unwrap();
            assert_eq!(report.paired_launches, condition == "E");
            assert_eq!(report.samples["find_in_files_first_ms"], expected.map(|n| n as f64/1000.));
            if condition == "E" {
                assert_eq!(report.samples["cold_start_ms"].len(), 15);
                assert_eq!(report.samples["open_to_highlight_ms"].len(), 15);
                assert_eq!(report.samples["keystroke_ms"], [0.015, 0.02].repeat(3));
                assert_eq!(report.samples["scroll_ms"], [0.015, 0.02].repeat(3));
            } else {
                assert_eq!(report.samples.len(), 3);
            }
        }
        let index = work.join("editor-rounds.log");
        if condition == "E" {
            let text = fs::read_to_string(index).unwrap();
            assert_eq!(text.lines().count(), 12);
            for (row, child) in text.lines().zip(events.iter().filter(|e|
                e["event"] == "complete" && e.get("missed").is_some())) {
                let item: Value = serde_json::from_str(row).unwrap();
                for key in ["session", "role", "round", "position", "success"] {
                    assert_eq!(item[key], child[key]);
                }
                assert_eq!(child["missed"], 998);
                assert_eq!(item["frame_end"].as_u64().unwrap() - item["frame_start"].as_u64().unwrap(), 2);
            }
        } else {
            assert!(!index.exists());
        }
    }
    let overflow = dir.join("overflow.log");
    let result = editor_logs::capture(&overflow, |stderr| {
        std::process::Command::new("/bin/sh").args(["-c", "printf '%070000d' 0 >&2"])
            .stderr(stderr).status().map(|_| ())
    });
    assert!(result.is_err());
    let bytes = fs::read(overflow).unwrap();
    assert_eq!(bytes.len(), 65536);
    assert!(bytes.ends_with(b"[stderr truncated]\n"));
    fs::remove_dir_all(dir).unwrap();
}
