use std::{
    collections::VecDeque,
    ffi::OsString,
    io::{self, Read},
    os::unix::process::CommandExt as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

use rustix::{
    fs::{OFlags, fcntl_setfl},
    process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid},
};
use url::{ParseError, Url};

use crate::Invocation;

#[cfg(test)]
mod frame;
#[cfg(test)]
mod wrapper;

const MAX_LINE_BYTES: usize = 4096;
const MAX_LINES: usize = 2000;
const MAX_READS: usize = 32;
const POLL_INTERVAL: Duration = Duration::from_millis(25);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RunStatus {
    #[default]
    Running,
    Exited(Option<i32>),
    Stopped,
    Failed(String),
}

#[derive(Clone, Debug, Default)]
pub struct RunOutput {
    pub revision: u64,
    pub status: RunStatus,
    pub lines: VecDeque<Arc<str>>,
}

/// A session owns its process group. Dropping it requests the same cleanup as Stop.
pub struct RunSession {
    output: Arc<Mutex<RunOutput>>,
    stop: mpsc::SyncSender<()>,
    changed: async_channel::Receiver<()>,
}

impl RunSession {
    pub fn start(invocation: Invocation) -> io::Result<Self> {
        Self::launch(invocation, None)
    }

    /// Launch a resolved executable with a PATH for its interpreters and descendants.
    pub fn start_with_path(invocation: Invocation, path: OsString) -> io::Result<Self> {
        if !invocation.executable.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Run requires an absolute executable path",
            ));
        }
        Self::launch(invocation, Some(path))
    }

    fn launch(invocation: Invocation, path: Option<OsString>) -> io::Result<Self> {
        let output = Arc::new(Mutex::new(RunOutput::default()));
        let state = output.clone();
        let (stop, signal) = mpsc::sync_channel(1);
        let (notify, changed) = async_channel::bounded(1);
        thread::Builder::new()
            .name("openstorm-run".into())
            .spawn(move || {
                let status = run(invocation, path, &signal, &state, &notify)
                    .unwrap_or_else(|error| RunStatus::Failed(error.to_string()));
                let mut state = state.lock().expect("run output lock");
                state.status = status;
                state.revision += 1;
                let _ = notify.try_send(());
            })?;
        Ok(Self {
            output,
            stop,
            changed,
        })
    }

    pub fn stop(&self) {
        let _ = self.stop.try_send(());
    }

    /// One subscriber consumes coalesced notifications and reads the latest snapshot.
    pub fn notifications(&self) -> async_channel::Receiver<()> {
        self.changed.clone()
    }

    pub fn changes_since(&self, revision: Option<u64>) -> Option<RunOutput> {
        let output = self.output.lock().expect("run output lock");
        (revision != Some(output.revision)).then(|| output.clone())
    }
}

