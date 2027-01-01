use super::*;

fn receive(client: &mut Client<'_>) {
    let message = client.adapter.receive(TIMEOUT).unwrap();
    client.message(message).unwrap();
}

fn obsolete(client: &mut Client<'_>, session: &DebugSession, remaining: usize) {
    let _ = session.changed.try_recv();
    let before = session.changes_since(None).unwrap();
    assert!(before.watches.is_empty());
    assert_eq!(before.console.len(), 1);
    assert_eq!(&*before.console[0], "held");
    receive(client);
    assert!(session.changes_since(Some(before.revision)).is_none());
    assert!(session.changed.is_empty());
    assert_eq!(client.replies.len(), remaining);
    assert_eq!(client.adapter.pending.len(), remaining);
}

#[test]
fn debug_watch_coalescing() {
    let mut command = Command::new("python3");
    let peer = include_str!("../../watch_adapter.py");
    command.args(["-u", "-c", peer, "worker"]);
    let mut adapter = Session::spawn(command).unwrap();
    let (changed, notifications) = async_channel::bounded(1);
    let publish = Publish {
        state: Arc::default(),
        changed,
    };
    let session = DebugSession {
        commands: mpsc::sync_channel(1).0,
        settings: Arc::default(),
        stop: mpsc::sync_channel(1).0,
        changed: notifications,
        state: publish.state.clone(),
    };
    let mut client = Client::new(&mut adapter, &publish, json!({}), Breakpoints::new());
    let worker = Some("worker".into());
    client.targets.insert(worker, Target::default());
    let select = |names: &[&str]| {
        let expressions = names.iter().map(|name| name.to_string()).collect();
        session.send(DebugCommand::Watch(expressions)).unwrap();
    };
    let names = ["a", "b", "c", "d"];
    select(&names);
    client.drain_settings(&session.settings);
    for _ in 0..4 {
        receive(&mut client); // stop, stack, scopes, held
    }
    assert_eq!(client.replies.len(), 4);
    select(&[]);
    select(&["intermediate"]);
    select(&names);
    receive(&mut client); // acknowledge the peer barrier after submission
    let seq = client.adapter.next_seq;
    obsolete(&mut client, &session, 3);
    obsolete(&mut client, &session, 2);
    client.drain_settings(&session.settings);
    assert_eq!(client.adapter.next_seq, seq + 4);
    obsolete(&mut client, &session, 5);
    obsolete(&mut client, &session, 4);

    for _ in 0..3 {
        receive(&mut client);
    }
    assert_eq!(client.pause_revision, 2);
    assert_eq!(client.pause.as_ref().unwrap().frame, Some(2));
    for remaining in (4..8).rev() {
        obsolete(&mut client, &session, remaining);
    }
    for _ in 0..4 {
        receive(&mut client);
    }
    let live = session.changes_since(None).unwrap();
    assert_eq!(live.watches.len(), 4);
    assert!(live.watches.iter().all(|row| row.value == "live"));

    receive(&mut client); // third stop, stack still outstanding
    select(&["final"]);
    let seq = client.adapter.next_seq;
    receive(&mut client);
    assert_eq!(client.adapter.next_seq, seq + 1); // scopes only
    client.drain_settings(&session.settings);
    receive(&mut client); // scopes
    for _ in 0..3 {
        let error = client.adapter.receive(TIMEOUT).unwrap_err();
        assert!(matches!(error, Error::Protocol(_)));
        assert_eq!(client.replies.len(), 1);
        assert_eq!(client.adapter.pending.len(), 1);
    }
    receive(&mut client); // correctly correlated evaluation
    receive(&mut client); // done
    let state = session.changes_since(None).unwrap();
    assert_eq!(state.watches.len(), 1);
    assert_eq!(state.watches[0].name, "final");
    assert_eq!(state.watches[0].value, "last");
    assert_eq!(state.console.len(), 2);
    assert_eq!(&*state.console[1], "done");
    assert!(client.replies.is_empty());
    assert!(client.adapter.pending.is_empty());

    #[cfg(unix)]
    assert_eq!(stop_with_pending_watches("ack"), DebugStatus::Stopped);
}
