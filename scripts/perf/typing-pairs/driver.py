from hashlib import sha1
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "find-isolation"))
from git_ready import edit

# Identical patch sites in supplying 6c9cc4c and tested d30df9e.
PINS = {"main.rs": "f2ca748512bde05f61a07ba4750dbf080730b31a",
        "editor_logs.rs": "f591caf7ebb441f32aeabc9cbbd58f1e105cee36",
        "session.rs": "32b83bbcd9258d940a699edd12c428218d707386"}


def mount(root):
    root = Path(root).resolve()
    src = root / "crates/storm-perf/src"
    if root.is_relative_to(HERE.parents[2]) or src.resolve() != src:
        raise ValueError("use a disposable driver outside this checkout")
    for name, pin in PINS.items():
        path = src / name
        if path.resolve() != path or path.stat().st_nlink != 1:
            raise ValueError("linked driver source")
        data = path.read_bytes()
        if sha1(f"blob {len(data)}\0".encode() + data).hexdigest() != pin:
            raise ValueError("missing, changed or ambiguous driver site")

    main = (src / "main.rs").read_text()
    main = edit(main, "mod editor_logs;", "mod editor_logs;\nmod driver {\n"
                + (HERE / "driver.rs").read_text() + "\n}\n"
                + (HERE / "preflight.rs").read_text())
    main = edit(main, "fn run(args: &[String]) -> io::Result<bool> {", """
fn run(args: &[String]) -> io::Result<bool> {
    paired_run(args, &mut System)
}

fn paired_run(args: &[String], meter: &mut impl Meter) -> io::Result<bool> {""")
    main = edit(main, "        &mut System,\n        search_fixture::prepare,",
                "        meter,\n        search_fixture::prepare,")
    main = edit(main, "\n    std::fs::create_dir_all(&work)?;", "\n    driver::private_work(&work)?;")
    main = edit(main, "if analysis_only && search_only {", """if analysis_only || search_only
        || targets.len() != 2 || !targets[0].env.is_empty() || out == base_out
        || number(args, "--runs", 0)? != 3 || number(args, "--launches", 0)? != 5
        || number(args, "--idle-secs", 0)? != 30 || flag(args, "--search-cache").is_none() {""")
    main = edit(main, "choose either --analysis-only or --search-only", "invalid typing pair")
    main = edit(main, "        measure_editor_session(targets, work, runs, launches, args)?;",
                """        driver::prepare(work, search.as_deref().ok_or_else(|| io::Error::other("no search"))?,
            number(args, "--invocation", 0)?, flag(args, "--mode").unwrap_or(""))?;
        measure_editor_session(targets, work, runs, launches, args)?;""")
    main = edit(main, "measure_idle_pair(targets, idle, meter)?;",
                "measure_idle_pair(targets, idle, meter)?;\n        driver::finish()?;")
    main = edit(main, 'std::fs::write(path, json + "\\n")?;', "driver::write_report(&work, path, &json)?;")
    # Keep the original measured wait and phase extraction inside the closure.
    main = edit(main, '''fn launch(&mut self) -> io::Result<(f64, Run)> {
        let mut run = self.start("startup", None)?;
        let phases = &mut self.samples.phases;''', '''fn launch(&mut self, warm: bool) -> io::Result<f64> {
        let phases = &mut self.samples.phases;
        let at = driver::child(self.name, &self.app, &self.env,
            if warm { "warmup" } else { "startup" }, None, None, &self.work.join("startup.log"), |run| {''')
    main = edit(main, "Ok((ms(first.at), run))", """Ok(ms(first.at))
        })?;
        if warm { driver::complete(&[], None, None)?; } else { driver::complete(&[at], None, None)?; }
        Ok(at)""")
    main = edit(main, "self.launch().map(drop)", "self.launch(true).map(drop)")
    main = edit(main, "let (at, _) = self.launch()?;", "let at = self.launch(false)?;")
    main = edit(main, '''let mut run = self.start("open", Some(file))?;
        let open = run.wait_for("first_highlight", SESSION_TIMEOUT)?;''',
                '''let open = driver::child(self.name, &self.app, &self.env, "open", Some(file),
            None, &self.work.join("open.log"), |run| run.wait_for("first_highlight", SESSION_TIMEOUT))?;
        driver::complete(&[ms(open.at)], None, None)?;''')

    # Capture the actual first picker even if the handshake fails. No Find mount.
    main = edit(main, '''let mut picker = self.start_log("search", Some(root), &format!("search-{round}"))?;''',
                '''let samples = driver::child(self.name, &self.app, &self.env, "search", Some(root),
            Some((round as usize + 1, 1)), &self.work.join(format!("search-{round}.log")), |picker| {''')
    for layer in ("search", "analysis"):
        start = main.index("            Err(error) if self.name", main.index(f"fn measure_{layer}("))
        end = main.index("            Err(error) => return Err(error),", start)
        main = edit(main, main[start:end], "")
    main = edit(main, '.probe_ms("search")?;', '.probe_ms("search")?;\n        Ok(samples)\n        })?;')
    start = main.index("        drop(picker);")
    end = main.index("        grep.expect_event", start)
    main = edit(main, main[start:end], """        let samples = driver::child(
            self.name, &self.app, &self.env, "find_in_files", Some(root), None,
            &self.work.join(format!("find-in-files-{round}.log")), |grep| {
""")
    main = edit(main, 'let mut run = self.start_log("analysis", Some(root), &format!("analysis-{round}"))?;',
                """let samples = driver::child(self.name, &self.app, &self.env, "analysis", Some(root),
            None, &self.work.join(format!("analysis-{round}.log")), |run| {""")
    for session in ("find_in_files", "analysis"):
        probe = f'.probe_ms("{session}")?;'
        main = edit(main, probe, probe + "\n        Ok(samples)\n        })?;")
    main = edit(main, "let mut run = IdleRun::start(&self.app, &self.env, &log)?;",
                """editor_logs::capture(&log, |stderr| {
        let mut run = IdleRun::start_with_stderr(&self.app, &self.env, stderr)?;""")
    main = edit(main, "self.samples.idle_cpu = Some((used, idle, elapsed));\n        Ok(())",
                "self.samples.idle_cpu = Some((used, idle, elapsed));\n        Ok(())\n        })")
    main = edit(main, 'eprintln!("storm-perf: {error}");', 'eprintln!("storm-perf: {:.4096}", error.to_string());')

    # Move the decoded event out only after the normal end check. Keep callers
    # outside the paired editor on the original Run::frames interface.
    session = (src / "session.rs").read_text()
    start_idle = "pub fn start(app: &Path, env: &[(String, String)], log: &Path) -> io::Result<Self> {"
    session = edit(session, start_idle, start_idle + """
        Self::start_with_stderr(app, env, File::create(log)?.into())
    }

    pub fn start_with_stderr(app: &Path, env: &[(String, String)], stderr: Stdio) -> io::Result<Self> {""")
    session = edit(session, ".stderr(File::create(log)?)", ".stderr(stderr)")
    session = edit(session, "let frames = self.expect_event(name, timeout)?.frames()?;", """
        self.observed_frames(name, timeout).map(|(samples, missed, _)| (samples, missed))
    }

    pub fn observed_frames(&mut self, name: &str, timeout: Duration)
        -> io::Result<(Vec<f64>, f64, Value)> {
        let event = self.expect_event(name, timeout)?;
        let (samples, missed) = event.frames()?;""")
    session = edit(session, "        Ok(frames)\n    }", "        Ok((samples, missed, event.json))\n    }")
    logs = (src / "editor_logs.rs").read_text()
    logs = edit(logs, "fn capture<T>(", "pub(super) fn capture<T>(")
    logs = edit(logs, "bytes.extend_from_slice(MARKER);", """bytes.extend_from_slice(MARKER);
                log.write_all(&bytes)?;
                return Err(io::Error::other("driver stderr overflow"));""")
    start = logs.index("            let result = capture(")
    end = logs.index("            let mut entry", start)
    logs = edit(logs, logs[start:end], '''            let result = super::driver::child(
                target.name, &target.app, &target.env, session, Some(source),
                Some((round as usize, position)), &path, |run| {
                    run.expect_event("first_highlight", SESSION_TIMEOUT)?;
                    run.observed_frames(event, SESSION_TIMEOUT)
                });
''')
    logs = edit(logs, "let (frames, missed) = match", "let (frames, missed, raw) = match")
    logs = edit(logs, '''sessions.push(frames);
            at(&self.path, writeln!(self.file, "{entry}"))?;''', '''sessions.push(frames);
            at(&self.path, writeln!(self.file, "{entry}"))?;
            super::driver::complete(sessions.last().unwrap(), Some(missed as u64), Some(raw))?;''')
    for name, body in [("main.rs", main), ("session.rs", session), ("editor_logs.rs", logs)]:
        (src / name).write_text(body)


if __name__ == "__main__":
    mount(sys.argv[1])
