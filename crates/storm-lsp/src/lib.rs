//! TypeScript language server transport. Run session operations off the UI thread.

pub mod frame;
#[cfg(unix)]
pub mod pipe;
mod project;

use std::{
    collections::HashMap,
    io::{self, BufReader, BufWriter},
    marker::PhantomData,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub use lsp_types;
use lsp_types::{notification::Notification, request::Request};
pub use project::{DocumentRequest, ProjectSession};
use serde::Deserialize;
use serde_json::{Value, json};

/// Accepts only file URIs from the language server.
pub fn file_path(uri: &lsp_types::Uri) -> Option<std::path::PathBuf> {
    url::Url::parse(uri.as_str()).ok()?.to_file_path().ok()
}

const MAX_PENDING: usize = 32;
const MAX_QUEUED: usize = 32;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Json(serde_json::Error),
    Remote { code: i64, message: String },
    Closed,
    Busy,
    Timeout,
    Stale,
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "{error}"),
            Self::Json(error) => write!(formatter, "{error}"),
            Self::Remote { code, message } => write!(formatter, "LSP error {code}: {message}"),
            Self::Closed => formatter.write_str("language server closed"),
            Self::Busy => formatter.write_str("language server queue is full"),
            Self::Timeout => formatter.write_str("language server request timed out"),
            Self::Stale => formatter.write_str("language server document changed"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Deserialize, Debug)]
pub struct ServerNotification {
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

impl ServerNotification {
    pub fn decode<N: Notification>(&self) -> Result<Option<N::Params>, Error> {
        if self.method == N::METHOD {
            Ok(Some(serde_json::from_value(self.params.clone())?))
        } else {
            Ok(None)
        }
    }
}

type Reply = Result<Value, Error>;

/// One generation of project startup. Stop only wakes the worker. The worker
/// owns the session and remains responsible for reaping and joining.
#[derive(Default)]
pub struct StartupStop(Mutex<StartupState>);

#[derive(Default)]
struct StartupState {
    stopped: bool,
    wake: Option<SyncSender<Reply>>,
}

impl StartupStop {
    pub fn stop(&self) {
        let mut state = self.0.lock().expect("startup lock");
        state.stopped = true;
        if let Some(wake) = state.wake.take() {
            let _ = wake.try_send(Err(Error::Closed));
        }
    }

    fn wait(
        &self,
        pending: Pending<lsp_types::InitializeResult>,
        timeout: Duration,
    ) -> Result<lsp_types::InitializeResult, Error> {
        // A missing sender means the reader has already taken the reply.
        let wake = pending
            .state
            .lock()
            .expect("LSP state lock")
            .pending
            .get(&pending.id)
            .cloned();
        #[cfg(all(test, unix))]
        shutdown::registration(false);
        {
            let mut state = self.0.lock().expect("startup lock");
            if state.stopped {
                return Err(Error::Closed);
            }
            state.wake = wake;
        }
        #[cfg(all(test, unix))]
        shutdown::registration(true);
        let result = pending.wait(timeout);
        let mut state = self.0.lock().expect("startup lock");
        state.wake = None;
        if state.stopped {
            return Err(Error::Closed);
        }
        result
    }
}

#[derive(Default)]
struct State {
    closed: bool,
    next_id: u64,
    pending: HashMap<u64, SyncSender<Reply>>,
}

type SharedState = Arc<Mutex<State>>;

/// One live language server process. Dropping the session stops and reaps it.
pub struct Session {
    child: Child,
    backpressure: Option<project::Backpressure>,
    state: SharedState,
    out: Arc<SyncSender<String>>,
    notifications: Receiver<ServerNotification>,
    workers: Vec<JoinHandle<()>>,
    #[cfg(unix)]
    shutdown: io::PipeWriter,
}

impl Session {
    /// Start a native TypeScript 7 executable in the project directory.
    pub fn start(executable: &Path, project: &Path) -> Result<Self, Error> {
        let executable = executable.canonicalize()?;
        let mut command = Command::new(executable);
        command.args(["--lsp", "--stdio"]).current_dir(project);
        Self::spawn(&mut command)
    }

