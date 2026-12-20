#[cfg(test)]
mod typing_pair_preflight {
    use super::*;
    use serde_json::{Value, json};
    use std::{fs, os::unix::fs::PermissionsExt};

    // The real idle protocol runs with a recording meter. Only this test
    // substitutes the clock. Each case gets its own journal and child scripts.
    #[derive(Default)]
    struct Clock(Vec<u64>);

    impl Meter for Clock {
        fn sleep(&mut self, duration: Duration) { self.0.push(duration.as_secs()); }
        fn rss(&mut self, _: u32) -> io::Result<u64> { Ok(1 << 20) }
        fn cpu(&mut self, _: u32) -> io::Result<Duration> { Ok(Duration::ZERO) }
        fn elapsed(&mut self, _: Instant) -> Duration { Duration::from_secs(30) }
    }

    const CHILD: &str = r#"#!/bin/sh
set -eu
root=${0%/*}
session=$OPENSTORM_PERF
if [ "${OPENSTORM_PERF_IDLE_FOCUS-unset}" = 1 ]; then session=idle; fi
printf '%s\t%s\t%s\t%s\t%s\n' "$session" "$$" "$0" "${1--}" "${OPENSTORM_TYPE_TRACE--}" >> "$root/actual"
event() { echo "openstorm-perf $1"; }
case "$session" in
    startup)
        if [ -f "$root/failed" ]; then exit 7; fi
        if [ -f "$root/noisy" ]; then printf '%070000d' 0 >&2; exit 9; fi
        event '{"event":"first_frame"}' ;;
    open)
        if [ -f "$root/stale" ]; then echo stale > "$root/work/traces/23.json"; fi
        event '{"event":"first_highlight"}' ;;
    type|scroll)
        event '{"event":"first_highlight"}'
        key=scroll
        if [ "$session" = type ]; then
            key=keystrokes
            if [ -n "${OPENSTORM_TYPE_TRACE+x}" ]; then
                [ ! -e "$OPENSTORM_TYPE_TRACE" ] || exit 6
                echo "$$" > "$OPENSTORM_TYPE_TRACE"
            fi
        fi
        echo "openstorm-perf {\"event\":\"$key\",\"samples_us\":[$$,20],\"missed\":998}"
        event '{"event":"end"}' ;;
    search|find_in_files)
        if [ "$session" = find_in_files ] && [ -f "$root/lost" ]; then : > "$root/work/events.jsonl"; fi
        if [ -f "$root/lost-raw" ]; then : > "$root/work/typing.jsonl"; fi
        event '{"event":"search_supported"}'
        if [ "$session" = search ]; then
            event '{"event":"search_results","samples_us":[QUERIES]}'
        else
            event '{"event":"search_results","samples_us":[12]}'
        fi ;;
    analysis)
        event '{"event":"analysis_supported"}'
        event '{"event":"analysis_results","samples_us":[20,30]}' ;;
    idle)
        if [ -f "$root/journal" ] || [ -f "$root/alias" ]; then
            cp "$root/work/events.jsonl" "$root/before"
        fi
        if [ -f "$root/noisy-idle" ]; then printf '%070000d' 0 >&2; exit 9; fi
        event '{"event":"first_frame","idle_focus":true}'
        read -r cmd && [ "$cmd" = begin ] || exit 8
        event '{"event":"idle_begin","active_at_start":true}'
        read -r cmd && [ "$cmd" = finish ] || exit 8
        event '{"event":"idle_finish","active_throughout":true}' ;;
    *) exit 1 ;;
esac
"#;

    fn lines(path: PathBuf) -> Vec<Value> {
        fs::read_to_string(path).unwrap().lines()
            .map(|line| serde_json::from_str(line).unwrap()).collect()
    }

    fn exercise(case: &str, same: bool, on: bool) {
        let dir = std::env::temp_dir().canonicalize().unwrap()
            .join(format!("typing-pair-{}-{case}-{same}-{on}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let work = dir.join("work");
        let fixture = dir.join("search-fixture-v1");
        let last = fixture.join("packages/pkg39/src/feature249/Component49999.tsx");
        fs::create_dir_all(last.parent().unwrap()).unwrap();
        fs::write(last, "").unwrap();
        fs::write(dir.join("search-fixture-v1.ready"), "50000").unwrap();
        fs::write(dir.join(case), "").unwrap();
        let apps = [dir.join("child-a"), dir.join(if same { "child-a" } else { "child-b" })];
        for app in &apps {
            fs::write(app, CHILD.replace("QUERIES", &["800"; 100].join(","))).unwrap();
            fs::set_permissions(app, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let mode = if on { "on" } else { "off" };
        let invocation = match (same, on) {
            (false, false) => 4, (true, false) => 2, (false, true) => 5, (true, true) => 7,
        };
        let base_revision = (if same { "a" } else { "b" }).repeat(40);
        let mut args = ["--mode", mode, "--invocation", &invocation.to_string(),
            "--launches", "5", "--runs", "3", "--idle-secs", "30",
            "--revision", &"a".repeat(40), "--base-revision", &base_revision,
            "--run-id", "123", "--base-run-id", "123"].map(String::from).to_vec();
        let mut reports = [work.join("pr.json"), work.join("main.json")];
        match case {
            "journal" => reports[0] = work.join("events.jsonl"),
            "alias" => reports[1] = work.join("pr/../pr.json"),
            "occupied" => {
                reports[1] = dir.join("prior.json");
                fs::write(&reports[1], b"original report").unwrap();
            }
            "trace-dir" => {
                std::os::unix::fs::symlink(work.join("traces"), dir.join("alias")).unwrap();
                reports[0] = dir.join("alias/23.json");
            }
            _ => {}
        }
        for (flag, path) in [("--app", &apps[0]), ("--base", &apps[1]), ("--work", &work),
            ("--search-cache", &dir), ("--out", &reports[0]), ("--base-out", &reports[1])] {
            args.extend([flag.to_owned(), path.display().to_string()]);
        }
        if case == "override" {
            args.extend(["--app-env".to_owned(), "OPENSTORM_TYPE_TRACE=old".to_owned()]);
        }
        let mut clock = Clock::default();
        let result = paired_run(&args, &mut clock);
        if case != "valid" {
            assert!(result.is_err(), "{case}");
            if matches!(case, "journal" | "alias" | "occupied" | "trace-dir") {
                assert_eq!(clock.0, [2,30,2,30]);
                if matches!(case, "journal" | "alias") {
                    let before = fs::read(dir.join("before")).unwrap();
                    assert_eq!(lines(work.join("events.jsonl")).len(), 150);
                    assert_eq!(fs::read(work.join("events.jsonl")).unwrap(), before);
                }
                match case {
                    "journal" => assert!(!reports[1].exists()),
                    "alias" => {
                        let report = read_report(&reports[1]).unwrap();
                        assert_eq!(report.idle.unwrap().role, Role::Candidate);
                    }
                    "occupied" => assert_eq!(fs::read(&reports[1]).unwrap(), b"original report"),
                    _ => assert_eq!(fs::read_dir(work.join("traces")).unwrap().count(), 0),
                }
                fs::remove_dir_all(dir).unwrap();
                return;
            }
            assert!(!reports[0].exists());
            match case {
                "override" | "leak" => assert!(!dir.join("actual").exists()),
                "stale" => {
                    assert_eq!(fs::read_to_string(work.join("traces/23.json")).unwrap(), "stale\n");
                    assert_eq!(lines(work.join("events.jsonl")).len(), 45);
                }
                "noisy" | "failed" => {
                    let events = lines(work.join("events.jsonl"));
                    assert_eq!(events.len(), 2);
                    assert_eq!(events[1]["event"], "launch");
                    if case == "noisy" {
                        let bytes = fs::read(work.join("pr/startup.log")).unwrap();
                        assert_eq!(bytes.len(), 65536);
                        assert!(bytes.ends_with(b"[stderr truncated]\n"));
                    }
                }
                "noisy-idle" => {
                    let bytes = fs::read(work.join("pr/idle.log")).unwrap();
                    assert_eq!(bytes.len(), 65536);
                    assert!(bytes.ends_with(b"[stderr truncated]\n"));
                }
                "lost" | "lost-raw" => assert_eq!(clock.0, [2,30,2,30]),
                _ => panic!("unexpected case"),
            }
            fs::remove_dir_all(dir).unwrap();
            return;
        }
        assert!(result.unwrap());
        assert_eq!(clock.0, [2,30,2,30]);
        let actual = fs::read_to_string(dir.join("actual")).unwrap();
        let launches: Vec<_> = actual.lines().map(|line| line.split('\t').collect::<Vec<_>>()).collect();
        assert_eq!(launches.len(), 94);
        let events = lines(work.join("events.jsonl"));
        let records = lines(work.join("typing.jsonl"));
        assert_eq!(events.len(), 150);
        assert_eq!(records.len(), 6);
        assert_eq!(events[0], json!({"event":"prepared", "input":fixture, "condition":"E",
                                     "mode":mode, "invocation":invocation}));
        let mut expected = vec![("warmup", 0, 0, 1), ("warmup", 1, 0, 2)];
        let mut first = 0;
        for r in 1..=3 {
            for kind in ["startup", "open"] {
                for _ in 0..5 {
                    let a = first ^ usize::from(kind == "open");
                    expected.extend([(kind, a, r, 1), (kind, 1-a, r, 2)]);
                    first = 1-first;
                }
                // Restore startup parity before applying the opposite open order.
                if kind == "startup" { first = 1-first; }
            }
            for pos in 1..=2 {
                let role = if r == 2 { 2-pos } else { pos-1 };
                expected.extend([("type", role, r, pos), ("scroll", role, r, pos)]);
            }
        }
        expected.push(("search", 0, 1, 1));
        let mut records = records.iter();
        for (i, (kind, target, round, position)) in expected.into_iter().enumerate() {
            let actual = &launches[i];
            let launch = &events[2*i+1];
            let pid = actual[1].parse::<u32>().unwrap();
            assert_eq!(actual[0], if kind == "warmup" { "startup" } else { kind });
            assert_eq!(Path::new(actual[2]), apps[target]);
            assert_eq!(launch["pid"], pid);
            assert_eq!(launch["executable"], actual[2]);
            assert_eq!(launch["input"], if actual[3] == "-" { Value::Null } else { json!(actual[3]) });
            assert_eq!(launch["event"], "launch");
            assert_eq!(launch["session"], kind);
            assert_eq!(launch["role"], ["candidate", "baseline"][target]);
            assert_eq!(launch["sequence"], i+1);
            assert_eq!(launch["invocation"], invocation);
            assert_eq!(launch["round"], round);
            assert_eq!(launch["position"], position);
            if kind == "search" { break; }
            let done = &events[2*i+2];
            assert_eq!(done["event"], "complete");
            assert_eq!(done["success"], true);
            for (key, value) in launch.as_object().unwrap() {
                if key != "event" { assert_eq!(&done[key], value); }
            }
            if matches!(kind, "open" | "type" | "scroll") {
                assert_eq!(done["milestone"], "first_highlight");
            }
            if kind == "type" {
                let row = records.next().unwrap();
                let path = work.join(format!("traces/{}.json", i+1));
                assert_eq!(row["path"], json!(path));
                assert_eq!(row["frames"], json!({"event":"keystrokes", "samples_us":[pid,20], "missed":998}));
                assert_eq!(done["samples_ms"], json!([pid as f64/1000., 0.02]));
                for key in ["invocation", "sequence", "role", "executable", "pid", "round", "position"] {
                    assert_eq!(row[key], launch[key]);
                }
                if on {
                    assert_eq!(Path::new(actual[4]), path);
                    assert_eq!(fs::read_to_string(path).unwrap(), format!("{pid}\n"));
                }
            }
        }
        assert!(records.next().is_none());
        for actual in &launches {
            if actual[0] != "type" || !on { assert_eq!(actual[4], "-"); }
        }
        assert_eq!(fs::read_dir(work.join("traces")).unwrap().count(), if on { 6 } else { 0 });
        let projects: Vec<_> = launches[74..].iter().map(|row| row[0]).collect();
        let mut remaining = ["search", "find_in_files"].repeat(6);
        remaining.extend(["analysis"; 6]);
        remaining.extend(["idle"; 2]);
        assert_eq!(projects, remaining);
        assert_eq!(lines(work.join("editor-rounds.log")).len(), 12);
        for report in reports {
            let report = read_report(&report).unwrap();
            assert!(report.paired_launches);
            assert_eq!(report.idle.unwrap().sample_seconds, 30.);
            for (metric, count) in [("cold_start_ms",15), ("open_to_highlight_ms",15),
                ("keystroke_ms",6), ("scroll_ms",6), ("analysis_index_cold_ms",3),
                ("search_everywhere_p99_ms",3), ("find_in_files_first_ms",3)] {
                assert_eq!(report.samples[metric].len(), count);
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }

    fn case(name: &'static str, same: bool, on: bool) {
        thread::spawn(move || exercise(name, same, on)).join().unwrap();
    }

    #[test]
    fn typing_pair_driver() {
        case("valid", false, true);
        for name in ["lost", "lost-raw", "failed"] { case(name, false, true); }
    }

    #[test]
    fn typing_pair_outputs() {
        for (same, on) in [(true, true), (true, false), (false, false)] {
            case("valid", same, on);
        }
        for name in ["override", "stale", "noisy", "noisy-idle"] { case(name, true, true); }
        for name in ["journal", "alias", "occupied"] { case(name, false, true); }
        case("trace-dir", false, false);
        for (key, value) in [("OPENSTORM_TYPE_TRACE", "leaked"),
            ("OPENSTORM_PERF_SEARCH_DELAY_US", "50000"),
            ("OPENSTORM_PERF_ANALYSIS_DELAY_US", "50000")] {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "typing_pair_preflight::inherited_setting"])
                .env("TYPING_PAIR_SETTING", key).env(key, value).output().unwrap();
            assert!(status.status.success(), "{key}: {status:?}");
            assert!(String::from_utf8_lossy(&status.stdout).contains("1 passed"));
        }
    }

    #[test]
    fn inherited_setting() {
        if let Ok(key) = std::env::var("TYPING_PAIR_SETTING") {
            assert!(std::env::var_os(key).is_some());
            case("leak", false, false);
        }
    }
}
