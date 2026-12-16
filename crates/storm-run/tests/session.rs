use std::{
    env, fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use rustix::process::{Pid, test_kill_process_group};
use storm_run::{Invocation, RunOutput, RunSession, RunStatus};

fn executable(path: &Path, script: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn wrapper(root: &Path) -> Invocation {
    let executable_path = root.join("manager bin/npm");
    executable(&executable_path, "#!/usr/bin/env node\n");
    let cwd = root.join("app directory");
    fs::create_dir_all(&cwd).unwrap();
    Invocation {
        executable: executable_path,
        cwd,
        arguments: vec![],
    }
}

fn interpreter(root: &Path, name: &str, body: &str) -> PathBuf {
    let bin = root.join(name);
    executable(&bin.join("node"), &format!("#!/bin/sh\n{body}\n"));
    bin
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
    let bin = interpreter(
        &root,
        "node tools",
        r#"printf '%s\n' "$0" "$@" "$PWD" "$HOME" "$CARGO_PKG_NAME"
echo diagnostic >&2
exit 17"#,
    );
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
        let bin = interpreter(
            &dir,
            "node tools",
            r#"echo "$0"
/bin/sh -c 'echo ready; while [ ! -f release ]; do /bin/sleep 0.05; done; echo "$PATH"'"#,
        );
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
    let bin = interpreter(
        &root,
        "node tools",
        r#"if [ "$2" = retry ]; then echo success; exit 0; fi
/bin/sleep 60 &
echo "$$"
wait"#,
    );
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
