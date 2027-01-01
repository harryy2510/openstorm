use std::{
    cell::Cell,
    fs,
    io::Write,
    os::fd::AsFd,
    path::PathBuf,
    sync::mpsc::{Sender, channel},
};

use rustix::{
    fs::{OFlags, fcntl_getfl},
    io::{Errno, ioctl_fionbio, write},
    process::{Pid, test_kill_process},
};

use super::tests::{Defer, LIMIT, check_replies, mock};
use super::*;

thread_local! {
    static REGISTRATION: Cell<Option<Registration>> = const { Cell::new(None) };
    static FRAMES: Cell<Option<Sender<String>>> = const { Cell::new(None) };
    static FULL: Cell<Option<Sender<()>>> = const { Cell::new(None) };
    static JOINED: Cell<usize> = const { Cell::new(0) };
}

pub(super) fn joined(ok: bool) {
    JOINED.set(JOINED.get() + usize::from(ok));
}

// Intercept the first small frame as BufWriter flushes it. Fill the actual
// server pipe with copies until even this write would block, then delegate.
pub(super) fn probe<T: Write + AsFd>(data: T) -> impl Write {
    Probe(data, FULL.take())
}

struct Probe<T>(T, Option<Sender<()>>);

impl<T: Write + AsFd> Write for Probe<T> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(full) = self.1.take() {
            assert!(buf.starts_with(b"Content-Length: "));
            assert!(buf.ends_with(b"}"));
            let flags = fcntl_getfl(&self.0)?;
            ioctl_fionbio(&self.0, true)?;
            loop {
                match write(&self.0, buf) {
                    Err(Errno::AGAIN) => break,
                    result => assert_eq!(result?, buf.len()),
                }
            }
            ioctl_fionbio(&self.0, flags.contains(OFlags::NONBLOCK))?;
            let _ = full.send(());
        }
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