    fn spawn(command: &mut Command) -> Result<Self, Error> {
        command.stderr(Stdio::null());
        #[cfg(unix)]
        let pipe::Transport {
            mut child,
            stdin,
            stdout,
            mut shutdown,
        } = pipe::spawn(command)?;
        #[cfg(not(unix))]
        let (mut child, stdin, stdout) = {
            command.stdin(Stdio::piped()).stdout(Stdio::piped());
            let mut child = command.spawn()?;
            let stdin = child.stdin.take().expect("piped stdin");
            let stdout = child.stdout.take().expect("piped stdout");
            (child, stdin, stdout)
        };
        let state = SharedState::default();
        let (out, outbound) = mpsc::sync_channel::<String>(MAX_QUEUED);
        let out = Arc::new(out);
        let (events, notifications) = mpsc::sync_channel(MAX_QUEUED);

        #[cfg(all(test, unix))]
        let stdin = shutdown::probe(stdin);
        let writer_state = state.clone();
        let writer = move || {
            let mut writer = BufWriter::new(stdin);
            for message in outbound {
                if let Err(error) = frame::write_message(&mut writer, &message) {
                    disconnect(&writer_state, Some(error.into()));
                    break;
                }
            }
        };
        let writer = match thread::Builder::new()
            .name("lsp-write".into())
            .spawn(writer)
        {
            Ok(worker) => worker,
            Err(error) => {
                terminate(&mut child);
                return Err(error.into());
            }
        };
        let reader_state = state.clone();
        let reader_out = out.clone();
        let reader = move || {
            let mut reader = BufReader::new(stdout);
            let result = read_server(&mut reader, &reader_state, &reader_out, &events);
            disconnect(&reader_state, result.err());
        };
        let reader = match thread::Builder::new().name("lsp-read".into()).spawn(reader) {
            Ok(worker) => worker,
            Err(error) => {
                drop(out);
                terminate(&mut child);
                #[cfg(unix)]
                pipe::interrupt(&mut shutdown);
                let _ = writer.join();
                return Err(error.into());
            }
        };
        Ok(Self {
            child,
            backpressure: None,
            state,
            out,
            notifications,
            workers: vec![reader, writer],
            #[cfg(unix)]
            shutdown,
        })
    }

    pub fn initialize(
        &self,
        params: lsp_types::InitializeParams,
        timeout: Duration,
    ) -> Result<lsp_types::InitializeResult, Error> {
        self.initialize_until(params, timeout, &StartupStop::default())
    }

    fn initialize_until(
        &self,
        params: lsp_types::InitializeParams,
        timeout: Duration,
        stop: &StartupStop,
    ) -> Result<lsp_types::InitializeResult, Error> {
        let pending = self.request::<lsp_types::request::Initialize>(params)?;
        let result = stop.wait(pending, timeout)?;
        self.notify::<lsp_types::notification::Initialized>(lsp_types::InitializedParams {})?;
        Ok(result)
    }

    /// Enqueue a request. Responses can arrive in any order.
    pub fn request<R: Request>(&self, params: R::Params) -> Result<Pending<R::Result>, Error> {
        let params = serde_json::to_value(params)?;
        self.send_request(R::METHOD, (!params.is_null()).then_some(params))
    }

    fn send_request<T>(&self, method: &str, params: Option<Value>) -> Result<Pending<T>, Error> {
        let (sender, receiver) = mpsc::sync_channel(1);
        let id = {
            let mut state = self.state.lock().expect("LSP state lock");
            if state.closed {
                return Err(Error::Closed);
            }
            if state.pending.len() >= MAX_PENDING {
                return Err(Error::Busy);
            }
            state.next_id = state.next_id.checked_add(1).ok_or(Error::Closed)?;
            let id = state.next_id;
            state.pending.insert(id, sender);
            id
        };
        let mut message = json!({"jsonrpc":"2.0","id":id,"method":method});
        if let Some(params) = params {
            message["params"] = params;
        }
        if let Err(error) = self.enqueue(message) {
            self.state
                .lock()
                .expect("LSP state lock")
                .pending
                .remove(&id);
            return Err(error);
        }
        Ok(Pending {
            id,
            receiver,
            state: Arc::clone(&self.state),
            // Drop must still remove the ID, but initialize cannot be cancelled
            // on the wire before the server replies.
            out: if method == lsp_types::request::Initialize::METHOD {
                std::sync::Weak::new()
            } else {
                Arc::downgrade(&self.out)
            },
            result: PhantomData,
        })
    }

    pub fn notify<N: Notification>(&self, params: N::Params) -> Result<(), Error> {
        if self.state.lock().expect("LSP state lock").closed {
            return Err(Error::Closed);
        }
        let params = serde_json::to_value(params)?;
        let mut message = json!({"jsonrpc":"2.0","method":N::METHOD});
        if !params.is_null() {
            message["params"] = params;
        }
        self.enqueue(message)
    }

    fn enqueue(&self, message: Value) -> Result<(), Error> {
        let request = message.get("id").is_some();
        enqueue_with(&self.out, message, || {
            let wait = self.backpressure.as_ref().ok_or(Error::Busy)?;
            wait.pause(request)?;
            if self.state.lock().expect("LSP state lock").closed {
                return Err(Error::Closed);
            }
            Ok(())
        })
    }

    pub fn notifications(&self) -> &Receiver<ServerNotification> {
        &self.notifications
    }

    /// Acknowledge shutdown and send exit. The intentional exit status is not a request failure.
    pub fn shutdown(mut self, timeout: Duration) -> Result<(), Error> {
        let started = Instant::now();
        self.request::<lsp_types::request::Shutdown>(())?
            .wait(timeout)?;
        self.notify::<lsp_types::notification::Exit>(())?;
        while self.child.try_wait()?.is_none() {
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return Err(Error::Timeout);
            }
            thread::sleep(remaining.min(Duration::from_millis(5)));
        }
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        disconnect(&self.state, None);
        terminate(&mut self.child);
        // Wake a reader holding the last sender and a writer blocked in frame flush.
        #[cfg(unix)]
        pipe::interrupt(&mut self.shutdown);
        let (closed, _) = mpsc::sync_channel(0);
        self.out = Arc::new(closed);
        for worker in self.workers.drain(..).rev() {
            let _joined = worker.join();
            #[cfg(all(test, unix))]
            shutdown::joined(_joined.is_ok());
        }
    }
}

