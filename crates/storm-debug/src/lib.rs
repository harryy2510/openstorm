//! A bounded DAP stdio transport for the external JavaScript debugger.
//! Session operations belong off the UI thread.

use std::{
    collections::HashMap,
    ffi::OsString,
    io::{self, BufReader, BufWriter},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender},
    thread::{self, JoinHandle},
    time::Duration,
};

#[cfg(unix)]
use std::os::unix::net::UnixStream;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use storm_lsp::frame;

mod client;

pub use client::{
    Breakpoints, DebugCommand, DebugLaunch, DebugSession, DebugState, DebugStatus, MAX_BREAKPOINTS,
    MAX_SOURCES, MAX_WATCHES, SourceFrame, ValueRow,
};

const QUEUE_LIMIT: usize = 32;
const REQUEST_LIMIT: usize = 64;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Json(serde_json::Error),
    Protocol(&'static str),
    Busy,
    Timeout,
    Closed,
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
            Self::Protocol(message) => formatter.write_str(message),
            Self::Busy => formatter.write_str("debug adapter request queue is full"),
            Self::Timeout => formatter.write_str("debug adapter response timed out"),
            Self::Closed => formatter.write_str("debug adapter closed"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Debug, Deserialize)]
pub struct Message {
    pub seq: u64,
    #[serde(rename = "sessionId")]
    pub session: Option<String>,
    #[serde(flatten)]
    pub kind: MessageKind,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum MessageKind {
    Response {
        command: String,
        request_seq: u64,
        success: bool,
        message: Option<String>,
        #[serde(default)]
        body: Value,
    },
    Event {
        event: String,
        #[serde(default)]
        body: Value,
    },
    Request {
        command: String,
        #[serde(default)]
        arguments: Value,
    },
}

#[derive(Serialize)]
struct Outgoing<'a> {
    seq: u64,
    #[serde(rename = "sessionId", skip_serializing_if = "Option::is_none")]
    session: Option<&'a str>,
    #[serde(flatten)]
    fields: Value,
}

type ChannelResult = Result<Message, Error>;

/// A debug adapter process and its root and child sessions.
pub struct Session {
    child: Child,
    outbound: Option<SyncSender<String>>,
    inbound: Option<Receiver<ChannelResult>>,
    workers: Vec<JoinHandle<()>>,
    #[cfg(unix)]
    shutdown: [UnixStream; 2],
    pending: HashMap<u64, (Option<String>, String)>,
    next_seq: u64,
    _storage: Option<tempfile::TempDir>,
}

impl Session {
    /// Start a configured, pinned `flatSessionLauncher.js` with no port argument.
    pub fn start(node: &Path, adapter: &Path, project: &Path) -> Result<Self, Error> {
        Self::start_with_path(node, adapter, project, None)
    }

    /// Override PATH only for this adapter and its descendants.
    pub fn start_with_path(
        node: &Path,
        adapter: &Path,
        project: &Path,
        path: Option<OsString>,
    ) -> Result<Self, Error> {
        let storage = tempfile::Builder::new()
            .prefix("openstorm-dap-")
            .tempdir()?;
        let mut command = Command::new(node);
        command
            .arg(adapter.canonicalize()?)
            .current_dir(project)
            .env("TMPDIR", storage.path());
        if let Some(path) = path {
            command.env("PATH", path);
        }
        let mut session = Self::spawn(command)?;
        session._storage = Some(storage);
        Ok(session)
    }

