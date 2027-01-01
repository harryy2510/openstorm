use std::{
    ffi::{OsStr, OsString},
    fs,
    os::unix::{
        ffi::OsStrExt,
        fs::{PermissionsExt, symlink},
    },
    thread,
    time::{Duration, Instant},
};

use gpui_kit::{TestAppContext, VisualTestContext, WindowHandle};
use rustix::process::{Pid, test_kill_process};

use super::*;

fn tool(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

struct Mounted {
    _directory: tempfile::TempDir,
    root: PathBuf,
    window: WindowHandle<MainWindow>,
    panel: Entity<DebugPanel>,
    cx: VisualTestContext,
}

impl Mounted {
    async fn open(cx: &mut TestAppContext, script: &str) -> Self {
        cx.executor().allow_parking();
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let path = root.join("debug.cjs");
        fs::write(&path, script).unwrap();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(path), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        let panel = window
            .update(cx, |view, window, cx| view.debugger(window, cx))
            .unwrap();
        Self {
            _directory: directory,
            root,
            window,
            panel,
            cx: VisualTestContext::from_window(window.into(), cx),
        }
    }

    fn wait(&mut self, predicate: impl Fn(&DebugState) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            self.cx.run_until_parked();
            if self.panel.read_with(&self.cx, |p, _| predicate(&p.state)) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "debug state: {:?}",
                self.panel.read_with(&self.cx, |p, _| p.state.clone())
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn stop(&mut self) {
        self.cx.dispatch_action(StopDebugging);
        self.wait(|state| state.status == DebugStatus::Stopped);
    }

    fn recorder(&mut self) {
        let adapter = self.root.join("adapter.py");
        fs::write(&adapter, include_str!("record_launch.py")).unwrap();
        let decoy = "#!/bin/sh\necho wrong > decoy-ran\nexit 1\n";
        tool(&self.root.join("node"), decoy);
        let bin = self.root.join("competitor");
        tool(&bin.join("node"), decoy);
        self.panel.update(&mut self.cx, |panel, _| {
            panel.adapter = Some(adapter);
            panel.tools = RunTools {
                path: Some(bin.into_os_string()),
                fallback: Vec::new(),
                node: None,
            };
        });
    }

    fn recorded(&mut self, node: &Path, expected: &str) {
        self.wait(|s| s.console.iter().any(|line| line.as_ref() == "recorded"));
        self.stop();
        let read = |file| fs::read_to_string(self.root.join(file)).unwrap();
        assert_eq!(read("invoked"), node.to_str().unwrap());
        assert_eq!(read("adapter"), text(&self.root.join("adapter.py")));
        assert_eq!(read("launch"), expected);
        assert!(!self.root.join("decoy-ran").exists());
    }

    fn reject(&mut self, node: Option<PathBuf>, reason: &str) {
        self.panel.update(&mut self.cx, |p, _| p.tools.node = node);
        self.cx.dispatch_action(DebugCurrentFile);
        self.assert_rejected(reason);
    }

    fn assert_rejected(&mut self, reason: &str) {
        self.wait(|s| matches!(s.status, DebugStatus::Failed(_)));
        self.panel.read_with(&self.cx, |panel, _| {
            assert!(panel.session.is_none() && panel.task.is_none());
            assert!(panel.error.is_none());
            let DebugStatus::Failed(message) = &panel.state.status else {
                unreachable!()
            };
            assert!(message.contains(reason), "{message}");
        });
        for marker in ["decoy-ran", "invoked", "adapter", "path", "launch"] {
            assert!(!self.root.join(marker).exists(), "{marker}");
        }
    }
}

fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}

const RECORDER: &str = r#"#!/bin/sh
printf '%s' "$0" > invoked
printf '%s' "$1" > adapter
printf '%s' "$PATH" > path
exec /usr/bin/python3 "$@"
"#;

#[gpui_kit::test]
async fn debug_node_errors(cx: &mut TestAppContext) {
    let mut run = Mounted::open(cx, "").await;
    run.recorder();
    let root = run.root.clone();
    symlink("/bin/sh", root.join("competitor/sh")).unwrap();
    symlink("/usr/bin/pgrep", root.join("competitor/pgrep")).unwrap();
    let dangling = root.join("dangling");
    symlink(root.join("missing"), &dangling).unwrap();
    let disabled = root.join("disabled");
    fs::write(&disabled, RECORDER).unwrap();
    for invalid in [
        PathBuf::new(),
        "node".into(),
        "./node".into(),
        root.join("missing"),
        dangling,
        root.clone(),
        disabled,
    ] {
        run.reject(Some(invalid), "OPENSTORM_NODE");
    }
    // APFS requires Unicode filenames. Linux can exercise the DAP rejection.
    #[cfg(target_os = "linux")]
    {
        let raw = root.join(OsStr::from_bytes(b"node\xff"));
        tool(&raw, RECORDER);
        run.reject(Some(raw), "UTF-8");
    }
    run.panel.update(&mut run.cx, |panel, _| {
        panel.tools.path = Some(":.:relative".into());
    });
    run.reject(None, "Install node");
    run.panel.update(&mut run.cx, |panel, _| {
        panel.tools.path = Some(root.join("competitor").into_os_string());
    });
    let shim = root.join("selected/node");
    tool(&shim, "#!/missing/openstorm-interpreter\n");
    run.reject(Some(shim.clone()), "Check Node");
    // Repair just the interpreter and retry the same launch on the same panel.
    tool(&shim, RECORDER);
    run.cx.dispatch_action(DebugCurrentFile);
    let program = root.join("debug.cjs");
    let expected = format!("pwa-node\n{}\n{}", text(&shim), text(&program));
    run.recorded(&shim, &expected);
}

#[gpui_kit::test]
async fn debug_node_stop_tools(cx: &mut TestAppContext) {
    let mut run = Mounted::open(cx, "").await;
    run.recorder();
    let root = run.root.clone();
    let fallback = root.join("Homebrew bin");
    let shim = fallback.join("node");
    tool(&shim, RECORDER);
    run.panel.update(&mut run.cx, |panel, _| {
        panel.tools.path = None;
        panel.tools.fallback = vec![fallback.clone()];
    });
    run.reject(None, "Add sh to PATH");

    let bin = root.join("bin");
    fs::create_dir(&bin).unwrap();
    symlink("/bin/sh", bin.join("sh")).unwrap();
    run.panel.update(&mut run.cx, |panel, _| {
        panel.tools.path = Some(bin.clone().into_os_string());
    });
    run.reject(None, "Add pgrep to PATH");
    fs::write(bin.join("pgrep"), "").unwrap();
    run.reject(None, "Add pgrep to PATH");

    fs::remove_file(bin.join("pgrep")).unwrap();
    symlink("/usr/bin/pgrep", bin.join("pgrep")).unwrap();
    run.cx.dispatch_action(DebugCurrentFile);
    let program = root.join("debug.cjs");
    let expected = format!("pwa-node\n{}\n{}", text(&shim), text(&program));
    run.recorded(&shim, &expected);
    let path = env::join_paths([bin, fallback]).unwrap();
    assert_eq!(fs::read(root.join("path")).unwrap(), path.as_bytes());
}

#[gpui_kit::test]
async fn debug_chrome_selection(cx: &mut TestAppContext) {
    let mut run = Mounted::open(cx, "").await;
    run.recorder();
    let root = run.root.clone();
    let shim = root.join("selected tools/node");
    let browser = root.join("Chrome Browser");
    tool(&root.join("forward"), RECORDER);
    fs::create_dir(root.join("selected tools")).unwrap();
    symlink(root.join("forward"), &shim).unwrap();
    let unused = root.join(OsStr::from_bytes(b"unused\xff"));
    let bin = root.join("competitor");
    run.panel.update(&mut run.cx, |panel, _| {
        panel.tools.node = Some(shim.clone());
        panel.tools.path = Some(env::join_paths([&bin, &unused]).unwrap());
        panel.browser = Some(browser.clone());
    });
    let url = "https://example.test/a?b=c";
    let start = |run: &mut Mounted| {
        run.window
            .update(&mut run.cx, |view, window, cx| {
                view.confirm_debug_text(DebugText::ChromeUrl, url.into(), window, cx);
            })
            .unwrap();
    };
    start(&mut run);
    run.assert_rejected("Add sh to PATH to stop Node or Chrome");
    symlink("/bin/sh", bin.join("sh")).unwrap();
    start(&mut run);
    run.assert_rejected("Add pgrep to PATH to stop Node or Chrome");
    symlink("/usr/bin/pgrep", bin.join("pgrep")).unwrap();
    start(&mut run);
    let launch = format!("pwa-chrome\n{}\n{url}\n[]", text(&browser));
    run.recorded(&shim, &launch);
    let expected = env::join_paths([shim.parent().unwrap(), &bin, &unused]).unwrap();
    assert_eq!(fs::read(root.join("path")).unwrap(), expected.as_bytes());
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Finder,
    Terminal,
    Named,
    Renamed,
}

struct Selection {
    shim: PathBuf,
    path: OsString,
    adapter: PathBuf,
    probe: PathBuf,
    descendant: bool,
}

impl Selection {
    fn install(run: &mut Mounted, source: Source) -> Self {
        let root = &run.root;
        let real = storm_run::path_executable("node", &env::var_os("PATH").unwrap()).unwrap();
        symlink(real, root.join("real")).unwrap();
        let fallback = root.join("Homebrew bin");
        let terminal = root.join("terminal");
        let explicit = root.join("selected tools");
        let renamed = source == Source::Renamed;
        let name = if renamed { "custom" } else { "node" };
        let shim = match source {
            Source::Finder => fallback.join(name),
            Source::Terminal => terminal.join(name),
            Source::Named | Source::Renamed => explicit.join(name),
        };
        // All competitors work. A probe alone must never count as a launch.
        let forward = r#"#!/bin/sh
printf '%s\n' "$0" "$PWD" "$PATH" "$@" > "call-$$"
exec "$PWD/real" "$@"
"#;
        tool(&fallback.join("node"), forward);
        tool(&terminal.join("node"), forward);
        // js-debug runs sh by name on Stop. Its script uses pgrep and shell kill.
        // Expose only those tools, never the system Node.
        let system = root.join("usr/bin");
        fs::create_dir_all(&system).unwrap();
        symlink("/bin/sh", system.join("sh")).unwrap();
        symlink("/usr/bin/pgrep", system.join("pgrep")).unwrap();
        let mut dirs = Vec::new();
        if source == Source::Finder {
            // Mirror Finder so Ubuntu's /usr/bin/node cannot satisfy the lookup.
            for dir in ["usr/bin", "bin", "usr/sbin", "sbin"] {
                let local = root.join(dir);
                fs::create_dir_all(&local).unwrap();
                dirs.push(local);
            }
        } else {
            dirs.push(terminal.clone());
            dirs.push(system);
        }
        let path = Some(env::join_paths(&dirs).unwrap());
        let node = matches!(source, Source::Named | Source::Renamed).then(|| shim.clone());
        if node.is_some() {
            let target = root.join("dispatcher");
            let check = format!("[ \"${{0##*/}}\" = {name} ] || exit 89\nexec ");
            tool(&target, &forward.replace("exec ", &check));
            fs::create_dir(&explicit).unwrap();
            symlink(target, &shim).unwrap();
        }
        if source == Source::Named {
            dirs.insert(0, explicit);
        }
        dirs.push(fallback.clone());
        let adapter = run.panel.update(&mut run.cx, |panel, _| {
            panel.tools = RunTools {
                path,
                node,
                fallback: vec![fallback],
            };
            panel.adapter.as_ref().unwrap().canonicalize().unwrap()
        });
        assert_eq!(adapter.file_name().unwrap(), "flatSessionLauncher.js");
        Self {
            probe: if renamed {
                terminal.join("node")
            } else {
                shim.clone()
            },
            shim,
            path: env::join_paths(dirs).unwrap(),
            adapter,
            descendant: source == Source::Named,
        }
    }

    fn assert_calls(&self, root: &Path) {
        let mut adapters = 0;
        let mut targets = 0;
        let mut descendants = 0;
        for entry in fs::read_dir(root).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            let Some(raw) = name.as_bytes().strip_prefix(b"call-") else {
                continue;
            };
            // The shim execs Node in place, so each record identifies a process.
            let pid = Pid::from_raw(str::from_utf8(raw).unwrap().parse().unwrap()).unwrap();
            assert_eq!(test_kill_process(pid), Err(rustix::io::Errno::SRCH));
            let record = fs::read_to_string(entry.path()).unwrap();
            let mut lines = record.lines();
            let executable = lines.next().unwrap();
            assert_eq!(lines.next(), Some(text(root)));
            assert_eq!(lines.next(), self.path.to_str());
            let args = lines.collect::<Vec<_>>();
            if args == ["--version"] {
                assert_eq!(executable, text(&self.probe));
                continue;
            }
            assert_eq!(executable, text(&self.shim), "{record}");
            if args == [text(&self.adapter)] {
                adapters += 1;
            } else if args.last() == Some(&"./debug.cjs") {
                targets += 1;
            } else if args == ["-e", "process.stdout.write('child')"] {
                descendants += 1;
            } else {
                panic!("unexpected Node invocation: {record}");
            }
        }
        assert_eq!((adapters, targets), (1, 1));
        assert_eq!(descendants, usize::from(self.descendant));
    }
}

