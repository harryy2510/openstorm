use super::*;

fn receive(client: &mut Client<'_>) {
    let message = client.adapter.receive(TIMEOUT).unwrap();
    client.message(message).unwrap();
}

fn snapshot(client: &Client<'_>) -> DebugState {
    client.publish.state.lock().unwrap().clone()
}

fn until_output(client: &mut Client<'_>, output: &str) {
    for _ in 0..10 {
        receive(client);
        let state = snapshot(client);
        if state.console.back().map(AsRef::as_ref) == Some(output) {
            return;
        }
    }
    panic!("missing adapter output: {output}");
}

fn paused(client: &Client<'_>, revision: u64) {
    let state = snapshot(client);
    assert_eq!(state.status, DebugStatus::Paused);
    assert_eq!(state.pause_revision, revision);
    assert_eq!(state.frames[0].id, 2);
    assert_eq!(state.variables[0].value, "42");
    assert_eq!(state.watches[0].value, "42");
    assert!(client.is_paused(revision));
}

fn running(client: &mut Client<'_>) {
    let state = snapshot(client);
    assert_eq!(state.status, DebugStatus::Running);
    assert!(state.frames.is_empty());
    assert!(state.variables.is_empty());
    assert!(state.watches.is_empty());
    assert_eq!(&*state.console[0], "ready");
    assert!(client.pause.is_none());
    let seq = client.adapter.next_seq;
    client.command(DebugCommand::StepOver).unwrap();
    client.evaluate_watches().unwrap();
    assert_eq!(client.adapter.next_seq, seq);
}

fn silent(client: &mut Client<'_>, notifications: &async_channel::Receiver<()>) {
    let _ = notifications.try_recv();
    let before = snapshot(client);
    let seq = client.adapter.next_seq;
    receive(client);
    assert_eq!(snapshot(client).revision, before.revision);
    assert_eq!(snapshot(client).console, before.console);
    assert!(notifications.is_empty());
    assert_eq!(client.adapter.next_seq, seq);
}

