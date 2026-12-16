#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

use serde_json::{Value, json};
use storm_perf::Report;

// Record actual launch order independently of the harness. Only the candidate gets SIDE.
const APP: &str = r#"#!/usr/bin/env python3
import json, os, signal, sys
from pathlib import Path

def emit(event, **fields):
    print("openstorm-perf", json.dumps(dict(event=event, **fields)), flush=True)

mode = os.environ["OPENSTORM_PERF"]
if mode == "startup":
    emit("first_frame")
    signal.pause()
elif mode == "open":
    emit("first_highlight")
elif mode in ("type", "scroll"):
    seq = Path("sequence")
    n = int(seq.read_text()) + 1 if seq.exists() else 1
    seq.write_text(str(n))
    side = os.getenv("SIDE", "main")
    print(f"{n} {side} {mode}", file=sys.stderr, flush=True)
    if n == int(os.getenv("FLOOD", "0")):
        sys.stderr.buffer.write(b"x" * 2000000)
        sys.stderr.flush()
    emit("first_highlight")
    if n == int(os.getenv("FAIL", "0")):
        print("openstorm-perf {", flush=True)
        signal.pause()
    frames = [n * 1000 + i * 1000 for i in range(5 + n)]
    emit("keystrokes" if mode == "type" else "scroll",
         samples_us=frames, missed=1000-len(frames))
    emit("end")
elif mode in ("search", "find_in_files"):
    emit("search_supported")
    emit("search_results", samples_us=[1000] * (100 if mode == "search" else 1))
elif mode == "analysis":
    emit("analysis_supported")
    emit("analysis_results", samples_us=[1000, 2000])
else:
    raise ValueError(mode)
"#;

const PR: &str = "1111111111111111111111111111111111111111";
const MAIN: &str = "2222222222222222222222222222222222222222";

struct Evidence(PathBuf);