#[gpui_kit::test]
#[ignore = "requires the pinned js-debug stdio bundle and a local Node debugger socket"]
async fn js_debug_ui_launches_and_steps_at_a_gutter_breakpoint(cx: &mut TestAppContext) {
    smoke(cx, None).await;
}

#[gpui_kit::test]
#[ignore = "requires the pinned js-debug stdio bundle"]
async fn js_debug_ui_finder(cx: &mut TestAppContext) {
    smoke(cx, Some(Source::Finder)).await;
}

#[gpui_kit::test]
#[ignore = "requires the pinned js-debug stdio bundle"]
async fn js_debug_ui_terminal(cx: &mut TestAppContext) {
    smoke(cx, Some(Source::Terminal)).await;
}

#[gpui_kit::test]
#[ignore = "requires the pinned js-debug stdio bundle"]
async fn js_debug_ui_named_override(cx: &mut TestAppContext) {
    smoke(cx, Some(Source::Named)).await;
}

#[gpui_kit::test]
#[ignore = "requires the pinned js-debug stdio bundle"]
async fn js_debug_ui_renamed_override(cx: &mut TestAppContext) {
    smoke(cx, Some(Source::Renamed)).await;
}

async fn smoke(cx: &mut TestAppContext, source: Option<Source>) {
    // Drop auto-attach variables only for this independent bare-name lookup.
    let descendant = if source == Some(Source::Named) {
        "require('./child.cjs');"
    } else {
        ""
    };
    let script = format!(
        "let answer = 40;{descendant}\nanswer += 2;\nconsole.log(answer);\nsetInterval(() => {{}}, 1000);\n"
    );
    let mut run = Mounted::open(cx, &script).await;
    if source == Some(Source::Named) {
        let child = r#"require('child_process').execFileSync('/usr/bin/env',
    ['node', '-e', "process.stdout.write('child')"], {env: {PATH: process.env.PATH}});"#;
        fs::write(run.root.join("child.cjs"), child).unwrap();
    }
    let selection = source.map(|source| Selection::install(&mut run, source));
    let path = run.root.join("debug.cjs");
    run.cx.simulate_keystrokes("down cmd-f8");
    run.window
        .update(&mut run.cx, |view, _, _| {
            assert_eq!(view.debug.breakpoints[&path], BTreeSet::from([2]));
        })
        .unwrap();
    run.cx.dispatch_action(AddDebugWatch);
    run.cx.simulate_input("answer + 1");
    run.cx.simulate_keystrokes("enter");
    run.cx.simulate_keystrokes("ctrl-d");
    run.wait(|state| {
        state.frames.first().is_some_and(|frame| frame.line == 2)
            && state.watches.iter().any(|watch| watch.value == "41")
    });
    run.window
        .update(&mut run.cx, |view, _, cx| {
            let editor = view.editor().unwrap().read(cx);
            assert_eq!(editor.buffer().offset_to_point(editor.caret()).line, 1);
        })
        .unwrap();
    run.cx.simulate_keystrokes("f8");
    run.wait(|state| {
        state.frames.first().is_some_and(|frame| frame.line == 3)
            && state.watches.iter().any(|watch| watch.value == "43")
    });
    run.stop();
    if let Some(selection) = selection {
        selection.assert_calls(&run.root);
    }
}

mod sources;
mod watches;
