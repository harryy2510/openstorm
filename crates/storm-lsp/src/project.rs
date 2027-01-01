use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use lsp_types::{
    DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
    DocumentDiagnosticReportResult, InitializeParams, Position, PositionEncodingKind, Range,
    ServerCapabilities, TextDocumentContentChangeEvent, TextDocumentIdentifier, TextDocumentItem,
    TextDocumentPositionParams, TextDocumentSyncCapability, TextDocumentSyncKind, Uri,
    VersionedTextDocumentIdentifier,
    notification::{DidChangeTextDocument, DidCloseTextDocument, DidOpenTextDocument},
    request::Request,
};
use serde_json::json;

use crate::{Cancellation, Error, Pending, Session, StartupStop};

/// One type server and the documents it knows about, owned by a project worker.
pub struct ProjectSession {
    session: Session,
    capabilities: ServerCapabilities,
    encoding: PositionEncodingKind,
    sync: TextDocumentSyncKind,
    open_close: bool,
    documents: HashMap<PathBuf, Document>,
}

// One deadline from the first full queue through the final request. Neither
// cancellation messages nor responses on the reader thread wait for space.
pub(super) struct Backpressure {
    stopped: Arc<AtomicBool>,
    timeout: Duration,
    started: OnceLock<Instant>,
    on_full: Box<dyn Fn(bool) + Send>,
    cancelled: Option<Box<dyn Fn() -> bool + Send>>,
}

impl Backpressure {
    pub(super) fn pause(&self, request: bool) -> Result<(), Error> {
        let started = self.started.get_or_init(|| {
            (self.on_full)(request);
            Instant::now()
        });
        let remaining = self.timeout.saturating_sub(started.elapsed());
        std::thread::sleep(remaining.min(Duration::from_millis(5)));
        if self.stopped.load(Ordering::Acquire)
            || (request && self.cancelled.as_ref().is_some_and(|cancelled| cancelled()))
        {
            return Err(Error::Stale);
        }
        if started.elapsed() >= self.timeout {
            return Err(Error::Timeout);
        }
        Ok(())
    }
}

struct Document {
    uri: Uri,
    text: String,
    version: i32,
    requests: Vec<Weak<RequestState>>,
}

impl Document {
    fn invalidate(&mut self) {
        for request in self
            .requests
            .drain(..)
            .filter_map(|request| request.upgrade())
        {
            request.stale.store(true, Ordering::Release);
            request.cancel.cancel(Error::Stale);
        }
    }
}

struct RequestState {
    stale: AtomicBool,
    cancel: Cancellation,
}

pub struct DocumentRequest<T> {
    pending: Pending<T>,
    state: Arc<RequestState>,
}

enum PullDiagnostics {}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiagnosticParams {
    text_document: TextDocumentIdentifier,
    #[serde(skip_serializing_if = "Option::is_none")]
    previous_result_id: Option<String>,
}

impl Request for PullDiagnostics {
    type Params = DiagnosticParams;
    type Result = DocumentDiagnosticReportResult;
    const METHOD: &'static str = "textDocument/diagnostic";
}

impl<T: serde::de::DeserializeOwned> DocumentRequest<T> {
    pub fn wait(self, timeout: Duration) -> Result<T, Error> {
        let result = self.pending.wait(timeout);
        if self.state.stale.load(Ordering::Acquire) {
            return Err(Error::Stale);
        }
        result
    }
}

impl ProjectSession {
    /// Allow the background worker to wait for outbound capacity this batch.
    /// The observer receives true if the first refused frame was a request.
    pub fn begin_batch(
        &mut self,
        stopped: Arc<AtomicBool>,
        timeout: Duration,
        on_full: impl Fn(bool) + Send + 'static,
    ) {
        self.session.backpressure = Some(Backpressure {
            stopped,
            timeout,
            started: OnceLock::new(),
            on_full: Box::new(on_full),
            cancelled: None,
        });
    }

    /// Stop waiting if the owner drops the current, still unsent request.
    pub fn cancel_wait_if(&mut self, cancelled: impl Fn() -> bool + Send + 'static) {
        if let Some(wait) = &mut self.session.backpressure {
            wait.cancelled = Some(Box::new(cancelled));
        }
    }

    /// Process owned by this session, for lifecycle measurements.
    pub fn process_id(&self) -> u32 {
        self.session.child.id()
    }