fn scenario(
    held: &str,
    mode: &str,
    run: impl FnOnce(&mut Client<'_>, &async_channel::Receiver<()>),
) {
    let mut command = Command::new("python3");
    let peer = include_str!("../../mock_adapter.py");
    command.args(["-u", "-c", peer, held, mode]);
    let mut adapter = Session::spawn(command).unwrap();
    let (changed, notifications) = async_channel::bounded(1);
    let publish = Publish {
        state: Arc::default(),
        changed,
    };
    let launch = json!({"type": "pwa-node"});
    let mut client = Client::new(&mut adapter, &publish, launch, Breakpoints::new());
    let worker = Some("worker".into());
    client.targets.insert(worker, Target::default());
    if !mode.starts_with("exit-") {
        let other = Some("other".into());
        client.targets.insert(other, Target::default());
    }
    if mode.starts_with("resume-") || mode.starts_with("exit-") || held == "evaluate" {
        let watch = DebugCommand::Watch(vec!["x".into()]);
        client.command(watch).unwrap();
    }
    until_output(&mut client, "ready");
    if mode.starts_with("resume-") {
        paused(&client, 1);
    }
    run(&mut client, &notifications);
    assert!(client.replies.is_empty());
    assert!(client.adapter.pending.is_empty());
}

#[test]
fn debug_resume_reply() {
    for (name, mode, action) in [
        ("continue", "resume-false", DebugCommand::Resume),
        ("continue", "resume-true", DebugCommand::Resume),
        ("continue", "resume-omitted", DebugCommand::Resume),
        ("next", "resume-omitted", DebugCommand::StepOver),
        ("stepIn", "resume-omitted", DebugCommand::StepInto),
        ("stepOut", "resume-omitted", DebugCommand::StepOut),
    ] {
        scenario(name, mode, |client, _| {
            client.command(action).unwrap();
            receive(client);
            running(client);
            assert_eq!(client.watches, ["x"]);
        });
    }
    for held in ["stackTrace", "scopes", "variables", "evaluate"] {
        for mode in ["late-success", "late-error"] {
            scenario(held, mode, |client, notifications| {
                client.command(DebugCommand::Resume).unwrap();
                receive(client);
                running(client);
                assert_eq!(client.replies.len(), 1);
                assert_eq!(client.adapter.pending.len(), 1);
                silent(client, notifications);
                running(client);
            });
        }
    }
}

#[test]
fn debug_resume_order() {
    for order in ["event", "event-again", "again", "terminated"] {
        for suffix in ["", "-reject"] {
            let mode = format!("resume-{order}{suffix}");
            scenario("continue", &mode, |client, notifications| {
                client.command(DebugCommand::Resume).unwrap();
                if order.starts_with("event") || order == "terminated" {
                    receive(client);
                    running(client);
                }
                if order.ends_with("again") {
                    until_output(client, "again");
                    paused(client, 2);
                }
                silent(client, notifications);
                if order.ends_with("again") {
                    paused(client, 2);
                } else {
                    running(client);
                }
            });
        }
    }
    scenario("continue", "resume-entry", |client, notifications| {
        silent(client, notifications);
        paused(client, 1);
    });
    scenario("next", "resume-reject", |client, _| {
        client.command(DebugCommand::StepOver).unwrap();
        let before = snapshot(client);
        receive(client);
        paused(client, 1);
        let after = snapshot(client);
        assert_eq!(after.revision, before.revision + 1);
        assert_eq!(after.console.len(), 2);
        let error = format!("error{}", "!".repeat(MAX_TEXT - 5));
        assert_eq!(&*after.console[1], error);
        client.command(DebugCommand::StepOver).unwrap();
        receive(client);
        running(client);
    });
}

#[test]
fn debug_resume_thread() {
    for mode in ["resume-thread-match", "resume-thread-all", "resume-thread"] {
        scenario("continue", mode, |client, notifications| {
            silent(client, notifications);
            paused(client, 1);
            silent(client, notifications);
            paused(client, 1);
            receive(client);
            running(client);
        });
    }
}

fn exited(client: &mut Client<'_>, notifications: &async_channel::Receiver<()>) {
    let _ = notifications.try_recv();
    let before = snapshot(client);
    assert_eq!(before.status, DebugStatus::Paused);
    let seq = client.adapter.next_seq;
    receive(client);
    running(client);
    notifications.try_recv().unwrap();
    assert_eq!(client.watches, ["x"]);
    assert!(client.targets.contains_key(&Some("worker".into())));
    assert!(!client.ended);
    for command in [
        DebugCommand::Resume,
        DebugCommand::StepInto,
        DebugCommand::StepOut,
    ] {
        client.command(command).unwrap();
    }
    assert_eq!(client.adapter.next_seq, seq);
    let after = snapshot(client);
    assert_eq!(after.revision, before.revision + 1);
    assert_eq!(after.console, before.console);
    assert!(notifications.is_empty());
}

#[test]
fn debug_thread_exit() {
    scenario("next", "resume-exit", |client, notifications| {
        // Started, another thread, then the same ID in a second session.
        for _ in 0..3 {
            silent(client, notifications);
            paused(client, 1);
        }
        exited(client, notifications);
        silent(client, notifications);
        assert!(client.targets.contains_key(&Some("worker".into())));
        silent(client, notifications);
        assert!(!client.targets.contains_key(&Some("worker".into())));
        running(client);
    });
}

#[test]
fn debug_thread_exit_late() {
    for held in ["stackTrace", "scopes", "variables", "evaluate"] {
        for mode in ["exit-success", "exit-error"] {
            scenario(held, mode, |client, notifications| {
                client.command(DebugCommand::StepOver).unwrap();
                exited(client, notifications);
                assert_eq!(client.replies.len(), 2);
                assert_eq!(client.adapter.pending.len(), 2);
                until_output(client, "again");
                paused(client, 2);
                assert_eq!(client.replies.len(), 2);
                assert_eq!(client.adapter.pending.len(), 2);
                for remaining in [1, 0] {
                    silent(client, notifications);
                    assert_eq!(client.replies.len(), remaining);
                    assert_eq!(client.adapter.pending.len(), remaining);
                    paused(client, 2);
                    let state = snapshot(client);
                    assert_eq!(state.frames.len(), 1);
                    assert_eq!(state.frames[0].name, "main");
                    assert_eq!(state.variables.len(), 1);
                    assert_eq!(state.watches.len(), 1);
                    assert_eq!(state.watches[0].name, "x");
                }
                client.disconnect().unwrap();
            });
        }
    }
}
