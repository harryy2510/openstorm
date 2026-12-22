use super::*;

fn receive(client: &mut Client<'_>) {
    let message = client.adapter.receive(TIMEOUT).unwrap();
    client.message(message).unwrap();
}

fn state(client: &Client<'_>) -> DebugState {
    client.publish.state.lock().unwrap().clone()
}

fn scenario(
    children: &str,
    live: &str,
    script: &str,
    run: impl FnOnce(&mut Client<'_>, &async_channel::Receiver<()>),
) {
    let mut command = Command::new("python3");
    let peer = include_str!("../../mock_adapter.py");
    command.args(["-u", "-c", peer, "siblings", children, live, script]);
    let mut adapter = Session::spawn(command).unwrap();
    let (changed, notifications) = async_channel::bounded(1);
    let publish = Publish {
        state: Arc::default(),
        changed,
    };
    let launch = json!({"type": "pwa-node"});
    let mut client = Client::new(&mut adapter, &publish, launch, Breakpoints::new());
    for _ in 0..children.len() * 5 {
        receive(&mut client);
    }
    assert_eq!(client.targets.len(), children.len());
    assert!(client.targets.values().all(|target| target.ready));
    let watch = DebugCommand::Watch(vec!["x".into()]);
    client.command(watch).unwrap();
    run(&mut client, &notifications);
    assert!(client.replies.is_empty());
    assert!(client.adapter.pending.is_empty());
    client.disconnect().unwrap();
    assert!(client.adapter.pending.is_empty());
}

fn event(client: &mut Client<'_>, target: &str, name: &str) {
    let reason = match name {
        "thread" => "exited",
        "entry" => "entry",
        _ => "breakpoint",
    };
    let name = if name == "entry" { "stopped" } else { name };
    let body = json!({"threadId": 1, "reason": reason, "allThreadsContinued": false});
    client.event(Some(target.into()), name, body).unwrap();
}

fn inspect(client: &mut Client<'_>, previous: u64, token: &str, watch: &str) {
    let fresh = state(client);
    assert_eq!(fresh.status, DebugStatus::Paused, "{token}");
    assert!(fresh.pause_revision > previous);
    assert!(fresh.frames.is_empty());
    assert!(fresh.variables.is_empty());
    assert!(fresh.watches.is_empty());
    for _ in 0..4 {
        receive(client);
    }
    let current = state(client);
    assert_eq!(current.pause_revision, fresh.pause_revision);
    assert_eq!(current.frames.len(), 1);
    assert_eq!(current.frames[0].id, 2);
    assert_eq!(current.frames[0].name, token);
    assert_eq!(current.variables.len(), 1);
    assert_eq!(current.variables[0].name, "local");
    assert_eq!(current.variables[0].value, token);
    assert_eq!(current.watches.len(), 1);
    assert_eq!(current.watches[0].name, watch);
    assert_eq!(current.watches[0].value, token);
}

fn stop(client: &mut Client<'_>, token: &str) {
    let previous = state(client).pause_revision;
    event(client, &token[..1], "stopped");
    inspect(client, previous, token, "x");
}

fn resume(client: &mut Client<'_>) {
    client.command(DebugCommand::Resume).unwrap();
    assert_eq!(state(client).status, DebugStatus::Paused);
    receive(client);
}

fn finish(client: &mut Client<'_>) {
    resume(client);
    assert_eq!(state(client).status, DebugStatus::Running);
}

fn silent(client: &mut Client<'_>, notifications: &async_channel::Receiver<()>) {
    let _ = notifications.try_recv();
    let before = state(client);
    let next = client.adapter.next_seq;
    receive(client);
    assert_eq!(state(client).revision, before.revision);
    assert_eq!(client.adapter.next_seq, next);
    assert!(notifications.is_empty());
}

#[test]
fn debug_sibling_continue() {
    for (mode, action) in [
        ("reply", "B+"),
        ("continued", "B?"),
        ("step", "B>"),
        ("thread", ""),
        ("terminated", ""),
    ] {
        let live = if mode == "terminated" { "A" } else { "AB" };
        let late = if mode == "continued" { "ok" } else { "" };
        let script = format!("A1 B1 B= {action} A2 {late} A+");
        scenario("AB", live, &script, |client, notifications| {
            stop(client, "A1");
            stop(client, "B1");
            let watch = DebugCommand::Watch(vec!["y".into()]);
            client.command(watch).unwrap();
            receive(client);
            assert_eq!(state(client).watches[0].value, "changed");
            let previous = state(client).pause_revision;
            let (commands, inbox) = mpsc::sync_channel(2);
            let session = DebugSession {
                commands,
                settings: Arc::default(),
                stop: mpsc::sync_channel(1).0,
                changed: notifications.clone(),
                state: client.publish.state.clone(),
            };
            session.send(DebugCommand::Resume).unwrap();
            session.send(DebugCommand::StepOver).unwrap();
            match mode {
                "reply" => resume(client),
                "step" => {
                    client.command(DebugCommand::StepOver).unwrap();
                    receive(client);
                }
                "continued" => {
                    client.command(DebugCommand::Resume).unwrap();
                    event(client, "B", mode);
                }
                _ => event(client, "B", mode),
            }
            let next = client.adapter.next_seq;
            let mut step = None;
            for _ in 0..2 {
                client.drain_step(&inbox, &mut step);
                assert!(step.is_none());
                assert_eq!(client.adapter.next_seq, next);
            }
            inspect(client, previous, "A2", "y");
            if mode == "continued" {
                silent(client, notifications);
            }
            assert!(client.replies.is_empty());
            session.send(DebugCommand::Resume).unwrap();
            client.drain_step(&inbox, &mut step);
            assert_eq!(client.replies.len(), 1);
            assert_eq!(state(client).status, DebugStatus::Paused);
            receive(client);
            assert_eq!(state(client).status, DebugStatus::Running);
        });
    }
}

fn held_resume(order: &str, result: &str) {
    let hidden = order == "hidden";
    let replaced = order == "replaced";
    let retire = result == "ok" && !replaced;
    let before = if hidden { "" } else { "A2" };
    let after = if hidden && !retire { "A2" } else { "" };
    let last = if retire { "" } else { "A+" };
    let script = format!("A1 A? B1 {before} {result} {after} {last}");
    scenario("AB", "AB", &script, |client, notifications| {
        stop(client, "A1");
        client.command(DebugCommand::Resume).unwrap();
        stop(client, "B1");
        let previous = state(client).pause_revision;
        if replaced {
            stop(client, "A2");
            event(client, "B", "continued");
        } else if !hidden {
            event(client, "B", "continued");
            inspect(client, previous, "A2", "x");
        }
        assert_eq!(client.replies.len(), 1);
        assert_eq!(client.adapter.pending.len(), 1);
        if replaced {
            silent(client, notifications);
        } else {
            receive(client);
        }
        if hidden {
            assert_eq!(state(client).frames[0].name, "B1");
            event(client, "B", "continued");
            if !retire {
                inspect(client, previous, "A2", "x");
            }
        }
        if retire {
            assert_eq!(state(client).status, DebugStatus::Running);
        } else {
            assert_eq!(state(client).frames[0].name, "A2");
            finish(client);
        }
    });
}

#[test]
fn debug_sibling_retirement() {
    scenario("ABC", "ABC", "A1 B1 B2 C1 C+ B3 B+ A2 A+", |client, _| {
        for token in ["A1", "B1", "B2", "C1"] {
            stop(client, token);
        }
        for token in ["B3", "A2"] {
            let previous = state(client).pause_revision;
            resume(client);
            inspect(client, previous, token, "x");
        }
        finish(client);
    });

    for name in ["continued", "thread", "terminated"] {
        let live = if name == "terminated" { "AC" } else { "ABC" };
        scenario("ABC", live, "A1 B1 C1 C+ A2 A+", |client, _| {
            for token in ["A1", "B1", "C1"] {
                stop(client, token);
            }
            let before = state(client);
            event(client, "B", name);
            assert_eq!(state(client).revision, before.revision);
            resume(client);
            inspect(client, before.pause_revision, "A2", "x");
            finish(client);
        });
    }

    for result in ["ok", "deny"] {
        for order in ["hidden", "reselected", "replaced"] {
            held_resume(order, result);
        }
        let script = format!("A* B1 B+ A2 {result} A+");
        scenario("AB", "AB", &script, |client, notifications| {
            event(client, "A", "stopped");
            receive(client);
            receive(client);
            stop(client, "B1");
            let previous = state(client).pause_revision;
            resume(client);
            inspect(client, previous, "A2", "x");
            assert_eq!(client.replies.len(), 2);
            assert_eq!(client.adapter.pending.len(), 2);
            silent(client, notifications);
            silent(client, notifications);
            finish(client);
        });
    }

    scenario("ABC", "ABC", "A1 C+ B1 B+ A2 A+", |client, _| {
        stop(client, "A1");
        let before = state(client);
        event(client, "C", "entry");
        receive(client);
        assert_eq!(state(client).revision, before.revision);
        stop(client, "B1");
        let previous = state(client).pause_revision;
        resume(client);
        inspect(client, previous, "A2", "x");
        finish(client);
    });
}
