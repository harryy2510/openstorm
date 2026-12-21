use std::{
    env, fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use rustix::process::{Pid, test_kill_process_group};
use storm_run::{Invocation, RunOutput, RunSession, RunStatus};

fn executable(path: &Path, script: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    // A concurrent fork can inherit a script writer and cause ETXTBSY at exec.
    let scripts = Path::new("tests/session").canonicalize().unwrap();
    symlink(scripts.join(script), path).unwrap();
}

fn wrapper(root: &Path) -> Invocation {
    let executable_path = root.join("manager bin/npm");
    if !executable_path.is_symlink() {
        executable(&executable_path, "npm.sh");
    }
    let cwd = root.join("app directory");
    fs::create_dir_all(&cwd).unwrap();
    Invocation {
        executable: executable_path,
        cwd,
        arguments: vec![],
    }
}

fn interpreter(root: &Path, script: &str) -> PathBuf {
    let bin = root.join("node tools");
    executable(&bin.join("node"), script);
    bin
}

#[test]
fn run_path_uses_checked_in_executables() {
    let project = tempfile::tempdir().unwrap();
    let scripts = Path::new("tests/session").canonicalize().unwrap();
    for script in ["record.sh", "isolate.sh", "cleanup.sh"] {
        let root = project.path().join(script);
        let manager = wrapper(&root);
        assert_eq!(wrapper(&root), manager);
        let npm = manager.executable.canonicalize().unwrap();
        assert_eq!(npm, scripts.join("npm.sh"));
        let node = interpreter(&root, script).join("node");
        assert_eq!(node.canonicalize().unwrap(), scripts.join(script));
    }
}

fn wait_for(session: &RunSession, ready: impl Fn(&RunOutput) -> bool) -> RunOutput {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let output = session.changes_since(None).unwrap();
        if ready(&output) {
            return output;
        }
        assert_eq!(output.status, RunStatus::Running, "{output:?}");
        assert!(Instant::now() < deadline, "{output:?}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn finished(session: &RunSession) -> RunOutput {
    wait_for(session, |output| output.status != RunStatus::Running)
}

#[test]
fn explicit_path_requires_an_absolute_program() {
    let invocation = Invocation {
        executable: "npm".into(),
        cwd: "/".into(),
        arguments: vec![],
    };
    let result = RunSession::start_with_path(invocation, "/bin".into());
    assert!(matches!(result, Err(e) if e.kind() == std::io::ErrorKind::InvalidInput));
}

#[test]
fn run_env_node() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    let mut invocation = wrapper(&root);
    let bin = interpreter(&root, "record.sh");
    let literal = "two words; $(echo bad) * '$HOME'";
    invocation.arguments = vec!["--".into(), literal.into(), "".into()];
    let node = bin.join("node");
    let manager = invocation.executable.clone();
    let cwd = invocation.cwd.clone();
    let session = RunSession::start_with_path(invocation, bin.into_os_string()).unwrap();
    let output = finished(&session);
    assert_eq!(output.status, RunStatus::Exited(Some(17)));
    let lines: Vec<_> = output.lines.iter().map(AsRef::as_ref).collect();
    assert_eq!(
        lines,
        [
            node.to_str().unwrap(),
            manager.to_str().unwrap(),
            "--",
            literal,
            "",
            cwd.to_str().unwrap(),
            &env::var("HOME").unwrap(),
            &env::var("CARGO_PKG_NAME").unwrap(),
            "diagnostic",
        ]
    );
}

#[test]
fn run_path_isolation() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    let parent = env::var_os("PATH").unwrap();
    let launch = |name| {
        let dir = root.join(name);
        let bin = interpreter(&dir, "isolate.sh");
        let invocation = wrapper(&dir);
        let release = invocation.cwd.join("release");
        let path = bin.clone().into_os_string();
        let session = RunSession::start_with_path(invocation, path).unwrap();
        wait_for(&session, |out| {
            out.lines.back().is_some_and(|line| &**line == "ready")
        });
        (session, release, bin)
    };
    let sessions = [launch("one"), launch("two")];
    assert_eq!(env::var_os("PATH").as_ref(), Some(&parent));
    let ordinary = RunSession::start(Invocation {
        executable: "/bin/sh".into(),
        cwd: root.clone(),
        arguments: vec!["-c".into(), r#"printf %s "$PATH" > inherited"#.into()],
    })
    .unwrap();
    assert_eq!(finished(&ordinary).status, RunStatus::Exited(Some(0)));
    assert_eq!(
        fs::read(root.join("inherited")).unwrap(),
        parent.as_encoded_bytes()
    );

    for (session, release, bin) in sessions {
        fs::write(release, "").unwrap();
        let output = finished(&session);
        assert_eq!(output.status, RunStatus::Exited(Some(0)));
        let lines: Vec<_> = output.lines.iter().map(AsRef::as_ref).collect();
        let node = bin.join("node");
        let expected = [node.to_str().unwrap(), "ready", bin.to_str().unwrap()];
        assert_eq!(lines, expected);
    }
    assert_eq!(env::var_os("PATH"), Some(parent));
}

#[test]
fn run_path_cleanup() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    let bin = interpreter(&root, "cleanup.sh");
    let path = bin.into_os_string();
    for stop in [true, false] {
        let session = RunSession::start_with_path(wrapper(&root), path.clone()).unwrap();
        let output = wait_for(&session, |out| !out.lines.is_empty());
        let group = Pid::from_raw(output.lines[0].parse().unwrap()).unwrap();
        test_kill_process_group(group).unwrap();
        if stop {
            session.stop();
            assert_eq!(finished(&session).status, RunStatus::Stopped);
        }
        drop(session);
        let deadline = Instant::now() + Duration::from_secs(10);
        while test_kill_process_group(group) != Err(rustix::io::Errno::SRCH) {
            assert!(Instant::now() < deadline, "group {group:?} survived");
            thread::sleep(Duration::from_millis(10));
        }
    }

    let mut invocation = wrapper(&root);
    invocation.arguments.push("retry".into());
    let session = RunSession::start_with_path(invocation, path).unwrap();
    let output = finished(&session);
    assert_eq!(output.status, RunStatus::Exited(Some(0)));
    assert_eq!(&*output.lines[0], "success");
}

