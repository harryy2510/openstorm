//! Owns the active js-debug launch and drives the root and attached child sessions.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Error, Message, MessageKind, Session};

mod console;

pub const MAX_SOURCES: usize = 32;
pub const MAX_BREAKPOINTS: usize = 256;
pub(super) const MAX_TARGETS: usize = 16;
const MAX_ROWS: usize = 100;
const MAX_SCOPES: usize = 4;
pub const MAX_WATCHES: usize = 16;
const MAX_CONSOLE_LINES: usize = 1000;
const MAX_TEXT: usize = 1024;
const POLL: Duration = Duration::from_millis(40);
const READY_TIMEOUT: Duration = Duration::from_secs(30);
// A cold Chrome start can consume the default 10 s before the first page
// appears. Leave time for session setup within the 30 s readiness window.
const CHROME_LAUNCH_TIMEOUT_MS: u64 = 20_000;
const STOP_TIMEOUT: Duration = Duration::from_secs(3);

pub type Breakpoints = BTreeMap<PathBuf, BTreeSet<u32>>;

#[derive(Clone, Debug)]
pub enum DebugLaunch {
    Node {
        program: PathBuf,
        arguments: Vec<String>,
    },
    Chrome {
        url: String,
        executable: Option<PathBuf>,
        arguments: Vec<String>,
    },
}

impl DebugLaunch {
    fn arguments(&self, project: &Path, node: &Path) -> io::Result<Value> {
        let project = protocol_path(project)?;
        Ok(match self {
            Self::Node { program, arguments } => json!({
                "type": "pwa-node", "request": "launch", "cwd": project, "program": protocol_path(program)?,
                "args": arguments, "console": "internalConsole", "__workspaceFolder": project,
                "pauseForSourceMap": true, "stopOnEntry": true, "runtimeExecutable": protocol_path(node)?
            }),
            Self::Chrome {
                url,
                executable,
                arguments,
            } => json!({
                "type": "pwa-chrome", "request": "launch", "cwd": project, "webRoot": project,
                "url": url, "runtimeExecutable": executable.as_deref().map(protocol_path).transpose()?, "runtimeArgs": arguments,
                "timeout": CHROME_LAUNCH_TIMEOUT_MS,
                "userDataDir": true, "cleanUp": "wholeBrowser", "__workspaceFolder": project
            }),
        })
    }
}

fn protocol_path(path: &Path) -> io::Result<&str> {
    path.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "JavaScript debugging requires UTF-8 paths",
        )
    })
}

#[derive(Clone, Debug)]
pub enum DebugCommand {
    SetBreakpoints(Breakpoints),
    Resume,
    StepOver,
    StepInto,
    StepOut,
    Watch(Vec<String>),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DebugStatus {
    #[default]
    Starting,
    Running,
    Paused,
    Stopped,
    Failed(String),
}

#[derive(Clone, Debug, Deserialize)]
pub struct SourceFrame {
    id: u64,
    pub name: String,
    #[serde(default)]
    source: Source,
    pub line: u32,
    pub column: u32,
}

impl SourceFrame {
    /// Display metadata. A positive DAP sourceReference overrides even an absolute path.
    pub fn path(&self) -> Option<&Path> {
        self.source.path.as_deref()
    }

    pub fn is_adapter_source(&self) -> bool {
        self.source.source_reference > 0
    }

