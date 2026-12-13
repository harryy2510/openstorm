//! `storm-perf run` measures the app and writes a report; `storm-perf compare` checks a report
//! against the SPEC budgets and main's baseline. See `.claude/skills/perf/SKILL.md`.

use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use storm_perf::session::{self, Run};
use storm_perf::{FRAME_MS_120HZ, Report, compare, markdown, median, passed, percentile, process};

const USAGE: &str = "usage:
  storm-perf run --app <openstorm binary> [--out perf-report.json] [--work <dir>] [--runs 3] [--idle-secs 60]
  storm-perf compare --report <file> [--baseline <file>] [--summary <file>]";

/// How long one session may take before the run fails.
const SESSION_TIMEOUT: Duration = Duration::from_secs(120);
/// How long an empty window settles before memory and idle CPU are read.
const SETTLE: Duration = Duration::from_secs(2);

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("run") => run(&args[1..]),
        Some("compare") => compare_files(&args[1..]),
        _ => Err(io::Error::other(USAGE)),
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("storm-perf: {error}");
            ExitCode::from(2)
        }
    }
}

/// The value after `--name`, if given.
fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|arg| arg == name)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

fn number(args: &[String], name: &str, default: u64) -> io::Result<u64> {
    flag(args, name).map_or(Ok(default), |value| {
        value
            .parse()
            .map_err(|_| io::Error::other(format!("{name} needs a whole number")))
    })
}

fn run(args: &[String]) -> io::Result<bool> {
    let app = PathBuf::from(flag(args, "--app").ok_or_else(|| io::Error::other(USAGE))?);
    let out = PathBuf::from(flag(args, "--out").unwrap_or("perf-report.json"));
    let work = PathBuf::from(flag(args, "--work").unwrap_or("target/perf"));
    let runs = number(args, "--runs", 3)?.max(1);
    let idle = Duration::from_secs(number(args, "--idle-secs", 60)?);
    std::fs::create_dir_all(&work)?;
    let app = app.canonicalize()?;

    let mut report = Report::new();

    // Cold start, then memory and idle CPU of the last empty window.
    let mut starts = Vec::new();
    // When each startup phase was reached, per run: where cold start time goes. Not gated.
    let mut phases: std::collections::BTreeMap<String, Vec<f64>> = Default::default();
    for i in 0..runs {
        let mut app_run = Run::start(&app, "startup", None, &work.join("startup.log"))?;
        let first = app_run.wait_for_with("first_frame", SESSION_TIMEOUT, |event| {
            if let Some(phase) = event.json["phase"].as_str() {
                phases
                    .entry(format!("startup_{phase}_ms"))
                    .or_default()
                    .push(ms(event.at));
            }
        })?;
        starts.push(ms(first.at));
        if i + 1 == runs {
            thread::sleep(SETTLE);
            let pid = app_run.pid();
            record(
                &mut report,
                "empty_window_rss_mb",
                process::rss_bytes(pid)? as f64 / (1024. * 1024.),
            );
            let before = process::cpu_time(pid)?;
            thread::sleep(idle);
            let used = process::cpu_time(pid)?.saturating_sub(before);
            record(
                &mut report,
                "idle_cpu_percent",
                used.as_secs_f64() / idle.as_secs_f64().max(1.) * 100.,
            );
        }
    }
    record(
        &mut report,
        "cold_start_ms",
        median(&starts).unwrap_or(f64::NAN),
    );
    report.samples.insert("cold_start_ms".into(), starts);
    for (name, at) in phases {
        eprintln!("storm-perf: {name} = {at:.1?}");
        report.samples.insert(name, at);
    }

    let small = session::write_source(&work, 5_000)?;
    let large = session::write_source(&work, 10_000)?;

    let mut opens = Vec::new();
    for _ in 0..runs {
        let mut app_run = Run::start(&app, "open", Some(&small), &work.join("open.log"))?;
        opens.push(ms(app_run.wait_for("first_highlight", SESSION_TIMEOUT)?.at));
    }
    record(
        &mut report,
        "open_to_highlight_ms",
        median(&opens).unwrap_or(f64::NAN),
    );
    report.samples.insert("open_to_highlight_ms".into(), opens);

    let mut app_run = Run::start(&app, "type", Some(&small), &work.join("type.log"))?;
    let typed = app_run.wait_for("keystrokes", SESSION_TIMEOUT)?;
    drop(app_run);
    let samples = typed.samples_ms();
    record(
        &mut report,
        "keystroke_p50_ms",
        median(&samples).unwrap_or(f64::NAN),
    );
    record(
        &mut report,
        "keystroke_p99_ms",
        percentile(&samples, 0.99).unwrap_or(f64::NAN),
    );
    record(&mut report, "keystroke_missed", typed.missed());
    report.samples.insert("keystroke_ms".into(), samples);

    let mut app_run = Run::start(&app, "scroll", Some(&large), &work.join("scroll.log"))?;
    let scrolled = app_run.wait_for("scroll", SESSION_TIMEOUT)?;
    drop(app_run);
    let samples = scrolled.samples_ms();
    record(
        &mut report,
        "scroll_p50_ms",
        median(&samples).unwrap_or(f64::NAN),
    );
    record(
        &mut report,
        "scroll_p99_ms",
        percentile(&samples, 0.99).unwrap_or(f64::NAN),
    );
    let over = samples.iter().filter(|&&ms| ms > FRAME_MS_120HZ).count();
    record(
        &mut report,
        "scroll_frames_over_budget",
        over as f64 + scrolled.missed(),
    );
    report.samples.insert("scroll_ms".into(), samples);

    let json = serde_json::to_string_pretty(&report).map_err(io::Error::other)?;
    std::fs::write(&out, json + "\n")?;
    eprintln!("storm-perf: wrote {}", out.display());
    Ok(true)
}

fn record(report: &mut Report, name: &str, value: f64) {
    eprintln!("storm-perf: {name} = {value:.3}");
    report.metrics.insert(name.to_string(), value);
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.
}

fn read_report(path: &Path) -> io::Result<Report> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))?;
    serde_json::from_str(&text)
        .map_err(|error| io::Error::other(format!("{}: {error}", path.display())))
}

fn compare_files(args: &[String]) -> io::Result<bool> {
    let report = read_report(Path::new(
        flag(args, "--report").ok_or_else(|| io::Error::other(USAGE))?,
    ))?;
    let baseline = flag(args, "--baseline")
        .map(|path| read_report(Path::new(path)))
        .transpose()?;
    // A baseline from another kind of machine says nothing about this one.
    let baseline = baseline.filter(|baseline| {
        let same = baseline.host == report.host;
        if !same {
            eprintln!(
                "storm-perf: baseline is from {}, this run is {}: budgets only",
                baseline.host, report.host
            );
        }
        same
    });
    let rows = compare(baseline.as_ref(), &report);
    let table = markdown(
        &rows,
        baseline.as_ref().map(|b| b.host.as_str()),
        &report.host,
    );
    println!("{table}");
    if let Some(summary) = flag(args, "--summary") {
        std::fs::write(summary, &table)?;
    }
    Ok(passed(&rows))
}