#[test]
fn run_esm_location() {
    use storm_run::SourceLocation;

    let fixture = tempfile::tempdir().unwrap();
    let base = fixture.path().canonicalize().unwrap();
    let root = base.join("project");
    let cwd = root.join("src");
    fs::create_dir_all(&cwd).unwrap();
    let resolve = |text: &str| SourceLocation::resolve(text, &cwd, &root);
    let path = cwd.join("my λ#?%20.mjs");
    fs::write(&path, "").unwrap();
    let url = format!("file://{}/my%20%CE%BB%23%3F%2520.mjs", cwd.display());
    for line in [
        format!("at {url}:2:9"),
        format!("    at start ({url}:2:9)"),
        format!("{}:2:9", path.display()),
        format!("at {}:2:9", path.display()),
        "at start (my λ#?%20.mjs:2:9)".into(),
        "my λ#?%20.mjs:2:9".into(),
    ] {
        assert_eq!(
            resolve(&line),
            Some(SourceLocation {
                path: path.clone(),
                line: 1,
                column: 8,
            }),
            "{line}"
        );
    }

    let nested = cwd.join("2026:/start.mjs");
    fs::create_dir(nested.parent().unwrap()).unwrap();
    fs::write(&nested, "").unwrap();
    assert_eq!(
        resolve("2026:/start.mjs:2:9"),
        Some(SourceLocation {
            path: nested.canonicalize().unwrap(),
            line: 1,
            column: 8,
        })
    );

    let literal = "part:one%20.mjs";
    fs::write(cwd.join(literal), "").unwrap();
    for file in [literal.to_owned(), cwd.join(literal).display().to_string()] {
        assert_eq!(
            resolve(&format!("{file}:1:1")).unwrap().path,
            cwd.join(literal)
        );
    }

    for source in [
        "about:blank",
        "mailto:user@example.org",
        "custom+test.v1:one%20.mjs",
        literal,
    ] {
        let decoy = cwd.join(source);
        fs::write(&decoy, "").unwrap();
        assert_eq!(resolve(&format!("{source}:2:9")).unwrap().path, decoy);
        assert_eq!(resolve(&format!("at {source}:2:9")), None, "{source}");
        assert_eq!(
            resolve(&format!("at start ({source}:2:9)")),
            None,
            "{source}"
        );
    }

    fs::write(cwd.join("plain.mjs"), "").unwrap();
    fs::write(base.join("outside.mjs"), "").unwrap();
    symlink(base.join("outside.mjs"), cwd.join("escape.mjs")).unwrap();
    for invalid in [
        format!("file://remote{}/plain.mjs", cwd.display()),
        format!("https://localhost{}/plain.mjs", cwd.display()),
        format!("file://{}/missing.mjs", cwd.display()),
        "https:example.org/start.mjs".into(),
        "HtTpS:example.org/start.mjs".into(),
        "http:example.org/start.mjs".into(),
        "Ws:example.org/start.mjs".into(),
        "wss:example.org/start.mjs".into(),
        "ftp:example.org/start.mjs".into(),
        "https:[broken/start.mjs".into(),
        "file://[broken/start.mjs".into(),
        "webpack://[broken/start.mjs".into(),
        "webpack://host/code.mjs".into(),
        "data:text/javascript,throw".into(),
        "node:internal/modules".into(),
        "blob:nodedata:d0360e2f-caee-469f-9a2f-87d5b0456f6f".into(),
        "blob:https://example.org/d0360e2f-caee-469f-9a2f-87d5b0456f6f".into(),
        "BlOb:nodedata:d0360e2f-caee-469f-9a2f-87d5b0456f6f".into(),
    ] {
        // Even a matching local file must not rescue a rejected URL.
        let decoy = cwd.join(&invalid);
        fs::create_dir_all(decoy.parent().unwrap()).unwrap();
        fs::write(decoy, "").unwrap();
        assert_eq!(resolve(&format!("at {invalid}:2:9")), None, "{invalid}");
    }
    for suffix in ["", "/../../outside.mjs", "/escape.mjs"] {
        let line = format!("file://{}{suffix}:1:1", cwd.display());
        assert_eq!(resolve(&line), None, "{line}");
    }
    for coordinates in [
        "0:1",
        "1:0",
        "18446744073709551616:1",
        "1:18446744073709551616",
    ] {
        assert_eq!(resolve(&format!("{url}:{coordinates}")), None);
    }
}
