//! One JSON line per ordinary editor attempt, in execution order.

use std::fs::File;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::thread;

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
    path: PathBuf,
    args: &'a [String],
}

impl<'a> Index<'a> {
    pub(super) fn new(work: &Path, args: &'a [String]) -> io::Result<Self> {
        let path = work.join("editor-rounds.log");
        Ok(Self {
            file: at(&path, File::create(&path))?,
            path,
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
            let path = target.work.join(&name);
            let result = capture(&path, |stderr| {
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
                    return combine(Err(error), at(&self.path, writeln!(self.file, "{entry}")));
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
            at(&self.path, writeln!(self.file, "{entry}"))?;
        }
        Ok(())
    }
}

fn at<T>(path: &Path, result: io::Result<T>) -> io::Result<T> {
    result.map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))
}

fn combine<T>(result: io::Result<T>, evidence: io::Result<()>) -> io::Result<T> {
    match (result, evidence) {
        (Err(e), Err(other)) => Err(io::Error::new(e.kind(), format!("{e}\n{other}"))),
        (result, Ok(())) => result,
        (Ok(_), Err(e)) => Err(e),
    }
}

fn capture<T>(
    path: &Path,
    measure: impl FnOnce(std::process::Stdio) -> io::Result<T>,
) -> io::Result<T> {
    let mut log = at(path, File::create(path))?;
    let (mut reader, writer) = UnixStream::pair()?;
    let stderr = OwnedFd::from(writer.try_clone()?);
    let drain = thread::Builder::new().spawn(move || {
        let mut bytes = Vec::with_capacity(LIMIT + 1);
        let mut prefix = (&mut reader).take((LIMIT + 1) as u64);
        let result = prefix
            .read_to_end(&mut bytes)
            .and_then(|_| io::copy(&mut reader, &mut io::sink()));
        (bytes, result.map(|_| ()))
    })?;
    let result = measure(stderr.into());
    // Run has reaped the app. Shut down all copies of the writing endpoint,
    // including descendants' copies. The reader still receives queued bytes.
    let shutdown = writer.shutdown(Shutdown::Write);
    drop(writer);
    let evidence = drain
        .join()
        .map_err(|_| io::Error::other("stderr reader panicked"))
        .and_then(|(mut bytes, read)| {
            if bytes.len() > LIMIT {
                bytes.truncate(LIMIT - MARKER.len());
                bytes.extend_from_slice(MARKER);
            }
            combine(combine(shutdown, read), log.write_all(&bytes))
        });
    combine(result, at(path, evidence))
}