    /// A transport disconnect, independent of individual JSON-RPC errors.
    /// Check on the project worker before reusing a session.
    pub fn is_closed(&self) -> bool {
        self.session.state.lock().expect("LSP state lock").closed
    }

    /// A descendant can inherit both pipe ends after the direct child dies.
    /// Only the project worker probes and reaps it. A failed status check
    /// leaves us without a known live server, so retire it through Drop.
    pub fn disconnected(&mut self) -> bool {
        !matches!(self.session.child.try_wait(), Ok(None)) || self.is_closed()
    }

    pub fn start(executable: &Path, root: &Path, timeout: Duration) -> Result<Self, Error> {
        Self::initialize(Session::start(executable, root)?, root, timeout)
    }

    fn initialize(session: Session, root: &Path, timeout: Duration) -> Result<Self, Error> {
        Self::initialize_until(session, root, timeout, &StartupStop::default())
    }

    pub fn start_until(
        executable: &Path,
        root: &Path,
        timeout: Duration,
        stop: &StartupStop,
    ) -> Result<Self, Error> {
        Self::initialize_until(Session::start(executable, root)?, root, timeout, stop)
    }

    fn initialize_until(
        session: Session,
        root: &Path,
        timeout: Duration,
        stop: &StartupStop,
    ) -> Result<Self, Error> {
        let root = url::Url::from_directory_path(root).map_err(|()| invalid_path())?;
        let params: InitializeParams = serde_json::from_value(json!({
            "rootUri": root.as_str(),
            "initializationOptions": {"userPreferences": {"inlayHints": {
                "variableTypes": {"enabled": true},
                "parameterNames": {"enabled": "literals"}
            }}},
            "capabilities": {
                "general": {"positionEncodings": ["utf-16"]},
                "textDocument": {
                    "diagnostic": {"dynamicRegistration": false},
                    "codeAction": {"codeActionLiteralSupport": {
                        "codeActionKind": {"valueSet": ["quickfix"]}
                    }},
                    "completion": {"completionItem": {
                        "resolveSupport": {"properties": ["detail", "documentation", "additionalTextEdits"]}
                    }}
                }
            }
        }))?;
        let capabilities = session
            .initialize_until(params, timeout, stop)?
            .capabilities;
        let encoding = capabilities
            .position_encoding
            .clone()
            .unwrap_or(PositionEncodingKind::UTF16);
        if !matches!(encoding.as_str(), "utf-8" | "utf-16" | "utf-32") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported LSP position encoding",
            )
            .into());
        }
        let (sync, open_close) = match &capabilities.text_document_sync {
            Some(TextDocumentSyncCapability::Kind(kind)) => {
                (*kind, *kind != TextDocumentSyncKind::NONE)
            }
            Some(TextDocumentSyncCapability::Options(options)) => (
                options.change.unwrap_or(TextDocumentSyncKind::NONE),
                options.open_close.unwrap_or(false),
            ),
            None => (TextDocumentSyncKind::NONE, false),
        };
        Ok(Self {
            session,
            capabilities,
            encoding,
            sync,
            open_close,
            documents: HashMap::new(),
        })
    }

    pub fn capabilities(&self) -> &ServerCapabilities {
        &self.capabilities
    }

    pub fn position_encoding(&self) -> &PositionEncodingKind {
        &self.encoding
    }

    /// Synchronize a snapshot. All views of the same path share its open state and version.
    pub fn sync(&mut self, path: &Path, text: String) -> Result<(), Error> {
        if let Some(document) = self.documents.get_mut(path) {
            if text == document.text {
                return Ok(());
            }
            let version = document.version.checked_add(1).ok_or(Error::Closed)?;
            document.invalidate();
            if self.sync != TextDocumentSyncKind::NONE {
                let change = if self.sync == TextDocumentSyncKind::INCREMENTAL {
                    incremental_change(&document.text, &text, &self.encoding)
                } else {
                    TextDocumentContentChangeEvent {
                        range: None,
                        range_length: None,
                        text: text.clone(),
                    }
                };
                self.session
                    .notify::<DidChangeTextDocument>(DidChangeTextDocumentParams {
                        text_document: VersionedTextDocumentIdentifier::new(
                            document.uri.clone(),
                            version,
                        ),
                        content_changes: vec![change],
                    })?;
            }
            document.text = text;
            document.version = version;
            return Ok(());
        }

        let uri = file_uri(path)?;
        if self.open_close {
            self.session
                .notify::<DidOpenTextDocument>(DidOpenTextDocumentParams {
                    text_document: TextDocumentItem::new(
                        uri.clone(),
                        language(path).into(),
                        1,
                        text.clone(),
                    ),
                })?;
        }
        self.documents.insert(
            path.to_path_buf(),
            Document {
                uri,
                text,
                version: 1,
                requests: Vec::new(),
            },
        );
        Ok(())
    }

    pub fn close(&mut self, path: &Path) -> Result<(), Error> {
        if let Some(document) = self.documents.get_mut(path) {
            document.invalidate();
            if self.open_close {
                self.session
                    .notify::<DidCloseTextDocument>(DidCloseTextDocumentParams {
                        text_document: TextDocumentIdentifier::new(document.uri.clone()),
                    })?;
            }
            self.documents.remove(path);
        }
        Ok(())
    }

    pub fn request<R: Request>(
        &mut self,
        path: &Path,
        params: impl FnOnce(Uri) -> R::Params,
    ) -> Result<DocumentRequest<R::Result>, Error> {
        let document = self.documents.get_mut(path).ok_or(Error::Stale)?;
        let pending = self.session.request::<R>(params(document.uri.clone()))?;
        let state = Arc::new(RequestState {
            stale: AtomicBool::new(false),
            cancel: pending.cancellation(),
        });
        document
            .requests
            .retain(|request| request.strong_count() > 0);
        document.requests.push(Arc::downgrade(&state));
        Ok(DocumentRequest { pending, state })
    }

    pub fn drain_notifications(&self) -> impl Iterator<Item = crate::ServerNotification> + '_ {
        self.session.notifications().try_iter()
    }

    pub fn request_at<R: Request>(
        &mut self,
        path: &Path,
        byte: usize,
        params: impl FnOnce(TextDocumentPositionParams) -> R::Params,
    ) -> Result<DocumentRequest<R::Result>, Error> {
        let document = self.documents.get(path).ok_or(Error::Stale)?;
        let prefix = document.text.get(..byte).ok_or(Error::Stale)?;
        let position = position(prefix, &self.encoding);
        self.request::<R>(path, |uri| {
            params(TextDocumentPositionParams::new(
                TextDocumentIdentifier::new(uri),
                position,
            ))
        })
    }

    pub fn diagnostics(
        &mut self,
        path: &Path,
        previous_result_id: Option<String>,
    ) -> Result<DocumentRequest<DocumentDiagnosticReportResult>, Error> {
        self.request::<PullDiagnostics>(path, |uri| DiagnosticParams {
            text_document: TextDocumentIdentifier::new(uri),
            previous_result_id,
        })
    }

    pub fn shutdown(mut self, timeout: Duration) -> Result<(), Error> {
        for document in self.documents.values_mut() {
            document.invalidate();
        }
        self.session.backpressure = None;
        self.session.shutdown(timeout)
    }
}

