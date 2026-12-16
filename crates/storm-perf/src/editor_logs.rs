//! One JSON line per ordinary editor attempt, in execution order.

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use serde_json::json;

use super::{FRAME_MS_120HZ, Role, Run, SESSION_TIMEOUT, Target, flag, number};

const LIMIT: usize = 64 * 1024;
const MARKER: &[u8] = b"\n[stderr truncated]\n";

impl Target {
    pub(super) fn source_flags(&self) -> (Role, &'static str, &'static str) {
        if self.name == "pr" {
            (Role::Candidate, "--revision", "--run-id")
        } else {
            (Role::Baseline, "--base-revision", "--base-run-id")
        }
    }
}

pub(super) struct Index<'a> {
    file: File,
    args: &'a [String],
}

impl<'a> Index<'a> {
    pub(super) fn new(work: &Path, args: &'a [String]) -> io::Result<Self> {
        Ok(Self {
            file: File::create(work.join("editor-rounds.log"))?,
            args,
        })
    }

    pub(super) fn measure(
        &mut self,
        target: &mut Target,
        round: u64,
        position: usize,
        small: &Path,
        large: &Path,
    ) -> io::Result<()> {
        let (role, rev, id) = target.source_flags();
        let run_id = flag(self.args, id)
            .map(|_| number(self.args, id, 0))
            .transpose()?;
        let typing = ("type", "keystrokes", small);
        let scrolling = ("scroll", "scroll", large);
        for (session, event, source) in [typing, scrolling] {
            let name = format!("{session}-{round}.log");
            let mut log = File::create(target.work.join(&name))?;
            let result = capture(&mut log, |stderr| {
                let app = &target.app;
                let env = &target.env;
                let mut run = Run::start_with_stderr(app, env, session, Some(source), stderr)?;
                run.expect_event("first_highlight", SESSION_TIMEOUT)?;
                run.frames(event, SESSION_TIMEOUT)
            });
            let mut entry = json!({
                "session": session, "round": round, "position": position,
                "role": role, "revision": flag(self.args, rev), "run_id": run_id,
                "log": format!("{}/{name}", target.name), "success": result.is_ok(),
            });
            let (frames, missed) = match result {
                Ok(data) => data,
                Err(error) => {
                    writeln!(self.file, "{entry}")?;
                    return Err(error);
                }
            };
            let s = &mut target.samples;
            let (pool, sessions) = if session == "type" {
                s.keystrokes_missed.push(missed);
                (&mut s.keystrokes, &mut s.keystroke_sessions)
            } else {
                let late = frames.iter().filter(|&&ms| ms > FRAME_MS_120HZ).count();
                s.scroll_over.push(late as f64 + missed);
                (&mut s.scroll, &mut s.scroll_sessions)
            };
            entry["sample_index"] = json!(sessions.len());
            entry["frame_start"] = json!(pool.len());
            pool.extend_from_slice(&frames);
            entry["frame_end"] = json!(pool.len());
            sessions.push(frames);
            writeln!(self.file, "{entry}")?;
        }
        Ok(())
    }
}

// Start draining before spawn. Keep one extra byte to distinguish exact fits.
// The closure drops Run (kill and wait) before we wait for EOF or write evidence.
fn capture<T>(
    log: &mut File,
    measure: impl FnOnce(std::process::Stdio) -> io::Result<T>,
) -> io::Result<T> {
    let (mut reader, writer) = io::pipe()?;
    let prefix = Arc::new(Mutex::new(Vec::new()));
    let output = Arc::clone(&prefix);
    let (send, done) = mpsc::channel();
    thread::Builder::new().spawn(move || {
        let result = (|| -> io::Result<()> {
            let mut buffer = [0; 8192];
            loop {
                let n = match reader.read(&mut buffer) {
                    Ok(0) => return Ok(()),
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    other => other?,
                };
                let mut bytes = output.lock().unwrap();
                let keep = n.min(LIMIT + 1 - bytes.len());
                bytes.extend_from_slice(&buffer[..keep]);
                if bytes.len() > LIMIT {
                    drop(bytes);
                    io::copy(&mut reader, &mut io::sink())?;
                    return Ok(());
                }
            }
        })();
        let _ = send.send(result);
    })?;
    let result = measure(writer.into());
    // A descendant can inherit the descriptor and outlive the measured process.
    let drained = done.recv_timeout(Duration::from_secs(2));
    let bytes = prefix.lock().unwrap();
    if bytes.len() > LIMIT || drained.is_err() {
        log.write_all(&bytes[..bytes.len().min(LIMIT - MARKER.len())])?;
        log.write_all(MARKER)?;
    } else {
        log.write_all(&bytes)?;
    }
    let value = result?;
    drained.map_err(io::Error::other)??;
    Ok(value)
}
