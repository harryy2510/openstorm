//! `storm-perf run` measures the app, and optionally main's app side by side with it on the same
//! machine, and writes reports; `storm-perf compare` checks a report against the SPEC budgets and
//! against main. See `.claude/skills/perf/SKILL.md`, D14 and D15.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use storm_perf::session::{self, Run};
use storm_perf::{
    Budgets, FRAME_MS_120HZ, Report, compare, markdown, median, passed, percentile, process,
};

const USAGE: &str = "usage:
  storm-perf run --app <openstorm binary> [--out perf-report.json]
                 [--base <main's openstorm binary> --base-out perf-main.json]
                 [--app-env KEY=VALUE] [--work <dir>] [--runs 3] [--launches 3] [--idle-secs 60]
  storm-perf compare --report <file> [--baseline <file>] [--budgets gate|show] [--summary <file>]";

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
    idle_cpu: Option<f64>,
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
        let log = self.work.join(format!("{session}.log"));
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

    fn measure_idle(&mut self, idle: Duration) -> io::Result<()> {
        let mut run = self.start("startup", None)?;
        run.wait_for("first_frame", SESSION_TIMEOUT)?;
        thread::sleep(SETTLE);
        let pid = run.pid();
        self.samples.rss_mb = Some(process::rss_bytes(pid)? as f64 / (1024. * 1024.));
        let before = process::cpu_time(pid)?;
        thread::sleep(idle);
        let used = process::cpu_time(pid)?.saturating_sub(before);
        self.samples.idle_cpu = Some(used.as_secs_f64() / idle.as_secs_f64().max(1.) * 100.);
        Ok(())
    }

    fn measure_editor(&mut self, small: &Path, large: &Path) -> io::Result<()> {
        let mut run = self.start("type", Some(small))?;
        let typed = run.wait_for("keystrokes", SESSION_TIMEOUT)?;
        drop(run);
        let samples = typed.samples_ms();
        self.samples.keystrokes.extend(&samples);
        self.samples.keystroke_sessions.push(samples);
        self.samples.keystrokes_missed.push(typed.missed());

        let mut run = self.start("scroll", Some(large))?;
        let scrolled = run.wait_for("scroll", SESSION_TIMEOUT)?;
        drop(run);
        let samples = scrolled.samples_ms();
        let over = samples.iter().filter(|&&ms| ms > FRAME_MS_120HZ).count();
        self.samples
            .scroll_over
            .push(over as f64 + scrolled.missed());
        self.samples.scroll.extend(&samples);
        self.samples.scroll_sessions.push(samples);
        Ok(())
    }

    fn report(&self, paired: bool) -> Report {
        let s = &self.samples;
        let mut report = Report::new();
        eprintln!("storm-perf: {}", self.name);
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
        if let Some(idle) = s.idle_cpu {
            record(&mut report, "idle_cpu_percent", idle);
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

fn run(args: &[String]) -> io::Result<bool> {
    let app = flag(args, "--app").ok_or_else(|| io::Error::other(USAGE))?;
    let out = PathBuf::from(flag(args, "--out").unwrap_or("perf-report.json"));
    let base_out = PathBuf::from(flag(args, "--base-out").unwrap_or("perf-main.json"));
    let work = PathBuf::from(flag(args, "--work").unwrap_or("target/perf"));
    let runs = number(args, "--runs", 3)?.max(1);
    let launches = number(args, "--launches", 3)?.max(1);
    let idle = Duration::from_secs(number(args, "--idle-secs", 60)?);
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
    let small = session::write_source(&work, 5_000)?;
    let large = session::write_source(&work, 10_000)?;

    for target in &mut targets {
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
            if paired && (round * launches + launch) % 2 == 0 {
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
    for target in &mut targets {
        target.measure_idle(idle)?;
    }

    for target in &targets {
        let path = if target.name == "pr" { &out } else { &base_out };
        let json =
            serde_json::to_string_pretty(&target.report(paired)).map_err(io::Error::other)?;
        std::fs::write(path, json + "\n")?;
        eprintln!("storm-perf: wrote {}", path.display());
    }
    Ok(true)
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
    let budgets = match flag(args, "--budgets").unwrap_or("gate") {
        "gate" => Budgets::Gate,
        "show" => Budgets::Show,
        _ => return Err(io::Error::other("--budgets is gate or show")),
    };
    let rows = compare(baseline.as_ref(), &report, budgets);
    let table = markdown(
        &rows,
        baseline.as_ref().map(|b| b.host.as_str()),
        &report.host,
        budgets,
    );
    println!("{table}");
    if let Some(summary) = flag(args, "--summary") {
        std::fs::write(summary, &table)?;
    }
    Ok(passed(&rows))
}
