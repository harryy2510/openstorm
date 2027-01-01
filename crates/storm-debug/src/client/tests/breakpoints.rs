use super::*;

fn receive(client: &mut Client<'_>) {
    let message = client.adapter.receive(TIMEOUT).unwrap();
    client.message(message).unwrap();
}

fn drained(client: &Client<'_>) {
    assert!(client.replies.is_empty());
    assert!(client.adapter.pending.is_empty());
    for target in client.targets.values() {
        assert!(target.replacement.is_none());
        assert!(target.dirty.is_empty());
    }
}

fn scenario(mode: &str, run: impl FnOnce(&mut Client<'_>, &Path)) {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().canonicalize().unwrap();
    for file in ["a.js", "b.js"] {
        fs::write(project.join(file), "").unwrap();
    }
    let peer = include_str!("../../mock_adapter.py");
    let mut command = Command::new("python3");
    command.args(["-u", "-c", peer, "breakpoints", mode]);
    command.arg(&project);
    let mut adapter = Session::spawn(command).unwrap();
    let (changed, _notifications) = async_channel::bounded(1);
    let publish = Publish {
        state: Arc::default(),
        changed,
    };
    let mut client = Client::new(&mut adapter, &publish, json!({}), Breakpoints::new());
    let target = || Target {
        configured: true,
        configuration_sent: mode != "progress",
        ..Target::default()
    };
    client.targets.insert(None, target());
    if matches!(mode, "progress" | "encoding") {
        client.targets.insert(Some("worker".into()), target());
    }
    run(&mut client, &project);
    drained(&client);
    client.disconnect().unwrap();
    drained(&client);
}

fn select(client: &mut Client<'_>, project: &Path, a: &[u32], b: &[u32]) {
    let selection = [
        (project.join("a.js"), a.iter().copied().collect()),
        (project.join("b.js"), b.iter().copied().collect()),
    ];
    let command = DebugCommand::SetBreakpoints(selection.into());
    client.command(command).unwrap();
}

fn errors(client: &Client<'_>, count: usize) {
    let state = client.publish.state.lock().unwrap();
    assert_eq!(state.console.len(), count);
    for line in &state.console {
        assert_eq!(&**line, "A rejected");
    }
}

#[test]
fn debug_breakpoint_recovery() {
    for mode in ["add", "clear", "unverified"] {
        scenario(mode, |client, project| {
            let a = &[1, 3];
            select(client, project, a, &[]);
            receive(client);
            let accepted = client.breakpoints.clone();
            if mode == "clear" {
                assert_eq!(client.targets[&None].acknowledged, accepted);
                select(client, project, &[], &[]);
                receive(client);
            }
            drained(client);
            let known = &client.targets[&None].acknowledged;
            if mode == "add" {
                assert!(known.is_empty());
            } else {
                assert_eq!(known, &accepted);
            }
            let failures = usize::from(mode != "unverified");
            let check = |client: &Client<'_>| {
                if mode == "unverified" {
                    let rows = console_rows(client);
                    assert_eq!(rows.len(), 2);
                    diagnostic(&rows[0], "root", "a.js:1", "unverified");
                    diagnostic(&rows[1], "root", "a.js:3", "unverified");
                    assert!(client.targets[&None].bindings.is_empty());
                } else {
                    errors(client, failures);
                }
            };
            check(client);
            receive(client); // Reverse request excludes an unsolicited retry.
            let latest: &[u32] = if mode == "clear" { &[] } else { a };
            select(client, project, latest, &[7]);
            for _ in 0..=failures {
                receive(client);
            }
            assert_eq!(client.targets[&None].acknowledged, client.breakpoints);
            check(client);
        });
    }

    #[cfg(target_os = "linux")]
    for name in [b"a\xff.js", b"z\xff.js"] {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

        scenario("encoding", |client, project| {
            let z = project.join("z.js");
            let invalid = project.join(OsStr::from_bytes(name));
            fs::write(&z, "").unwrap();
            fs::write(&invalid, "").unwrap();
            assert_eq!(invalid.canonicalize().unwrap(), invalid);
            let edit = |client: &mut Client<'_>, selection| {
                let command = DebugCommand::SetBreakpoints(selection);
                client.command(command).unwrap();
                assert_eq!(client.replies.len(), 2);
                receive(client);
                receive(client);
                drained(client);
            };
            let initial = Breakpoints::from([(z, [1].into())]);
            edit(client, initial.clone());
            edit(client, Breakpoints::new());
            errors(client, 2);
            for target in client.targets.values() {
                assert_eq!(target.acknowledged, initial);
            }
            receive(client); // Neither target retried before the next edit.
            let mut selection = Breakpoints::from([(invalid.clone(), [3].into())]);
            edit(client, selection.clone());
            for target in client.targets.values() {
                assert!(target.acknowledged.is_empty());
            }
            let warning = format!("JavaScript debugging requires UTF-8 paths: {invalid:?}");
            let check = |client: &Client<'_>, count: usize| {
                let state = client.publish.state.lock().unwrap();
                assert_eq!(state.console.len(), 2 + count);
                for line in state.console.iter().skip(2) {
                    assert_eq!(&**line, warning.as_str());
                }
            };
            check(client, 1);
            let b = project.join("b.js");
            selection.insert(b.clone(), [7].into());
            edit(client, selection);
            check(client, 2);
            let expected = Breakpoints::from([(b, [7].into())]);
            for target in client.targets.values() {
                assert_eq!(target.acknowledged, expected);
            }
        });
    }
}

