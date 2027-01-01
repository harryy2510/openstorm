use std::{ffi::OsStr, os::unix::ffi::OsStrExt, os::unix::fs::symlink};

use super::*;

struct Project {
    root: PathBuf,
    shim: PathBuf,
    path: OsString,
    selected: PathBuf,
}

impl Project {
    fn new(parent: &Path, name: &str) -> Self {
        let root = parent.join(name);
        let bin = root.join("adapter bin");
        fs::create_dir_all(&bin).unwrap();
        let shim = bin.join("node");
        // A concurrent fork can inherit a writer and make exec fail with ETXTBSY.
        let scripts = Path::new("src/client/tests").canonicalize().unwrap();
        symlink(scripts.join("forward.sh"), &shim).unwrap();
        let adapter = include_str!("../../mock_shutdown.py");
        fs::write(root.join("adapter.py"), adapter).unwrap();
        fs::write(root.join("record"), []).unwrap();

        // Keep invalid bytes in PATH without creating a non-Unicode name on APFS.
        let unused = root.join(OsStr::from_bytes(b"unused \xff"));
        let selected = root.join("selected bin");
        let competitor = root.join("competitor");
        for dir in [&selected, &competitor] {
            fs::create_dir(dir).unwrap();
            symlink(scripts.join("record.sh"), dir.join("node")).unwrap();
        }
        let path = env::join_paths([&selected, &competitor, &unused]).unwrap();
        Self {
            root,
            shim,
            path,
            selected,
        }
    }

    fn node(&self) -> DebugLaunch {
        DebugLaunch::Node {
            program: self.root.join("file name.js"),
            arguments: vec!["a b".into(), "".into()],
        }
    }

    fn start(&self, launch: DebugLaunch, explicit: bool) -> DebugSession {
        let adapter = self.root.join("adapter.py");
        let node = self.shim.clone();
        let root = self.root.clone();
        let points = Breakpoints::new();
        if explicit {
            fs::write(root.join("probe"), []).unwrap();
            let path = Some(self.path.clone());
            DebugSession::start_with_path(node, adapter, root, launch, points, path)
        } else {
            DebugSession::start(node, adapter, root, launch, points)
        }
        .unwrap()
    }

    fn read(&self, name: &str) -> OsString {
        let bytes = fs::read(self.root.join(name)).unwrap();
        OsStr::from_bytes(&bytes).to_owned()
    }

    fn ready(&self, session: &DebugSession, path: &OsStr) -> PathBuf {
        snapshot(session, |state| {
            let ready = |entry: &Arc<str>| entry.as_ref() == "ready";
            state.console.iter().any(ready)
        });
        assert_eq!(self.read("invoked"), self.shim.as_os_str());
        assert_eq!(self.read("cwd"), self.root.as_os_str());
        assert_eq!(self.read("PATH"), path);
        for key in ["HOME", "CARGO_PKG_NAME"] {
            assert_eq!(self.read(key), env::var_os(key).unwrap());
        }
        if self.root.join("probe").exists() {
            let expected = self.selected.join("node");
            assert_eq!(self.read("descendant"), expected.as_os_str());
        }
        let storage = PathBuf::from(self.read("TMPDIR"));
        assert!(storage.is_dir());
        storage
    }

    fn finish(&self, session: DebugSession, storage: &Path, close: bool) {
        let alive = |file| {
            Command::new("kill")
                .arg("-0")
                .arg(self.read(file))
                .output()
                .unwrap()
                .status
                .success()
        };
        assert!(alive("adapter-pid") && alive("pid"));
        let state = Arc::clone(&session.state);
        if close {
            drop(session);
        } else {
            session.stop();
        }
        wait(|| {
            let status = state.lock().unwrap().status.clone();
            assert!(!matches!(status, DebugStatus::Failed(_)), "{status:?}");
            (status == DebugStatus::Stopped).then_some(())
        })
        .expect("debug session did not stop");
        assert_eq!(self.read("terminated"), "worker then root");
        assert!(!alive("adapter-pid"));
        assert!(!alive("pid"));
        assert!(!storage.exists());
    }
}