fn terminate(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

pub struct Pending<T> {
    id: u64,
    receiver: Receiver<Reply>,
    state: SharedState,
    out: std::sync::Weak<SyncSender<String>>,
    result: PhantomData<T>,
}

impl<T: serde::de::DeserializeOwned> Pending<T> {
    pub fn wait(self, timeout: Duration) -> Result<T, Error> {
        let reply = self
            .receiver
            .recv_timeout(timeout)
            .map_err(|error| match error {
                mpsc::RecvTimeoutError::Disconnected => Error::Closed,
                mpsc::RecvTimeoutError::Timeout => Error::Timeout,
            })??;
        Ok(serde_json::from_value(reply)?)
    }

    /// Cancel this request without waiting for the server.
    pub fn cancel(self) {
        drop(self);
    }
}

impl<T> Drop for Pending<T> {
    fn drop(&mut self) {
        self.cancellation().cancel(Error::Closed);
    }
}

impl<T> Pending<T> {
    fn cancellation(&self) -> Cancellation {
        Cancellation {
            id: self.id,
            state: Arc::clone(&self.state),
            out: self.out.clone(),
        }
    }
}

struct Cancellation {
    id: u64,
    state: SharedState,
    out: std::sync::Weak<SyncSender<String>>,
}

impl Cancellation {
    fn cancel(&self, reason: Error) {
        if self
            .state
            .lock()
            .expect("LSP state lock")
            .pending
            .remove(&self.id)
            .map(|sender| sender.try_send(Err(reason)))
            .is_some()
            && let Some(out) = self.out.upgrade()
        {
            let _ = enqueue(
                &out,
                json!({"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":self.id}}),
            );
        }
    }
}

fn enqueue(out: &SyncSender<String>, message: Value) -> Result<(), Error> {
    enqueue_with(out, message, || Err(Error::Busy))
}

fn enqueue_with(
    out: &SyncSender<String>,
    message: Value,
    mut wait: impl FnMut() -> Result<(), Error>,
) -> Result<(), Error> {
    #[cfg(all(test, unix))]
    shutdown::observe(&message);
    let mut message = serde_json::to_string(&message)?;
    if message.len() > frame::MAX_BODY_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "LSP message too large").into());
    }
    loop {
        match out.try_send(message) {
            Ok(()) => return Ok(()),
            Err(mpsc::TrySendError::Disconnected(_)) => return Err(Error::Closed),
            Err(mpsc::TrySendError::Full(unsent)) => {
                wait()?;
                message = unsent;
            }
        }
    }
}

fn disconnect(state: &SharedState, reason: Option<Error>) {
    let mut state = state.lock().expect("LSP state lock");
    state.closed = true;
    let mut reason = reason;
    for (_, pending) in state.pending.drain() {
        let _ = pending.try_send(Err(reason.take().unwrap_or(Error::Closed)));
    }
}

fn read_server(
    reader: &mut impl io::BufRead,
    state: &SharedState,
    out: &SyncSender<String>,
    events: &SyncSender<ServerNotification>,
) -> Result<(), Error> {
    while let Some(body) = frame::read_message(reader)? {
        let mut message: Value = serde_json::from_str(&body)?;
        let fields = message.as_object_mut().ok_or_else(invalid_message)?;
        if fields.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Err(invalid_message());
        }
        if fields.get("method").and_then(Value::as_str).is_some() {
            if let Some(id) = fields.remove("id") {
                enqueue(
                    out,
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unsupported client method"}}),
                )?;
            } else {
                match events.try_send(serde_json::from_value(message)?) {
                    Ok(()) => {}
                    Err(mpsc::TrySendError::Full(log)) if log.method == "window/logMessage" => {}
                    Err(_) => return Err(Error::Busy),
                }
            }
        } else {
            let id = fields
                .remove("id")
                .and_then(|id| id.as_u64())
                .ok_or_else(invalid_message)?;
            let reply = match (fields.remove("result"), fields.remove("error")) {
                (Some(result), None) => Ok(result),
                (None, Some(error)) => Err(Error::Remote {
                    code: error
                        .get("code")
                        .and_then(Value::as_i64)
                        .ok_or_else(invalid_message)?,
                    message: error
                        .get("message")
                        .and_then(Value::as_str)
                        .ok_or_else(invalid_message)?
                        .to_owned(),
                }),
                _ => return Err(invalid_message()),
            };
            if let Some(sender) = state.lock().expect("LSP state lock").pending.remove(&id) {
                let _ = sender.try_send(reply);
            }
        }
    }
    Ok(())
}

fn invalid_message() -> Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid LSP message").into()
}

#[cfg(all(test, unix))]
mod shutdown;
#[cfg(test)]
mod tests;
