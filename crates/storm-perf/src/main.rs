//! `storm-perf run` measures the app, and optionally main's app side by side with it on the same
//! machine, and writes reports; `storm-perf compare` checks a report against the SPEC budgets and
//! against main. See `.claude/skills/perf/SKILL.md`, D14 and D15.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use storm_perf::idle::{Role, Sample};
use storm_perf::session::{self, IdleRun, Run};
use storm_perf::{
    Budgets, FRAME_MS_120HZ, Kind, MAX_REGRESSION, Report, Row, Verdict, compare, markdown, median,
    passed, percentile, process,
};

mod large;
mod projects;
mod search_fixture;
mod tool_workload;

const USAGE: &str = "usage:
  storm-perf run --app <openstorm binary> [--out perf-report.json]
                 [--base <main's openstorm binary> --base-out perf-main.json]
                 [--revision SHA --run-id ID [--base-revision SHA --base-run-id ID]]
                 [--app-env KEY=VALUE] [--work <dir>] [--runs 3] [--launches 3] [--idle-secs 60]
                 [--search-only | --analysis-only] [--search-cache <dir>]
  storm-perf projects --app <openstorm binary> [--typescript <native TypeScript binary>]
                      [--out projects-report.json] [--work <dir>] [--idle-secs 60] [--budgets gate|show]
  storm-perf large --app <openstorm binary> [--out large-report.json]
                   [--work <dir>] [--budgets gate|show]
  storm-perf tools --app <openstorm binary> [--out tools-report.json]
                   [--work <dir>] [--budgets gate|show]
  storm-perf compare --report <file> [--baseline <file>] [--budgets gate|show] [--summary <file>]
                     [--search-only | --analysis-only] [--require-idle]";

/// How long one session may take before the run fails.
const SESSION_TIMEOUT: Duration = Duration::from_secs(120);
/// How long an empty window settles before memory and idle CPU are read.
const SETTLE: Duration = Duration::from_secs(2);

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("run") => run(&args[1..]),
        Some("projects") => projects::measure(&args[1..]),
        Some("large") => large::measure(&args[1..]),
        Some("tools") => tool_workload::measure(&args[1..]),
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

/// One app under test: main's or the PR's.
struct Target {
    name: &'static str,
    app: PathBuf,
    env: Vec<(String, String)>,
    work: PathBuf,
    samples: Samples,
}

/// Everything measured for one target, over every round.
#[derive(Default)]
struct Samples {
    starts: Vec<f64>,
    /// When each startup phase was reached, per launch: where cold start time goes. Not gated.
    phases: BTreeMap<String, Vec<f64>>,
    opens: Vec<f64>,
    keystrokes: Vec<f64>,
    /// The keystroke samples of each session, for the per-session percentiles.
    keystroke_sessions: Vec<Vec<f64>>,
    keystrokes_missed: Vec<f64>,
    scroll: Vec<f64>,
    scroll_sessions: Vec<Vec<f64>>,
    scroll_over: Vec<f64>,
    rss_mb: Option<f64>,
    idle_cpu: Option<(Duration, Duration, Duration)>,
    focus: Option<(bool, bool)>,
    file_search: Vec<f64>,
    file_search_sessions: Vec<Vec<f64>>,
    text_search: Vec<f64>,
    analysis_cold: Vec<f64>,
    analysis_saved: Vec<f64>,
}

trait Meter {
    fn sleep(&mut self, duration: Duration);
    fn rss(&mut self, pid: u32) -> io::Result<u64>;
    fn cpu(&mut self, pid: u32) -> io::Result<Duration>;
    fn elapsed(&mut self, start: Instant) -> Duration;
}

struct System;

impl Meter for System {
    fn sleep(&mut self, duration: Duration) {
        thread::sleep(duration);
    }

    fn rss(&mut self, pid: u32) -> io::Result<u64> {
        process::rss_bytes(pid)
    }

    fn cpu(&mut self, pid: u32) -> io::Result<Duration> {
        process::cpu_time(pid)
    }

    fn elapsed(&mut self, start: Instant) -> Duration {
        start.elapsed()
    }
}

impl Target {
    fn new(
        name: &'static str,
        app: &str,
        env: Vec<(String, String)>,
        work: &Path,
    ) -> io::Result<Self> {
        let work = work.join(name);
        std::fs::create_dir_all(&work)?;
        Ok(Self {
            name,
            app: PathBuf::from(app).canonicalize()?,
            env,
            work,
            samples: Samples::default(),
        })
    }

    fn start(&self, session: &str, file: Option<&Path>) -> io::Result<Run> {
        self.start_log(session, file, session)
    }

    fn start_log(&self, session: &str, file: Option<&Path>, label: &str) -> io::Result<Run> {
        let log = self.work.join(format!("{label}.log"));
        Run::start_with(&self.app, &self.env, session, file, &log)
    }

    /// Spawn to the start of the second frame of an empty window, in milliseconds.
    fn launch(&mut self) -> io::Result<(f64, Run)> {
        let mut run = self.start("startup", None)?;
        let phases = &mut self.samples.phases;
        let first = run.wait_for_with("first_frame", SESSION_TIMEOUT, |event| {
            if let Some(phase) = event.json["phase"].as_str() {
                phases
                    .entry(format!("startup_{phase}_ms"))
                    .or_default()
                    .push(ms(event.at));
            }
        })?;
        Ok((ms(first.at), run))
    }

    /// One launch whose numbers are thrown away, so the first measured one does not pay for a
    /// cold disk cache.
    fn warm_up(&mut self) -> io::Result<()> {
        let phases = std::mem::take(&mut self.samples.phases);
        let result = self.launch().map(drop);
        self.samples.phases = phases;
        result
    }

    fn measure_start(&mut self) -> io::Result<()> {
        let (at, _) = self.launch()?;
        self.samples.starts.push(at);
        Ok(())
    }

    fn measure_open(&mut self, file: &Path) -> io::Result<()> {
        let mut run = self.start("open", Some(file))?;
        let open = run.wait_for("first_highlight", SESSION_TIMEOUT)?;
        self.samples.opens.push(ms(open.at));
        Ok(())
    }

    fn measure_idle(
        &mut self,
        idle: Duration,
        legacy: bool,
        meter: &mut impl Meter,
        timeout: Duration,
    ) -> io::Result<()> {
        let log = self.work.join("idle.log");
        let mut run = IdleRun::start(&self.app, &self.env, &log)?;
        let capable = run.first_frame(legacy, SESSION_TIMEOUT)?;
        meter.sleep(SETTLE);
        let start = capable.then(|| run.begin(timeout)).transpose()?;
        let pid = run.pid();
        let rss = meter.rss(pid)?;
        let before = meter.cpu(pid)?;
        let clock = Instant::now();
        meter.sleep(idle);
        let used = meter.cpu(pid)?.saturating_sub(before);
        let elapsed = meter.elapsed(clock);
        self.samples.focus = match start {
            Some(active) => Some((active, run.finish(active, timeout)?)),
            None => {
                run.close()?;
                None
            }
        };
        self.samples.rss_mb = Some(rss as f64 / (1024. * 1024.));
        self.samples.idle_cpu = Some((used, idle, elapsed));
        Ok(())
    }

    fn measure_editor(&mut self, small: &Path, large: &Path) -> io::Result<()> {
        let mut run = self.start("type", Some(small))?;
        run.expect_event("first_highlight", SESSION_TIMEOUT)?;
        let (typed, missed) = run.frames("keystrokes", SESSION_TIMEOUT)?;
        drop(run);
        let mut run = self.start("scroll", Some(large))?;
        run.expect_event("first_highlight", SESSION_TIMEOUT)?;
        let (samples, missing) = run.frames("scroll", SESSION_TIMEOUT)?;
        let over = samples.iter().filter(|&&ms| ms > FRAME_MS_120HZ).count();
        self.samples.keystrokes.extend(&typed);
        self.samples.keystroke_sessions.push(typed);
        self.samples.keystrokes_missed.push(missed);
        self.samples.scroll_over.push(over as f64 + missing);
        self.samples.scroll.extend(&samples);
        self.samples.scroll_sessions.push(samples);
        Ok(())
    }

    fn measure_search(&mut self, root: &Path, round: u64) -> io::Result<bool> {
        let mut picker = self.start_log("search", Some(root), &format!("search-{round}"))?;
        let handshake = if self.name == "main" {
            Duration::from_secs(8)
        } else {
            SESSION_TIMEOUT
        };
        match picker.expect_event("search_supported", handshake) {
            Ok(_) => {}
            Err(error) if self.name == "main" && error.kind() == io::ErrorKind::TimedOut => {
                eprintln!("storm-perf: main does not implement M1 search sessions");
                return Ok(false);
            }
            Err(error) => return Err(error),
        }
        let samples = picker
            .expect_event("search_results", SESSION_TIMEOUT)?
            .probe_ms("search")?;
        self.samples.file_search.extend_from_slice(&samples);
        self.samples.file_search_sessions.push(samples);
        drop(picker);
        let mut grep = self.start_log(
            "find_in_files",
            Some(root),
            &format!("find-in-files-{round}"),
        )?;
        grep.expect_event("search_supported", SESSION_TIMEOUT)?;
        let samples = grep
            .expect_event("search_results", SESSION_TIMEOUT)?
            .probe_ms("find_in_files")?;
        self.samples.text_search.extend(samples);
        Ok(true)
    }

    fn measure_analysis(&mut self, root: &Path, round: u64) -> io::Result<bool> {
        let mut run = self.start_log("analysis", Some(root), &format!("analysis-{round}"))?;
        let timeout = if self.name == "main" {
            Duration::from_secs(3)
        } else {
            SESSION_TIMEOUT
        };
        match run.expect_event("analysis_supported", timeout) {
            Ok(_) => {}
            Err(error) if self.name == "main" && error.kind() == io::ErrorKind::TimedOut => {
                eprintln!("storm-perf: main does not implement M2 analysis sessions");
                return Ok(false);
            }
            Err(error) => return Err(error),
        }
        let samples = run
            .expect_event("analysis_results", SESSION_TIMEOUT)?
            .probe_ms("analysis")?;
        self.samples.analysis_cold.push(samples[0]);
        self.samples.analysis_saved.push(samples[1]);
        Ok(true)
    }

    fn report_with_idle(
        &self,
        args: &[String],
        paired: bool,
        probe_only: bool,
    ) -> io::Result<Report> {
        let mut report = self.report(paired, probe_only);
        if let Some((used, interval, elapsed)) = self.samples.idle_cpu {
            let (role, rev, id) = if self.name == "pr" {
                (Role::Candidate, "--revision", "--run-id")
            } else {
                (Role::Baseline, "--base-revision", "--base-run-id")
            };
            if let Some(revision) = flag(args, rev) {
                report.idle = Some(Sample {
                    role,
                    revision: revision.to_owned(),
                    run_id: number(args, id, 0)?,
                    process_cpu_seconds: used.as_secs_f64(),
                    sample_seconds: interval.as_secs_f64(),
                    elapsed_seconds: elapsed.as_secs_f64(),
                    active_at_start: self.samples.focus.map(|flags| flags.0),
                    active_throughout: self.samples.focus.map(|flags| flags.1),
                });
                report.check_idle(role)?;
                if role == Role::Baseline
                    && let Some(candidate) = flag(args, "--revision")
                {
                    check_self_pair(&report, candidate, number(args, "--run-id", 0)?)?;
                }
            }
        }
        Ok(report)
    }

    fn report(&self, paired: bool, probe_only: bool) -> Report {
        let s = &self.samples;
        let mut report = Report::new();
        eprintln!("storm-perf: {}", self.name);
        for (samples, name, quantile) in [
            (&s.file_search, "search_everywhere_p50_ms", 0.50),
            (&s.file_search, "search_everywhere_p99_ms", 0.99),
            (&s.text_search, "find_in_files_first_ms", 0.50),
        ] {
            if let Some(value) = percentile(samples, quantile) {
                record(&mut report, name, value);
                let session_percentiles = if name == "find_in_files_first_ms" {
                    samples.clone()
                } else {
                    s.file_search_sessions
                        .iter()
                        .filter_map(|session| percentile(session, quantile))
                        .collect()
                };
                report.samples.insert(name.into(), session_percentiles);
            }
        }
        for (samples, name) in [
            (&s.analysis_cold, "analysis_index_cold_ms"),
            (&s.analysis_saved, "analysis_saved_file_ms"),
        ] {
            if let Some(value) = median(samples) {
                record(&mut report, name, value);
                report.samples.insert(name.into(), samples.clone());
            }
        }
        if probe_only {
            return report;
        }
        let nan = f64::NAN;
        record(
            &mut report,
            "cold_start_ms",
            median(&s.starts).unwrap_or(nan),
        );
        record(
            &mut report,
            "open_to_highlight_ms",
            median(&s.opens).unwrap_or(nan),
        );
        record(
            &mut report,
            "keystroke_p50_ms",
            median(&s.keystrokes).unwrap_or(nan),
        );
        record(
            &mut report,
            "keystroke_p99_ms",
            percentile(&s.keystrokes, 0.99).unwrap_or(nan),
        );
        record(&mut report, "keystroke_missed", mean(&s.keystrokes_missed));
        record(
            &mut report,
            "scroll_p50_ms",
            median(&s.scroll).unwrap_or(nan),
        );
        record(
            &mut report,
            "scroll_p99_ms",
            percentile(&s.scroll, 0.99).unwrap_or(nan),
        );
        record(
            &mut report,
            "scroll_frames_over_budget",
            mean(&s.scroll_over),
        );
        if let Some(rss) = s.rss_mb {
            record(&mut report, "empty_window_rss_mb", rss);
        }
        if let Some((used, idle, _)) = s.idle_cpu {
            let percent = used.as_secs_f64() / idle.as_secs_f64().max(1.) * 100.;
            record(&mut report, "idle_cpu_percent", percent);
        }
        for (name, samples) in [
            ("cold_start_ms", &s.starts),
            ("open_to_highlight_ms", &s.opens),
        ] {
            report.samples.insert(name.into(), samples.clone());
        }
        if paired {
            report.paired_launches = true;
        }
        report
            .samples
            .insert("keystroke_ms".into(), s.keystrokes.clone());
        report.samples.insert("scroll_ms".into(), s.scroll.clone());
        report
            .samples
            .insert("scroll_frames_over_budget".into(), s.scroll_over.clone());
        report
            .samples
            .insert("keystroke_missed".into(), s.keystrokes_missed.clone());
        // The same percentiles per session, which the gate compares session by session (D15).
        for (name, sessions) in [
            ("keystroke", &s.keystroke_sessions),
            ("scroll", &s.scroll_sessions),
        ] {
            for (suffix, q) in [("p50", 0.5), ("p99", 0.99)] {
                let per_session = sessions
                    .iter()
                    .filter_map(|samples| percentile(samples, q))
                    .collect();
                report
                    .samples
                    .insert(format!("{name}_{suffix}_ms"), per_session);
            }
        }
        for (name, at) in &s.phases {
            eprintln!("storm-perf: {name} = {at:.1?}");
            report.samples.insert(name.clone(), at.clone());
        }
        report
    }
}

fn editor_interval(args: &[String]) -> io::Result<Option<Duration>> {
    let idle = Duration::from_secs(number(args, "--idle-secs", 60)?);
    let probe = args
        .iter()
        .any(|arg| arg == "--search-only" || arg == "--analysis-only");
    Ok((!probe).then_some(idle))
}

fn run(args: &[String]) -> io::Result<bool> {
    let app = flag(args, "--app").ok_or_else(|| io::Error::other(USAGE))?;
    let out = PathBuf::from(flag(args, "--out").unwrap_or("perf-report.json"));
    let base_out = PathBuf::from(flag(args, "--base-out").unwrap_or("perf-main.json"));
    let work = PathBuf::from(flag(args, "--work").unwrap_or("target/perf"));
    let app_env = flag(args, "--app-env")
        .map(|pair| {
            pair.split_once('=')
                .map(|(key, value)| vec![(key.to_string(), value.to_string())])
                .ok_or_else(|| io::Error::other("--app-env needs KEY=VALUE"))
        })
        .transpose()?
        .unwrap_or_default();
    std::fs::create_dir_all(&work)?;

    let mut targets = vec![Target::new("pr", app, app_env, &work)?];
    if let Some(base) = flag(args, "--base") {
        targets.push(Target::new("main", base, Vec::new(), &work)?);
    }
    let search_only = args.iter().any(|arg| arg == "--search-only");
    let analysis_only = args.iter().any(|arg| arg == "--analysis-only");
    if analysis_only && search_only {
        return Err(io::Error::other(
            "choose either --analysis-only or --search-only",
        ));
    }
    let paired = targets.len() == 2;
    measure_sessions(
        &mut targets,
        &work,
        args,
        &mut System,
        search_fixture::prepare,
        analysis_fixture,
    )?;
    for target in &targets {
        let path = if target.name == "pr" { &out } else { &base_out };
        let report = target.report_with_idle(args, paired, search_only || analysis_only)?;
        let json = serde_json::to_string_pretty(&report).map_err(io::Error::other)?;
        std::fs::write(path, json + "\n")?;
        eprintln!("storm-perf: wrote {}", path.display());
    }
    Ok(true)
}

fn measure_sessions(
    targets: &mut [Target],
    work: &Path,
    args: &[String],
    meter: &mut impl Meter,
    prepare_search: fn(&Path) -> io::Result<PathBuf>,
    prepare_analysis: fn(&Path) -> io::Result<PathBuf>,
) -> io::Result<()> {
    let runs = number(args, "--runs", 3)?.max(1);
    let launches = number(args, "--launches", 3)?.max(1);
    let idle = editor_interval(args)?;
    let search = if args.iter().any(|arg| arg == "--analysis-only") {
        None
    } else {
        let cache = flag(args, "--search-cache").map_or(work, Path::new);
        Some(prepare_search(cache)?)
    };
    if idle.is_some() {
        measure_editor_session(targets, work, runs, launches)?;
    }
    if let Some(fixture) = search {
        measure_project(targets, &fixture, runs, Target::measure_search)?;
    }
    if !args.iter().any(|arg| arg == "--search-only") {
        let fixture = prepare_analysis(work)?;
        measure_project(targets, &fixture, runs, Target::measure_analysis)?;
    }
    // D15 keeps both idle windows outside all timed rounds, including project probes.
    if let Some(idle) = idle {
        measure_idle_pair(targets, idle, meter)?;
    }
    Ok(())
}

fn measure_project(
    targets: &mut [Target],
    fixture: &Path,
    runs: u64,
    measure: fn(&mut Target, &Path, u64) -> io::Result<bool>,
) -> io::Result<()> {
    let mut supported = targets.len() == 2;
    for round in 0..runs {
        if supported && round % 2 == 1 {
            supported = measure(&mut targets[1], fixture, round)?;
        }
        measure(&mut targets[0], fixture, round)?;
        if supported && round.is_multiple_of(2) {
            supported = measure(&mut targets[1], fixture, round)?;
        }
    }
    Ok(())
}

fn analysis_fixture(work: &Path) -> io::Result<PathBuf> {
    let root = work.join("analysis-fixture-v1");
    std::fs::create_dir_all(&root)?;
    for n in 0..5000 {
        let group = n / 50 * 50;
        let source = if n == group {
            format!("export const value = {n};\n")
        } else {
            format!(
                "import {{ value }} from './model-{group}';\nexport const sample = value + {n};\n"
            )
        };
        std::fs::write(root.join(format!("model-{n}.ts")), source)?;
    }
    root.canonicalize()
}

fn measure_editor_session(
    targets: &mut [Target],
    work: &Path,
    runs: u64,
    launches: u64,
) -> io::Result<()> {
    let small = session::write_source(work, 5_000)?;
    let large = session::write_source(work, 10_000)?;

    for target in targets.iter_mut() {
        target.warm_up()?;
    }
    // Pair each measured launch with the other binary immediately, and balance which runs
    // first so VM drift and launch order do not systematically favor one side.
    let paired = targets.len() == 2;
    for round in 0..runs {
        for launch in 0..launches {
            let mut order = targets.iter_mut();
            if paired && (round * launches + launch) % 2 == 1 {
                order.next_back().expect("paired target").measure_start()?;
            }
            for target in order {
                target.measure_start()?;
            }
        }
        for launch in 0..launches {
            let mut order = targets.iter_mut();
            if paired && (round * launches + launch).is_multiple_of(2) {
                order
                    .next_back()
                    .expect("paired target")
                    .measure_open(&small)?;
            }
            for target in order {
                target.measure_open(&small)?;
            }
        }
        let mut order = targets.iter_mut();
        if paired && round % 2 == 1 {
            order
                .next_back()
                .expect("paired target")
                .measure_editor(&small, &large)?;
        }
        for target in order {
            eprintln!(
                "storm-perf: editor round {} of {runs}, {}",
                round + 1,
                target.name
            );
            target.measure_editor(&small, &large)?;
        }
    }
    Ok(())
}

fn measure_idle_pair(
    targets: &mut [Target],
    idle: Duration,
    meter: &mut impl Meter,
) -> io::Result<()> {
    let candidate = targets[0].app.metadata()?;
    for target in targets {
        let app = target.app.metadata()?;
        let same_file = (app.dev(), app.ino()) == (candidate.dev(), candidate.ino());
        let legacy = target.name == "main" && !same_file;
        target.measure_idle(idle, legacy, meter, Duration::from_secs(5))?;
    }
    Ok(())
}

fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        return f64::NAN;
    }
    values.iter().sum::<f64>() / values.len() as f64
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

