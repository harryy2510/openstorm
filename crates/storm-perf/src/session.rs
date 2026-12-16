//! Runs the app's perf sessions as child processes and reads what they print.

use std::fs::File;
use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use serde::de::{Deserializer as _, Error as _, MapAccess, Visitor};
use serde_json::Value;

/// Must match `storm_app::perf::ENV` and `storm_app::perf::MARK`.
pub const ENV: &str = "OPENSTORM_PERF";
const FOCUS: &str = "OPENSTORM_PERF_IDLE_FOCUS";
pub const MARK: &str = "openstorm-perf ";

/// Keep the idle stream synchronous. A background reader could still have a
/// premature reply in flight when the harness writes the next command.
pub struct IdleRun {
    child: Child,
    output: BufReader<UnixStream>,
}

impl IdleRun {
    pub fn start(app: &Path, env: &[(String, String)], log: &Path) -> io::Result<Self> {
        // Harness only. The app still writes ordinary stdout. The unnamed
        // pair lets the harness inspect pending bytes without a reader thread.
        let (reader, writer) = UnixStream::pair()?;
        reader.set_nonblocking(true)?;
        let child = Command::new(app)
            .envs(env.iter().map(|(key, value)| (key, value)))
            .env(ENV, "startup")
            .env(FOCUS, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::from(OwnedFd::from(writer)))
            .stderr(File::create(log)?)
            .spawn()?;
        Ok(Self {
            child,
            output: BufReader::new(reader),
        })
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    fn next(&mut self, deadline: Instant) -> io::Result<Value> {
        let mut line = Vec::new();
        loop {
            if Instant::now() >= deadline {
                return Err(io::Error::from(io::ErrorKind::TimedOut));
            }
            match (&mut self.output).take(4096).read_until(b'\n', &mut line) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(1));
                }
                Err(error) => return Err(error),
            }
            if line.len() > 4096 {
                return Err(io::Error::other("oversized idle event"));
            }
            if line.ends_with(b"\n") {
                let text = std::str::from_utf8(&line).map_err(io::Error::other)?;
                if let Some(json) = text.strip_prefix(MARK) {
                    return event_json(json).map_err(io::Error::other);
                }
                line.clear();
            }
        }
    }

    pub fn first_frame(&mut self, legacy: bool, timeout: Duration) -> io::Result<bool> {
        let deadline = Instant::now() + timeout;
        loop {
            let frame = self.next(deadline)?;
            if frame["event"] == "phase" && frame["phase"].is_string() {
                continue;
            }
            if frame == serde_json::json!({"event": "first_frame", "idle_focus": true}) {
                return Ok(true);
            }
            if legacy && frame == serde_json::json!({"event": "first_frame"}) {
                return Ok(false);
            }
            return Err(io::Error::other(format!("invalid idle frame: {frame}")));
        }
    }

    fn quiet(&mut self) -> io::Result<()> {
        match self.output.fill_buf() {
            Ok([]) => Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(_) => Err(io::Error::other("unsolicited idle output")),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn request(&mut self, command: &str, field: &str, timeout: Duration) -> io::Result<bool> {
        self.quiet()?;
        let input = self.child.stdin.as_mut().expect("piped idle stdin");
        writeln!(input, "{command}")?;
        let reply = self.next(Instant::now() + timeout)?;
        if reply["event"] == format!("idle_{command}")
            && reply.as_object().is_some_and(|map| map.len() == 2)
            && let Some(flag) = reply[field].as_bool()
        {
            return Ok(flag);
        }
        Err(io::Error::other(format!("invalid {command}: {reply}")))
    }

    pub fn begin(&mut self, timeout: Duration) -> io::Result<bool> {
        self.request("begin", "active_at_start", timeout)
    }

    pub fn finish(mut self, start: bool, timeout: Duration) -> io::Result<bool> {
        let active = self.request("finish", "active_throughout", timeout)?;
        if active && !start {
            return Err(io::Error::other("contradictory idle focus flags"));
        }
        // Stop the producer before checking for a second finish, including
        // bytes already in the socket but not yet in the reader.
        self.close()?;
        Ok(active)
    }

    pub fn close(mut self) -> io::Result<()> {
        self.stop()?;
        match self.output.fill_buf() {
            Ok([]) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(()),
            _ => Err(io::Error::other("trailing idle output")),
        }
    }

    fn stop(&mut self) -> io::Result<()> {
        drop(self.child.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let killed = self.child.kill();
            match self.child.try_wait() {
                Ok(Some(_)) => return Ok(()),
                Ok(None) => {}
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
            if Instant::now() >= deadline {
                killed?;
                return Err(io::Error::other("idle child did not exit"));
            }
            thread::sleep(Duration::from_millis(1));
        }
    }
}

impl Drop for IdleRun {
    fn drop(&mut self) {
        if let Err(error) = self.stop() {
            eprintln!("storm-perf: idle cleanup failed: {error}");
        }
    }
}

/// A running app in perf mode. The process is killed when this is dropped.
pub struct Run {
    child: Child,
    started: Instant,
    lines: Receiver<String>,
}

/// One perf line the app printed, and when it arrived.
#[derive(Debug)]
pub struct Event {
    pub at: Duration,
    pub json: Value,
}

/// Decode fields once, before a duplicate can overwrite an invalid measurement.
fn event_json(line: &str) -> serde_json::Result<Value> {
    struct Fields;

    impl<'de> Visitor<'de> for Fields {
        type Value = Value;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a perf event with unique fields")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Value, M::Error> {
            let mut fields = serde_json::Map::new();
            while let Some((key, value)) = map.next_entry::<String, Value>()? {
                if fields.insert(key, value).is_some() {
                    return Err(M::Error::custom("duplicate perf event field"));
                }
            }
            Ok(Value::Object(fields))
        }
    }

    let mut decoder = serde_json::Deserializer::from_str(line);
    let event = decoder.deserialize_map(Fields)?;
    decoder.end()?;
    Ok(event)
}

impl Event {
    pub fn name(&self) -> &str {
        self.json["event"].as_str().unwrap_or("")
    }

    /// Producers emit whole microseconds. Never filter out bad entries before counting.
    fn samples_ms(&self) -> io::Result<Vec<f64>> {
        let invalid = || io::Error::other(format!("invalid {} sample", self.name()));
        let samples = self.json["samples_us"].as_array().ok_or_else(invalid)?;
        samples
            .iter()
            .map(|value| {
                let us = value.as_u64().ok_or_else(invalid)?;
                Ok(us as f64 / 1000.)
            })
            .collect()
    }

    /// Search and analysis emit their result directly, with no trailing end event.
    pub fn probe_ms(&self, session: &str) -> io::Result<Vec<f64>> {
        let count = match (session, self.name()) {
            ("search", "search_results") => 100,
            ("find_in_files", "search_results") => 1,
            ("analysis", "analysis_results") => 2,
            _ => return Err(io::Error::other("unexpected probe event")),
        };
        let samples = self.samples_ms()?;
        if samples.len() != count
            || self.json.as_object().map(|object| object.len()) != Some(2)
            || (session == "analysis" && samples.contains(&0.))
        {
            return Err(io::Error::other(format!("invalid {session} timings")));
        }
        Ok(samples)
    }

    fn frames(&self) -> io::Result<(Vec<f64>, f64)> {
        let missed = self.json["missed"]
            .as_u64()
            .ok_or_else(|| io::Error::other("expected an unsigned missed count"))?;
        let samples = self.samples_ms()?;
        // Each attempt either paints once or is missed. The scroll fixture ends with a
        // newline, so its last row is 10,000 rows from the start, in ten-row steps.
        let attempts = match self.name() {
            "keystrokes" => 1_000,
            "scroll" => 10_000 / 10,
            _ => return Err(io::Error::other("unknown frame event")),
        };
        if samples.is_empty()
            || self.json.as_object().map(|object| object.len()) != Some(3)
            || missed.checked_add(samples.len() as u64) != Some(attempts)
        {
            return Err(io::Error::other(format!(
                "expected {attempts} {} attempts with painted frames",
                self.name()
            )));
        }
        Ok((samples, missed as f64))
    }
}

impl Run {
    /// Starts `app` with `session` and the optional file to open. The app's stderr goes to
    /// `log`, so a failed session can be read afterwards.
    pub fn start(app: &Path, session: &str, file: Option<&Path>, log: &Path) -> io::Result<Self> {
        Self::start_with(app, &[], session, file, log)
    }

    /// As [`Run::start`], with more environment variables for the app.
    pub fn start_with(
        app: &Path,
        env: &[(String, String)],
        session: &str,
        file: Option<&Path>,
        log: &Path,
    ) -> io::Result<Self> {
        Self::start_with_stderr(app, env, session, file, File::create(log)?.into())
    }

    /// The caller owns the drain when stderr is a pipe.
    pub fn start_with_stderr(
        app: &Path,
        env: &[(String, String)],
        session: &str,
        file: Option<&Path>,
        stderr: Stdio,
    ) -> io::Result<Self> {
        let mut command = Command::new(app);
        command
            .envs(env.iter().map(|(key, value)| (key, value)))
            .env(ENV, session)
            .env_remove(FOCUS)
            .stdin(if session == "projects" {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(stderr);
        if let Some(file) = file {
            command.arg(file);
        }
        let started = Instant::now();
        let mut child = command.spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("the app has no stdout pipe"))?;
        let (send, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            started,
            lines,
        })
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Releases the project fixture after the harness samples the current application state.
    pub fn continue_projects(&mut self) -> io::Result<()> {
        let input = self
            .child
            .stdin
            .as_mut()
            .ok_or_else(|| io::Error::other("the fixture has no stdin pipe"))?;
        input.write_all(b"continue\n")
    }

    /// Waits for the perf event `name`, up to `timeout` from now. Other perf events are
    /// skipped, and so are lines without the mark. An `error` event fails.
    pub fn wait_for(&mut self, name: &str, timeout: Duration) -> io::Result<Event> {
        self.wait_for_with(name, timeout, |_| {})
    }

    /// As [`Run::wait_for`], handing every other perf event to `seen` on the way.
    pub fn wait_for_with(
        &mut self,
        name: &str,
        timeout: Duration,
        mut seen: impl FnMut(&Event),
    ) -> io::Result<Event> {
        let deadline = Instant::now() + timeout;
        loop {
            let event = self.read_event(name, deadline, timeout)?;
            if event.name() == name {
                return Ok(event);
            }
            seen(&event);
        }
    }

    /// In a fixed sequence even a duplicate result or a misplaced end is a failure.
    pub fn expect_event(&mut self, name: &str, timeout: Duration) -> io::Result<Event> {
        let event = self.read_event(name, Instant::now() + timeout, timeout)?;
        if event.name() != name {
            return Err(io::Error::other(format!(
                "expected {name}, got {}",
                event.name()
            )));
        }
        Ok(event)
    }

    /// Both normal editor sessions and the Git and Run workload finish with this pair.
    pub fn frames(&mut self, name: &str, timeout: Duration) -> io::Result<(Vec<f64>, f64)> {
        let frames = self.expect_event(name, timeout)?.frames()?;
        let end = self.expect_event("end", timeout)?;
        if end.json != serde_json::json!({"event": "end"}) {
            return Err(io::Error::other("invalid end event"));
        }
        Ok(frames)
    }

    fn read_event(&mut self, name: &str, end: Instant, timeout: Duration) -> io::Result<Event> {
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let line = match self.lines.recv_timeout(left) {
                Ok(line) => line,
                Err(RecvTimeoutError::Timeout) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("no {name} event within {timeout:?}"),
                    ));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    let reason = match self.child.try_wait()? {
                        Some(status) => format!("exited ({status})"),
                        None => "closed stdout or exited".to_owned(),
                    };
                    return Err(io::Error::other(format!(
                        "the app {reason} before the {name} event"
                    )));
                }
            };
            let at = self.started.elapsed();
            let Some(json) = line.strip_prefix(MARK) else {
                continue;
            };
            let json = event_json(json).map_err(io::Error::other)?;
            let event = Event { at, json };
            if event.name() == "error" {
                return Err(io::Error::other(format!(
                    "the app reported: {}",
                    event.json
                )));
            }
            return Ok(event);
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        // Already gone is fine.
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

/// Writes the files the sessions open into `dir`: TypeScript of `lines` lines named
/// `<lines>.ts`, and returns its path.
pub fn write_source(dir: &Path, lines: usize) -> io::Result<PathBuf> {
    let path = dir.join(format!("{lines}.ts"));
    std::fs::write(&path, source(lines))?;
    Ok(path)
}

/// TypeScript with keywords, strings, comments and template literals on every few lines.
pub fn source(lines: usize) -> String {
    let mut text = String::with_capacity(lines * 64);
    for i in 0..lines {
        let line = match i % 4 {
            0 => format!("export const value{i}: number = {i}; // comment {i}\n"),
            1 => format!("const label{i} = \"item {i}\";\n"),
            2 => format!(
                "export function f{i}(a: number, b: string): Promise<void> {{ return g(a, `x${{b}}`); }}\n"
            ),
            _ => format!(
                "let flag{i} = value{} > {i} && label{} !== '';\n",
                i - 3,
                i - 2
            ),
        };
        text.push_str(&line);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_source_has_the_asked_lines() {
        let text = source(10_000);
        assert_eq!(text.lines().count(), 10_000);
        assert!(text.contains("export function f2("));
        assert!(text.ends_with('\n'));
    }

    #[test]
    fn events_read_their_samples_in_milliseconds() {
        let event = Event {
            at: Duration::ZERO,
            json: serde_json::json!({"event": "keystrokes", "samples_us": [1500, 250], "missed": 2}),
        };
        assert_eq!(event.name(), "keystrokes");
        assert_eq!(event.samples_ms().unwrap(), vec![1.5, 0.25]);
        assert!(event.frames().is_err(), "only four attempts");
    }

    #[test]
    fn complete_sessions_count_every_attempt_and_reject_bad_frames() {
        use serde_json::json;

        for name in ["keystrokes", "scroll"] {
            let mut event = Event {
                at: Duration::ZERO,
                json: json!({"event": name, "samples_us": vec![250; 999], "missed": 1}),
            };
            assert_eq!(event.frames().unwrap(), (vec![0.25; 999], 1.));
            for missed in [json!(0), json!(2), json!(-1), json!(1.5), json!(null)] {
                event.json["missed"] = missed;
                assert!(event.frames().is_err());
            }
            event.json["samples_us"] = json!(vec![500; 1000]);
            event.json.as_object_mut().unwrap().remove("missed");
            assert!(event.frames().is_err());
            event.json["missed"] = json!(0);
            assert_eq!(event.frames().unwrap(), (vec![0.5; 1000], 0.));
            for bad in [json!(-1), json!(null), json!("0"), json!(1.5)] {
                event.json["samples_us"][12] = bad;
                assert!(event.frames().is_err());
            }
            event.json["samples_us"] = json!([]);
            event.json["missed"] = json!(1000);
            assert!(event.frames().is_err());
        }
    }

    #[test]
    fn complete_sessions_require_every_search_and_index_timing() {
        use serde_json::json;

        for (session, name, count) in [
            ("search", "search_results", 100),
            ("find_in_files", "search_results", 1),
            ("analysis", "analysis_results", 2),
        ] {
            let mut event = Event {
                at: Duration::ZERO,
                json: json!({"event": name, "samples_us": vec![1500; count]}),
            };
            assert_eq!(event.probe_ms(session).unwrap(), vec![1.5; count]);
            for length in [count - 1, count + 1] {
                event.json["samples_us"] = json!(vec![250; length]);
                assert!(event.probe_ms(session).is_err());
            }
            // Filtering the extra invalid item would leave exactly the expected count.
            event.json["samples_us"][0] = json!(null);
            assert!(event.probe_ms(session).is_err());
            event.json["samples_us"] = json!(vec![250; count]);
            event.json["samples_us"][0] = json!(-1);
            assert!(event.probe_ms(session).is_err());
            if session == "analysis" {
                event.json["samples_us"] = json!([250, 0]);
                assert!(event.probe_ms(session).is_err());
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn complete_sessions_reject_duplicate_fields_on_the_wire() {
        let dir = temp_dir("duplicate-fields");
        let timeout = Duration::from_secs(10);
        let frames = r#"{"event":"keystrokes","samples_us":[250],"missed":1.5,"missed":999}"#;
        let search = r#"{"event":"search_results","samples_us":[-1],"samples_us":[200]}"#;
        let end = r#"{"event":"error","event":"end"}"#;
        for (name, raw) in [
            ("keystrokes", frames),
            ("search_results", search),
            ("end", end),
        ] {
            let app = fake_app(&dir, &format!("echo '{MARK}{raw}'"));
            let mut run = start(&app, "type", None, &dir.join("log"));
            let err = run.expect_event(name, timeout).unwrap_err();
            let message = err.to_string();
            assert!(message.contains("duplicate perf event field"), "{message}");
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn complete_sessions_require_one_result_followed_by_end() {
        let dir = temp_dir("complete");
        let timeout = Duration::from_secs(10);
        for (mode, name) in [
            ("type", "keystrokes"),
            ("scroll", "scroll"),
            ("tool_type", "keystrokes"),
            ("tool_scroll", "scroll"),
        ] {
            let result = serde_json::json!({"event": name, "samples_us": [500], "missed": 999});
            let emit = format!("echo '{MARK}{result}'");
            let end = r#"echo 'openstorm-perf {"event":"end"}'"#;
            for (tail, valid) in [
                (end.to_owned(), true),
                ("exit 1".to_owned(), false),
                (format!("{emit}\n{end}"), false),
            ] {
                let app = fake_app(&dir, &format!("{emit}\n{tail}"));
                let mut run = start(&app, mode, None, &dir.join("log"));
                assert_eq!(run.frames(name, timeout).is_ok(), valid, "{mode}: {tail}");
            }
        }
        std::fs::remove_dir_all(dir).ok();
    }

    /// A stand-in app: a shell script that prints perf lines like the real one.
    #[cfg(unix)]
    fn fake_app(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let path = dir.join("fake-app");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write the script");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("make it runnable");
        path
    }

    /// Starts the fake app. Another test thread may fork while the script is still open for
    /// writing, and then exec fails with "text file busy" (ETXTBSY) until that fork execs too.
    #[cfg(unix)]
    fn start(app: &Path, session: &str, file: Option<&Path>, log: &Path) -> Run {
        for _ in 0..50 {
            match Run::start(app, session, file, log) {
                Err(error) if error.raw_os_error() == Some(26) => {
                    thread::sleep(Duration::from_millis(20));
                }
                result => return result.expect("the fake app starts"),
            }
        }
        panic!("the fake app stayed busy");
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("storm-perf-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temp dir");
        dir
    }

    #[cfg(unix)]
    #[test]
    fn a_run_reads_marked_events_and_skips_other_output() {
        let dir = temp_dir("events");
        let app = fake_app(
            &dir,
            r#"echo "noise"; echo "openstorm-perf {\"event\":\"first_highlight\"}"; echo "openstorm-perf {\"event\":\"end\",\"session\":\"$OPENSTORM_PERF\",\"file\":\"$1\"}"; sleep 30"#,
        );
        let mut run = start(&app, "open", Some(Path::new("a.ts")), &dir.join("log"));
        let end = run
            .wait_for("end", Duration::from_secs(10))
            .expect("the end event arrives");
        assert_eq!(end.json["session"], "open");
        drop(run);

        let mut run = start(&app, "open", Some(Path::new("a.ts")), &dir.join("log"));
        let mut seen = Vec::new();
        run.wait_for_with("end", Duration::from_secs(10), |event| {
            seen.push(event.name().to_string());
        })
        .expect("the end event arrives");
        assert_eq!(seen, ["first_highlight"]);
        assert_eq!(end.json["file"], "a.ts");
        drop(run);
        std::fs::remove_dir_all(dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn disconnected_stdout_keeps_available_status() {
        let dir = temp_dir("exit-status");
        let app = fake_app(&dir, "exit 3");
        let mut run = start(&app, "type", None, &dir.join("log"));
        let status = run.child.wait().unwrap();
        let error = run.wait_for("end", Duration::from_secs(10)).unwrap_err();
        assert!(error.to_string().contains(&status.to_string()), "{error}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_run_fails_on_an_error_event_an_early_exit_or_a_timeout() {
        let dir = temp_dir("errors");
        let log = dir.join("log");
        let app = fake_app(
            &dir,
            r#"echo 'openstorm-perf {"event":"error","message":"no file"}'; sleep 30"#,
        );
        let mut run = start(&app, "type", None, &log);
        let error = run.wait_for("end", Duration::from_secs(10)).unwrap_err();
        assert!(error.to_string().contains("no file"), "{error}");

        let app = fake_app(&dir, "exit 3");
        let mut run = start(&app, "type", None, &log);
        let error = run.wait_for("end", Duration::from_secs(10)).unwrap_err();
        assert!(error.to_string().contains("exited"), "{error}");

        let app = fake_app(&dir, "sleep 30");
        let mut run = start(&app, "type", None, &log);
        let error = run.wait_for("end", Duration::from_millis(200)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        std::fs::remove_dir_all(dir).ok();
    }
}
