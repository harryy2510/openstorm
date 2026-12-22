use super::*;

fn receive(client: &mut Client<'_>) {
    let message = client.adapter.receive(TIMEOUT).unwrap();
    client.message(message).unwrap();
    assert!(client.publish.state.lock().unwrap().variables.len() <= 100);
}

fn snapshot(client: &Client<'_>) -> DebugState {
    client.publish.state.lock().unwrap().clone()
}

fn pending(client: &Client<'_>, count: usize) {
    assert_eq!(client.replies.len(), count);
    assert_eq!(client.adapter.pending.len(), count);
}

fn inspect(client: &mut Client<'_>, watch: &str, count: usize) {
    // Stop, stack, watch, scopes and a reverse request after all Variables requests.
    for _ in 0..5 {
        receive(client);
    }
    pending(client, count);
    let state = snapshot(client);
    assert_eq!(state.status, DebugStatus::Paused);
    assert_eq!(state.frames[0].id, 2);
    assert_eq!(state.watches.len(), 1);
    assert_eq!(state.watches[0].name, "x");
    assert_eq!(state.watches[0].value, watch);
    assert!(state.variables.is_empty());
    assert!(state.console.is_empty());
}

fn scenario(mode: &str, run: impl FnOnce(&mut Client<'_>, &async_channel::Receiver<()>)) {
    let mut command = Command::new("python3");
    let peer = include_str!("../../mock_adapter.py");
    command.args(["-u", "-c", peer, "variables-peer", mode]);
    let mut adapter = Session::spawn(command).unwrap();
    let (changed, notifications) = async_channel::bounded(1);
    let publish = Publish {
        state: Arc::default(),
        changed,
    };
    let mut client = Client::new(&mut adapter, &publish, json!({}), Breakpoints::new());
    let worker = Some("worker".into());
    client.targets.insert(worker, Target::default());
    if mode == "sibling" {
        let sibling = Some("sibling".into());
        client.targets.insert(sibling, Target::default());
    }
    let watch = DebugCommand::Watch(vec!["x".into()]);
    client.command(watch).unwrap();
    inspect(&mut client, "old", if mode == "limits" { 4 } else { 3 });
    notifications.try_recv().unwrap();
    run(&mut client, &notifications);
    if mode != "stop" {
        pending(&client, 0);
    }
}

#[test]
fn debug_scope_order() {
    for order in ["210", "201", "120", "102", "021", "012"] {
        scenario(order, |client, notifications| {
            let mut available = [false; 3];
            for (step, index) in order.bytes().enumerate() {
                receive(client);
                notifications.try_recv().unwrap();
                pending(client, 2 - step);
                available[usize::from(index - b'0')] = true;

                let state = snapshot(client);
                assert!(state.console.is_empty());
                let mut expected = Vec::new();
                for (i, scope) in ["Local", "Closure", "Block"].iter().enumerate() {
                    if available[i] {
                        for row in 0..[2, 3, 100][i] {
                            let name = match row {
                                0 => "x".into(),
                                _ => row.to_string(),
                            };
                            expected.push((name, format!("{scope}:{row}")));
                        }
                    }
                }
                expected.truncate(100);
                let actual: Vec<_> = state
                    .variables
                    .into_iter()
                    .map(|row| (row.name, row.value))
                    .collect();
                assert_eq!(actual, expected, "{order} after reply {step}");
            }
        });
    }
}

#[test]
fn debug_scope_limits() {
    scenario("limits", |client, notifications| {
        for _ in 0..3 {
            let error = client.adapter.receive(TIMEOUT).unwrap_err();
            assert!(matches!(error, Error::Protocol(_)));
            pending(client, 4);
            assert!(notifications.is_empty());
        }
        for remaining in (0..4).rev() {
            receive(client);
            pending(client, remaining);
        }
        let state = snapshot(client);
        assert_eq!(state.console.len(), 1);
        assert_eq!(&*state.console[0], "closure rejected");
        assert_eq!(state.variables.len(), 2);
        for (row, prefix) in state.variables.iter().zip(["0", "3"]) {
            let expected = format!("{prefix}{}", "🦀".repeat(255));
            assert_eq!(row.name, expected);
            assert_eq!(row.value, expected);
        }
    });
}

#[test]
fn debug_scope_retirement() {
    for mode in ["resume", "exit", "terminated", "again", "sibling", "stop"] {
        scenario(mode, |client, notifications| {
            receive(client);
            pending(client, 2);
            assert_eq!(snapshot(client).variables[0].value, "old");
            if mode == "stop" {
                client.disconnect().unwrap();
                return;
            }

            let replaced = matches!(mode, "again" | "sibling");
            if replaced {
                inspect(client, "fresh", 5);
                receive(client);
                assert_eq!(snapshot(client).pause_revision, 2);
            } else {
                if mode == "resume" {
                    client.command(DebugCommand::Resume).unwrap();
                }
                receive(client);
                assert!(client.pause.is_none());
                assert_eq!(snapshot(client).status, DebugStatus::Running);
            }

            notifications.try_recv().unwrap();
            let revision = snapshot(client).revision;
            let seq = client.adapter.next_seq;
            let live = if replaced { 2 } else { 0 };
            for held in [1, 0] {
                receive(client);
                pending(client, live + held);
                assert_eq!(client.adapter.next_seq, seq);
                assert!(notifications.is_empty());
                let state = snapshot(client);
                assert_eq!(state.revision, revision);
                assert!(state.console.is_empty());
                if replaced {
                    assert_eq!(state.variables.len(), 1);
                    assert_eq!(state.variables[0].value, "block");
                    assert_eq!(state.watches[0].value, "fresh");
                } else {
                    assert!(state.variables.is_empty());
                    assert!(state.watches.is_empty());
                }
            }
            if replaced {
                receive(client);
                receive(client);
                let state = snapshot(client);
                let values: Vec<_> = state.variables.into_iter().map(|row| row.value).collect();
                assert_eq!(values, ["local", "closure", "block"]);
                assert_eq!(state.watches[0].value, "fresh");
                assert!(state.console.is_empty());
            }
        });
    }
}

#[test]
fn debug_source_reference() {
    scenario("sources", |client, _| {
        for _ in 0..3 {
            receive(client);
        }
        let state = snapshot(client);
        let frames = &state.frames;
        let ids: Vec<_> = frames.iter().map(|frame| frame.id).collect();
        assert_eq!(ids, [2, 8, 7, 5, 1, 4]);
        let disk = Path::new("/project/display.js");
        for (frame, reference) in frames.iter().zip([1, 2147483647, 0, 0]) {
            assert_eq!(frame.path(), Some(disk));
            assert_eq!(frame.source.source_reference, reference);
            assert_eq!(frame.is_adapter_source(), reference > 0);
            assert_eq!(frame.disk_path(), (reference == 0).then_some(disk));
        }
        assert_eq!(frames[4].path(), None);
        assert_eq!(frames[5].path(), Some(Path::new("relative.js")));
        assert!(frames[4..].iter().all(|frame| frame.disk_path().is_none()));
        assert_eq!(client.pause.as_ref().unwrap().frame, Some(2));
        assert_eq!(state.variables[0].value, "Local:0");
        assert_eq!(state.watches[0].value, "old");
    });
}