fn budget_mode(args: &[String]) -> io::Result<Budgets> {
    match flag(args, "--budgets").unwrap_or("gate") {
        "gate" => Ok(Budgets::Gate),
        "show" => Ok(Budgets::Show),
        _ => Err(io::Error::other("--budgets is gate or show")),
    }
}

// CI also identifies a self-pair by source, even when the binary was copied.
fn check_self_pair(base: &Report, revision: &str, run_id: u64) -> io::Result<()> {
    if let Some(sample) = &base.idle
        && sample.revision.eq_ignore_ascii_case(revision)
        && sample.run_id == run_id
        && sample.active_at_start.is_none()
    {
        return Err(io::Error::other("missing self-pair idle focus"));
    }
    Ok(())
}

fn compare_files(args: &[String]) -> io::Result<bool> {
    let report = read_report(Path::new(
        flag(args, "--report").ok_or_else(|| io::Error::other(USAGE))?,
    ))?;
    let baseline = flag(args, "--baseline")
        .map(|path| read_report(Path::new(path)))
        .transpose()?;
    if args.iter().any(|arg| arg == "--require-idle") {
        report.check_idle(Role::Candidate)?;
        if let Some(base) = &baseline {
            base.check_idle(Role::Baseline)?;
            if let Some(sample) = &report.idle {
                check_self_pair(base, &sample.revision, sample.run_id)?;
            }
        }
    }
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
    let budgets = budget_mode(args)?;
    let mut rows = compare(baseline.as_ref(), &report, budgets);
    if args.iter().any(|arg| arg == "--search-only") {
        rows.retain(|row| {
            matches!(
                row.metric.name,
                "search_everywhere_p50_ms" | "search_everywhere_p99_ms" | "find_in_files_first_ms"
            )
        });
    }
    if args.iter().any(|arg| arg == "--analysis-only") {
        rows.retain(|row| {
            matches!(
                row.metric.name,
                "analysis_index_cold_ms" | "analysis_saved_file_ms"
            )
        });
    }
    let mut table = markdown(
        &rows,
        baseline.as_ref().map(|b| b.host.as_str()),
        &report.host,
        budgets,
    );
    if let Some(base) = &baseline {
        append_session_failures(&mut table, &rows, base, &report);
    }
    println!("{table}");
    if let Some(summary) = flag(args, "--summary") {
        std::fs::write(summary, &table)?;
    }
    Ok(passed(&rows))
}

