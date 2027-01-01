"""Mount in T146 A only. T169 supplies a private absolute --work and --search-cache,
--app and --base at the same path, --runs 3 --launches 5, --search-only only
for S, --invocation 1..32, --mode on/off and --tickets n,n,n,n,n,n in actual
Find order. Retain work/children.jsonl on every exit and use the original
--out and --base-out. Preflight test name: editor_driver_preflight.
"""
from hashlib import sha1
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "find-isolation"))
from git_ready import edit

# Exact blobs at 38b26d56fd842136b8aa2aaf056afe8d60d340e5.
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
                + (HERE / "driver_mount.rs").read_text() + "\n"
                + (HERE / "driver_preflight.rs").read_text())
    main = edit(main, "if analysis_only && search_only {", """if analysis_only || targets.len() != 2
        || targets[0].app != targets[1].app || !targets[0].env.is_empty()
        || !work.is_absolute() || work.canonicalize()? != work || out == base_out {""")
    main = edit(main, "choose either --analysis-only or --search-only", "invalid paired driver arguments")
    first = main.index("    let runs = number(args, \"--runs\"")
    last = main.index("\n}", first)
    main = edit(main, main[first:last], '''    let runs = number(args, "--runs", 3)?;
    let launches = number(args, "--launches", 5)?;
    if (runs, launches) != (3, 5) { return Err(io::Error::other("wrong rounds")); }
    let editor = editor_interval(args)?.is_some();
    let cache = flag(args, "--search-cache").ok_or_else(|| io::Error::other("missing fixture"))?;
    let fixture = prepare_search(Path::new(cache))?;
    driver::prepare(work, &fixture, editor, number(args, "--invocation", 0)?,
        flag(args, "--mode").unwrap_or(""), flag(args, "--tickets").unwrap_or(""))?;
    if editor {
        measure_editor_session(targets, work, runs, launches, args)?;
    }
    measure_project(targets, &fixture, runs, Target::measure_search)?;
    driver::finish()''')

    # Keep the original measured wait and phase extraction inside the closure.
    main = edit(main, '''fn launch(&mut self) -> io::Result<(f64, Run)> {
        let mut run = self.start("startup", None)?;
        let phases = &mut self.samples.phases;''', '''fn launch(&mut self, warm: bool) -> io::Result<f64> {
        let phases = &mut self.samples.phases;
        let at = observed_child(self.name, &self.app, &self.env,
            if warm { "warmup" } else { "startup" }, None, None, &self.work.join("startup.log"), |run| {''')
    main = edit(main, "Ok((ms(first.at), run))", """Ok(ms(first.at))
        })?;
        if warm { driver::complete(&[], None)?; } else { driver::complete(&[at], None)?; }
        Ok(at)""")
    main = edit(main, "self.launch().map(drop)", "self.launch(true).map(drop)")
    main = edit(main, "let (at, _) = self.launch()?;", "let at = self.launch(false)?;")
    main = edit(main, '''let mut run = self.start("open", Some(file))?;
        let open = run.wait_for("first_highlight", SESSION_TIMEOUT)?;''',
                '''let open = observed_child(self.name, &self.app, &self.env, "open", Some(file),
            None, &self.work.join("open.log"), |run| run.wait_for("first_highlight", SESSION_TIMEOUT))?;
        driver::complete(&[ms(open.at)], None)?;''')

    main = edit(main, '''let mut picker = self.start_log("search", Some(root), &format!("search-{round}"))?;''',
                '''let place = Some((round as usize + 1,
            if (self.name == "main") ^ (round == 1) { 2 } else { 1 }));
        let samples = observed_child(self.name, &self.app, &self.env, "search", Some(root),
            place, &self.work.join(format!("search-{round}.log")), |picker| {''')
    main = edit(main, '''eprintln!("storm-perf: main does not implement M1 search sessions");
                return Ok(false);''', "return Err(error);")
    main = edit(main, '''.probe_ms("search")?;''', '''.probe_ms("search")?;
        Ok(samples)
        })?;
        driver::complete(&samples, None)?;''')
    main = edit(main, '''drop(picker);
        let mut grep = self.start_log(
            "find_in_files",
            Some(root),
            &format!("find-in-files-{round}"),
        )?;''', '''let samples = observed_child(self.name, &self.app, &self.env, "find_in_files",
            Some(root), place, &self.work.join(format!("find-in-files-{round}.log")), |grep| {''')
    main = edit(main, '''.probe_ms("find_in_files")?;''', '''.probe_ms("find_in_files")?;
        Ok(samples)
        })?;
        driver::complete(&samples, None)?;''')

    logs = (src / "editor_logs.rs").read_text()
    logs = edit(logs, "fn capture<T>(", "pub(super) fn capture<T>(")
    logs = edit(logs, "bytes.extend_from_slice(MARKER);", """bytes.extend_from_slice(MARKER);
                log.write_all(&bytes)?;
                return Err(io::Error::other("driver stderr overflow"));""")
    start = logs.index("            let result = capture(")
    end = logs.index("            let mut entry", start)
    logs = edit(logs, logs[start:end], '''            let result = super::observed_child(
                target.name, &target.app, &target.env, session, Some(source),
                Some((round as usize, position)), &path, |run| {
                    run.expect_event("first_highlight", SESSION_TIMEOUT)?;
                    run.frames(event, SESSION_TIMEOUT)
                });
''')
    logs = edit(logs, '''sessions.push(frames);
            at(&self.path, writeln!(self.file, "{entry}"))?;''', '''sessions.push(frames);
            at(&self.path, writeln!(self.file, "{entry}"))?;
            super::driver::complete(sessions.last().unwrap(), Some(missed as u64))?;''')
    (src / "main.rs").write_text(main)
    (src / "editor_logs.rs").write_text(logs)
