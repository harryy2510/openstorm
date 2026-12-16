use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::process::Command;

use super::*;

const FRAME: &str = r#"echo 'openstorm-perf {"event":"first_frame","idle_focus":true}'"#;
const BEGIN: &str = r#"echo 'openstorm-perf {"event":"idle_begin","active_at_start":true}'"#;
const END: &str = r#"echo 'openstorm-perf {"event":"idle_finish","active_throughout":true}'"#;
const LEGACY: &str = r#"echo 'openstorm-perf {"event":"first_frame"}'
if read -r cmd; then log "unexpected-$cmd"; fi"#;
const HOSTED: Duration = Duration::from_secs(30);

struct Script {
    dir: PathBuf,
    reads: usize,
}

impl Script {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("idle-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self { dir, reads: 0 }
    }

    fn trace(&self) -> String {
        fs::read_to_string(self.dir.join("trace")).unwrap()
    }

    fn log(&self, event: &str) {
        let mut file = OpenOptions::new()
            .append(true)
            .open(self.dir.join("trace"))
            .unwrap();
        writeln!(file, "{event}").unwrap();
    }

    fn target(&self, name: &'static str, body: &str) -> Target {
        let path = self.dir.join(format!("{name}.sh"));
        let search = ["1"; 100].join(",");
        let script = format!(
            r#"log() {{ echo "$1" >> trace; }}
if [ "${{OPENSTORM_PERF_IDLE_FOCUS-unset}}" = unset ]; then
    log "{name}-$OPENSTORM_PERF"
    case "$OPENSTORM_PERF" in
        startup) echo 'openstorm-perf {{"event":"first_frame"}}';;
        open) echo 'openstorm-perf {{"event":"first_highlight"}}';;
        search|find_in_files)
            echo 'openstorm-perf {{"event":"search_supported"}}'
            samples=1
            if [ "$OPENSTORM_PERF" = search ]; then samples={search}; fi
            echo 'openstorm-perf {{"event":"search_results","samples_us":['"$samples"']}}';;
        analysis)
            echo 'openstorm-perf {{"event":"analysis_supported"}}'
            echo 'openstorm-perf {{"event":"analysis_results","samples_us":[1,2]}}';;
        type|scroll)
            event=scroll
            if [ "$OPENSTORM_PERF" = type ]; then event=keystrokes; fi
            echo 'openstorm-perf {{"event":"first_highlight"}}'
            echo 'openstorm-perf {{"event":"'"$event"'","samples_us":[1],"missed":999}}'
            echo 'openstorm-perf {{"event":"end"}}';;
        *) exit 9;;
    esac
    exit 0
fi
[ "$OPENSTORM_PERF" = startup ] && [ "$OPENSTORM_PERF_IDLE_FOCUS" = 1 ] || exit 8
echo $$ > pid
log {name}-frame
echo 'openstorm-perf {{"event":"phase","phase":"window"}}'
{body}
"#
        );
        fs::write(path, script).unwrap();
        // A parallel fork can inherit the writer. Only exec checked-in launchers,
        // with distinct inodes so a legacy main remains distinguishable from a self-pair.
        let launcher = format!("src/idle_tests/{name}.sh");
        let dir = self.dir.to_str().unwrap();
        let env = vec![
            ("OPENSTORM_PERF_IDLE_FOCUS".into(), "1".into()),
            ("OPENSTORM_IDLE_DIR".into(), dir.into()),
        ];
        Target::new(name, &launcher, env, &self.dir).unwrap()
    }
}

impl Drop for Script {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.dir).ok();
    }
}

impl Meter for Script {
    fn sleep(&mut self, duration: Duration) {
        self.log(&format!("sleep-{}", duration.as_secs()));
    }

    fn rss(&mut self, _: u32) -> io::Result<u64> {
        self.log("rss");
        Ok(42 * 1024 * 1024)
    }

