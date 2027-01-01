"""Mount on a disposable db9208c driver. Keep T170's schedule and reports."""
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "typing-pairs"))
import driver
from git_ready import edit


def body(name):
    return (HERE / f"reader{name}.rs").read_text()


def section(text, start, end, replacement):
    left = text.index(start)
    return edit(text, text[left:text.index(end, left)], replacement)


def mount(root):
    driver.mount(root)  # checks all three source blobs and excludes linked targets
    src = Path(root) / "crates/storm-perf/src"
    main = (src / "main.rs").read_text()
    main = edit(main, (driver.HERE / "preflight.rs").read_text(), body("_preflight"))
    main = edit(main, 'const TRACE: &str = "OPENSTORM_TYPE_TRACE";', body(""))
    main = edit(main, '[TRACE, "OPENSTORM_PERF_DELAY_US"', '''[TRACE, TICKET,
            "OPENSTORM_TYPE_TRACE", "OPENSTORM_PERF_DELAY_US"''')
    main = main.replace("typing pair", "startup pair").replace("typing:", "startup:")
    main = edit(main, '"typing.jsonl"', '"startup.jsonl"')
    main = edit(main, "traces: Vec<PathBuf>", "traces: Vec<Record>")
    main = section(main, '        if session == "type" {', '        // No journal work', '''
        let ticket = j.invocation * 100 + sequence as u64;
        let observe = session == "startup" && j.mode == "on";
        if observe {
            verify_dir(j)?;
            settings.push((TRACE.to_owned(), dest.display().to_string()));
            settings.push((TICKET.to_owned(), ticket.to_string()));
        }
        let mut observed = None;
''')
    main = edit(main, '''            let result = measure(&mut run);
            pid = Some(run.pid());
            result''', '''            let result = measure(&mut run);
            pid = Some(run.pid());
            if result.is_ok() && observe {
                observed = Some(collect(&run, &dest, ticket)?);
            }
            run.reap()?;
            result''')
    main = edit(main, "        let mut launch = identity.clone();", '''
        if let Some((mut row, record)) = observed {
            for (key, value) in identity.as_object().unwrap() {
                row[key] = value.clone();
            }
            row["pair"] = json!(1 + j.traces.len()/2);
            j.traces.push(record);
            verify_dir(j)?;
            j.startup.append(&row)?;
        }
        let mut launch = identity.clone();''')
    main = section(main, '                if kind == "type" {', '            }\n            _ => return Err',
                   '                drop(raw);\n')
    main = edit(main, "let (mut event, dest)", "let (mut event, _dest)")
    main = section(main, '&& j.traces.len() == if', '        j.events.verify()', '''&& j.traces.len() == if j.mode == "on" { 30 } else { 0 })?;
        verify_dir(j)?;
''')
    main = edit(main, "j.typing.verify()", "j.startup.verify()")
    session = (src / "session.rs").read_text()
    session = edit(session, "lines: Receiver<String>,", """lines: Receiver<(String, Option<Duration>)>,
    pub startup: Option<Startup>,""")
    session = edit(session, "        let (send, lines) = mpsc::channel();", '''
        let observe = session == "startup" && env.iter().any(|(k, _)| k == "OPENSTORM_STARTUP_RECORD");
        let (send, lines) = mpsc::channel();
        #[cfg(test)]
        let tap = reader_tests::TAP.with(|tap| tap.take());
        #[cfg(test)]
        let split = reader_tests::SPLIT.with(|split| split.take());''')
    session = edit(session, """            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };""", r"""            #[cfg(test)]
            let stdout = reader_tests::chunks(stdout, split);
            let mut input = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                let Ok(length) = input.read_line(&mut line) else { break };
                if length == 0 { break; }
                if line.ends_with('\n') {
                    line.pop();
                    if line.ends_with('\r') { line.pop(); }
                } else if observe { break; }""")
    session = edit(session, "if send.send(line).is_err() {", """let stamp = observe.then(|| started.elapsed());
                if send.send((line, stamp)).is_err() {""")
    session = edit(session, "            }\n        });\n        Ok(Self {\n            child,",
                   """                #[cfg(test)]
                if let Some(tx) = &tap { let _ = tx.send(stamp); }
            }
        });
        Ok(Self {
            startup: observe.then(Startup::default),
            child,""")
    session = edit(session, "let line = match self.lines.recv_timeout(left)", """
            if left.is_zero() { return Err(io::Error::from(io::ErrorKind::TimedOut)); }
            let (line, reader) = match self.lines.recv_timeout(left)""")
    session = edit(session, "            let event = Event { at, json };", """            let event = Event { at, json };
            if let Some(reader) = reader {
                self.startup.as_mut().unwrap().note(&event, reader)?;
            }""")
    stop = session[session.index("    fn stop("):session.index("\n}\n\nimpl Drop for IdleRun")]
    session = edit(session, "impl Run {", "impl Run {\n" + stop.replace("fn stop(", "pub fn reap(").replace("idle child", "child"))
    session = edit(session, "self.child.kill().ok();\n        self.child.wait().ok();",
                   "let _ = self.reap();")
    session += body("_session") + body("_queue")
    (src / "session.rs").write_text(session)
    (src / "main.rs").write_text(main)


if __name__ == "__main__":
    mount(sys.argv[1])