    pub fn disk_path(&self) -> Option<&Path> {
        self.path()
            .filter(|path| !self.is_adapter_source() && path.is_absolute())
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
struct Source {
    path: Option<PathBuf>,
    #[serde(default, rename = "sourceReference")]
    source_reference: i64,
}

#[derive(Clone, Debug)]
pub struct ValueRow {
    pub name: String,
    pub value: String,
}

#[derive(Clone, Debug, Default)]
pub struct DebugState {
    pub revision: u64,
    pub pause_revision: u64,
    pub watch_revision: u64,
    pub status: DebugStatus,
    pub frames: Vec<SourceFrame>,
    pub variables: Vec<ValueRow>,
    pub watches: Vec<ValueRow>,
    pub console: VecDeque<Arc<str>>,
}

type QueuedStep = (DebugCommand, u64);

/// A debug launch owns its debuggee until Stop or the project closes.
pub struct DebugSession {
    commands: mpsc::SyncSender<QueuedStep>,
    settings: Arc<Mutex<Settings>>,
    stop: mpsc::SyncSender<()>,
    changed: async_channel::Receiver<()>,
    state: Arc<Mutex<DebugState>>,
}

#[derive(Default)]
struct Settings {
    breakpoints: Option<Breakpoints>,
    watches: Option<(u64, Vec<String>)>,
    #[cfg(feature = "test-support")]
    hold_watches: bool,
}

impl DebugSession {
    pub fn start(
        node: PathBuf,
        adapter: PathBuf,
        project: PathBuf,
        launch: DebugLaunch,
        breakpoints: Breakpoints,
    ) -> io::Result<Self> {
        Self::start_with_path(node, adapter, project, launch, breakpoints, None)
    }

    /// Pass the resolved Node shim unchanged and scope PATH to its process tree.
    pub fn start_with_path(
        node: PathBuf,
        adapter: PathBuf,
        project: PathBuf,
        launch: DebugLaunch,
        breakpoints: Breakpoints,
        path: Option<OsString>,
    ) -> io::Result<Self> {
        let arguments = launch.arguments(&project, &node)?;
        let state = Arc::new(Mutex::new(DebugState::default()));
        let (commands, inbox) = mpsc::sync_channel(16);
        let settings = Arc::new(Mutex::new(Settings::default()));
        let inbox_settings = Arc::clone(&settings);
        let (stop, stop_signal) = mpsc::sync_channel(1);
        let (changed, notifications) = async_channel::bounded(1);
        let publish = Publish {
            state: state.clone(),
            changed,
        };
        thread::Builder::new()
            .name("openstorm-debug".into())
            .spawn(move || {
                let result = if matches!(stop_signal.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                    let session = Session::start_with_path(&node, &adapter, &project, path);
                    session.and_then(|mut adapter| {
                        let mut client =
                            Client::new(&mut adapter, &publish, arguments, breakpoints);
                        let result = client.run(inbox, inbox_settings, stop_signal);
                        result.and(client.disconnect())
                    })
                } else {
                    Ok(())
                };
                publish.update(|state| {
                    state.status = result.map_or_else(
                        |error| DebugStatus::Failed(error.to_string()),
                        |()| DebugStatus::Stopped,
                    );
                    state.frames.clear();
                    state.variables.clear();
                    state.watches.clear();
                });
            })?;
        Ok(Self {
            commands,
            settings,
            stop,
            changed: notifications,
            state,
        })
    }

    pub fn send(&self, command: DebugCommand) -> Result<(), Error> {
        self.submit(command, None)
    }

    /// The panel can still show the previous pause while its refresh is pending.
    pub fn send_at_pause(&self, command: DebugCommand, revision: u64) -> Result<(), Error> {
        self.submit(command, Some(revision))
    }

    fn submit(&self, command: DebugCommand, displayed: Option<u64>) -> Result<(), Error> {
        match command {
            DebugCommand::SetBreakpoints(breakpoints) => {
                self.settings
                    .lock()
                    .expect("debug settings lock")
                    .breakpoints = Some(breakpoints);
            }
            DebugCommand::Watch(watches) => {
                self.select_watches(watches);
            }
            command => {
                // A sibling can become visible before the worker drains this command.
                let revision = match displayed {
                    Some(revision) => revision,
                    None => self.state.lock().expect("debug state lock").pause_revision,
                };
                self.commands
                    .try_send((command, revision))
                    .map_err(|error| match error {
                        mpsc::TrySendError::Full(_) => Error::Busy,
                        mpsc::TrySendError::Disconnected(_) => Error::Closed,
                    })?;
            }
        }
        Ok(())
    }

    /// Invalidate old results before a remove and re-add can coalesce.
    pub fn select_watches(&self, watches: Vec<String>) -> u64 {
        let mut settings = self.settings.lock().expect("debug settings lock");
        let revision = accept_watches(&self.state);
        settings.watches = Some((revision, watches));
        revision
    }

    #[cfg(feature = "test-support")]
    pub fn hold_watch_drain(&self, hold: bool) {
        self.settings.lock().unwrap().hold_watches = hold;
    }

    pub fn stop(&self) {
        let _ = self.stop.try_send(());
    }

    pub fn notifications(&self) -> async_channel::Receiver<()> {
        self.changed.clone()
    }

    pub fn changes_since(&self, revision: Option<u64>) -> Option<DebugState> {
        let state = self.state.lock().expect("debug state lock");
        (revision != Some(state.revision)).then(|| state.clone())
    }
}

fn accept_watches(state: &Mutex<DebugState>) -> u64 {
    let mut state = state.lock().expect("debug state lock");
    state.watch_revision += 1;
    state.watches.clear();
    state.revision += 1;
    state.watch_revision
}

impl Drop for DebugSession {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Publish {
    state: Arc<Mutex<DebugState>>,
    changed: async_channel::Sender<()>,
}

impl Publish {
    fn update(&self, update: impl FnOnce(&mut DebugState)) {
        let mut state = self.state.lock().expect("debug state lock");
        update(&mut state);
        state.revision += 1;
        let _ = self.changed.try_send(());
    }

    fn watch(&self, revision: u64, expression: String, result: &str) {
        let mut state = self.state.lock().expect("debug state lock");
        // A submission can race the worker even after is_current.
        if state.watch_revision == revision {
            state.watches.push(ValueRow {
                name: expression,
                value: shorten(result).into(),
            });
            state.revision += 1;
            let _ = self.changed.try_send(());
        }
    }

    fn console(&self, output: &str) {
        let rows = console::prepare(output);
        self.update(|state| {
            let excess = (state.console.len() + rows.len()).saturating_sub(MAX_CONSOLE_LINES);
            state.console.drain(..excess);
            state.console.extend(rows);
        });
    }
}

fn shorten(text: &str) -> &str {
    &text[..text.floor_char_boundary(MAX_TEXT)]
}

#[derive(Default)]
struct Target {
    stop: Option<Stop>,
    initialized: bool,
    capabilities: bool,
    attach: Option<Value>,
    configured: bool,
    configuration_sent: bool,
    ready: bool,
    replacement: Option<Replacement>,
    acknowledged: Breakpoints,
    bindings: BTreeMap<PathBuf, HashMap<i64, Binding>>,
    dirty: VecDeque<PathBuf>,
}

struct Binding {
    line: u32,
    verified: bool,
}

fn report_breakpoint(
    publish: &Publish,
    session: Option<&str>,
    path: &Path,
    line: u32,
    verified: bool,
    point: &Value,
) {
    let target = session.unwrap_or("root");
    let target = &target[..target.floor_char_boundary(128)];
    let file = path.to_string_lossy();
    let file = &file[file.ceil_char_boundary(file.len().saturating_sub(512))..];
    let status = if verified { "verified" } else { "unverified" };
    let reason = point["message"]
        .as_str()
        .filter(|text| !text.is_empty())
        .or_else(|| point["reason"].as_str())
        .unwrap_or_default();
    let mut row = format!("[{target}] {file}:{line} {status}");
    if !reason.is_empty() {
        row.push_str(" - ");
        row.push_str(shorten(reason));
    }
    publish.console(&row.replace(['\r', '\n'], " "));
}

struct Replacement {
    seq: u64,
    path: PathBuf,
    lines: BTreeSet<u32>,
}

impl Target {
    fn select(&mut self, desired: &Breakpoints) {
        // Keep a waiting source ahead of later edits, even if the first
        // source keeps failing. Read its latest lines only when sending.
        let mut paths: BTreeSet<_> = self.acknowledged.keys().chain(desired.keys()).collect();
        if let Some(sent) = &self.replacement {
            paths.remove(&sent.path);
        }
        self.dirty.retain(|path| paths.remove(path));
        self.dirty.extend(paths.into_iter().cloned());
        if let Some(sent) = &self.replacement {
            // An edit before rejection does not retry the same request.
            // A different selection must follow even if it matches the
            // previously acknowledged lines and this request succeeds.
            let pending = (!sent.lines.is_empty()).then_some(&sent.lines);
            if desired.get(&sent.path) != pending {
                self.dirty.push_back(sent.path.clone());
            }
        }
    }

    fn settle(&mut self, success: bool, body: &Value, session: Option<&str>, publish: &Publish) {
        let sent = self.replacement.take().expect("matched replacement");
        if !success {
            return;
        }
        self.bindings.remove(&sent.path);
        if sent.lines.is_empty() {
            self.acknowledged.remove(&sent.path);
            return;
        }

        // DAP returns one result per submitted line, in request order.
        // An unverified line is still part of the accepted replacement.
        let mut bindings = HashMap::new();
        for (&line, point) in sent.lines.iter().zip(array(body, "breakpoints")) {
            let Some(verified) = point["verified"].as_bool() else {
                continue;
            };
            if !verified {
                report_breakpoint(publish, session, &sent.path, line, false, point);
            }
            if let Some(id) = point["id"].as_i64() {
                bindings.insert(id, Binding { line, verified });
            }
        }
        if !bindings.is_empty() {
            self.bindings.insert(sent.path.clone(), bindings);
        }
        self.acknowledged.insert(sent.path, sent.lines);
    }

    fn changed(&mut self, point: &Value, session: Option<&str>, publish: &Publish) {
        let Some(id) = point["id"].as_i64() else {
            return;
        };
        let Some(verified) = point["verified"].as_bool() else {
            return;
        };
        for (path, bindings) in &mut self.bindings {
            let Some(binding) = bindings.get_mut(&id) else {
                continue;
            };
            if binding.verified != verified {
                binding.verified = verified;
                let line = point["line"]
                    .as_u64()
                    .and_then(|line| u32::try_from(line).ok())
                    .filter(|&line| line > 0)
                    .unwrap_or(binding.line);
                report_breakpoint(publish, session, path, line, verified, point);
            }
            break;
        }
    }

    fn next_source(&mut self, desired: &Breakpoints) -> Option<PathBuf> {
        let known = &self.acknowledged;
        let changed = |path: &PathBuf| known.get(path) != desired.get(path);
        self.dirty.retain(changed);
        // Reserve room for one full selection alongside rejected removals.
        // Never forget an accepted source to make room. Try reductions even
        // if earlier work cannot fit, then reconsider the waiting additions.
        let total: usize = known.values().map(BTreeSet::len).sum();
        let index = self.dirty.iter().position(|path| {
            let Some(lines) = desired.get(path) else {
                return true;
            };
            let old = known.get(path);
            (old.is_some() || known.len() < 2 * MAX_SOURCES)
                && total - old.map_or(0, BTreeSet::len) + lines.len() <= 2 * MAX_BREAKPOINTS
        })?;
        self.dirty.remove(index)
    }
}

// A stop keeps its original order even when we inspect it again.
#[derive(Clone, Copy)]
struct Stop {
    id: u64,
    thread: u64,
}

struct Pause {
    target: Option<String>,
    stop: Stop,
    frame: Option<u64>,
    revision: u64,
    scope_lengths: [usize; MAX_SCOPES],
}

enum Reply {
    Initialize,
    Launch,
    ConfigurationDone,
    Breakpoints,
    Entry(u64),
    Step(u64),
    Stack(u64),
    Scopes(u64),
    Variables(u64, usize),
    Watch {
        pause: u64,
        watch: u64,
        expression: String,
    },
}

struct Client<'a> {
    adapter: &'a mut Session,
    publish: &'a Publish,
    launch: Value,
    targets: HashMap<Option<String>, Target>,
    replies: HashMap<u64, Reply>,
    breakpoints: Breakpoints,
    pause: Option<Pause>,
    pause_revision: u64,
    watch_revision: u64,
    watches: Vec<String>,
    ended: bool,
}

impl<'a> Client<'a> {
    fn new(
        adapter: &'a mut Session,
        publish: &'a Publish,
        launch: Value,
        breakpoints: Breakpoints,
    ) -> Self {
        Self {
            adapter,
            publish,
            launch,
            targets: HashMap::new(),
            replies: HashMap::new(),
            breakpoints: bound_breakpoints(breakpoints, publish),
            pause: None,
            pause_revision: 0,
            watch_revision: 0,
            watches: Vec::new(),
            ended: false,
        }
    }

    fn run(
        &mut self,
        commands: mpsc::Receiver<QueuedStep>,
        settings: Arc<Mutex<Settings>>,
        stop: mpsc::Receiver<()>,
    ) -> Result<(), Error> {
        self.initialize(None, None)?;
        let deadline = Instant::now() + READY_TIMEOUT;
        let mut step = None;
        while !self.ended && matches!(stop.try_recv(), Err(mpsc::TryRecvError::Empty)) {
            if self.targets.get(&None).is_none_or(|target| !target.ready)
                && Instant::now() > deadline
            {
                return Err(Error::Timeout);
            }
            self.drain_settings(&settings);
            self.drain_step(&commands, &mut step);
            match self.adapter.receive(POLL) {
                Ok(message) => self.message(message)?,
                Err(Error::Timeout) => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn drain_settings(&mut self, settings: &Mutex<Settings>) {
        let (breakpoints, watches) = {
            let mut pending = settings.lock().expect("debug settings lock");
            #[cfg(feature = "test-support")]
            if pending.hold_watches {
                return;
            }
            (pending.breakpoints.take(), pending.watches.take())
        };
        if let Some(breakpoints) = breakpoints
            && let Err(error) = self.command(DebugCommand::SetBreakpoints(breakpoints))
        {
            self.publish.console(&error.to_string());
        }
        if let Some((revision, watches)) = watches
            && let Err(error) = self.select_watches(revision, watches)
        {
            self.publish.console(&error.to_string());
        }
    }

    fn drain_step(&mut self, inbox: &mpsc::Receiver<QueuedStep>, step: &mut Option<QueuedStep>) {
        if step.is_none() {
            *step = inbox.try_recv().ok();
        }
        self.dispatch_step(step);
    }

    fn dispatch_step(&mut self, step: &mut Option<QueuedStep>) {
        if step
            .as_ref()
            .is_some_and(|(_, revision)| !self.is_paused(*revision))
        {
            *step = None;
        }
        let setting_breakpoints = self
            .pause
            .as_ref()
            .and_then(|pause| self.targets.get(&pause.target))
            .is_some_and(|target| target.replacement.is_some());
        if !setting_breakpoints
            && let Some((command, _)) = step.take()
            && let Err(error) = self.command(command)
        {
            self.publish.console(&error.to_string());
        }
    }

    fn initialize(&mut self, target: Option<String>, attach: Option<Value>) -> Result<(), Error> {
        if self.targets.contains_key(&target) {
            return Ok(());
        }
        if self.targets.len() >= MAX_TARGETS {
            return Err(Error::Protocol("too many JavaScript debug targets"));
        }
        let seq = self.adapter.initialize(target.as_deref())?;
        self.replies.insert(seq, Reply::Initialize);
        self.targets.insert(
            target,
            Target {
                attach,
                ..Target::default()
            },
        );
        Ok(())
    }

    fn request(
        &mut self,
        target: Option<&str>,
        command: &str,
        body: Value,
        reply: Reply,
    ) -> Result<(), Error> {
        let seq = self.adapter.request(target, command, body)?;
        self.replies.insert(seq, reply);
        Ok(())
    }

    fn configure(&mut self, session: Option<String>) -> Result<(), Error> {
        let Some(target) = self.targets.get_mut(&session) else {
            return Ok(());
        };
        if !(target.initialized && target.capabilities) || target.configured {
            return Ok(());
        }
        let (command, configuration) = target.attach.take().map_or_else(
            || ("launch", self.launch.clone()),
            |config| ("attach", config),
        );
        let id = session.as_deref();
        self.request(id, command, configuration, Reply::Launch)?;
        let target = self
            .targets
            .get_mut(&session)
            .expect("target was registered");
        target.configured = true;
        target.select(&self.breakpoints);
        self.update_breakpoints(&session)
    }

    fn update_breakpoints(&mut self, session: &Option<String>) -> Result<(), Error> {
        let Some(target) = self.targets.get_mut(session) else {
            return Ok(());
        };
        if !target.configured || target.replacement.is_some() {
            return Ok(());
        }
        let id = session.as_deref();
        if let Some(path) = target.next_source(&self.breakpoints) {
            let lines = self.breakpoints.get(&path).cloned().unwrap_or_default();
            let seq = set_breakpoints(self.adapter, id, &path, &lines)?;
            self.replies.insert(seq, Reply::Breakpoints);
            target.replacement = Some(Replacement { seq, path, lines });
            return Ok(());
        }
        if !target.dirty.is_empty() {
            self.publish.console(
                "Breakpoint capacity reached after rejected updates. Edit again after clearing.",
            );
        }
        if !target.configuration_sent {
            target.configuration_sent = true;
            self.request(id, "configurationDone", json!({}), Reply::ConfigurationDone)?;
        }
        Ok(())
    }

    fn message(&mut self, message: Message) -> Result<(), Error> {
        let session = message.session.clone();
        match message.kind {
            MessageKind::Request {
                ref command,
                ref arguments,
            } if command == "attachedChildSession" => {
                let config = arguments["config"].clone();
                let id = config["sessionId"]
                    .as_str()
                    .ok_or(Error::Protocol("JavaScript debug child has no session ID"))?
                    .to_owned();
                self.initialize(Some(id), Some(config))?;
            }
            MessageKind::Request { .. } => self.adapter.respond(&message, false, json!({}))?,
            MessageKind::Event { event, body } => self.event(session, &event, body)?,
            MessageKind::Response {
                request_seq,
                success,
                message,
                body,
                ..
            } => {
                let reply = self.replies.remove(&request_seq);
                // Retire the request even when its suspension or watch list is gone.
                if let Some(reply) = &reply
                    && !self.is_current(reply, &session)
                {
                    return Ok(());
                }
                if matches!(reply, Some(Reply::Breakpoints)) {
                    let Some(target) = self.targets.get_mut(&session) else {
                        return Ok(());
                    };
                    // A terminated child may have been replaced under the same ID.
                    if target.replacement.as_ref().map(|sent| sent.seq) != Some(request_seq) {
                        return Ok(());
                    }
                    target.settle(success, &body, session.as_deref(), self.publish);
                    self.update_breakpoints(&session)?;
                }
                if success {
                    self.response(session, reply, body)?;
                } else {
                    let error = message
                        .or_else(|| {
                            body.pointer("/error/format")
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                        })
                        .unwrap_or_else(|| "JavaScript debug adapter rejected the request".into());
                    if matches!(
                        reply,
                        Some(Reply::Initialize | Reply::Launch | Reply::ConfigurationDone)
                    ) {
                        return Err(io::Error::other(error).into());
                    }
                    if let Some(Reply::Step(_)) = reply {
                        let line = error.lines().find(|line| !line.is_empty());
                        self.publish.console(line.unwrap_or("Resume rejected"));
                    } else if let Some(Reply::Watch { expression, .. }) = reply {
                        self.publish.watch(self.watch_revision, expression, &error);
                    } else {
                        self.publish.console(&error);
                    }
                }
            }
        }
        Ok(())
    }

    fn event(&mut self, session: Option<String>, event: &str, body: Value) -> Result<(), Error> {
        match event {
            "breakpoint" if body["reason"] == "changed" => {
                if let Some(target) = self.targets.get_mut(&session) {
                    target.changed(&body["breakpoint"], session.as_deref(), self.publish);
                }
            }
            "initialized" => {
                if let Some(target) = self.targets.get_mut(&session) {
                    target.initialized = true;
                }
                self.configure(session)?;
            }
            "output" => {
                if body["category"].as_str() != Some("telemetry")
                    && let Some(output) = body["output"].as_str()
                {
                    self.publish.console(output);
                }
            }
            "stopped" => {
                let Some(thread) = body["threadId"].as_u64() else {
                    return Ok(());
                };
                let Some(target) = self.targets.get_mut(&session) else {
                    return Ok(());
                };
                // js-debug binds mapped Node breakpoints before its initial entry stop.
                // Resume that internal stop while preserving user breakpoints and steps.
                if self.launch["type"] == "pwa-node"
                    && body["reason"] == "entry"
                    && array(&body, "hitBreakpointIds").next().is_none()
                {
                    return self.request(
                        session.as_deref(),
                        "continue",
                        json!({"threadId": thread}),
                        Reply::Entry(self.pause_revision),
                    );
                }
                let stop = Stop {
                    id: self.pause_revision + 1,
                    thread,
                };
                target.stop = Some(stop);
                self.inspect_stop(session, stop)?;
            }
            "continued" | "thread" if event == "continued" || body["reason"] == "exited" => {
                let all = event == "continued" && body["allThreadsContinued"] != false;
                let thread = body["threadId"].as_u64();
                if let Some(stop) = self.stop_for(&session)
                    && (all || thread == Some(stop.thread))
                {
                    self.retire(&session)?;
                }
            }
            "terminated" | "exited" if session.is_none() => self.ended = true,
            "terminated" => {
                self.targets.remove(&session);
                self.retire(&session)?;
            }
            _ => (),
        }
        Ok(())
    }

    fn response(
        &mut self,
        session: Option<String>,
        reply: Option<Reply>,
        body: Value,
    ) -> Result<(), Error> {
        match reply {
            Some(Reply::Initialize) => {
                if let Some(target) = self.targets.get_mut(&session) {
                    target.capabilities = true;
                }
                self.configure(session)?;
            }
            Some(Reply::ConfigurationDone) => {
                if let Some(target) = self.targets.get_mut(&session) {
                    target.ready = true;
                }
            }
            Some(Reply::Launch) if self.pause.is_none() => self.running(),
            // Even a single-thread continue resumes the thread we requested.
            // is_current already excluded later stops that reused its thread ID.
            Some(Reply::Step(_)) => self.retire(&session)?,
            Some(Reply::Stack(revision)) => {
                let frames: Vec<SourceFrame> = array(&body, "stackFrames")
                    .take(MAX_ROWS)
                    .filter_map(|row| SourceFrame::deserialize(row).ok())
                    .collect();
                let frame = frames.first().map(|frame| frame.id);
                self.pause.as_mut().expect("checked paused").frame = frame;
                self.publish.update(|state| state.frames = frames);
                if let Some(frame) = frame {
                    self.request(
                        session.as_deref(),
                        "scopes",
                        json!({"frameId": frame}),
                        Reply::Scopes(revision),
                    )?;
                    self.evaluate_watches()?;
                }
            }
            Some(Reply::Scopes(revision)) => {
                for (scope, reference) in array(&body, "scopes")
                    .filter(|scope| scope["expensive"] != true)
                    .filter_map(|scope| scope["variablesReference"].as_u64())
                    .filter(|reference| *reference > 0)
                    .take(MAX_SCOPES)
                    .enumerate()
                {
                    self.request(
                        session.as_deref(),
                        "variables",
                        json!({"variablesReference": reference, "count": MAX_ROWS}),
                        Reply::Variables(revision, scope),
                    )?;
                }
            }
            Some(Reply::Variables(_, scope)) => {
                // Earlier replies can only push rows out of the visible prefix.
                // Keep their lengths, never the displaced rows or response bodies.
                let pause = self.pause.as_mut().expect("checked paused");
                let preceding: usize = pause.scope_lengths[..scope].iter().sum();
                let start = preceding.min(MAX_ROWS);
                let rows: Vec<_> = array(&body, "variables")
                    .take(MAX_ROWS - start)
                    .filter_map(|row| {
                        Some(ValueRow {
                            name: shorten(row["name"].as_str()?).into(),
                            value: shorten(row["value"].as_str()?).into(),
                        })
                    })
                    .collect();
                pause.scope_lengths[scope] = rows.len();
                self.publish.update(|state| {
                    state.variables.truncate(MAX_ROWS - rows.len());
                    state.variables.splice(start..start, rows);
                });
            }
            Some(Reply::Watch { expression, .. }) => {
                if let Some(result) = body["result"].as_str() {
                    self.publish.watch(self.watch_revision, expression, result);
                }
            }
            _ => (),
        }
        Ok(())
    }

    fn is_current(&self, reply: &Reply, session: &Option<String>) -> bool {
        match reply {
            Reply::Entry(revision) => {
                self.pause_revision == *revision && self.targets.contains_key(session)
            }
            Reply::Step(id) => self.stop_for(session).is_some_and(|stop| stop.id == *id),
            Reply::Stack(pause) | Reply::Scopes(pause) | Reply::Variables(pause, _) => {
                self.is_paused(*pause)
            }
            Reply::Watch { pause, watch, .. } => {
                self.is_paused(*pause) && *watch == self.watch_revision
            }
            _ => true,
        }
    }

    fn is_paused(&self, revision: u64) -> bool {
        self.pause
            .as_ref()
            .is_some_and(|pause| pause.revision == revision)
    }

    fn stop_for(&self, session: &Option<String>) -> Option<Stop> {
        self.targets.get(session)?.stop
    }

    fn retire(&mut self, session: &Option<String>) -> Result<(), Error> {
        if let Some(target) = self.targets.get_mut(session) {
            target.stop = None;
        }
        if self.pause.as_ref().is_none_or(|p| &p.target != session) {
            return Ok(());
        }
        let newest = self
            .targets
            .iter()
            .filter_map(|(id, target)| target.stop.map(|stop| (id, stop)))
            .max_by_key(|(_, stop)| stop.id);
        if let Some((id, stop)) = newest {
            self.inspect_stop(id.clone(), stop)?;
        } else {
            self.running();
        }
        Ok(())
    }

    fn inspect_stop(&mut self, session: Option<String>, stop: Stop) -> Result<(), Error> {
        // Inspection replies belong to this selection, even on a return to the same stop.
        self.pause_revision += 1;
        let revision = self.pause_revision;
        self.pause = Some(Pause {
            target: session.clone(),
            stop,
            frame: None,
            revision,
            scope_lengths: [0; MAX_SCOPES],
        });
        self.publish.update(|state| {
            state.status = DebugStatus::Paused;
            state.pause_revision = revision;
            state.frames.clear();
            state.variables.clear();
            state.watches.clear();
        });
        self.request(
            session.as_deref(),
            "stackTrace",
            json!({"threadId": stop.thread, "levels": MAX_ROWS}),
            Reply::Stack(revision),
        )
    }

    fn running(&mut self) {
        self.pause = None;
        self.publish.update(|state| {
            state.status = DebugStatus::Running;
            state.frames.clear();
            state.variables.clear();
            state.watches.clear();
        });
    }

    fn select_watches(&mut self, revision: u64, watches: Vec<String>) -> Result<(), Error> {
        self.watch_revision = revision;
        self.watches = watches
            .into_iter()
            .filter(|expression| !expression.trim().is_empty() && expression.len() <= MAX_TEXT)
            .take(MAX_WATCHES)
            .collect();
        let _ = self.publish.changed.try_send(());
        self.evaluate_watches()
    }

    fn evaluate_watches(&mut self) -> Result<(), Error> {
        let Some(pause) = &self.pause else {
            return Ok(());
        };
        let Some(frame) = pause.frame else {
            return Ok(());
        };
        let target = pause.target.clone();
        let revision = pause.revision;
        let watch = self.watch_revision;
        for expression in self.watches.clone() {
            // A stack reply can arrive before the next settings drain.
            let state = self.publish.state.lock().expect("debug state lock");
            if state.watch_revision != watch {
                break;
            }
            drop(state);
            self.request(
                target.as_deref(),
                "evaluate",
                json!({"frameId": frame, "expression": expression, "context": "watch"}),
                Reply::Watch {
                    pause: revision,
                    watch,
                    expression,
                },
            )?;
        }
        Ok(())
    }

    fn command(&mut self, command: DebugCommand) -> Result<(), Error> {
        let command = match command {
            DebugCommand::SetBreakpoints(replacement) => {
                self.breakpoints = bound_breakpoints(replacement, self.publish);
                for target in self.targets.values_mut() {
                    target.select(&self.breakpoints);
                }
                let sessions: Vec<_> = self.targets.keys().cloned().collect();
                for session in sessions {
                    self.update_breakpoints(&session)?;
                }
                return Ok(());
            }
            DebugCommand::Watch(watches) => {
                let revision = accept_watches(&self.publish.state);
                return self.select_watches(revision, watches);
            }
            DebugCommand::Resume => "continue",
            DebugCommand::StepOver => "next",
            DebugCommand::StepInto => "stepIn",
            DebugCommand::StepOut => "stepOut",
        };
        if let Some(pause) = &self.pause {
            let (target, stop) = (pause.target.clone(), pause.stop);
            self.request(
                target.as_deref(),
                command,
                json!({"threadId": stop.thread}),
                Reply::Step(stop.id),
            )?;
        }
        Ok(())
    }

    fn disconnect(&mut self) -> Result<(), Error> {
        let deadline = Instant::now() + STOP_TIMEOUT;
        let mut pending = BTreeSet::new();
        let mut rejected = false;
        let mut targets = self
            .targets
            .keys()
            .filter_map(|session| session.as_deref())
            .map(Some)
            .chain([None])
            .peekable();
        while targets.peek().is_some() || !pending.is_empty() {
            let timeout = deadline.saturating_duration_since(Instant::now());
            if timeout.is_zero() {
                return Err(Error::Timeout);
            }
            if let Some(&target) = targets.peek() {
                let arguments = json!({"terminateDebuggee": true});
                match self.adapter.request(target, "disconnect", arguments) {
                    Ok(seq) => {
                        pending.insert(seq);
                        targets.next();
                        continue;
                    }
                    // Drain incoming messages while the bounded writer catches up.
                    // Keep this target at the front until its request is queued.
                    Err(Error::Busy) => (),
                    Err(error) => return Err(error),
                }
            }
            let message = match self.adapter.receive(timeout.min(POLL)) {
                Ok(message) => message,
                Err(Error::Timeout) => continue,
                Err(error) => return Err(error),
            };
            if let MessageKind::Response {
                request_seq,
                success,
                ..
            } = message.kind
                && pending.remove(&request_seq)
            {
                rejected |= !success;
            }
        }
        if rejected {
            return Err(Error::Protocol("debug adapter rejected termination"));
        }
        Ok(())
    }
}

fn bound_breakpoints(breakpoints: Breakpoints, publish: &Publish) -> Breakpoints {
    let mut reported = false;
    let mut bounded = Breakpoints::new();
    let mut remaining = MAX_BREAKPOINTS;
    for (path, mut lines) in breakpoints {
        if bounded.len() == MAX_SOURCES || remaining == 0 {
            break;
        }
        lines.remove(&0);
        if lines.is_empty() {
            continue;
        }
        let Ok(path) = path.canonicalize() else {
            continue;
        };
        // Filter before queuing work for any target, including ones that
        // will advance their queue from a reply to an earlier edit.
        if let Err(error) = protocol_path(&path) {
            if !reported {
                publish.console(&format!("{error}: {path:?}"));
                reported = true;
            }
            continue;
        }
        let target = bounded.entry(path).or_default();
        let before = target.len();
        for line in lines {
            if target.insert(line) && target.len() - before == remaining {
                break;
            }
        }
        remaining -= target.len() - before;
    }
    bounded
}

fn set_breakpoints(
    adapter: &mut Session,
    session: Option<&str>,
    path: &Path,
    lines: &BTreeSet<u32>,
) -> Result<u64, Error> {
    let path = protocol_path(path)?;
    let breakpoints: Vec<_> = lines.iter().map(|line| json!({"line": line})).collect();
    adapter.request(
        session,
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": breakpoints}),
    )
}

fn array<'a>(body: &'a Value, field: &str) -> impl Iterator<Item = &'a Value> {
    body[field].as_array().into_iter().flatten()
}

#[cfg(test)]
mod tests {
    use std::{
        env, fs,
        io::{Read, Write},
        net::TcpListener,
        process::Command,
    };

    use super::*;

    mod breakpoints;
    #[cfg(unix)]
    mod path;
    mod resume;
    mod siblings;
    mod stale;
    mod variables;
    mod watches;

    const TIMEOUT: Duration = Duration::from_secs(30);

    #[test]
    fn chrome_launch_allows_cold_start_within_the_readiness_deadline() {
        let project = Path::new("/project");
        let node = Path::new("node");
        let browser = DebugLaunch::Chrome {
            url: "http://localhost/".into(),
            executable: None,
            arguments: vec![],
        };
        let launch = browser.arguments(project, node).unwrap();
        let timeout = launch["timeout"].as_u64().unwrap();
        assert_eq!(timeout, 20_000);
        assert!(Duration::from_millis(timeout) < READY_TIMEOUT);

        let script = DebugLaunch::Node {
            program: project.join("index.js"),
            arguments: vec![],
        };
        let launch = script.arguments(project, node).unwrap();
        assert!(launch.get("timeout").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_non_unicode_debug_paths_before_spawning() {
        use std::os::unix::ffi::OsStrExt;
        let invalid = Path::new(std::ffi::OsStr::from_bytes(b"bad-\xff.js"));
        let project = Path::new("/project");
        let node = Path::new("node");
        let target = DebugLaunch::Node {
            program: invalid.into(),
            arguments: vec![],
        };
        assert!(matches!(
            DebugSession::start(node.into(), "adapter".into(), project.into(), target, Breakpoints::new()),
            Err(error) if error.kind() == io::ErrorKind::InvalidInput
        ));
        let browser = DebugLaunch::Chrome {
            url: "http://localhost/".into(),
            executable: Some(invalid.into()),
            arguments: vec![],
        };
        assert!(browser.arguments(project, node).is_err());
        assert!(browser.arguments(invalid, node).is_err());
        assert!(protocol_path(invalid).is_err());
    }

    fn wait<T>(mut check: impl FnMut() -> Option<T>) -> Option<T> {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(result) = check() {
                return Some(result);
            }
            if Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(25));
        }
    }

    fn snapshot(session: &DebugSession, predicate: impl Fn(&DebugState) -> bool) -> DebugState {
        wait(|| {
            let state = session.changes_since(None).unwrap();
            assert!(!matches!(state.status, DebugStatus::Failed(_)), "{state:?}");
            predicate(&state).then_some(state)
        })
        .unwrap_or_else(|| {
            panic!(
                "timed out waiting for debug state: {:?}",
                session.changes_since(None)
            )
        })
    }

    #[cfg(unix)]
    fn stop_with_pending_watches(mode: &str) -> DebugStatus {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path();
        let adapter = project.join("adapter.py");
        fs::write(&adapter, include_str!("mock_shutdown.py")).unwrap();
        let session = DebugSession::start(
            "python3".into(),
            adapter,
            project.into(),
            DebugLaunch::Node {
                program: project.join("fixture.js"),
                arguments: vec![mode.into(), crate::REQUEST_LIMIT.to_string()],
            },
            Breakpoints::new(),
        )
        .unwrap();
        let wait_for = |line: &str| {
            snapshot(&session, |state| {
                state.console.iter().any(|entry| entry.as_ref() == line)
            });
        };
        wait_for("ready");
        let pid = fs::read_to_string(project.join("pid")).unwrap();
        let alive = || {
            Command::new("kill")
                .args(["-0", &pid])
                .output()
                .unwrap()
                .status
                .success()
        };
        assert!(alive());
        // Wait for each batch at the peer so settings coalescing cannot skip it.
        for start in (0..crate::REQUEST_LIMIT).step_by(MAX_WATCHES) {
            let end = (start + MAX_WATCHES).min(crate::REQUEST_LIMIT);
            let watches = (start..end).map(|i| format!("watch{i}")).collect();
            session.send(DebugCommand::Watch(watches)).unwrap();
            wait_for(&format!("pending {end}"));
        }
        let state = Arc::clone(&session.state);
        if mode == "close" {
            drop(session);
        } else {
            session.stop();
        }
        let status = wait(|| {
            let status = state.lock().unwrap().status.clone();
            matches!(status, DebugStatus::Stopped | DebugStatus::Failed(_)).then_some(status)
        })
        .expect("Stop should resolve even if the adapter never acknowledges it");
        assert_eq!(
            fs::read_to_string(project.join("terminated")).unwrap(),
            "worker then root"
        );
        assert!(!alive());
        status
    }

    #[cfg(unix)]
    #[test]
    fn stop_terminates_child_and_root_with_all_watch_slots_occupied() {
        assert_eq!(stop_with_pending_watches("ack"), DebugStatus::Stopped);
    }

    #[cfg(unix)]
    #[test]
    fn project_close_terminates_with_all_watch_slots_occupied() {
        assert_eq!(stop_with_pending_watches("close"), DebugStatus::Stopped);
    }

    #[cfg(unix)]
    #[test]
    fn stop_reports_a_missing_root_acknowledgement() {
        assert_eq!(
            stop_with_pending_watches("timeout"),
            DebugStatus::Failed(Error::Timeout.to_string())
        );
    }

    #[cfg(unix)]
    #[test]
    fn stop_reports_a_rejected_child_disconnect() {
        assert_eq!(
            stop_with_pending_watches("reject"),
            DebugStatus::Failed("debug adapter rejected termination".into())
        );
    }

    fn launch(project: &Path, target: DebugLaunch) -> DebugSession {
        let adapter = env::var_os("OPENSTORM_JS_DEBUG").expect("pinned flatSessionLauncher.js");
        let source = project.join("fixture.ts");
        DebugSession::start(
            "node".into(),
            adapter.into(),
            project.to_path_buf(),
            target,
            [(source, BTreeSet::from([3]))].into(),
        )
        .unwrap()
    }

    fn writes_fixture_source_map(project: &Path, javascript: &str, typescript: &str) {
        fs::write(project.join("fixture.ts"), typescript).unwrap();
        fs::write(
            project.join("fixture.js"),
            format!("{javascript}\n//# sourceMappingURL=fixture.js.map\n"),
        )
        .unwrap();
        fs::write(project.join("fixture.js.map"), json!({
            "version": 3, "file": "fixture.js", "sources": ["fixture.ts"], "sourcesContent": [typescript],
            "names": [], "mappings": "AAAA;AACA;AACA;AACA;AACA;AACA"
        }).to_string()).unwrap();
    }

    fn exercises_pause_and_step(session: &DebugSession, expected: &Path) {
        session
            .send(DebugCommand::Watch(vec!["answer + 1".into()]))
            .unwrap();
        let stopped = snapshot(session, |state| {
            state.frames.first().is_some_and(|frame| frame.line == 3)
        });
        assert_eq!(stopped.frames[0].path(), Some(expected), "{stopped:?}");
        let variables = snapshot(session, |state| {
            state
                .variables
                .iter()
                .any(|variable| variable.name == "answer")
        });
        assert!(
            variables
                .variables
                .iter()
                .any(|variable| variable.name == "answer" && variable.value == "40"),
            "{variables:?}"
        );
        let watches = snapshot(session, |state| {
            state.watches.iter().any(|watch| watch.value == "41")
        });
        assert_eq!(watches.watches[0].name, "answer + 1");
        session.send(DebugCommand::StepOver).unwrap();
        let stepped = snapshot(session, |state| {
            state.frames.first().is_some_and(|frame| frame.line == 4)
        });
        assert_eq!(stepped.frames[0].path(), Some(expected), "{stepped:?}");
        snapshot(session, |state| {
            state.watches.iter().any(|watch| watch.value == "43")
        });
    }

    #[test]
    #[ignore = "requires the pinned js-debug stdio bundle and a local Node debugger socket"]
    fn js_debug_steps_through_mapped_node_source_and_drops_the_debuggee() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path().canonicalize().unwrap();
        let pidfile = project.join("pid.txt");
        let first = format!(
            "require('node:fs').writeFileSync({}, String(process.pid));",
            json!(pidfile)
        );
        let code = format!(
            "{first}\nlet answer = 40;\nanswer += 2;\nconsole.log('fixture answer', answer);\nsetInterval(() => {{}}, 1000);"
        );
        writes_fixture_source_map(
            &project,
            &code,
            &code.replace("let answer", "let answer: number"),
        );
        let session = launch(
            &project,
            DebugLaunch::Node {
                program: project.join("fixture.js"),
                arguments: Vec::new(),
            },
        );
        exercises_pause_and_step(&session, &project.join("fixture.ts"));
        session.send(DebugCommand::Resume).unwrap();
        snapshot(&session, |state| {
            state
                .console
                .iter()
                .any(|line| line.contains("fixture answer 42"))
        });
        let pid = fs::read_to_string(pidfile).unwrap();
        let alive = || {
            Command::new("kill")
                .args(["-0", &pid])
                .output()
                .unwrap()
                .status
                .success()
        };
        assert!(alive());
        drop(session);
        wait(|| (!alive()).then_some(()))
            .expect("closing the project should stop its Node process");
    }

    fn chrome_fixture_args(marker: &str, windowed: bool) -> Vec<String> {
        let mut arguments = vec![marker.to_owned()];
        if windowed {
            // js-debug waits for the initial page before navigating. Xvfb has no
            // desktop keyring or user to dismiss a first-profile prompt.
            arguments.push("--ozone-platform=x11".into());
            // Xvfb has no DRM device or DRI3. Skip proactive hardware GPU
            // setup while the adapter waits for the first page.
            arguments.push("--disable-gpu".into());
            arguments.push("--enable-automation".into());
            arguments.push("--disable-search-engine-choice-screen".into());
            arguments.push("--password-store=basic".into());
            arguments.push("--enable-logging".into());
        } else {
            arguments.push("--headless".into());
        }
        arguments
    }

    #[test]
    fn xvfb_chrome_uses_software_rendering_in_a_sandboxed_window() {
        let marker = "--openstorm-fixture=test";
        let request = |windowed| {
            DebugLaunch::Chrome {
                url: "http://127.0.0.1/".into(),
                executable: None,
                arguments: chrome_fixture_args(marker, windowed),
            }
            .arguments(Path::new("/project"), Path::new("node"))
            .unwrap()
        };
        let launch = request(true);
        assert_eq!(
            launch["runtimeArgs"],
            json!([
                marker,
                "--ozone-platform=x11",
                "--disable-gpu",
                "--enable-automation",
                "--disable-search-engine-choice-screen",
                "--password-store=basic",
                "--enable-logging"
            ])
        );
        assert_eq!(launch["cleanUp"], "wholeBrowser");
        assert_eq!(request(false)["runtimeArgs"], json!([marker, "--headless"]));
    }

    #[test]
    #[ignore = "requires the pinned js-debug stdio bundle, Chrome, and local sockets"]
    fn js_debug_steps_through_mapped_chrome_source_and_closes_its_browser() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path().canonicalize().unwrap();
        fs::write(
            project.join("index.html"),
            "<!doctype html><script src=\"/fixture.js\"></script>",
        )
        .unwrap();
        let code = "function run() {\nlet answer = 40;\nanswer += 2;\nconsole.log('fixture answer', answer);\n}\nrun();";
        writes_fixture_source_map(
            &project,
            code,
            &code.replace("let answer", "let answer: number"),
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let (stop, closed) = mpsc::sync_channel(1);
        let root = project.clone();
        let server = thread::spawn(move || {
            while matches!(closed.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                let Ok((mut stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(10));
                    continue;
                };
                stream
                    .set_read_timeout(Some(Duration::from_secs(1)))
                    .unwrap();
                let mut request = [0; 4096];
                let Ok(len) = stream.read(&mut request) else {
                    continue;
                };
                let request = String::from_utf8_lossy(&request[..len]);
                let (name, content_type) = match request.split_whitespace().nth(1) {
                    Some("/") => ("index.html", "text/html"),
                    Some("/fixture.js") => ("fixture.js", "text/javascript"),
                    Some("/fixture.js.map") => ("fixture.js.map", "application/json"),
                    _ => {
                        let _ = write!(
                            stream,
                            "HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                        );
                        continue;
                    }
                };
                let response = fs::read(root.join(name)).unwrap();
                if write!(stream, "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n", response.len()).is_ok() { let _ = stream.write_all(&response); }
            }
        });
        let marker = format!("--openstorm-fixture={}", project.display());
        let executable = env::var_os("OPENSTORM_CHROME").map(PathBuf::from);
        let windowed = env::var_os("OPENSTORM_TEST_CHROME_WINDOWED").is_some();
        let session = launch(
            &project,
            DebugLaunch::Chrome {
                url,
                executable,
                arguments: chrome_fixture_args(&marker, windowed),
            },
        );
        exercises_pause_and_step(&session, &project.join("fixture.ts"));
        session.send(DebugCommand::Resume).unwrap();
        snapshot(&session, |state| {
            state
                .console
                .iter()
                .any(|line| line.contains("fixture answer 42"))
        });
        let alive = || {
            let processes = Command::new("ps")
                .args(["-ax", "-o", "command="])
                .output()
                .unwrap()
                .stdout;
            String::from_utf8_lossy(&processes)
                .lines()
                .any(|line| line.split_whitespace().any(|arg| arg == marker))
        };
        assert!(alive());
        session.stop();
        snapshot(&session, |state| state.status == DebugStatus::Stopped);
        wait(|| (!alive()).then_some(())).expect("Stop should close its Chrome process");
        let _ = stop.send(());
        server.join().unwrap();
    }
}