    fn cpu(&mut self, _: u32) -> io::Result<Duration> {
        self.log("cpu");
        let ms = [1000, 1100, 2000, 2020][self.reads % 4];
        self.reads += 1;
        Ok(Duration::from_millis(ms))
    }

    fn elapsed(&mut self, _: Instant) -> Duration {
        self.log("elapsed");
        Duration::from_secs(61)
    }
}

fn handshake(start: bool, active: bool) -> String {
    let begin = BEGIN.replace("true", &start.to_string());
    let end = END.replace("true", &active.to_string());
    format!(
        r#"{FRAME}
read -r cmd
log "$cmd"
[ "$cmd" = begin ]
{begin}
read -r cmd
log "$cmd"
[ "$cmd" = finish ]
{end}"#
    )
}

#[test]
fn idle_protocol() {
    let mut script = Script::new("order");
    let mut targets = [script.target("pr", &handshake(true, false))];
    measure_idle_pair(&mut targets, HOSTED, &mut script).unwrap();
    assert_eq!(
        script.trace(),
        "pr-frame\nsleep-2\nbegin\nrss\ncpu\nsleep-30\ncpu\nelapsed\nfinish\n"
    );
    let samples = &targets[0].samples;
    assert_eq!(samples.focus, Some((true, false)));
    assert_eq!(samples.rss_mb, Some(42.));
    let (used, interval, elapsed) = samples.idle_cpu.unwrap();
    assert_eq!(used, Duration::from_millis(100));
    assert_eq!(interval, HOSTED);
    assert_eq!(elapsed, Duration::from_secs(61));
}