#[test]
fn debug_breakpoint_progress() {
    scenario("held", |client, project| {
        select(client, project, &[1], &[]);
        receive(client);
        for (sent, interim) in [(2, 3), (5, 6)] {
            select(client, project, &[sent], &[]);
            let seq = client.adapter.next_seq;
            select(client, project, &[interim], &[]);
            select(client, project, &[4], &[]);
            assert_eq!(client.adapter.next_seq, seq);
            assert_eq!(client.replies.len(), 1);
            assert_eq!(client.adapter.pending.len(), 1);
            receive(client); // Barrier before success, even on a return to 4.
            receive(client);
            let path = project.join("a.js");
            let known = &client.targets[&None].acknowledged;
            assert_eq!(known[&path], BTreeSet::from([sent]));
            receive(client);
            assert_eq!(client.targets[&None].acknowledged, client.breakpoints);
            drained(client);
        }
    });

    scenario("progress", |client, project| {
        let child = Some("worker".into());
        let stop = Stop { id: 1, thread: 1 };
        client.targets.get_mut(&None).unwrap().stop = Some(stop);
        client.pause = Some(Pause {
            target: None,
            stop,
            frame: None,
            revision: 1,
            scope_lengths: [0; MAX_SCOPES],
        });
        let mut step = Some((DebugCommand::StepOver, 1));
        select(client, project, &[1], &[7]);
        for line in 2..200 {
            select(client, project, &[line], &[7]);
        }
        select(client, project, &[2], &[7]);
        client.dispatch_step(&mut step);
        assert!(step.is_some());
        assert_eq!(client.replies.len(), 2);
        assert_eq!(client.adapter.pending.len(), 2);
        for target in client.targets.values() {
            assert!(target.replacement.is_some());
            assert_eq!(target.dirty.len(), 2);
        }
        receive(client); // Barrier. Both A requests are still outstanding.
        receive(client); // Root A rejected. B goes before the new A.
        receive(client); // B accepted.
        // Another edit while A is pending must not rearm the same failure.
        select(client, project, &[2], &[8]);
        select(client, project, &[2], &[7]);
        client.dispatch_step(&mut step);
        assert!(step.is_some());
        receive(client); // A rejected again. Configuration can finish.
        receive(client);
        assert!(client.targets[&None].ready);
        assert!(!client.targets[&child].ready);
        errors(client, 2);
        client.dispatch_step(&mut step);
        assert!(step.is_none());
        receive(client);
        assert!(client.pause.is_none());
        for _ in 0..4 {
            receive(client); // Child A, B, latest A, configurationDone.
        }
        drained(client);
        assert!(client.targets[&child].ready);
        assert_eq!(client.targets[&child].acknowledged, client.breakpoints);
        let root = &client.targets[&None].acknowledged;
        assert_eq!(root.len(), 1);
        assert_eq!(root[&project.join("b.js")], BTreeSet::from([7]));
        select(client, project, &[2], &[7]);
        assert_eq!(client.adapter.pending.len(), 1);
        receive(client); // Only root still needs A.
        errors(client, 3);
        drained(client);
        receive(client); // No loop after the last rejection.
    });

    churn(1);
    churn(100);
}