fn file_uri(path: &Path) -> Result<Uri, Error> {
    url::Url::from_file_path(path)
        .map_err(|()| invalid_path())?
        .as_str()
        .parse()
        .map_err(|_| invalid_path().into())
}

fn invalid_path() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "invalid LSP file path")
}

fn language(path: &Path) -> &'static str {
    match path.extension().and_then(|ext| ext.to_str()) {
        Some("tsx") => "typescriptreact",
        Some("js" | "cjs" | "mjs") => "javascript",
        Some("jsx") => "javascriptreact",
        _ => "typescript",
    }
}

fn incremental_change(
    old: &str,
    new: &str,
    encoding: &PositionEncodingKind,
) -> TextDocumentContentChangeEvent {
    let mut start = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .map(|(character, _)| character.len_utf8())
        .sum::<usize>();
    while between_crlf(old, start) || between_crlf(new, start) {
        start -= 1;
    }
    let mut suffix = old[start..]
        .chars()
        .rev()
        .zip(new[start..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(character, _)| character.len_utf8())
        .sum::<usize>();
    while between_crlf(old, old.len() - suffix) || between_crlf(new, new.len() - suffix) {
        suffix -= 1;
    }
    TextDocumentContentChangeEvent {
        range: Some(Range::new(
            position(&old[..start], encoding),
            position(&old[..old.len() - suffix], encoding),
        )),
        range_length: None,
        text: new[start..new.len() - suffix].to_owned(),
    }
}

fn between_crlf(text: &str, offset: usize) -> bool {
    offset > 0 && text.as_bytes().get(offset - 1..=offset) == Some(b"\r\n")
}

fn position(prefix: &str, encoding: &PositionEncodingKind) -> Position {
    let mut line = 0;
    let mut line_start = 0;
    let mut after_cr = false;
    for (offset, byte) in prefix.bytes().enumerate() {
        match byte {
            b'\r' => {
                line += 1;
                line_start = offset + 1;
            }
            b'\n' => {
                line += u32::from(!after_cr);
                line_start = offset + 1;
            }
            _ => {}
        }
        after_cr = byte == b'\r';
    }
    let column = &prefix[line_start..];
    let units = match encoding.as_str() {
        "utf-8" => column.len(),
        "utf-32" => column.chars().count(),
        _ => column.encode_utf16().count(),
    };
    Position::new(line, units as u32)
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use lsp_types::DocumentDiagnosticReport;

    use super::*;

    const LIMIT: Duration = Duration::from_secs(5);

    #[cfg(unix)]
    #[test]
    fn project_probe_reaps_before_drop() {
        use rustix::{
            io::Errno,
            process::{Pid, WaitId, WaitIdOptions, waitid},
        };

        let project = tempfile::tempdir().unwrap();
        let raw = crate::tests::mock();
        let mut session = ProjectSession::initialize(raw, project.path(), LIMIT).unwrap();
        assert!(!session.disconnected());
        let pid = Pid::from_raw(session.process_id() as i32).unwrap();
        session.session.child.kill().unwrap();
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
        let observe = || waitid(WaitId::Pid(pid), options);
        let start = Instant::now();
        while observe().unwrap().is_none() {
            assert!(start.elapsed() < LIMIT);
            std::thread::yield_now();
        }
        assert!(session.disconnected());
        assert!(matches!(observe(), Err(Errno::CHILD)));
    }

    enum Park {}

    impl Request for Park {
        type Params = String;
        type Result = String;
        const METHOD: &'static str = "test/defer";
    }

    enum Events {}

    impl Request for Events {
        type Params = ();
        type Result = Vec<serde_json::Value>;
        const METHOD: &'static str = "test/documentEvents";
    }

    #[test]
    fn cancelled_queue_wait_preserves_sync_state_and_releases_request_slot() {
        let project = tempfile::tempdir().unwrap();
        let path = project.path().join("busy.ts");
        let mut command = Command::new("python3");
        command.args(["-u", "-c", include_str!("mock_server.py")]);
        let raw = Session::spawn(&mut command).unwrap();
        let mut session = ProjectSession::initialize(raw, project.path(), LIMIT).unwrap();

        // Control the receiver independently of the real writer. Cancel only
        // after the full queue hands the unsent open back to the worker.
        let (out, frames) = std::sync::mpsc::sync_channel(1);
        out.try_send(String::new()).unwrap();
        let writer = std::mem::replace(&mut session.session.out, Arc::new(out));
        let stopped = Arc::new(AtomicBool::new(false));
        session.begin_batch(Arc::clone(&stopped), LIMIT, move |request| {
            assert!(!request);
            stopped.store(true, Ordering::Release);
        });
        assert!(matches!(session.sync(&path, "a".into()), Err(Error::Stale)));
        assert!(!session.documents.contains_key(&path));
        assert_eq!(frames.try_recv().unwrap(), "");

        session.begin_batch(Arc::default(), LIMIT, |request| assert!(request));
        session.sync(&path, "a".into()).unwrap();
        session.cancel_wait_if(|| true);
        let request = session.request::<Park>(&path, |_| String::new());
        assert!(matches!(request, Err(Error::Stale)));
        let state = session.session.state.lock().unwrap();
        assert!(state.pending.is_empty());
        drop(state);

        session.begin_batch(Arc::default(), Duration::ZERO, |_| {});
        let change = session.sync(&path, "b".into());
        assert!(matches!(change, Err(Error::Timeout)));
        assert_eq!(session.documents[&path].version, 1);
        assert_eq!(session.documents[&path].text, "a");
        assert!(matches!(session.close(&path), Err(Error::Timeout)));
        assert!(session.documents.contains_key(&path));
        assert!(frames.try_recv().unwrap().contains("textDocument/didOpen"));
        drop(frames);
        assert!(matches!(session.close(&path), Err(Error::Closed)));
        session.session.out = writer;
        session.shutdown(LIMIT).unwrap();
    }

    #[test]
    fn project_hover_after_logs() {
        use lsp_types::{HoverContents, HoverParams, MarkedString, request::HoverRequest};

        let project = tempfile::tempdir().unwrap();
        let path = project.path().join("unsaved.ts");
        let raw = crate::tests::mock();
        let mut session = ProjectSession::initialize(raw, project.path(), LIMIT).unwrap();
        let pid = session.process_id();
        for (prefix, name, expected) in [
            ("/*😀*/", "old", "old: number"),
            ("/*😀*/  ", "next", "next: string"),
        ] {
            session.sync(&path, format!("{prefix}{name};")).unwrap();
            let hover = session
                .request_at::<HoverRequest>(&path, prefix.len(), |position| HoverParams {
                    text_document_position_params: position,
                    work_done_progress_params: Default::default(),
                })
                .unwrap()
                .wait(LIMIT)
                .unwrap()
                .unwrap();
            assert_eq!(
                hover.contents,
                HoverContents::Scalar(MarkedString::String(expected.into()))
            );
            assert_eq!(session.process_id(), pid);
            assert!(!session.disconnected());
        }
        let events = session
            .session
            .request::<Events>(())
            .unwrap()
            .wait(LIMIT)
            .unwrap();
        let uri = file_uri(&path).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["method"], "textDocument/didOpen");
        assert_eq!(
            events[0]["params"]["textDocument"],
            json!({"uri": uri, "languageId": "typescript", "version": 1, "text": "/*😀*/old;"})
        );
        assert_eq!(events[1]["method"], "textDocument/didChange");
        assert_eq!(
            events[1]["params"],
            json!({
                "textDocument": {"uri": uri, "version": 2},
                "contentChanges": [{
                    "range": {"start":{"line":0,"character":6},"end":{"line":0,"character":9}},
                    "text": "  next"
                }]
            })
        );
        session.shutdown(LIMIT).unwrap();
    }

    #[test]
    fn shared_snapshots_send_one_open_and_cancel_requests_before_incremental_change() {
        let project = tempfile::tempdir().unwrap();
        let path = project.path().join("my file.tsx");
        let mut command = Command::new("python3");
        command.args(["-u", "-c", include_str!("mock_server.py")]);
        let raw = Session::spawn(&mut command).unwrap();
        let mut session = ProjectSession::initialize(raw, project.path(), LIMIT).unwrap();
        let before = "// x\r\nconst x = '😀'; x;\r\n";
        session.sync(&path, before.into()).unwrap();
        session.sync(&path, before.into()).unwrap();
        let stale = session.request::<Park>(&path, |_| String::new()).unwrap();
        session
            .sync(&path, before.replace("; x;", "; xx;"))
            .unwrap();
        assert!(matches!(stale.wait(LIMIT), Err(Error::Stale)));
        session.close(&path).unwrap();
        let events = session
            .session
            .request::<Events>(())
            .unwrap()
            .wait(LIMIT)
            .unwrap();
        assert_eq!(events.len(), 3);
        assert_eq!(events[0]["method"], "textDocument/didOpen");
        assert_eq!(
            events[0]["params"]["textDocument"]["languageId"],
            "typescriptreact"
        );
        assert!(
            events[0]["params"]["textDocument"]["uri"]
                .as_str()
                .unwrap()
                .ends_with("my%20file.tsx")
        );
        assert_eq!(events[1]["params"]["textDocument"]["version"], 2);
        assert_eq!(
            events[1]["params"]["contentChanges"][0],
            json!({
                "range":{"start":{"line":1,"character":17},"end":{"line":1,"character":17}},
                "text":"x"
            })
        );
        assert_eq!(events[2]["method"], "textDocument/didClose");
        session.shutdown(LIMIT).unwrap();
    }

    #[test]
    fn edits_keep_crlf_whole_and_respect_the_negotiated_encoding() {
        let old = "😀\r\na";
        let change = incremental_change(old, "😀\ra", &PositionEncodingKind::UTF8);
        assert_eq!(
            change.range.unwrap(),
            Range::new(Position::new(0, 4), Position::new(1, 0))
        );
        assert_eq!(change.text, "\r");
        let change = incremental_change(old, "😀!\r\na", &PositionEncodingKind::UTF32);
        assert_eq!(change.range.unwrap().start, Position::new(0, 1));
    }

    #[test]
    #[ignore = "requires the pinned TypeScript 7 native executable"]
    fn typescript_7_unsaved_changes_clear_diagnostics() {
        let executable = std::env::var_os("OPENSTORM_TYPESCRIPT7").unwrap();
        let project = tempfile::tempdir().unwrap();
        let path = project.path().join("example.ts");
        let before = "const emoji = '😀'; const value: number = 'bad';\n";
        std::fs::write(&path, before).unwrap();
        std::fs::write(
            project.path().join("tsconfig.json"),
            r#"{"files":["example.ts"]}"#,
        )
        .unwrap();
        let mut session =
            ProjectSession::start(Path::new(&executable), project.path(), LIMIT).unwrap();
        assert_eq!(session.position_encoding(), &PositionEncodingKind::UTF16);
        session.sync(&path, before.into()).unwrap();
        fn diagnostics(session: &mut ProjectSession, path: &Path) -> Vec<lsp_types::Diagnostic> {
            let response = session
                .diagnostics(path, None)
                .unwrap()
                .wait(LIMIT)
                .unwrap();
            match response {
                DocumentDiagnosticReportResult::Report(DocumentDiagnosticReport::Full(report)) => {
                    report.full_document_diagnostic_report.items
                }
                other => panic!("expected full diagnostics, got {other:?}"),
            }
        }
        let initial = diagnostics(&mut session, &path);
        assert_eq!(initial.len(), 1);
        let before_value = before.split_once("value").unwrap().0;
        assert_eq!(
            initial[0].range.start.character as usize,
            before_value.encode_utf16().count()
        );
        session.sync(&path, before.replace("'bad'", "1")).unwrap();
        assert!(diagnostics(&mut session, &path).is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        session.shutdown(LIMIT).unwrap();
    }

    #[test]
    #[ignore = "requires the pinned TypeScript 7 native executable"]
    fn typescript_7_returns_hover_signature_and_inlay_labels() {
        use lsp_types::{
            HoverParams, InlayHint, InlayHintLabel, InlayHintParams, SignatureHelpParams,
            request::{HoverRequest, InlayHintRequest, SignatureHelpRequest},
        };

        let executable = std::env::var_os("OPENSTORM_TYPESCRIPT7").unwrap();
        let project = tempfile::tempdir().unwrap();
        let path = project.path().join("example.ts");
        let source = "function title(text: string) { return text; }\nconst first = title('🚀');\n";
        std::fs::write(&path, source).unwrap();
        let mut session =
            ProjectSession::start(Path::new(&executable), project.path(), LIMIT).unwrap();
        session.sync(&path, source.into()).unwrap();
        let call = source.rfind("title(").unwrap();
        let hover = session
            .request_at::<HoverRequest>(&path, call, |position| HoverParams {
                text_document_position_params: position,
                work_done_progress_params: Default::default(),
            })
            .unwrap()
            .wait(LIMIT)
            .unwrap()
            .unwrap();
        assert!(format!("{:?}", hover.contents).contains("title"));
        let signature = session
            .request_at::<SignatureHelpRequest>(&path, call + "title(".len(), |position| {
                SignatureHelpParams {
                    text_document_position_params: position,
                    work_done_progress_params: Default::default(),
                    context: None,
                }
            })
            .unwrap()
            .wait(LIMIT)
            .unwrap()
            .unwrap();
        assert!(signature.signatures[0].label.contains("text: string"));
        let hints = session
            .request::<InlayHintRequest>(&path, |uri| InlayHintParams {
                text_document: TextDocumentIdentifier::new(uri),
                range: Range::new(Position::new(0, 0), Position::new(2, 0)),
                work_done_progress_params: Default::default(),
            })
            .unwrap()
            .wait(LIMIT)
            .unwrap()
            .unwrap();
        let label = |hint: &InlayHint| match &hint.label {
            InlayHintLabel::String(text) => text.clone(),
            InlayHintLabel::LabelParts(parts) => {
                parts.iter().map(|part| part.value.as_str()).collect()
            }
        };
        assert!(
            hints
                .iter()
                .any(|hint| hint.position.line == 1 && label(hint) == "text:")
        );
        assert!(
            hints
                .iter()
                .any(|hint| hint.position.line == 1 && label(hint) == ": string")
        );
        session.shutdown(LIMIT).unwrap();
    }
}
