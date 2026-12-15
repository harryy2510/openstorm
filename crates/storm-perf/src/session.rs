//! Runs the app's perf sessions as child processes and reads what they print.

use std::fs::File;
use std::io::{self, BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

/// Must match `storm_app::perf::ENV` and `storm_app::perf::MARK`.
pub const ENV: &str = "OPENSTORM_PERF";
pub const MARK: &str = "openstorm-perf ";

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

impl Event {
    pub fn name(&self) -> &str {
        self.json["event"].as_str().unwrap_or("")
    }

    /// The `samples_us` array, in milliseconds.
    pub fn samples_ms(&self) -> Vec<f64> {
        self.json["samples_us"]
            .as_array()
            .map(|samples| {
                samples
                    .iter()
                    .filter_map(Value::as_f64)
                    .map(|us| us / 1000.)
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn missed(&self) -> f64 {
        self.json["missed"].as_f64().unwrap_or(0.)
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
        let mut command = Command::new(app);
        command
            .envs(env.iter().map(|(key, value)| (key, value)))
            .env(ENV, session)
            .stdin(if session == "projects" {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(File::create(log)?);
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
            let left = deadline.saturating_duration_since(Instant::now());
            let line = match self.lines.recv_timeout(left) {
                Ok(line) => line,
                Err(RecvTimeoutError::Timeout) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("no {name} event within {timeout:?}"),
                    ));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    let status = self.child.wait()?;
                    return Err(io::Error::other(format!(
                        "the app exited ({status}) before the {name} event"
                    )));
                }
            };
            let at = self.started.elapsed();
            let Some(json) = line.strip_prefix(MARK) else {
                continue;
            };
            let json: Value = serde_json::from_str(json).map_err(io::Error::other)?;
            let event = Event { at, json };
            if event.name() == "error" {
                return Err(io::Error::other(format!(
                    "the app reported: {}",
                    event.json
                )));
            }
            if event.name() == name {
                return Ok(event);
            }
            seen(&event);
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
        assert_eq!(event.samples_ms(), vec![1.5, 0.25]);
        assert_eq!(event.missed(), 2.);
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