fn binding_counts(target: &Target, sources: usize, lines: usize) {
    assert_eq!(target.bindings.len(), sources);
    let count: usize = target.bindings.values().map(HashMap::len).sum();
    assert_eq!(count, lines);
    assert!(sources <= 2 * MAX_SOURCES);
    assert!(lines <= 2 * MAX_BREAKPOINTS);
}

fn churn(width: u32) {
    let publish = Publish {
        state: Arc::default(),
        changed: async_channel::bounded(1).0,
    };
    let mut ids = 0..;
    let mut settle = |target: &mut Target, success| {
        let sent = target.replacement.as_ref().unwrap();
        let points: Vec<_> = sent
            .lines
            .iter()
            .map(|_| json!({"id": ids.next().unwrap(), "verified": true}))
            .collect();
        let body = json!({"breakpoints": points});
        target.settle(success, &body, None, &publish);
        let known = &target.acknowledged;
        binding_counts(target, known.len(), known.values().map(BTreeSet::len).sum());
    };
    let mut target = Target::default();
    let mut saturated = false;
    for index in 0..3 * MAX_SOURCES {
        let path = PathBuf::from(format!("{index:03}.js"));
        let mut desired = Breakpoints::new();
        // Keep requesting reductions to one line, or full removals.
        if width > 1 {
            for old in target.acknowledged.keys() {
                desired.insert(old.clone(), [1].into());
            }
        }
        desired.insert(path.clone(), (1..=width).collect());
        target.select(&desired);
        let mut attempts = 0;
        while let Some(source) = target.next_source(&desired) {
            attempts += 1;
            assert!(attempts <= 2 * MAX_SOURCES + 1);
            let lines = desired.get(&source).cloned().unwrap_or_default();
            let adding = source == path;
            target.replacement = Some(Replacement {
                seq: 1,
                path: source,
                lines,
            });
            settle(&mut target, adding);
        }
        let known = &target.acknowledged;
        assert!(known.len() <= 2 * MAX_SOURCES);
        assert!(known.values().map(BTreeSet::len).sum::<usize>() <= 2 * MAX_BREAKPOINTS);
        assert!(known.values().all(|lines| lines.len() == width as usize));
        if !known.contains_key(&path) {
            assert_eq!(target.dirty.len(), 1);
            assert_eq!(target.dirty[0], path);
            saturated = true;
        }
    }
    assert!(saturated);
    let limit = (2 * MAX_BREAKPOINTS / width as usize).min(2 * MAX_SOURCES);
    assert_eq!(target.acknowledged.len(), limit);
    // On the next edit, successful removals make room for the deferred source.
    let last = target.dirty[0].clone();
    let desired = Breakpoints::from([(last, (1..=width).collect())]);
    target.select(&desired);
    while let Some(path) = target.next_source(&desired) {
        let lines = desired.get(&path).cloned().unwrap_or_default();
        target.replacement = Some(Replacement {
            seq: 1,
            path,
            lines,
        });
        settle(&mut target, true);
    }
    assert_eq!(target.acknowledged, desired);
    assert!(target.dirty.is_empty());
}

fn console_rows(client: &Client<'_>) -> Vec<String> {
    let state = client.publish.state.lock().unwrap();
    state.console.iter().map(ToString::to_string).collect()
}

fn diagnostic(row: &str, target: &str, location: &str, status: &str) {
    assert!(row.contains(target), "{row}");
    assert!(row.contains(location), "{row}");
    assert!(row.split_whitespace().any(|word| word == status), "{row}");
}