fn wait(path: &Path) {
    let start = Instant::now();
    while !path.exists() {
        assert!(start.elapsed() < LIMIT, "missing {path:?}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn executable() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/held_server.py")
}

fn retire(root: &Path, mode: &str, timeout: bool) {
    let (pid, pending, result) = if mode == "graceful" {
        let session = ProjectSession::start(&executable(), root, LIMIT).unwrap();
        wait(&root.join("held"));
        (session.process_id(), None, session.shutdown(LIMIT))
    } else {
        let (full, blocked) = channel();
        if mode == "full" {
            FULL.set(Some(full));
        }
        let session = Session::start(&executable(), root).unwrap();
        let pid = session.child.id();
        wait(&root.join("held"));
        let pending = session.request::<Defer>("pending".into()).unwrap();
        if mode == "full" {
            blocked.recv_timeout(LIMIT).expect("flush backpressure");
        } else {
            wait(&root.join("partial"));
        }
        let result = if timeout {
            session.shutdown(Duration::from_millis(100))
        } else {
            drop(session);
            Ok(())
        };
        (pid, Some(pending), result)
    };
    if timeout {
        assert!(matches!(result, Err(Error::Timeout)));
    } else {
        result.unwrap();
    }
    assert_eq!(JOINED.get(), 2);
    let pid = Pid::from_raw(pid as i32).unwrap();
    assert_eq!(test_kill_process(pid), Err(Errno::SRCH));
    if let Some(pending) = pending {
        assert!(matches!(pending.wait(LIMIT), Err(Error::Closed)));
    } else {
        assert!(root.join("exit").exists());
    }
}

fn exercise(mode: &'static str, timeout: bool) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("mode"), mode).unwrap();
    let (done, finished) = channel();
    thread::scope(|scope| {
        let worker = scope.spawn(move || {
            retire(root, mode, timeout);
            if done.send(()).is_err() {
                return;
            }
            if mode == "graceful" {
                let fresh = mock();
                check_replies(&fresh);
                fresh.shutdown(LIMIT).unwrap();
            }
            fs::write(root.join("probe"), []).unwrap();
            wait(&root.join("alive"));
            let _ = done.send(());
        });
        let result = finished.recv_timeout(LIMIT);
        let retained = result.is_ok() && finished.recv_timeout(LIMIT).is_ok();
        drop(finished);
        fs::write(root.join("release"), []).unwrap();
        let outcome = worker.join();
        if root.join("held").exists() {
            wait(&root.join("released"));
        }
        outcome.unwrap();
        assert!(result.is_ok(), "{mode}: workers failed to join within 5s");
        assert!(retained, "descendant did not retain the requested peers");
    });
}

#[test]
fn lsp_shutdown_held_stdout() {
    exercise("graceful", false);
    exercise("partial", false);
}

#[test]
fn lsp_shutdown_full_stdin() {
    exercise("full", false);
    exercise("full", true);
}

// Observe before enqueue, including Pending::drop. Killing the direct peer
// can otherwise hide a queued cancellation that lost the race with teardown.
pub(super) fn observe(message: &Value) {
    if let Some(frames) = FRAMES.take() {
        let method = message["method"].as_str().unwrap_or("<response>");
        frames.send(method.to_owned()).unwrap();
        FRAMES.set(Some(frames));
    }
}

struct Registration {
    after: bool,
    reached: Sender<()>,
    resume: Receiver<()>,
}

pub(super) fn registration(after: bool) {
    if let Some(gate) = REGISTRATION.take() {
        if gate.after == after {
            gate.reached.send(()).unwrap();
            if !after {
                gate.resume.recv_timeout(LIMIT).unwrap();
            }
        } else {
            REGISTRATION.set(Some(gate));
        }
    }
}

fn expect_failure(root: &Path, timeout: Duration, stop: &StartupStop) -> Error {
    let (send, frames) = channel();
    FRAMES.set(Some(send));
    let result = ProjectSession::start_until(&executable(), root, timeout, stop);
    drop(FRAMES.take());
    let pid = fs::read_to_string(root.join("received")).unwrap();
    let pid = Pid::from_raw(pid.parse().unwrap()).unwrap();
    assert_eq!(test_kill_process(pid), Err(Errno::SRCH));
    assert_eq!(JOINED.get(), 2);
    assert_eq!(frames.into_iter().collect::<Vec<_>>(), ["initialize"]);
    match result {
        Ok(_) => panic!("initialization must fail"),
        Err(error) => error,
    }
}

fn failed_start(mode: &str, timeout: Duration) -> Error {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("mode"), mode).unwrap();
    expect_failure(dir.path(), timeout, &StartupStop::default())
}

fn stop_initializing(after: bool) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("mode"), "held-init").unwrap();
    let stop = &StartupStop::default();
    let (reached, registered) = channel();
    let (resume, paused) = channel();
    let (done, finished) = channel();
    thread::scope(|scope| {
        scope.spawn(move || {
            REGISTRATION.set(Some(Registration {
                after,
                reached,
                resume: paused,
            }));
            let error = expect_failure(root, Duration::from_secs(60), stop);
            assert!(matches!(error, Error::Closed));
            done.send(()).unwrap();
        });
        registered.recv_timeout(LIMIT).unwrap();
        wait(&root.join("held"));
        wait(&root.join("received"));
        stop.stop();
        if !after {
            resume.send(()).unwrap();
        }
        let result = finished.recv_timeout(Duration::from_secs(2));
        if result.is_ok() {
            fs::write(root.join("probe"), []).unwrap();
            wait(&root.join("alive"));
        }
        fs::write(root.join("release"), []).unwrap();
        wait(&root.join("released"));
        result.unwrap();
    });
}

#[test]
fn lsp_stop_initializing() {
    stop_initializing(true);
}

#[test]
fn lsp_stop_initializing_before_registration() {
    stop_initializing(false);
}

#[test]
fn lsp_stop_initializing_timeout() {
    let error = failed_start("silent", Duration::from_secs(2));
    assert!(matches!(error, Error::Timeout));
}

#[test]
fn lsp_stop_initializing_error() {
    let error = failed_start("init-error", LIMIT);
    assert!(matches!(error, Error::Remote { code: -32603, .. }));
}
