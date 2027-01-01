#[cfg(test)]
mod startup_reader_preflight {
    use super::*;
    use serde_json::{Value, json};
    use std::{fs, os::unix::fs::PermissionsExt};

    #[derive(Default)]
    struct Clock(Vec<u64>);

    impl Meter for Clock {
        fn sleep(&mut self, duration: Duration) { self.0.push(duration.as_secs()); }
        fn rss(&mut self, _: u32) -> io::Result<u64> { Ok(1 << 20) }
        fn cpu(&mut self, _: u32) -> io::Result<Duration> { Ok(Duration::ZERO) }
        fn elapsed(&mut self, _: Instant) -> Duration { Duration::from_secs(30) }
    }

    // The producer cannot start publishing until we have the original receipt.
    pub(super) fn release(path: &Path, at: Duration) -> io::Result<()> {
        let root = path.parent().unwrap().parent().unwrap().parent().unwrap();
        fs::write(root.join(format!("received-{}", path.file_name().unwrap().to_str().unwrap())),
                  at.as_nanos().to_string())
    }

    const CHILD: &str = r#"#!/bin/sh
set -eu
root=${0%/*}
session=$OPENSTORM_PERF
if [ "${OPENSTORM_PERF_IDLE_FOCUS-unset}" = 1 ]; then session=idle; fi
path=${OPENSTORM_STARTUP_RECORD--}
ticket=${OPENSTORM_STARTUP_TICKET--}
printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$session" "$$" "$path" "$ticket" "$0" "${1--}" >> "$root/actual"
event() { echo "openstorm-perf $1"; }
case "$session" in
    startup)
        if [ -f "$root/stale" ]; then echo stale > "$root/work/traces/3.json"; fi
        for p in main platform run init window render1 frame1 paint1; do
            printf 'openstorm-perf {"event":"phase","phase":"%s"}\n' "$p"
        done
        event '{"event":"first_frame"}'
        if [ "$path" = - ]; then exit; fi
        while [ ! -f "$root/received-${path##*/}" ]; do sleep 0.01; done
        if [ -f "$root/missing" ]; then exit; fi
        if [ -f "$root/fifo" ]; then mkfifo "$path"; exec sleep 60; fi
        if [ -f "$root/link" ]; then ln -s "$root/actual" "$path"; exec sleep 60; fi
        if [ -f "$root/wrong-ticket" ]; then ticket=$((ticket+1)); fi
        pid=$$
        if [ -f "$root/wrong-pid" ]; then pid=$((pid+1)); fi
        line="[1,$ticket,$pid,0,1,2,3,4,5,6,7]"
        echo "$line" > "$path.part"
        if [ -f "$root/duplicate" ]; then echo "$line" >> "$path.part"; fi
        if [ -f "$root/oversized" ]; then printf '%0300d' 0 >> "$path.part"; fi
        if [ -f "$root/extra" ]; then echo "$line" > "$path.extra"; fi
        if [ -f "$root/switch" ] && [ -f "$root/work/traces/3.json" ]; then
            echo "$line" > "$root/work/traces/3.json"
        fi
        ln "$path.part" "$path"
        if [ -f "$root/held" ]; then exec sleep 60; fi
        rm "$path.part"
        exec sleep 60 ;;
    open) event '{"event":"first_highlight"}' ;;
    type|scroll)
        event '{"event":"first_highlight"}'
        if [ "$session" = type ]; then key=keystrokes; else key=scroll; fi
        echo "openstorm-perf {\"event\":\"$key\",\"samples_us\":[1000,20],\"missed\":998}"
        event '{"event":"end"}' ;;
    search|find_in_files)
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

    fn exercise(case: &str) {
        exercise_pair(case, if case == "off" { 4 } else { 5 }, ["a", "b"], false);
    }

    fn exercise_pair(case: &str, invocation: usize, pair: [&str; 2], capture: bool) {
        let out = std::env::var_os("STARTUP_PREFLIGHT_OUT").map(PathBuf::from);
        let out = out.filter(|_| !capture);
        let valid = matches!(case, "on" | "off");
        let dir = match &out {
            Some(root) if valid => root.join(case),
            _ => std::env::temp_dir().canonicalize().unwrap()
                .join(format!("startup-pair-{}-{case}-{invocation}-{capture}", std::process::id())),
        };
        fs::create_dir(&dir).unwrap();
        let work = dir.join("work");
        let fixture = dir.join("search-fixture-v1");
        let last = fixture.join("packages/pkg39/src/feature249/Component49999.tsx");
        fs::create_dir_all(last.parent().unwrap()).unwrap();
        fs::write(last, "").unwrap();
        fs::write(dir.join("search-fixture-v1.ready"), "50000").unwrap();
        fs::write(dir.join(case), "").unwrap();
        let apps = pair.map(|letter| dir.join(format!("child-{letter}")));
        for app in &apps {
            fs::write(app, CHILD.replace("QUERIES", &["800"; 100].join(","))).unwrap();
            fs::set_permissions(app, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let on = case != "off";
        let mut args = ["--mode", if on { "on" } else { "off" },
            "--invocation", &invocation.to_string(),
            "--launches", "5", "--runs", "3", "--idle-secs", "30",
            "--revision", &pair[0].repeat(40), "--base-revision", &pair[1].repeat(40),
            "--run-id", "123", "--base-run-id", "123"].map(String::from).to_vec();
        let reports = [work.join("pr.json"), work.join("main.json")];
        for (flag, path) in [("--app", &apps[0]), ("--base", &apps[1]), ("--work", &work),
            ("--search-cache", &dir), ("--out", &reports[0]), ("--base-out", &reports[1])] {
            args.extend([flag.to_owned(), path.display().to_string()]);
        }
        if case == "override" {
            args.extend(["--app-env".to_owned(), "OPENSTORM_STARTUP_TICKET=9".to_owned()]);
        }
        let mut clock = Clock::default();
        let result = paired_run(&args, &mut clock);
        if !valid {
            let error = result.unwrap_err();
            if matches!(case, "leak" | "override") {
                assert!(!dir.join("actual").exists());
            } else {
                let count = fs::read_to_string(dir.join("actual")).unwrap().lines().count();
                assert_eq!(count, match case { "stale" => 2, "switch" => 4, _ => 3 }, "{case}");
                if matches!(case, "missing" | "held") {
                    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
                }
            }
            assert!(reports.iter().all(|p| !p.exists()));
            fs::remove_dir_all(dir).unwrap();
            return;
        }
        assert!(result.unwrap());
        assert_eq!(clock.0, [2,30,2,30]);
        let actual = fs::read_to_string(dir.join("actual")).unwrap();
        assert_eq!(actual.lines().count(), 94);
        let mut expected = vec![("startup", 0), ("startup", 1)];
        for r in 0..3 {
            for kind in ["startup", "open"] {
                for j in 0..5 {
                    let first = (r+j+usize::from(kind == "open")) % 2;
                    expected.extend([(kind, first), (kind, 1-first)]);
                }
            }
            for side in [r%2, 1-r%2] {
                expected.extend([("type", side), ("scroll", side)]);
            }
        }
        for side in [0, 1, 1, 0, 0, 1] {
            expected.extend([("search", side), ("find_in_files", side)]);
        }
        expected.extend([0, 1, 1, 0, 0, 1].map(|side| ("analysis", side)));
        expected.extend([("idle", 0), ("idle", 1)]);
        let events = lines(work.join("events.jsonl"));
        let records = lines(work.join("startup.jsonl"));
        assert_eq!(events.len(), 150);
        assert_eq!(records.len(), if on { 30 } else { 0 });
        assert_eq!(fs::read_dir(work.join("traces")).unwrap().count(), records.len());
        let mut rows = records.iter().enumerate();
        for (i, line) in actual.lines().enumerate() {
            let launch = events.get(2*i+1);
            let fields: Vec<_> = line.split('\t').collect();
            let (kind, side) = expected[i];
            assert_eq!(fields[0], kind);
            assert_eq!(Path::new(fields[4]), apps[side]);
            let input = match kind {
                "open" | "type" => work.join("5000.ts"),
                "scroll" => work.join("10000.ts"),
                "search" | "find_in_files" => fixture.clone(),
                "analysis" => work.join("analysis-fixture-v1"),
                _ => PathBuf::from("-"),
            };
            assert_eq!(Path::new(fields[5]), input);
            if let Some(event) = launch {
                assert_eq!(event["role"], ["candidate", "baseline"][side]);
                assert_eq!(event["pid"], fields[1].parse::<u32>().unwrap());
                assert_eq!(event["executable"], fields[4]);
            }
            if !on || !launch.is_some_and(|e| e["session"] == "startup") {
                assert_eq!(&fields[2..4], ["-", "-"]);
                continue;
            }
            let launch = launch.unwrap();
            let (index, row) = rows.next().unwrap();
            let seq = i+1;
            let path = work.join(format!("traces/{seq}.json"));
            assert_eq!(fields[0], "startup");
            assert_eq!(Path::new(fields[2]), path);
            assert_eq!(fields[3], (invocation*100+seq).to_string());
            assert_eq!(row["pair"], index/2+1);
            assert_eq!(row["ticket"], invocation*100+seq);
            assert_eq!(row["app"], lines(path)[0]);
            assert_eq!(row["app"][2], fields[1].parse::<u32>().unwrap());
            for key in ["invocation", "sequence", "role", "executable", "pid", "round", "position"] {
                assert_eq!(row[key], launch[key]);
            }
            let received = fs::read_to_string(dir.join(format!("received-{seq}.json"))).unwrap();
            let ns = received.parse::<u64>().unwrap();
            assert_eq!(row["receipt_ns"][1], ns);
            assert_eq!(row["receipt_ns"][0], row["phases_ns"]["frame1"]);
            for k in 0..2 {
                assert!(row["reader_ns"][k].as_u64().unwrap() <= row["receipt_ns"][k].as_u64().unwrap());
            }
            // Compare via the same JSON parser to avoid decimal round-trip differences.
            let expected: Value = serde_json::from_str(&json!(ms(Duration::from_nanos(ns))).to_string()).unwrap();
            assert_eq!(events[2*i+2]["value_ms"], expected);
        }
        assert!(rows.next().is_none());
        assert_eq!(lines(work.join("editor-rounds.log")).len(), 12);
        for (target, path) in reports.iter().enumerate() {
            let report = read_report(path).unwrap();
            assert!(report.paired_launches);
            let role = ["candidate", "baseline"][target];
            for phase in session::PHASES {
                let samples = &report.samples[&format!("startup_{phase}_ms")];
                assert_eq!(samples.len(), 15);
                for (i, row) in records.iter().filter(|row| row["role"] == role).enumerate() {
                    let expected = |v: &Value| {
                        let time = ms(Duration::from_nanos(v.as_u64().unwrap()));
                        serde_json::from_str::<f64>(&json!(time).to_string()).unwrap()
                    };
                    assert_eq!(samples[i], expected(&row["phases_ns"][phase]));
                    assert_eq!(report.samples["cold_start_ms"][i], expected(&row["receipt_ns"][1]));
                }
            }
        }
        if out.is_none() { fs::remove_dir_all(dir).unwrap(); }
    }

    #[test]
    fn startup_reader_capture() {
        let plan = [["b", "a"], ["a", "a"], ["b", "b"], ["a", "b"],
                    ["a", "b"], ["b", "b"], ["a", "a"], ["b", "a"]];
        for (i, pair) in plan.into_iter().enumerate() {
            thread::spawn(move || {
                exercise_pair(if i < 4 { "off" } else { "on" }, i + 1, pair, true);
            }).join().unwrap();
        }
    }

    #[test]
    fn startup_reader_lifetime() {
        if std::env::var_os("STARTUP_TEST_LEAK").is_some() {
            exercise("leak");
            return;
        }
        for case in ["off", "on", "override", "stale", "missing", "held", "duplicate",
            "oversized", "wrong-ticket", "wrong-pid", "switch", "extra", "link", "fifo"] {
            thread::spawn(move || exercise(case)).join().unwrap();
        }
        for key in ["OPENSTORM_STARTUP_RECORD", "OPENSTORM_STARTUP_TICKET"] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "startup_reader_preflight::startup_reader_lifetime"])
                .env("STARTUP_TEST_LEAK", "1").env(key, "old").output().unwrap();
            assert!(output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        }
    }
}
