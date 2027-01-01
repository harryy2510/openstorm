use std::{fs, time::Instant};

use super::*;

fn check_lines(parts: &[&[u8]], expected: &[&str]) {
    let state = Mutex::new(RunOutput::default());
    let (notify, _changed) = async_channel::bounded(1);
    let mut output = OutputReader::new(&[][..]);
    for &part in parts {
        output.reader = part;
        assert!(!output.drain(&state, &notify).unwrap());
    }
    output.finish(&state);
    let rows = state.into_inner().unwrap().lines;
    let actual: Vec<_> = rows.iter().map(AsRef::as_ref).collect();
    assert_eq!(actual, expected);
}

#[test]
fn run_output_endings() {
    for size in 4095..=4097 {
        let payload = vec![b'x'; size];
        let mut line = "x".repeat(size.min(4096));
        if size > 4096 {
            line.push('…');
        }
        check_lines(&[&payload], &[&line]);
        let expected = [line.as_str(), "", "short"];
        check_lines(&[&payload, b"\n\nshort\n"], &expected);
        check_lines(&[&payload, b"\r", b"\n\r\nshort\r\n"], &expected);
        check_lines(&[&payload, b"\r\n\nshort"], &expected);
    }
    check_lines(&[b"a\r", b"b\r\r\n"], &["a\rb\r"]);
    let prefix = "x".repeat(4095);
    check_lines(&[b"tail\r"], &["tail\r"]);
    let retained = format!("{prefix}\r");
    check_lines(&[retained.as_bytes(), b"\r", b"\n"], &[&retained]);
    let line = format!("{prefix}\r…");
    check_lines(&[prefix.as_bytes(), b"\r", b"y\n"], &[&line]);
}

#[test]
fn run_output_unicode() {
    for scalar in ["é", "界", "🦀"] {
        for retained in 1..=scalar.len() {
            let prefix = "a".repeat(4096 - retained);
            let fits = retained == scalar.len();
            let ending = if fits { scalar } else { "…" };
            let expected = format!("{prefix}{ending}");
            for split in 1..scalar.len() {
                let (start, end) = scalar.as_bytes().split_at(split);
                check_lines(&[prefix.as_bytes(), start, end, b"\n"], &[&expected]);
                check_lines(&[prefix.as_bytes(), start, end], &[&expected]);
            }
        }
    }
    check_lines(&[b"a\xffb\n\xe2\x82"], &["a�b", "�"]);
    let prefix = "a".repeat(4095);
    check_lines(&[prefix.as_bytes(), b"\xffx"], &[&format!("{prefix}�…")]);
    check_lines(&[prefix.as_bytes(), b"\xc2x"], &[&format!("{prefix}�…")]);
    check_lines(&[prefix.as_bytes(), b"\xc2"], &[&format!("{prefix}�")]);
    let mixed = "a".repeat(4094);
    let expected = format!("{mixed}�…");
    check_lines(&[mixed.as_bytes(), b"\xff\xc2\xa2x"], &[&expected]);
    check_lines(&[mixed.as_bytes(), b"\xf0\x9f\xa6"], &[&expected]);
}

#[test]
fn run_output_burst() {
    let huge = "z".repeat(2 * 1024 * 1024);
    let mut reader = OutputReader::new(huge.as_bytes());
    let state = Mutex::new(RunOutput::default());
    let (notify, _changed) = async_channel::bounded(1);
    for remaining in (0..8).rev() {
        assert!(reader.drain(&state, &notify).unwrap());
        assert_eq!(reader.reader.len(), remaining * 32 * 8192);
        assert!(reader.pending.len() <= 4096);
    }

    let root = tempfile::tempdir().unwrap();
    let mut burst = String::new();
    for index in 0..2300 {
        burst.push_str(&format!("{index}\n"));
    }
    let full = "x".repeat(4096);
    burst.push_str(&huge);
    burst.push('\n');
    burst.push_str(&full);
    burst.push_str("\r\n");
    fs::write(root.path().join("burst"), burst).unwrap();

    // Hold the final unterminated line until all earlier notifications are consumed.
    let script = r#"
        /bin/cat burst || exit 1
        while [ ! -f release ]; do sleep 0.02; done
        printf 'final 🦀'
        exit 17
    "#;
    let session = RunSession::start(Invocation {
        executable: "/bin/sh".into(),
        cwd: root.path().to_owned(),
        arguments: vec!["-c".into(), script.into()],
    })
    .unwrap();
    let changed = session.notifications();
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut revision = None;
    let mut released = false;
    let output = loop {
        assert!(Instant::now() < deadline, "missing notification");
        if changed.try_recv().is_err() {
            thread::sleep(Duration::from_millis(5));
            continue;
        }
        let Some(snapshot) = session.changes_since(revision) else {
            continue;
        };
        revision = Some(snapshot.revision);
        if snapshot.status != RunStatus::Running {
            break snapshot;
        }
        if snapshot.lines.back().is_some_and(|s| s.starts_with('x')) {
            let _ = changed.try_recv();
            fs::write(root.path().join("release"), "").unwrap();
            released = true;
        }
    };
    assert!(released);
    assert_eq!(output.status, RunStatus::Exited(Some(17)));
    assert_eq!(output.lines.len(), 2000);
    for (index, row) in output.lines.iter().take(1997).enumerate() {
        assert_eq!(&**row, (303 + index).to_string());
    }
    assert_eq!(&*output.lines[1997], format!("{}…", "z".repeat(4096)));
    assert_eq!(&*output.lines[1998], full);
    assert_eq!(&*output.lines[1999], "final 🦀");
}
