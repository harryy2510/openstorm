//! Duplex pipes for one background snapshot. A descendant can inherit the pipe
//! ends, so even after killing the helper we cannot join a blocking reader.

use std::{
    io::{self, ErrorKind, Read, Write},
    path::Path,
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

use rustix::io::ioctl_fionbio;

const TICK: Duration = Duration::from_millis(4);
const OUTPUT_LIMIT: usize = 4 * 1024 * 1024;
const STDERR_LIMIT: usize = 64 * 1024;

struct Reap(Child);

impl Drop for Reap {
    fn drop(&mut self) {
        // Also covers reader startup failure. wait is cached after try_wait.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(super) fn run(
    helper: &Path,
    input: &[u8],
    cancelled: &AtomicBool,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    if cancelled.load(Ordering::Acquire) {
        return Err("tsgolint cancelled".into());
    }
    let start = Instant::now();
    let mut process = Reap(
        Command::new(helper)
            .args(["headless", "-fix", "-fix-suggestions"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Cannot start tsgolint: {e}"))?,
    );
    let stdin = process.0.stdin.take().unwrap();
    let stdout = process.0.stdout.take().unwrap();
    let stderr = process.0.stderr.take().unwrap();
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        let reader = thread::Builder::new()
            .spawn_scoped(scope, || exchange(stdin, stdout, stderr, input, &stop))
            .map_err(|e| format!("Cannot start tsgolint reader: {e}"))?;
        let mut reader = Some(reader);
        let mut output = None;
        let result = loop {
            if cancelled.load(Ordering::Acquire) {
                break Err("tsgolint cancelled".into());
            }
            if start.elapsed() >= timeout {
                break Err("tsgolint timed out".into());
            }
            if reader.as_ref().is_some_and(|handle| handle.is_finished()) {
                match join(reader.take().unwrap()) {
                    Ok(bytes) => output = Some(bytes),
                    Err(error) => break Err(error),
                }
            }
            if let Some(bytes) = output.take() {
                match process.0.try_wait() {
                    Ok(Some(status)) if !status.success() => {
                        break Err(format!("tsgolint exited with {status}"));
                    }
                    Ok(Some(_)) => break Ok(bytes),
                    Ok(None) => output = Some(bytes),
                    Err(e) => break Err(format!("Cannot wait for tsgolint: {e}")),
                }
            }
            thread::sleep(TICK);
        };
        stop.store(true, Ordering::Release);
        drop(process);
        if let Some(reader) = reader {
            let _ = join(reader);
        }
        result
    })
}

#[cfg(test)]
thread_local! {
    pub(super) static JOINED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn join(reader: thread::ScopedJoinHandle<'_, io::Result<Vec<u8>>>) -> Result<Vec<u8>, String> {
    let output = reader.join().map_err(|_| "tsgolint reader panicked")?;
    #[cfg(test)]
    JOINED.set(JOINED.get() + 1);
    output.map_err(|e| format!("tsgolint I/O: {e}"))
}

fn exchange(
    stdin: ChildStdin,
    stdout: ChildStdout,
    stderr: ChildStderr,
    mut input: &[u8],
    stop: &AtomicBool,
) -> io::Result<Vec<u8>> {
    ioctl_fionbio(&stdin, true)?;
    ioctl_fionbio(&stdout, true)?;
    ioctl_fionbio(&stderr, true)?;
    let mut stdin = Some(stdin);
    let mut stdout = Some(stdout);
    let mut stderr = Some(stderr);
    let mut output = Vec::new();
    let mut errors = Vec::new();
    while !stop.load(Ordering::Acquire) {
        let mut progress = drain(&mut stdout, &mut output, OUTPUT_LIMIT)?;
        progress |= drain(&mut stderr, &mut errors, STDERR_LIMIT)?;
        if let Some(writer) = &mut stdin {
            match writer.write(input) {
                Ok(0) => return Err(io::Error::from(ErrorKind::WriteZero)),
                Ok(n) => {
                    progress = true;
                    input = &input[n..];
                    if input.is_empty() {
                        stdin = None;
                    }
                }
                Err(e) if retry(&e) => {}
                Err(e) if e.kind() == ErrorKind::BrokenPipe => stdin = None,
                Err(e) => return Err(e),
            }
        }
        if stdout.is_none() && stderr.is_none() && stdin.is_none() {
            if !input.is_empty() {
                return Err(io::Error::other("incomplete snapshot write"));
            }
            break;
        }
        if !progress {
            thread::sleep(TICK);
        }
    }
    Ok(output)
}

fn retry(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted)
}

fn drain(pipe: &mut Option<impl Read>, bytes: &mut Vec<u8>, limit: usize) -> io::Result<bool> {
    let Some(reader) = pipe else {
        return Ok(false);
    };
    let mut buffer = [0; 16384];
    match reader.read(&mut buffer) {
        Ok(0) => *pipe = None,
        Ok(n) if bytes.len() + n > limit => {
            return Err(io::Error::other("output limit exceeded"));
        }
        Ok(n) => bytes.extend_from_slice(&buffer[..n]),
        Err(e) if retry(&e) => return Ok(false),
        Err(e) => return Err(e),
    }
    Ok(true)
}
