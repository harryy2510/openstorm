use super::*;

fn receive(client: &mut Client<'_>) {
    let message = client.adapter.receive(TIMEOUT).unwrap();
    client.message(message).unwrap();
}

fn inspect(held: &str, mode: &str) {
    let mut command = Command::new("python3");
    let peer = include_str!("../../mock_adapter.py");
    command.args(["-u", "-c", peer, held, mode]);
    let mut adapter = Session::spawn(command).unwrap();
    let (changed, notifications) = async_channel::bounded(1);
    let publish = Publish {
        state: Arc::default(),
        changed,
    };
    let mut client = Client::new(&mut adapter, &publish, json!({}), Breakpoints::new());
    let worker = Some("worker".into());
    client.targets.insert(worker, Target::default());
    let watch = || DebugCommand::Watch(vec!["x".into()]);
    if held == "evaluate" {
        client.command(watch()).unwrap();
    }

    // The peer emits output after all requests except the held one have settled.
    let snapshot = || publish.state.lock().unwrap().clone();
    loop {
        receive(&mut client);
        let state = snapshot();
        match state.console.back().map(AsRef::as_ref) {
            Some("held") if state.watches.is_empty() => {
                client.command(DebugCommand::Watch(Vec::new())).unwrap();
                client.command(watch()).unwrap();
            }
            Some("real output") => break,
            _ => (),
        }
    }

    assert_eq!(client.replies.len(), 1);
    assert_eq!(client.adapter.pending.len(), 1);
    let before = snapshot();
    if mode == "replace" {
        assert_eq!(before.watches.len(), 1);
        assert_eq!(before.watches[0].name, "x");
        assert_eq!(before.watches[0].value, "42");
    }
    let next_seq = client.adapter.next_seq;
    notifications.try_recv().unwrap();
    receive(&mut client);
    let after = snapshot();
    assert!(client.replies.is_empty());
    assert!(client.adapter.pending.is_empty());
    assert_eq!(client.adapter.next_seq, next_seq);
    if mode == "current" {
        assert_eq!(after.revision, before.revision + 1);
        notifications.try_recv().unwrap();
        let error = format!("error{}", "!".repeat(MAX_TEXT - 5));
        if held == "evaluate" {
            assert_eq!(after.console, before.console);
            assert_eq!(after.watches.len(), 1);
            assert_eq!(after.watches[0].name, "x");
            assert_eq!(after.watches[0].value, error);
        } else {
            assert_eq!(after.console.len(), 2);
            assert_eq!(&*after.console[1], error);
        }
        return;
    }

    assert_eq!(after.console, before.console, "{held} after {mode}");
    assert_eq!(after.revision, before.revision);
    assert!(notifications.is_empty());
    if matches!(mode, "again" | "replace") {
        assert_eq!(after.status, DebugStatus::Paused);
        assert_eq!(after.pause_revision, if mode == "again" { 2 } else { 1 });
        assert_eq!(after.frames.len(), 1);
        assert_eq!(after.frames[0].id, 2);
        assert_eq!(after.variables.len(), 1);
        assert_eq!(after.variables[0].value, "42");
        if held == "evaluate" {
            assert_eq!(after.watches.len(), 1);
            assert_eq!(after.watches[0].name, "x");
            assert_eq!(after.watches[0].value, "42");
        }
    } else {
        assert_eq!(after.status, DebugStatus::Running);
        assert!(after.frames.is_empty());
        assert!(after.variables.is_empty());
        assert!(after.watches.is_empty());
    }
}

#[test]
fn debug_stale_watch_error() {
    inspect("evaluate", "replace");
    inspect("evaluate", "current");
}

#[test]
fn debug_stale_pause_error() {
    for held in ["stackTrace", "scopes", "variables", "evaluate"] {
        for mode in ["current", "continued", "again", "terminated"] {
            inspect(held, mode);
        }
    }
}

#[test]
fn debug_startup_errors_remain_fatal() {
    for (name, reply) in [
        ("initialize", Reply::Initialize),
        ("launch", Reply::Launch),
        ("configurationDone", Reply::ConfigurationDone),
    ] {
        let mut command = Command::new("python3");
        let peer = include_str!("../../mock_adapter.py");
        command.args(["-u", "-c", peer, name, "startup"]);
        let mut adapter = Session::spawn(command).unwrap();
        let (changed, notifications) = async_channel::bounded(1);
        let publish = Publish {
            state: Arc::default(),
            changed,
        };
        let mut client = Client::new(&mut adapter, &publish, json!({}), Breakpoints::new());
        client
            .request(Some("worker"), name, json!({}), reply)
            .unwrap();
        let message = client.adapter.receive(TIMEOUT).unwrap();
        let error = client.message(message).unwrap_err();
        assert_eq!(error.to_string(), "startup failed");
        assert!(notifications.is_empty());
    }
}