#[test]
fn idle_protocol_errors() {
    let mut script = Script::new("errors");
    let begin = format!("{FRAME}\nread -r cmd\n{BEGIN}");
    let finish = format!("{begin}\nread -r cmd");
    let bad = r#"echo 'openstorm-perf {"event":"idle_begin","active_at_start":1}'"#;
    let duplicate = BEGIN.replace("true", r#"true,"active_at_start":false"#);
    let stall = "read -r cmd";
    let plain = r#"openstorm-perf {"event":"first_frame"}"#;
    let end = END.trim_start_matches("echo ");
    let mut reject = |body: &str| {
        let mut target = script.target("main", body);
        let timeout = Duration::from_millis(250);
        let error = target
            .measure_idle(HOSTED, true, &mut script, timeout)
            .expect_err(body);
        let pid = fs::read_to_string(script.dir.join("pid")).unwrap();
        let probe = Command::new("kill").args(["-0", pid.trim()]).output();
        assert!(
            !probe.unwrap().status.success(),
            "{body}: child left behind"
        );
        error
    };
    for body in [
        format!("printf '%s\\n' '{plain}' '{plain}'"),
        FRAME.replace("true", "false"),
        format!("{BEGIN}\n{FRAME}"),
        format!("{FRAME}\n{FRAME}"),
        format!("{FRAME}\nread -r cmd\n{END}"),
        format!("{FRAME}\nread -r cmd\n{bad}"),
        format!("{FRAME}\nread -r cmd\n{duplicate}"),
        format!("{FRAME}\nread -r cmd\necho 'openstorm-perf {{'"),
        format!("{begin}\n{BEGIN}\nread -r cmd\n{END}"),
        format!("{finish}\nprintf '%s\\n' {end} {end}"),
        format!("{finish}\n{}", END.replace("true", "null")),
        handshake(false, true),
        format!("{FRAME}\nread -r cmd\nexec 1>&-\n{stall}"),
        format!("{finish}\nexec 1>&-\n{stall}"),
    ] {
        reject(&body);
    }

    // One write, then wait for finish without sending another reply. Without
    // the quiet check the queued finish would certify the entire sample.
    let ack = BEGIN.trim_start_matches("echo ");
    let replies = format!("{}\n{}", ack.trim_matches('\''), end.trim_matches('\''));
    let early = format!("{FRAME}\nread -r cmd\nprintf '%s\\n' '{replies}'\nread -r cmd");
    assert_eq!(reject(&early).to_string(), "unsolicited idle output");

    for body in [
        format!("{FRAME}\nread -r cmd\n{stall}"),
        format!("{finish}\n{stall}"),
        // Keep the recorded PID and ignore EOF on stdin.
        format!("{FRAME}\nread -r cmd\nexec sleep 30"),
    ] {
        let started = Instant::now();
        assert_eq!(reject(&body).kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(5), "{body}");
    }
}

#[test]
fn idle_pairing() {
    let mut script = Script::new("pair");
    let args = [
        "--revision".into(),
        "a".repeat(40),
        "--run-id".into(),
        "11".into(),
        "--base-revision".into(),
        "b".repeat(40),
        "--base-run-id".into(),
        "22".into(),
    ];
    for legacy in [false, true] {
        let candidate = script.target("pr", &handshake(false, false));
        let peer = handshake(true, true);
        let baseline = script.target("main", if legacy { LEGACY } else { &peer });
        let mut pair = [candidate, baseline];
        measure_idle_pair(&mut pair, HOSTED, &mut script).unwrap();
        let now = pair[0].report_with_idle(&args, true, false).unwrap();
        let base = pair[1].report_with_idle(&args, true, false).unwrap();
        let mut same_source = args.clone();
        same_source[5].clone_from(&args[1]);
        same_source[7].clone_from(&args[3]);
        let self_pair = pair[1].report_with_idle(&same_source, true, false);
        assert_eq!(self_pair.is_err(), legacy);
        let rows = compare(Some(&base), &now, Budgets::Show);
        let idle = rows.iter().find(|r| r.metric.name == "idle_cpu_percent");
        assert_eq!(idle.unwrap().verdict, Verdict::Regressed);
        let raw = now.idle.unwrap();
        assert_eq!(raw.revision, args[1]);
        assert_eq!(raw.run_id, 11);
        assert_eq!(raw.active_at_start, Some(false));
        assert_eq!(raw.active_throughout, Some(false));
        assert_eq!(raw.process_cpu_seconds, 0.1);
        let main = base.idle.unwrap();
        assert_eq!(main.revision, args[5]);
        assert_eq!(main.run_id, 22);
        assert_eq!(main.process_cpu_seconds, 0.02);
        let json = serde_json::to_string(&main).unwrap();
        assert_eq!(json.contains("active_at_start"), !legacy);
        assert_eq!(json.contains("active_throughout"), !legacy);
        assert_eq!(main.active_at_start, (!legacy).then_some(true));
        assert_eq!(main.active_throughout, (!legacy).then_some(true));
    }
    assert!(!script.trace().contains("unexpected"));
    let old = script.target("pr", LEGACY);
    assert!(measure_idle_pair(&mut [old], HOSTED, &mut script).is_err());
    let app = script.target("pr", &handshake(true, true));
    let mut main = script.target("main", LEGACY);
    main.app.clone_from(&app.app);
    let mut pair = [app, main];
    measure_idle_pair(&mut pair, Duration::from_secs(5), &mut script).unwrap();
    for target in &pair {
        assert_eq!(target.samples.focus, Some((true, true)));
        let report = target.report_with_idle(&[], true, false).unwrap();
        assert!(report.idle.is_none());
        assert!(report.metrics.contains_key("idle_cpu_percent"));
    }
    assert!(script.trace().contains("sleep-5"));
    let body = format!(
        "if [ -n \"${{CANDIDATE-}}\" ]; then\n{}\nelse\n{LEGACY}\nfi",
        handshake(true, true)
    );
    let mut app = script.target("pr", &body);
    app.env.push(("CANDIDATE".into(), "yes".into()));
    let mut main = script.target("main", LEGACY);
    main.app.clone_from(&app.app);
    let mut pair = [app, main];
    assert!(measure_idle_pair(&mut pair, HOSTED, &mut script).is_err());
    // Keep the hard link on the launcher's filesystem even if TMPDIR is elsewhere.
    let alias = format!("idle-alias-{}.sh", std::process::id());
    fs::hard_link(&pair[0].app, &alias).unwrap();
    pair[1].app = std::env::current_dir().unwrap().join(alias);
    let result = measure_idle_pair(&mut pair, HOSTED, &mut script);
    fs::remove_file(&pair[1].app).unwrap();
    assert!(result.is_err());
}

#[test]
fn idle_launches_with_fixture_writers_open() {
    let mut script = Script::new("writers");
    let mut pair = [
        script.target("pr", &handshake(true, true)),
        script.target("main", LEGACY),
    ];
    // Hold the same write access a concurrent fork could retain through spawn.
    let writer = |name| OpenOptions::new().write(true).open(script.dir.join(name));
    let writers = [writer("pr.sh").unwrap(), writer("main.sh").unwrap()];
    for target in &mut pair {
        target.measure_start().unwrap();
    }
    measure_idle_pair(&mut pair, HOSTED, &mut script).unwrap();
    drop(writers);
    assert!(script.trace().starts_with("pr-startup\nmain-startup\n"));
    assert_eq!(pair[0].samples.focus, Some((true, true)));
    assert_eq!(pair[1].samples.focus, None);
}

#[test]
fn idle_gate_parity() {
    let mut script = Script::new("gate");
    let mut pair = [
        script.target("pr", &handshake(true, true)),
        script.target("main", &handshake(false, false)),
    ];
    let work = script.dir.clone();
    let args = ["--runs", "1", "--launches", "1", "--idle-secs", "30"].map(String::from);
    let fixture = |path: &Path| Ok(path.to_owned());
    measure_sessions(&mut pair, &work, &args, &mut script, fixture, fixture).unwrap();
    let trace = script.trace();
    assert!(trace.starts_with(concat!(
        "pr-startup\nmain-startup\npr-startup\nmain-startup\nmain-open\npr-open\n",
        "pr-type\npr-scroll\nmain-type\nmain-scroll\n",
        "pr-search\npr-find_in_files\nmain-search\nmain-find_in_files\n",
        "pr-analysis\nmain-analysis\npr-frame\n"
    )));
    assert!(trace.contains("elapsed\nfinish\nmain-frame\n"));
    assert_eq!(trace.matches("sleep-30").count(), 2);
    let report = pair[0].report(true, false);
    assert_eq!(report.metrics["idle_cpu_percent"], 0.1 / 30. * 100.);
    let reference = editor_interval(&[]).unwrap().unwrap();
    assert_eq!(reference.as_secs(), 60);
    for (mode, expected) in [
        ("--search-only", "pr-search\npr-find_in_files\n"),
        ("--analysis-only", "pr-analysis\n"),
    ] {
        let mut probe = Script::new(mode);
        let mut target = [probe.target("pr", LEGACY)];
        let args = [mode, "--runs", "1"].map(String::from);
        measure_sessions(&mut target, &work, &args, &mut probe, fixture, fixture).unwrap();
        assert_eq!(probe.trace(), expected);
    }
    let mut single = [script.target("pr", &handshake(true, true))];
    measure_idle_pair(&mut single, reference, &mut script).unwrap();
    let args = [
        "--revision".into(),
        "c".repeat(40),
        "--run-id".into(),
        "9".into(),
    ];
    let report = single[0].report_with_idle(&args, false, false).unwrap();
    assert_eq!(report.metrics["idle_cpu_percent"], 0.1 / 60. * 100.);
    let sample = report.idle.unwrap();
    assert_eq!(sample.active_at_start, Some(true));
    assert_eq!(sample.active_throughout, Some(true));
    assert_eq!(sample.sample_seconds, 60.);
    let workflow = include_str!("../../../.github/workflows/ci.yml");
    assert!(workflow.contains("--idle-secs 30 --out perf-report.json"));
    assert!(workflow.contains("--require-idle --budgets show"));
    let slowdown = workflow
        .lines()
        .find(|line| line.contains("OPENSTORM_PERF_DELAY_US=3000"))
        .unwrap();
    assert!(slowdown.contains("--idle-secs 5"));
    assert!(!slowdown.contains("revision"));
    assert!(workflow.contains(concat!(
        "uses: actions/upload-artifact@v4\n        if: always()\n",
        "        with:\n          name: perf-report\n          path: |\n            perf-*.json"
    )));
}

// One fresh process per slot. Keep observations even if finish or teardown fails.
#[test]
#[ignore = "hosted Mac idle-journal workflow supplies the app and unique output directory"]
fn idle_journal_pair() {
    let dir = PathBuf::from(std::env::var_os("JOURNAL_SLOT").unwrap());
    let app = PathBuf::from(std::env::var_os("JOURNAL_APP").unwrap());
    let tag = std::env::var("JOURNAL_TAG").unwrap();
    fs::create_dir(&dir).unwrap();
    journal_sample(&app, &[], &dir, &tag, &mut System).unwrap();
}

fn journal_sample(
    app: &Path,
    env: &[(String, String)],
    dir: &Path,
    tag: &str,
    meter: &mut impl Meter,
) -> io::Result<()> {
    use serde_json::json;

    let mut row = json!({
        "sample_seconds": HOSTED.as_secs(),
        "elapsed_seconds": null, "process_cpu_seconds": null,
        "active_at_start": null, "active_throughout": null
    });
    let mut measure = || -> io::Result<()> {
        let timeout = Duration::from_secs(5);
        let mut run = IdleRun::start(app, env, &dir.join("idle.log"))?;
        run.first_frame(false, SESSION_TIMEOUT)?;
        meter.sleep(SETTLE);
        let active = run.begin(timeout)?;
        row["active_at_start"] = json!(active);
        let pid = run.pid();
        meter.rss(pid)?;
        let before = meter.cpu(pid)?;
        let clock = Instant::now();
        meter.sleep(HOSTED);
        let after = meter.cpu(pid);
        let elapsed = meter.elapsed(clock);
        row["elapsed_seconds"] = json!(elapsed.as_secs_f64());
        row["process_cpu_seconds"] = json!(after?.saturating_sub(before).as_secs_f64());
        row["active_throughout"] = json!(run.finish(active, timeout)?);
        Ok(())
    };
    let result = measure();
    let mut log = OpenOptions::new()
        .append(true)
        .create(true)
        .open(dir.join("idle.log"))
        .unwrap();
    writeln!(log, "\nlaunch {tag}").unwrap();
    row["error"] = json!(result.as_ref().err().map(ToString::to_string));
    fs::write(dir.join("sample.json"), row.to_string()).unwrap();
    result
}

#[test]
fn idle_journal_sequence() {
    for fail in [false, true] {
        let mut script = Script::new("journal");
        let mut body = handshake(true, true);
        if fail {
            body = body.replace(END, "exit 1");
        }
        let app = script.target("pr", &body);
        let work = app.work;
        let result = journal_sample(&app.app, &app.env, &work, "tag", &mut script);
        assert_eq!(result.is_err(), fail);
        assert_eq!(
            script.trace(),
            "pr-frame\nsleep-2\nbegin\nrss\ncpu\nsleep-30\ncpu\nelapsed\nfinish\n"
        );
        let data = fs::read(work.join("sample.json")).unwrap();
        let row: serde_json::Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(row["sample_seconds"], 30);
        assert_eq!(row["elapsed_seconds"], 61.0);
        assert_eq!(row["process_cpu_seconds"], 0.1);
        assert_eq!(row["active_at_start"].as_bool(), Some(true));
        assert_eq!(row["error"].is_string(), fail);
        if fail {
            assert!(row["active_throughout"].is_null());
        } else {
            assert_eq!(row["active_throughout"].as_bool(), Some(true));
        }
        let log = fs::read_to_string(work.join("idle.log")).unwrap();
        assert!(log.ends_with("\nlaunch tag\n"));
    }
}