#[test]
fn debug_breakpoint_verification() {
    scenario("verification", |client, project| {
        client.targets.get_mut(&None).unwrap().configuration_sent = false;
        select(client, project, &[12, 37], &[]);
        receive(client);
        let rows = console_rows(client);
        assert_eq!(rows.len(), 1, "expected the unverified second line");
        diagnostic(&rows[0], "root", "a.js:37", "unverified");
        assert!(rows[0].contains("waiting for source map"));
        receive(client);
        assert!(client.targets[&None].ready);
        for _ in 0..3 {
            receive(client); // Missing status, missing ID, unknown ID.
            assert_eq!(console_rows(client), rows);
        }

        select(client, project, &[12, 37], &[7]);
        let selection = client.breakpoints.clone();
        receive(client); // Only b.js on the wire.
        drained(client);
        assert_eq!(console_rows(client), rows);
        receive(client);
        let resolved = console_rows(client);
        assert_eq!(resolved.len(), 2);
        diagnostic(&resolved[1], "root", "a.js:83", "verified");
        receive(client);
        assert_eq!(console_rows(client), resolved);
        receive(client); // Previously verified, now pending without a line.
        let changed = console_rows(client);
        assert_eq!(changed.len(), 3);
        diagnostic(&changed[2], "root", "a.js:12", "unverified");
        assert!(changed[2].contains("pending"));
        assert_eq!(client.breakpoints, selection);
        assert_eq!(client.targets[&None].acknowledged, selection);

        let stop = Stop { id: 1, thread: 1 };
        client.targets.get_mut(&None).unwrap().stop = Some(stop);
        client.pause = Some(Pause {
            target: None,
            stop,
            frame: None,
            revision: 1,
            scope_lengths: [0; MAX_SCOPES],
        });
        client.command(DebugCommand::StepOver).unwrap();
        receive(client);
        assert!(client.pause.is_none());
    });
}

#[test]
fn debug_breakpoint_identity() {
    scenario("identity", |client, project| {
        let worker = Some("worker".to_owned());
        let other = Some("other".to_owned());
        let root = client.targets.remove(&None).unwrap();
        client.targets.insert(worker.clone(), root);
        client.targets.insert(
            other.clone(),
            Target {
                configured: true,
                configuration_sent: true,
                ..Target::default()
            },
        );
        select(client, project, &[37], &[]);
        let initial = client.breakpoints.clone();
        receive(client);
        receive(client);
        let rows = console_rows(client);
        assert_eq!(rows.len(), 2, "each child must report its own pending ID");
        diagnostic(&rows[0], "worker", "a.js:37", "unverified");
        diagnostic(&rows[1], "other", "a.js:37", "unverified");
        receive(client);
        let rows = console_rows(client);
        assert_eq!(rows.len(), 3);
        diagnostic(&rows[2], "worker", "a.js:83", "verified");

        select(client, project, &[48], &[]);
        receive(client);
        receive(client);
        assert_eq!(client.targets[&other].acknowledged, initial);
        assert_eq!(client.targets[&worker].acknowledged, client.breakpoints);
        receive(client);
        binding_counts(&client.targets[&worker], 1, 1);
        binding_counts(&client.targets[&other], 1, 1);
        let rows = console_rows(client);
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[3], "A rejected");
        diagnostic(&rows[4], "worker", "a.js:48", "unverified");
        diagnostic(&rows[5], "other", "a.js:84", "verified");
        receive(client); // Superseded worker ID.
        assert_eq!(console_rows(client), rows);
        receive(client); // Other terminates.
        assert!(!client.targets.contains_key(&other));
        assert_eq!(client.targets.len(), 1);
        binding_counts(&client.targets[&worker], 1, 1);
        receive(client);
        assert_eq!(console_rows(client), rows);
        select(client, project, &[], &[]);
        receive(client);
        assert!(client.targets[&worker].acknowledged.is_empty());
        binding_counts(&client.targets[&worker], 0, 0);
        receive(client); // Removed worker ID.
        assert_eq!(console_rows(client), rows);
    });
}

#[test]
fn debug_breakpoint_identity_capacity() {
    scenario("capacity", |client, project| {
        for start in (1..=1025).step_by(256) {
            let lines: Vec<u32> = (start..start + 256).collect();
            select(client, project, &lines, &[]);
            receive(client);
            drained(client);
            assert_eq!(client.targets[&None].acknowledged, client.breakpoints);
            let rows = console_rows(client);
            binding_counts(&client.targets[&None], 1, MAX_BREAKPOINTS);
            let last = start + 255;
            assert_eq!(rows.len(), (last as usize).min(MAX_CONSOLE_LINES));
            assert!(rows.iter().all(|row| row.len() <= MAX_TEXT));
            let tail = rows.last().unwrap();
            diagnostic(tail, "root", &format!("a.js:{last}"), "unverified");
            assert!(tail.contains("遅延🦀"));
            if start > 1 {
                receive(client);
                assert_eq!(console_rows(client), rows);
            }
        }
    });
}
