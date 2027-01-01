
#[cfg(test)]
mod reader_tests {
    use super::*;
    use std::{cell::Cell, fs, io::Read as _, os::unix::fs::PermissionsExt};

    thread_local! {
        pub(super) static SPLIT: Cell<bool> = const { Cell::new(false) };
        pub(super) static TAP: Cell<Option<mpsc::Sender<Option<Duration>>>> = const { Cell::new(None) };
    }

    // A real pipe can coalesce the two writes. Force the cut inside frame1
    // and deliver its suffix, noise and the complete next event in one read.
    pub(super) fn chunks(mut pipe: std::process::ChildStdout, split: bool) -> Box<dyn io::Read> {
        if !split { return Box::new(pipe); }
        let mut bytes = vec![];
        pipe.read_to_end(&mut bytes).unwrap();
        let cut = bytes.windows(6).position(|w| w == b"frame1").unwrap() + 3;
        let rest = bytes.split_off(cut);
        Box::new(io::Cursor::new(bytes).chain(io::Cursor::new(rest)))
    }

    #[test]
    fn startup_reader_queue() {
        let dir = std::env::temp_dir().join(format!("startup-queue-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let app = dir.join("child");
        let timeout = Duration::from_secs(10);
        let spawn = |body: &str, on: bool| {
            fs::write(&app, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(&app, fs::Permissions::from_mode(0o700)).unwrap();
            let env = [("OPENSTORM_STARTUP_RECORD".into(), "test".into()),
                       ("OPENSTORM_STARTUP_TICKET".into(), "1".into())];
            let (send, tap) = mpsc::channel();
            TAP.set(Some(send));
            let run = Run::start_with(&app, if on { &env } else { &[] },
                "startup", None, &dir.join("log")).unwrap();
            (run, tap)
        };
        let script = r#"
for p in main platform run init window render1 paint1; do
    printf 'openstorm-perf {"event":"phase","phase":"%s"}\n' "$p"
done
printf 'noise\nopenstorm-perf {"event":"phase","phase":"fra'
printf 'me1"}\nmore noise\nopenstorm-perf {"event":"first_frame"}\n'
exit 0"#;
        for on in [true, false] {
            SPLIT.set(true);
            let (mut run, tap) = spawn(script, on);
            // Do not touch the consumer until BOTH markers have been sent.
            let queued: Vec<_> = (0..11).map(|_| tap.recv_timeout(timeout).unwrap()).collect();
            assert!(queued.iter().all(|v| v.is_some() == on));
            let mut phases = Vec::new();
            let first = run.wait_for_with("first_frame", timeout, |event| {
                phases.push(event.at);
            }).unwrap();
            assert_eq!(phases.len(), 8);
            if on {
                let stamps = run.startup.as_ref().unwrap();
                assert_eq!(stamps.phases.to_vec(), phases.iter().copied().map(Some).collect::<Vec<_>>());
                assert_eq!(stamps.marks, [Some((queued[8].unwrap(), phases[7])),
                                          Some((queued[10].unwrap(), first.at))]);
                assert!(queued[10].unwrap() <= phases[0]);
            } else {
                assert!(run.startup.is_none());
            }
            run.reap().unwrap();
            assert!(run.child.try_wait().unwrap().is_some());
        }
        for (body, expected) in [
            (r#"echo 'openstorm-perf {"event":"phase","event":"other"}'"#, "duplicate"),
            (r#"echo 'openstorm-perf {"event":"error"}'"#, "app reported"),
            (r#"printf 'openstorm-perf {"event":"first_frame"}'"#, "before the first_frame"),
            ("exit 7", "before the first_frame"),
            ("exec 1>&-; exec sleep 60", "before the first_frame"),
            ("printf 'openstorm-perf {'; exec sleep 60", "no first_frame"),
        ] {
            let (mut run, _) = spawn(body, true);
            let limit = if body.starts_with("printf") { Duration::from_millis(100) } else { timeout };
            let err = run.wait_for("first_frame", limit).unwrap_err();
            assert!(err.to_string().contains(expected), "{err}");
            run.reap().unwrap();
            assert!(run.child.try_wait().unwrap().is_some());
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