impl Drop for Evidence {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

impl Evidence {
    fn run(case: &str, paired: bool, fail: bool) -> Self {
        let root = std::env::temp_dir().join(format!("editor-{case}-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let app = root.join("app");
        fs::write(&app, APP).unwrap();
        fs::set_permissions(&app, fs::Permissions::from_mode(0o755)).unwrap();
        // The fake app never searches. Supply the cache sentinel and last file.
        let cache = root.join("search-fixture-v1/packages/pkg39/src/feature249");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("Component49999.tsx"), "").unwrap();
        fs::write(root.join("search-fixture-v1.ready"), "50000").unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_storm-perf"));
        cmd.current_dir(&root)
            .env_remove("SIDE")
            .env_remove("FAIL")
            .env("FLOOD", if paired { "6" } else { "0" })
            .args([
                "run",
                "--app",
                "./app",
                "--app-env",
                "SIDE=pr",
                "--revision",
                PR,
                "--run-id",
                "49561802298",
                "--runs",
                "3",
                "--launches",
                "1",
                "--idle-secs",
                "1",
                "--search-cache",
                ".",
            ]);
        if paired {
            cmd.args([
                "--base",
                "./app",
                "--base-revision",
                MAIN,
                "--base-run-id",
                "49515048186",
            ]);
        }
        if fail {
            cmd.env("FAIL", "6");
        }
        let output = cmd.output().unwrap();
        let expected = if fail { 2 } else { 0 };
        assert_eq!(output.status.code(), Some(expected), "{output:?}");
        if fail {
            assert!(String::from_utf8_lossy(&output.stderr).contains("EOF while parsing"));
        }
        Self(root)
    }

    fn rows(&self) -> Vec<Value> {
        fs::read_to_string(self.0.join("target/perf/editor-rounds.log"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn report(&self, name: &str) -> Report {
        serde_json::from_str(&fs::read_to_string(self.0.join(name)).unwrap()).unwrap()
    }

    fn check(&self, paired: bool, failed: bool) {
        let rows = self.rows();
        let order = if paired {
            &["pr", "main", "main", "pr", "pr", "main"][..]
        } else {
            &["pr", "pr", "pr"][..]
        };
        assert_eq!(rows.len(), if failed { 6 } else { order.len() * 2 });
        let mut offsets = [[0; 2]; 2];
        for (i, row) in rows.iter().enumerate() {
            let n = i + 1;
            let side = order[i / 2];
            let base = side == "main";
            let per_round = if paired { 4 } else { 2 };
            let round = i / per_round + 1;
            let position = if paired { i / 2 % 2 + 1 } else { 1 };
            let session = ["type", "scroll"][i % 2];
            let path = format!("{side}/{session}-{round}.log");
            let broken = failed && n == 6;
            let mut expected = json!({
                "session": session, "round": round, "position": position,
                "role": if base { "baseline" } else { "candidate" },
                "revision": if base { MAIN } else { PR },
                "run_id": if base { 49515048186_u64 } else { 49561802298_u64 },
                "log": path, "success": !broken,
            });
            let log = fs::read(self.0.join("target/perf").join(path)).unwrap();
            let marker = format!("{n} {side} {session}\n");
            if paired && n == 6 {
                assert_eq!(log.len(), 65536);
                assert!(log.starts_with(marker.as_bytes()));
                assert!(log.ends_with(b"\n[stderr truncated]\n"));
            } else {
                assert_eq!(log, marker.as_bytes());
            }
            if broken {
                assert_eq!(row, &expected);
                continue;
            }
            let start = &mut offsets[usize::from(base)][i % 2];
            let end = *start + 5 + n;
            expected["sample_index"] = json!(round - 1);
            expected["frame_start"] = json!(*start);
            expected["frame_end"] = json!(end);
            assert_eq!(row, &expected);
            if !failed {
                let reports = ["perf-report.json", "perf-main.json"];
                let report = self.report(reports[usize::from(base)]);
                let metric = ["keystroke", "scroll"][i % 2];
                let frames: Vec<_> = (n..n + 5 + n).map(|ms| ms as f64).collect();
                let pool = &report.samples[&format!("{metric}_ms")];
                assert_eq!(&pool[*start..end], frames);
                if round == 3 {
                    assert_eq!(pool.len(), end);
                }
                let sample = |key: &str| report.samples[key][round - 1];
                assert_eq!(sample(&format!("{metric}_p50_ms")), frames[(n + 4) / 2]);
                assert_eq!(sample(&format!("{metric}_p99_ms")), frames[n + 4]);
                let missed = (1000 - frames.len()) as f64;
                if session == "type" {
                    assert_eq!(sample("keystroke_missed"), missed);
                } else {
                    let late = frames.iter().filter(|&&ms| ms >= 9.).count();
                    assert_eq!(sample("scroll_frames_over_budget"), missed + late as f64);
                }
            }
            *start = end;
        }
    }
}

#[test]
fn editor_round_logs() {
    Evidence::run("paired", true, false).check(true, false);
    Evidence::run("single", false, false).check(false, false);
}

#[test]
fn failed_editor_round() {
    let evidence = Evidence::run("failed", true, true);
    evidence.check(true, true);
    assert!(!evidence.0.join("perf-report.json").exists());
    assert!(!evidence.0.join("perf-main.json").exists());
}

#[test]
fn editor_evidence_upload() {
    let ci = include_str!("../../../.github/workflows/ci.yml");
    let mac = ci.split_once("\n  macos:\n").unwrap().1;
    let work = "--work target/perf --search-cache";
    let gate = "--require-idle --budgets show";
    let (_, after_run) = mac.split_once(work).unwrap();
    let (_, after_gate) = after_run.split_once(gate).unwrap();
    let upload = after_gate
        .split("\n      - ")
        .find(|step| step.contains("name: perf-report\n"))
        .unwrap();
    assert!(upload.starts_with("uses: actions/upload-artifact@v4\n        if: always()\n"));
    let paths = upload.split_once("path: |\n").unwrap().1;
    let paths: Vec<_> = paths
        .lines()
        .take_while(|s| s.starts_with("            "))
        .collect();
    for pattern in [
        "perf-*.json",
        "target/perf/**/*.log",
        "target/perf-self/**/*.log",
        "target/perf-search-self/**/*.log",
        "target/perf-analysis-self/**/*.log",
        "target/perf-tools/**/*.log",
        "target/perf-large/**/*.log",
    ] {
        assert!(paths.iter().any(|line| line.trim() == pattern), "{pattern}");
    }
    assert!(paths.iter().all(|line| !line.trim().starts_with('!')));
}