// Keep the table intact for CI consumers. Only describe comparisons the gate actually made.
fn append_session_failures(out: &mut String, rows: &[Row], base: &Report, report: &Report) {
    for row in rows {
        let metric = row.metric;
        if row.verdict != Verdict::Regressed || metric.kind != Kind::Sessions {
            continue;
        }
        let name = metric.name;
        let (Some(main), Some(now)) = (base.samples.get(name), report.samples.get(name)) else {
            continue;
        };
        let (Some(worst), Some(best)) = (
            main.iter().copied().reduce(f64::max),
            now.iter().copied().reduce(f64::min),
        ) else {
            continue;
        };
        let unit = metric.unit;
        writeln!(
            out,
            "\n**{name} sessions ({unit})**\n\n- Main {main:?}\n- Candidate {now:?}\n\
             - Fastest candidate {best} {unit} exceeded slowest main {worst} {unit} by \
             {:.3} {unit}, above both the {:.0}% threshold ({:.3} {unit}) and the {} {unit} floor.",
            best - worst,
            MAX_REGRESSION * 100.,
            worst.abs() * MAX_REGRESSION,
            metric.noise,
        )
        .ok();
    }
}

#[cfg(test)]
mod idle_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_target_uses_its_own_run_and_configured_idle_interval() {
        let args = [
            "--revision".to_owned(),
            "a".repeat(40),
            "--run-id".to_owned(),
            "101".to_owned(),
            "--base-revision".to_owned(),
            "b".repeat(40),
            "--base-run-id".to_owned(),
            "102".to_owned(),
        ];
        let measure = |name: &'static str, cpu_ms| {
            let target = Target {
                name,
                app: PathBuf::new(),
                env: Vec::new(),
                work: PathBuf::new(),
                samples: Samples {
                    idle_cpu: Some((
                        Duration::from_millis(cpu_ms),
                        Duration::from_secs(30),
                        Duration::from_secs(31),
                    )),
                    focus: Some((true, true)),
                    ..Samples::default()
                },
            };
            target.report_with_idle(&args, true, false).unwrap()
        };
        let now = measure("pr", 100);
        let base = measure("main", 20);
        let candidate = now.idle.unwrap();
        let baseline = base.idle.unwrap();
        assert_eq!(candidate.role, Role::Candidate);
        assert_eq!(candidate.revision, args[1]);
        assert_eq!(candidate.run_id, 101);
        assert_eq!(candidate.process_cpu_seconds, 0.1);
        assert_eq!(candidate.elapsed_seconds, 31.);
        assert_eq!(baseline.role, Role::Baseline);
        assert_eq!(baseline.revision, args[5]);
        assert_eq!(baseline.run_id, 102);
        assert_eq!(baseline.process_cpu_seconds, 0.02);
        assert_eq!(baseline.sample_seconds, 30.);
        assert_eq!(now.metrics["idle_cpu_percent"], 0.1 / 30. * 100.);
        assert_eq!(base.metrics["idle_cpu_percent"], 0.02 / 30. * 100.);
    }
}