fn run(
    invocation: Invocation,
    path: Option<OsString>,
    stop: &mpsc::Receiver<()>,
    state: &Mutex<RunOutput>,
    notify: &async_channel::Sender<()>,
) -> io::Result<RunStatus> {
    // Both streams use one pipe, so their writes arrive in order.
    let (reader, writer) = io::pipe()?;
    fcntl_setfl(&reader, OFlags::NONBLOCK)?;
    if !matches!(stop.try_recv(), Err(mpsc::TryRecvError::Empty)) {
        return Ok(RunStatus::Stopped);
    }
    let mut command = Command::new(invocation.executable);
    if let Some(path) = path {
        command.env("PATH", path);
    }
    let mut child = command
        .current_dir(invocation.cwd)
        .args(invocation.arguments)
        .stdin(Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer)
        .process_group(0)
        .spawn()?;
    drop(command); // Release the parent copies of the pipe writers.
    let group = Pid::from_child(&child);
    let mut output = OutputReader::new(reader);
    let finished = loop {
        let more = match output.drain(state, notify) {
            Ok(more) => more,
            Err(error) => break Err(error),
        };
        // Keep the child unreaped until after the group signal, which prevents PID reuse.
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        match waitid(WaitId::Pid(group), options) {
            Ok(Some(_)) => break Ok(false),
            Ok(None) | Err(rustix::io::Errno::INTR) => {}
            Err(error) => break Err(error.into()),
        }
        let wait = if more { Duration::ZERO } else { POLL_INTERVAL };
        match stop.recv_timeout(wait) {
            Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break Ok(true),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    };
    let _ = kill_process_group(group, Signal::KILL);
    let exit = child.wait();
    // At most the pipe's already buffered output is of interest after shutting down.
    output.drain(state, notify)?;
    output.finish(state);
    let exit = exit?;
    if finished? {
        Ok(RunStatus::Stopped)
    } else {
        Ok(RunStatus::Exited(exit.code()))
    }
}

struct OutputReader<R> {
    reader: R,
    pending: Vec<u8>,
    // A CRLF delimiter or the rest of a UTF-8 scalar may follow a full prefix.
    overflow: [u8; 3],
    overflow_len: usize,
}

impl<R: Read> OutputReader<R> {
    fn new(reader: R) -> Self {
        Self {
            reader,
            pending: Vec::new(),
            overflow: [0; 3],
            overflow_len: 0,
        }
    }

    fn drain(
        &mut self,
        state: &Mutex<RunOutput>,
        notify: &async_channel::Sender<()>,
    ) -> io::Result<bool> {
        let mut bytes = [0; 8192];
        let mut lines = VecDeque::new();
        let result = (|| {
            for _ in 0..MAX_READS {
                match self.reader.read(&mut bytes) {
                    Ok(0) => return Ok(false),
                    Ok(count) => {
                        for &byte in &bytes[..count] {
                            if byte == b'\n' {
                                keep_line(&mut lines, self.take_line(true));
                            } else if self.pending.len() < MAX_LINE_BYTES {
                                self.pending.push(byte);
                            } else if self.overflow_len < self.overflow.len() {
                                self.overflow[self.overflow_len] = byte;
                                self.overflow_len += 1;
                            }
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(error),
                }
            }
            Ok(true)
        })();
        if !lines.is_empty() {
            let mut state = state.lock().expect("run output lock");
            for line in lines {
                keep_line(&mut state.lines, line);
            }
            state.revision += 1;
            let _ = notify.try_send(());
        }
        result
    }

    fn take_line(&mut self, newline: bool) -> Arc<str> {
        let overflow = &self.overflow[..std::mem::take(&mut self.overflow_len)];
        let clipped = !(overflow.is_empty() || newline && overflow == b"\r");
        let bytes = if clipped {
            clipped_prefix(&self.pending, overflow)
        } else if newline && overflow.is_empty() {
            self.pending.strip_suffix(b"\r").unwrap_or(&self.pending)
        } else {
            &self.pending
        };
        let mut text = String::from_utf8_lossy(bytes).into_owned();
        if clipped {
            text.push('…');
        }
        self.pending.clear();
        text.into()
    }

    fn finish(&mut self, state: &Mutex<RunOutput>) {
        if !self.pending.is_empty() {
            let mut state = state.lock().expect("run output lock");
            keep_line(&mut state.lines, self.take_line(false));
            state.revision += 1;
        }
    }
}

// Trim only a scalar that really crosses the cut. A malformed sequence, even
// one discovered just beyond the cut, still belongs to the lossy decoder.
fn clipped_prefix<'a>(bytes: &'a [u8], overflow: &[u8]) -> &'a [u8] {
    for kept in 1..=3 {
        let (prefix, tail) = bytes.split_at(bytes.len() - kept);
        let Err(error) = str::from_utf8(tail) else {
            return bytes;
        };
        if error.valid_up_to() == 0 && error.error_len().is_none() {
            let mut scalar = [0; 4];
            scalar[..kept].copy_from_slice(tail);
            for (index, &byte) in (kept..4).zip(overflow) {
                scalar[index] = byte;
                match str::from_utf8(&scalar[..=index]) {
                    Ok(_) => return prefix,
                    Err(error) if error.error_len().is_some() => return bytes,
                    Err(_) => {}
                }
            }
            break;
        }
    }
    bytes
}

fn keep_line(lines: &mut VecDeque<Arc<str>>, line: Arc<str>) {
    if lines.len() == MAX_LINES {
        lines.pop_front();
    }
    lines.push_back(line);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceLocation {
    pub path: PathBuf,
    pub line: usize,
    pub column: usize,
}

impl SourceLocation {
    /// Resolves Node stack frames and plain `path:line:column` output within the project.
    pub fn resolve(text: &str, cwd: &Path, root: &Path) -> Option<Self> {
        let text = text.trim();
        let stack_frame = text.strip_prefix("at ");
        let text = stack_frame.unwrap_or(text);
        let text = if let Some(frame) = text.strip_suffix(')') {
            frame.split_once('(')?.1
        } else {
            text
        };
        let mut parts = text.rsplitn(3, ':');
        let column = parts.next()?.parse::<usize>().ok()?.checked_sub(1)?;
        let line = parts.next()?.parse::<usize>().ok()?.checked_sub(1)?;
        let source = parts.next()?;
        let candidate = match Url::parse(source) {
            Err(ParseError::RelativeUrlWithoutBase) => cwd.join(source),
            Err(_) => return None,
            Ok(url) => match url.scheme() {
                "file" => url.to_file_path().ok()?,
                "node" | "data" | "blob" => return None,
                // Only plain output can use an opaque name like part:one%20.mjs.
                _ if stack_frame.is_none() && url.cannot_be_a_base() => cwd.join(source),
                _ => return None,
            },
        };
        let path = candidate.canonicalize().ok()?;
        (path.starts_with(root) && path.is_file()).then_some(Self { path, line, column })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_or_drop_before_start_skips_the_spawn() {
        let root = tempfile::tempdir().unwrap();
        for send_stop in [true, false] {
            let (stop, signal) = mpsc::sync_channel(1);
            if send_stop {
                stop.send(()).unwrap();
            }
            drop(stop);
            let (notify, _changed) = async_channel::bounded(1);
            let state = Mutex::new(RunOutput::default());
            let invocation = Invocation {
                executable: root.path().join("does-not-exist"),
                cwd: root.path().to_owned(),
                arguments: vec![],
            };
            assert_eq!(
                run(invocation, None, &signal, &state, &notify).unwrap(),
                RunStatus::Stopped
            );
        }
    }
}

#[cfg(test)]
mod output_tests;