    fn spawn(mut command: Command) -> Result<Self, Error> {
        command.stderr(Stdio::null());
        #[cfg(unix)]
        let (child, stdin, stdout, shutdown) = {
            use std::os::fd::OwnedFd;

            let (stdin, input) = UnixStream::pair()?;
            let (stdout, output) = UnixStream::pair()?;
            let shutdown = [stdin.try_clone()?, stdout.try_clone()?];
            let child = command
                .stdin(OwnedFd::from(input))
                .stdout(OwnedFd::from(output))
                .spawn()?;
            drop(command);
            (child, stdin, stdout, shutdown)
        };
        #[cfg(not(unix))]
        let (child, stdin, stdout) = {
            command.stdin(Stdio::piped()).stdout(Stdio::piped());
            let mut child = command.spawn()?;
            let stdout = child.stdout.take().expect("piped debug adapter stdout");
            let stdin = child.stdin.take().expect("piped debug adapter stdin");
            (child, stdin, stdout)
        };
        let (incoming, inbound) = mpsc::sync_channel(QUEUE_LIMIT);
        let (outbound, outgoing) = mpsc::sync_channel::<String>(QUEUE_LIMIT);
        let writer_errors = incoming.clone();

        let reader = thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let result = frame::read_message(&mut reader)
                    .map_err(Error::from)
                    .and_then(|frame| {
                        let frame = frame.ok_or(Error::Closed)?;
                        Ok(serde_json::from_str(&frame)?)
                    });
                let terminate = result.is_err();
                if incoming.send(result).is_err() || terminate {
                    break;
                }
            }
        });
        let writer = thread::spawn(move || {
            let mut writer = BufWriter::new(stdin);
            for frame in outgoing {
                if let Err(error) = frame::write_message(&mut writer, &frame) {
                    let _ = writer_errors.send(Err(error.into()));
                    break;
                }
            }
        });
        Ok(Self {
            child,
            outbound: Some(outbound),
            inbound: Some(inbound),
            workers: vec![reader, writer],
            #[cfg(unix)]
            shutdown,
            pending: HashMap::new(),
            next_seq: 0,
            _storage: None,
        })
    }

    pub fn initialize(&mut self, session: Option<&str>) -> Result<u64, Error> {
        self.request(
            session,
            "initialize",
            json!({
                "adapterID": "pwa-node",
                "clientID": "openstorm",
                "linesStartAt1": true,
                "columnsStartAt1": true,
                "pathFormat": "path"
            }),
        )
    }

    pub fn request(
        &mut self,
        session: Option<&str>,
        command: &str,
        arguments: Value,
    ) -> Result<u64, Error> {
        // A paused adapter can defer every evaluation until termination. Keep
        // outstanding replies routable and reserve one disconnect per target.
        let limit = if command == "disconnect" {
            REQUEST_LIMIT + client::MAX_TARGETS
        } else {
            REQUEST_LIMIT
        };
        if self.pending.len() >= limit {
            return Err(Error::Busy);
        }
        let seq = self.send(
            session,
            json!({
                "type": "request",
                "command": command,
                "arguments": arguments
            }),
        )?;
        self.pending
            .insert(seq, (session.map(str::to_owned), command.to_owned()));
        Ok(seq)
    }

    /// Reply to a standard adapter-initiated request on the same session.
    pub fn respond(&mut self, request: &Message, success: bool, body: Value) -> Result<(), Error> {
        let MessageKind::Request { command, .. } = &request.kind else {
            return Err(Error::Protocol(
                "DAP replies must refer to an adapter request",
            ));
        };
        self.send(
            request.session.as_deref(),
            json!({
                "type": "response",
                "command": command,
                "request_seq": request.seq,
                "success": success,
                "body": body
            }),
        )?;
        Ok(())
    }

    fn send(&mut self, session: Option<&str>, fields: Value) -> Result<u64, Error> {
        let seq = self.next_seq.checked_add(1).ok_or(Error::Closed)?;
        let frame = serde_json::to_string(&Outgoing {
            seq,
            session,
            fields,
        })?;
        self.outbound
            .as_ref()
            .ok_or(Error::Closed)?
            .try_send(frame)
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => Error::Busy,
                mpsc::TrySendError::Disconnected(_) => Error::Closed,
            })?;
        self.next_seq = seq;
        Ok(seq)
    }

    pub fn receive(&mut self, timeout: Duration) -> Result<Message, Error> {
        let message = self
            .inbound
            .as_ref()
            .ok_or(Error::Closed)?
            .recv_timeout(timeout)
            .map_err(|error| match error {
                mpsc::RecvTimeoutError::Disconnected => Error::Closed,
                mpsc::RecvTimeoutError::Timeout => Error::Timeout,
            })??;
        if let MessageKind::Response {
            command,
            request_seq,
            ..
        } = &message.kind
        {
            let matched = self
                .pending
                .get(request_seq)
                .is_some_and(|(session, expected)| {
                    session == &message.session && command == expected
                });
            if !matched {
                return Err(Error::Protocol(
                    "DAP response does not match an outstanding request",
                ));
            }
            self.pending.remove(request_seq);
        }
        Ok(message)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.outbound.take();
        self.inbound.take();
        // The adapter can retain Node handles after acknowledging disconnect.
        let _ = self.child.kill();
        let _ = self.child.wait();
        // A concurrent spawn can inherit the peer before close-on-exec is set.
        // Reaping our adapter alone then guarantees neither EOF nor a broken pipe.
        #[cfg(unix)]
        for stream in &self.shutdown {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::PathBuf, time::Instant};

    use super::*;

    const TIMEOUT: Duration = Duration::from_secs(8);

    #[test]
    fn interleaves_events_adapter_requests_and_out_of_order_session_responses() {
        let mut command = Command::new("python3");
        command.args(["-u", "-c", include_str!("mock_adapter.py")]);
        let mut adapter = Session::spawn(command).unwrap();
        let root = adapter.initialize(None).unwrap();
        let worker = adapter
            .request(Some("worker"), "threads", json!({}))
            .unwrap();

        let event = adapter.receive(TIMEOUT).unwrap();
        assert!(event.session.is_none());
        assert!(matches!(event.kind, MessageKind::Event { event, .. } if event == "initialized"));
        let request = adapter.receive(TIMEOUT).unwrap();
        assert_eq!(request.session.as_deref(), Some("worker"));
        assert!(
            matches!(&request.kind, MessageKind::Request { command, arguments }
            if command == "runInTerminal" && arguments["title"] == "fixture")
        );
        adapter.respond(&request, false, json!({})).unwrap();
        assert!(matches!(adapter.receive(TIMEOUT), Err(Error::Protocol(_))));
        let reply = adapter.receive(TIMEOUT).unwrap();
        assert_eq!(reply.session.as_deref(), Some("worker"));
        assert!(
            matches!(reply.kind, MessageKind::Response { request_seq, success: true, .. }
            if request_seq == worker)
        );
        let reply = adapter.receive(TIMEOUT).unwrap();
        assert!(reply.session.is_none());
        assert!(
            matches!(reply.kind, MessageKind::Response { request_seq, success: true, .. }
            if request_seq == root)
        );
        let event = adapter.receive(TIMEOUT).unwrap();
        assert_eq!(event.session.as_deref(), Some("worker"));
        assert!(matches!(event.kind, MessageKind::Event { event, .. } if event == "terminated"));
        assert!(matches!(adapter.receive(TIMEOUT), Err(Error::Closed)));
    }

    fn next_message(adapter: &mut Session, deadline: Instant, phase: &str) -> Message {
        let message = adapter
            .receive(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|error| panic!("{phase}: {error}, {:?}", adapter.pending));
        match &message.kind {
            MessageKind::Response { success: false, .. } => panic!("{phase}: {message:?}"),
            MessageKind::Event { event, .. } if event == "terminated" || event == "exited" => {
                panic!("{phase}: premature exit: {message:?}");
            }
            MessageKind::Request { command, .. } if command != "attachedChildSession" => {
                adapter.respond(&message, false, json!({})).unwrap();
            }
            _ => {}
        }
        message
    }

    fn initialize(adapter: &mut Session, session: Option<&str>, deadline: Instant) {
        let request = adapter.initialize(session).unwrap();
        let mut capabilities = false;
        let mut initialized = false;
        while !(capabilities && initialized) {
            let message = next_message(adapter, deadline, "initialization");
            match message.kind {
                MessageKind::Response {
                    request_seq, body, ..
                } if request_seq == request => {
                    assert_eq!(body["supportsConfigurationDoneRequest"], true);
                    capabilities = true;
                }
                MessageKind::Event { event, .. } if event == "initialized" => {
                    assert_eq!(message.session.as_deref(), session);
                    initialized = true;
                }
                _ => {}
            }
        }
    }

    fn stop_node_child(adapter: &mut Session, program: &Path) -> String {
        let deadline = Instant::now() + TIMEOUT;
        let config = loop {
            let message = next_message(adapter, deadline, "child announcement");
            if let MessageKind::Request { command, arguments } = message.kind
                && command == "attachedChildSession"
            {
                break arguments["config"].clone();
            }
        };
        let worker = config["sessionId"]
            .as_str()
            .expect("child session ID")
            .to_owned();
        let id = Some(worker.as_str());
        initialize(adapter, id, deadline);
        adapter.request(id, "attach", config).unwrap();

        // js-debug installs stopOnEntry asynchronously. Its launch blocker waits
        // for configured breakpoints, and attach itself waits for configurationDone.
        let breakpoint = adapter
            .request(
                id,
                "setBreakpoints",
                json!({"source": {"path": program}, "breakpoints": [{"line": 1}]}),
            )
            .unwrap();
        while adapter.pending.contains_key(&breakpoint) {
            next_message(adapter, deadline, "entry breakpoint");
        }
        adapter.request(id, "configurationDone", json!({})).unwrap();
        loop {
            let message = next_message(adapter, deadline, "child stop");
            if let MessageKind::Event { event, body } = message.kind
                && event == "stopped"
            {
                assert_eq!(message.session.as_deref(), id);
                assert!(body["threadId"].is_number());
                return worker;
            }
        }
    }

    #[test]
    fn child_waits_for_both_initialize_signals_and_the_entry_breakpoint() {
        for order in ["event-first", "response-first"] {
            let mut command = Command::new("python3");
            command.args(["-u", "-c", include_str!("mock_adapter.py"), order]);
            let mut adapter = Session::spawn(command).unwrap();
            let worker = stop_node_child(&mut adapter, Path::new("fixture.js"));
            assert_eq!(worker, "worker");
        }
    }

    #[test]
    #[ignore = "requires the pinned js-debug stdio bundle and a local Node debugger socket"]
    fn js_debug_initializes_routes_a_node_child_and_disconnects() {
        let bundle = std::env::var_os("OPENSTORM_JS_DEBUG")
            .map(PathBuf::from)
            .expect("set OPENSTORM_JS_DEBUG to the pinned flatSessionLauncher.js");
        let project = tempfile::tempdir().unwrap();
        let program = project.path().join("fixture.js");
        fs::write(&program, "const answer = 42;\nconsole.log(answer);\n").unwrap();
        let mut adapter = Session::start(Path::new("node"), &bundle, project.path()).unwrap();
        let storage = adapter._storage.as_ref().unwrap().path().to_path_buf();

        initialize(&mut adapter, None, Instant::now() + TIMEOUT);
        adapter
            .request(
                None,
                "launch",
                json!({
                    "type": "pwa-node",
                    "request": "launch",
                    "cwd": project.path(),
                    "program": program,
                    "console": "internalConsole",
                    "stopOnEntry": true
                }),
            )
            .unwrap();
        adapter
            .request(None, "configurationDone", json!({}))
            .unwrap();
        let worker = stop_node_child(&mut adapter, &program);

        let arguments = json!({"terminateDebuggee": true});
        let worker = adapter
            .request(Some(&worker), "disconnect", arguments.clone())
            .unwrap();
        let root = adapter.request(None, "disconnect", arguments).unwrap();
        let mut closed_worker = false;
        let mut closed_root = false;
        let deadline = Instant::now() + TIMEOUT;
        while !(closed_worker && closed_root) {
            let message = adapter
                .receive(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            if let MessageKind::Response {
                request_seq,
                success,
                body,
                ..
            } = message.kind
            {
                assert!(success, "{body}");
                closed_worker |= request_seq == worker;
                closed_root |= request_seq == root;
            }
        }
        drop(adapter);
        assert!(!storage.exists());
    }
}
