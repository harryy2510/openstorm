use super::*;

pub(super) const LIMIT: Duration = Duration::from_secs(5);

pub(super) enum Defer {}
enum Reverse {}
enum BadMessage {}
enum Stop {}

macro_rules! mock_request {
    ($name:ident, $method:literal) => {
        impl Request for $name {
            type Params = String;
            type Result = String;
            const METHOD: &'static str = $method;
        }
    };
}

mock_request!(Defer, "test/defer");
mock_request!(Reverse, "test/reverse");
mock_request!(BadMessage, "test/malformed");
mock_request!(Stop, "test/exit");

pub(super) fn mock() -> Session {
    let mut command = Command::new("python3");
    command.args(["-u", "-c", include_str!("mock_server.py")]);
    Session::spawn(&mut command).unwrap()
}

pub(super) fn check_replies(session: &Session) {
    let first = session.request::<Defer>("first".to_owned()).unwrap();
    let second = session.request::<Reverse>("second".to_owned()).unwrap();
    assert_eq!(second.wait(LIMIT).unwrap(), "second");
    assert_eq!(first.wait(LIMIT).unwrap(), "first");
}

#[test]
fn routes_reversed_responses_to_their_own_request() {
    let session = mock();
    check_replies(&session);
    session.shutdown(LIMIT).unwrap();
}

#[test]
fn cancel_and_timeout_clear_requests_and_notify_the_peer() {
    let session = mock();
    for timeout in [false, true] {
        let pending = session.request::<Defer>("waiting".to_owned()).unwrap();
        let id = pending.id;
        if timeout {
            assert!(matches!(pending.wait(Duration::ZERO), Err(Error::Timeout)));
        } else {
            pending.cancel();
        }
        let notice = session.notifications().recv_timeout(LIMIT).unwrap();
        assert_eq!(notice.method, "test/cancelled");
        assert_eq!(notice.params["id"], id);
    }
    check_replies(&session);
    session.shutdown(LIMIT).unwrap();
}

#[test]
fn malformed_messages_end_the_session_and_restart_works() {
    let session = mock();
    let pending = session.request::<BadMessage>(String::new()).unwrap();
    assert!(matches!(pending.wait(LIMIT), Err(Error::Json(_))));
    assert!(matches!(
        session.request::<Defer>(String::new()),
        Err(Error::Closed)
    ));
    drop(session);
    let restarted = mock();
    check_replies(&restarted);
    restarted.shutdown(LIMIT).unwrap();
}

#[test]
fn unexpected_exit_fails_pending_request() {
    let session = mock();
    let pending = session.request::<Stop>(String::new()).unwrap();
    assert!(matches!(pending.wait(LIMIT), Err(Error::Closed)));
    assert!(matches!(
        session.request::<Defer>(String::new()),
        Err(Error::Closed)
    ));
}

#[test]
#[ignore = "requires the pinned TypeScript 7 native executable"]
fn typescript_7_initializes_hovers_and_shuts_down() {
    use lsp_types::{
        DidOpenTextDocumentParams, HoverParams, Position, TextDocumentIdentifier, TextDocumentItem,
        TextDocumentPositionParams, Uri, WorkDoneProgressParams, notification::DidOpenTextDocument,
        request::HoverRequest,
    };
    let executable =
        std::env::var_os("OPENSTORM_TYPESCRIPT7").expect("absolute TypeScript binary path");
    let project = tempfile::tempdir().unwrap();
    let file = project.path().join("example.ts");
    let source = "export const value: number = 1;\nvalue;\n";
    std::fs::write(&file, source).unwrap();
    std::fs::write(
        project.path().join("tsconfig.json"),
        r#"{"files":["example.ts"]}"#,
    )
    .unwrap();
    let root: Uri = url::Url::from_directory_path(project.path())
        .unwrap()
        .as_str()
        .parse()
        .unwrap();
    let uri: Uri = url::Url::from_file_path(file)
        .unwrap()
        .as_str()
        .parse()
        .unwrap();
    let session = Session::start(Path::new(&executable), project.path()).unwrap();
    let params = serde_json::from_value(json!({
        "rootUri": root,
        "capabilities": {"general": {"positionEncodings": ["utf-16"]}}
    }))
    .unwrap();
    let initialized = session.initialize(params, LIMIT).unwrap();
    assert!(initialized.capabilities.hover_provider.is_some());
    session
        .notify::<DidOpenTextDocument>(DidOpenTextDocumentParams {
            text_document: TextDocumentItem::new(
                uri.clone(),
                "typescript".into(),
                1,
                source.into(),
            ),
        })
        .unwrap();
    let hover = session
        .request::<HoverRequest>(HoverParams {
            text_document_position_params: TextDocumentPositionParams::new(
                TextDocumentIdentifier::new(uri),
                Position::new(1, 1),
            ),
            work_done_progress_params: WorkDoneProgressParams::default(),
        })
        .unwrap()
        .wait(LIMIT)
        .unwrap()
        .unwrap();
    assert!(serde_json::to_string(&hover).unwrap().contains("number"));
    session.shutdown(LIMIT).unwrap();
}