#[test]
fn debug_path_uses_checked_in_executables() {
    let directory = tempfile::tempdir().unwrap();
    let project = Project::new(directory.path(), "project");
    let scripts = Path::new("src/client/tests").canonicalize().unwrap();
    let adapter = project.shim.canonicalize().unwrap();
    assert_eq!(adapter, scripts.join("forward.sh"));
    for dir in [project.selected, project.root.join("competitor")] {
        let recorder = dir.join("node").canonicalize().unwrap();
        assert_eq!(recorder, scripts.join("record.sh"));
    }
}

#[test]
fn debug_path_isolation() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let a = Project::new(&root, "first");
    let b = Project::new(&root, "second");
    let ordinary = Project::new(&root, "ordinary");
    let environment = || ["PATH", "TMPDIR", "HOME", "CARGO_PKG_NAME"].map(env::var_os);
    let before = environment();
    let inherited = before[0].as_deref().unwrap();

    let first = a.start(a.node(), true);
    let second = b.start(b.node(), true);
    let one = a.ready(&first, &a.path);
    let two = b.ready(&second, &b.path);
    assert_ne!(one, two);
    assert_eq!(environment(), before);
    let third = ordinary.start(ordinary.node(), false);
    let three = ordinary.ready(&third, inherited);
    assert_ne!(three, one);
    assert_ne!(three, two);
    ordinary.finish(third, &three, false);
    a.finish(first, &one, false);
    b.finish(second, &two, true);
    assert_eq!(environment(), before);
}

#[test]
fn debug_path_inherited_stdio() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let holder = Project::new(&root, "holder");
    let peer = Project::new(&root, "peer");
    fs::write(holder.root.join("hold"), []).unwrap();
    fs::write(peer.root.join("share"), []).unwrap();

    let other = holder.start(holder.node(), true);
    let storage = holder.ready(&other, &holder.path);
    let session = peer.start(peer.node(), true);
    let private = peer.ready(&session, &peer.path);
    snapshot(&other, |state| {
        let retained = |entry: &Arc<str>| entry.as_ref() == "retained";
        state.console.iter().any(retained)
    });
    peer.finish(session, &private, false);
    holder.finish(other, &storage, true);
}

#[test]
fn debug_launch_arguments() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let project = Project::new(&root, "project");
    let capture = |launch| {
        let session = project.start(launch, true);
        let storage = project.ready(&session, &project.path);
        let bytes = fs::read(project.root.join("launch.json")).unwrap();
        project.finish(session, &storage, false);
        serde_json::from_slice::<Value>(&bytes).unwrap()
    };
    let node = capture(project.node());
    assert_eq!(node["type"], "pwa-node");
    assert_eq!(node["runtimeExecutable"], json!(project.shim));
    assert_eq!(node["program"], json!(project.root.join("file name.js")));
    assert_eq!(node["args"], json!(["a b", ""]));

    let url = "https://example.test/a?b=c";
    for executable in [Some(root.join("Chrome Browser")), None] {
        let chrome = capture(DebugLaunch::Chrome {
            url: url.into(),
            executable: executable.clone(),
            arguments: vec!["--profile=one two".into(), "--no-first-run".into()],
        });
        assert_eq!(chrome["type"], "pwa-chrome");
        assert_eq!(chrome["runtimeExecutable"], json!(executable));
        assert_eq!(chrome["url"], url);
        assert_eq!(
            chrome["runtimeArgs"],
            json!(["--profile=one two", "--no-first-run"])
        );
    }
}

#[test]
fn debug_path_cleanup() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let project = Project::new(&root, "restart");
    for close in [false, true, false] {
        let session = project.start(project.node(), true);
        let storage = project.ready(&session, &project.path);
        project.finish(session, &storage, close);
        fs::remove_file(project.root.join("terminated")).unwrap();
    }
}
