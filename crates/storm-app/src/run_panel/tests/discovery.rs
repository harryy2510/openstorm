use std::{env, os::unix::fs::symlink};

use futures::channel::oneshot;
use gpui_kit::{Modifiers, WindowHandle, point};
use storm_run::{PackageManager, Target};

use super::*;

const ARG: &str = "two words; $HOME *";
const NODE: &str = r#"#!/bin/sh
if [ "$1" = descendant ]; then
  printf '%s\n' "$0"
  exit 0
fi
printf '%s\n' "$0" "$PWD" "$@"
/usr/bin/env node descendant || exit 99
exit 17
"#;
const WRAPPER: &str = "#!/usr/bin/env node\n";
const DECOY: &str = "#!/bin/sh\necho wrong > decoy-ran\nexit 98\n";

fn tool(path: &Path, contents: &str) {
    use std::os::unix::fs::PermissionsExt as _;

    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn script(manager: PackageManager) -> Configuration {
    Configuration {
        name: format!("{manager:?}"),
        cwd: "web".into(),
        target: Target::PackageScript {
            manager,
            script: "dev".into(),
        },
        arguments: vec![ARG.into(), String::new()],
    }
}

fn node_file() -> Configuration {
    Configuration {
        name: "Node".into(),
        cwd: PathBuf::new(),
        target: Target::Node {
            file: "main file.js".into(),
        },
        arguments: vec![ARG.into(), String::new()],
    }
}

struct Mounted {
    root: PathBuf,
    window: WindowHandle<MainWindow>,
    panel: Entity<RunPanel>,
    cx: VisualTestContext,
}

impl Mounted {
    async fn open(name: &str, cx: &mut TestAppContext) -> Self {
        cx.executor().allow_parking();
        let root = crate::tests::temp_project(name);
        fs::create_dir(root.join("web")).unwrap();
        fs::write(
            root.join("web/package.json"),
            r#"{"scripts":{"dev":"unused"}}"#,
        )
        .unwrap();
        fs::write(root.join("main file.js"), "").unwrap();
        fs::write(
            root.join("web/selected.test.ts"),
            "//\ntest('selected', () => {});\n",
        )
        .unwrap();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        let panel = window
            .update(cx, |view, window, cx| {
                view.focus_active(window, cx);
                view.run_panel(window, cx).unwrap()
            })
            .unwrap();
        Self {
            root,
            window,
            panel,
            cx: VisualTestContext::from_window(window.into(), cx),
        }
    }

    fn tools(&mut self, tools: RunTools) {
        self.panel
            .update(&mut self.cx, |panel, _| panel.tools = tools);
    }

    fn launch(&mut self, config: Configuration) {
        self.window
            .update(&mut self.cx, |view, window, cx| {
                view.start_run(config, window, cx)
            })
            .unwrap();
    }

    fn wait(&mut self) -> String {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            self.cx.run_until_parked();
            let (done, status) = self.panel.read_with(&self.cx, |panel, _| {
                (
                    panel.pending.is_none() && panel.session.is_none() && panel.queued.is_none(),
                    panel.status.clone(),
                )
            });
            if done {
                return status;
            }
            assert!(Instant::now() < deadline, "Run timed out: {status}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn output(&mut self, code: i32, expected: &[&str]) {
        assert_eq!(self.wait(), format!("Exit code {code}"));
        self.panel.read_with(&self.cx, |panel, _| {
            let output = panel.output.as_ref().unwrap();
            assert_eq!(output.status, RunStatus::Exited(Some(code)));
            let lines: Vec<_> = output.lines.iter().map(AsRef::as_ref).collect();
            assert_eq!(lines, expected);
        });
    }

    fn click_test(&mut self, path: &Path) {
        self.window
            .update(&mut self.cx, |view, window, cx| {
                view.open_file(path.to_owned(), cx);
                view.focus_active(window, cx);
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        let offset = loop {
            self.cx.run_until_parked();
            if let Some(position) = self
                .window
                .update(&mut self.cx, |view, _, cx| {
                    let editor = view.editor()?;
                    editor.update(cx, |editor, cx| editor.select_to(3, false, cx));
                    let editor = editor.read(cx);
                    let (line, name) = editor.test_at_caret()?;
                    assert_eq!((line, name.as_ref()), (1, "selected"));
                    let layout = editor.layout();
                    let x = px(layout.gutter_width() + 1.);
                    Some(point(x, px(layout.line_y(1) + 2.)))
                })
                .unwrap()
            {
                break position;
            }
            assert!(Instant::now() < deadline, "missing test marker");
            thread::sleep(Duration::from_millis(5));
        };
        self.cx.run_until_parked();
        let origin = self.cx.debug_bounds("pane-editor").unwrap().origin;
        let position = origin + offset;
        self.cx
            .simulate_mouse_move(position, None, Modifiers::default());
        self.cx.simulate_click(position, Modifiers::default());
    }
}

fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}

fn finder_path(root: &Path) -> std::ffi::OsString {
    let path = "/usr/bin:/bin:/usr/sbin:/sbin";
    if cfg!(target_os = "macos") {
        return path.into();
    }
    // Ubuntu can ship node and npm in /usr/bin. Mirror Finder's four
    // directories under the fixture so a system package cannot win.
    let dirs = env::split_paths(path).map(|dir| {
        let local = root.join(dir.strip_prefix("/").unwrap());
        fs::create_dir_all(&local).unwrap();
        local
    });
    env::join_paths(dirs).unwrap()
}

async fn scenarios(name: &str, cx: &mut TestAppContext, terminal: bool) {
    let mut run = Mounted::open(name, cx).await;
    let root = run.root.clone();
    let web = root.join("web");
    let arm = root.join("arm bin");
    let intel = root.join("intel bin");
    let shell = root.join("terminal bin");
    let pin = root.join("selected bin");
    let mut tools = RunTools {
        path: Some(finder_path(&root)),
        node: None,
        fallback: vec![arm.clone(), intel.clone()],
    };
    let (managers, node) = if terminal {
        tools.path = Some(env::join_paths([Path::new(""), Path::new("."), &shell]).unwrap());
        tools.node = Some(pin.join("node"));
        tool(&shell.join("node"), DECOY);
        tool(&intel.join("node"), DECOY);
        for manager in ["npm", "pnpm", "bun"] {
            tool(&arm.join(manager), DECOY);
            tool(&pin.join(manager), DECOY);
        }
        (&shell, pin.join("node"))
    } else {
        (&arm, intel.join("node"))
    };
    for dir in [&root, &web] {
        for name in ["node", "npm", "pnpm", "bun"] {
            tool(&dir.join(name), DECOY);
        }
    }
    tool(&node, NODE);
    run.tools(tools);
    run.launch(node_file());
    let file = root.join("main file.js");
    let runtime = text(&node);
    run.output(17, &[runtime, text(&root), text(&file), ARG, "", runtime]);

    let runner = root.join("node_modules/vitest");
    fs::create_dir_all(&runner).unwrap();
    fs::write(runner.join("package.json"), r#"{"version":"4.2.0"}"#).unwrap();
    let entry = runner.join("vitest.mjs");
    fs::write(&entry, "").unwrap();
    let test = web.join("selected.test.ts");
    run.click_test(&test);
    let selection = format!("{}:2", test.display());
    let vitest = text(&entry);
    let args = [runtime, text(&web), vitest, "run", &selection, runtime];
    run.output(17, &args);

    for (manager, name) in [(PackageManager::Npm, "npm"), (PackageManager::Pnpm, "pnpm")] {
        let wrapper = managers.join(name);
        tool(&wrapper, WRAPPER);
        run.launch(script(manager));
        let mut expected = vec![runtime, text(&web), text(&wrapper), "run", "dev"];
        if manager == PackageManager::Npm {
            expected.push("--");
        }
        expected.extend([ARG, "", runtime]);
        run.output(17, &expected);
    }

    let bun = managers.join("bun");
    symlink("/bin/sh", &bun).unwrap();
    fs::write(
        web.join("run"),
        "command -v bun\nprintf '%s\\n' \"$PWD\" \"$0\" \"$@\"\nexit 23\n",
    )
    .unwrap();
    run.launch(script(PackageManager::Bun));
    run.output(23, &[text(&bun), text(&web), "run", "dev", ARG, ""]);
    assert!(!root.join("decoy-ran").exists());
    assert!(!web.join("decoy-ran").exists());
    fs::remove_dir_all(root).unwrap();
}

#[gpui_kit::test]
async fn finder_run(cx: &mut TestAppContext) {
    scenarios("finder-run", cx, false).await;
}

#[gpui_kit::test]
async fn terminal_run(cx: &mut TestAppContext) {
    scenarios("terminal-run", cx, true).await;
}

#[gpui_kit::test]
async fn run_recovery(cx: &mut TestAppContext) {
    let mut run = Mounted::open("run-recovery", cx).await;
    let bin = run.root.join("bin");
    let npm = bin.join("npm");
    let node = bin.join("node");
    run.tools(isolated(&bin));
    run.launch(script(PackageManager::Npm));
    let status = run.wait();
    assert!(status.contains("Missing npm") && status.contains("PATH"));

    tool(&npm, WRAPPER);
    run.cx.dispatch_action(Rerun);
    let status = run.wait();
    assert!(status.contains("Missing node") && status.contains("Install"));

    let mut tools = isolated(&bin);
    tools.node = Some(node.clone());
    run.tools(tools);
    run.cx.dispatch_action(Rerun);
    let status = run.wait();
    assert!(status.contains("OPENSTORM_NODE") && status.contains("unset"));

    // A real executable whose shebang fails only at spawn time.
    tool(&npm, "#!/missing/openstorm-interpreter\n");
    run.cx.dispatch_action(Rerun);
    let status = run.wait();
    assert!(status.contains("Check the executable, interpreter"));
    run.panel.read_with(&run.cx, |panel, _| {
        assert!(matches!(
            panel.output.as_ref().unwrap().status,
            RunStatus::Failed(_)
        ));
    });

    tool(&npm, WRAPPER);
    tool(&node, NODE);
    run.cx.dispatch_action(Rerun);
    let web = run.root.join("web");
    let runtime = text(&node);
    let mut args = vec![runtime, text(&web), text(&npm), "run", "dev"];
    args.extend(["--", ARG, "", runtime]);
    run.output(17, &args);
    fs::remove_dir_all(run.root).unwrap();
}

fn hold(run: &mut Mounted) -> (oneshot::Sender<()>, Task<()>) {
    let (release, hold) = oneshot::channel();
    run.panel.update(&mut run.cx, |panel, _| {
        panel.hold_discovery = Some(hold);
    });
    run.launch(node_file());
    run.cx.run_until_parked();
    // Retain the suspended worker even when the panel drops its handle, as
    // happens with an in-flight synchronous probe on the native executor.
    let task = run.panel.update(&mut run.cx, |panel, _| {
        assert_eq!(panel.status, "Starting…");
        assert!(panel.session.is_none());
        panel.task.take().unwrap()
    });
    assert!(!task.is_ready());
    (release, task)
}

#[gpui_kit::test]
async fn run_pending(cx: &mut TestAppContext) {
    let mut run = Mounted::open("run-pending", cx).await;
    let bin = run.root.join("bin");
    tool(&bin.join("node"), DECOY);
    tool(&bin.join("bun"), "#!/bin/sh\necho replacement\nexit 12\n");
    run.tools(isolated(&bin));

    let (release, task) = hold(&mut run);
    run.cx.dispatch_action(StopRun);
    release.send(()).unwrap();
    run.cx.run_until_parked();
    assert!(task.is_ready());
    assert_eq!(run.wait(), "Stopped");
    run.panel.read_with(&run.cx, |panel, _| {
        assert!(panel.output.is_none());
    });

    let (release, task) = hold(&mut run);
    run.launch(script(PackageManager::Bun));
    run.output(12, &["replacement"]);
    release.send(()).unwrap();
    run.cx.run_until_parked();
    assert!(task.is_ready());
    run.output(12, &["replacement"]);

    let (release, task) = hold(&mut run);
    let weak = run.panel.downgrade();
    drop(run.panel);
    run.window
        .update(&mut run.cx, |_, window, _| window.remove_window())
        .unwrap();
    run.cx.run_until_parked();
    assert!(weak.upgrade().is_none());
    release.send(()).unwrap();
    run.cx.run_until_parked();
    assert!(task.is_ready());
    assert!(!run.root.join("decoy-ran").exists());
    fs::remove_dir_all(run.root).unwrap();
}

#[gpui_kit::test]
async fn run_esm_frame(cx: &mut TestAppContext) {
    let mut run = Mounted::open("run esm", cx).await;
    let path = run.root.join("throw here.mjs");
    let source = "function start() {\n  throw new Error('test');\n}\nstart();\n";
    fs::write(&path, source).unwrap();
    run.launch(Configuration {
        name: "ES module".into(),
        cwd: PathBuf::new(),
        target: Target::Node {
            file: "throw here.mjs".into(),
        },
        arguments: Vec::new(),
    });
    assert_eq!(run.wait(), "Exit code 1");
    let frame = run.panel.read_with(&run.cx, |panel, _| {
        let lines = &panel.output.as_ref().unwrap().lines;
        lines
            .iter()
            .find(|line| line.trim_start().starts_with("at start (file://"))
            .unwrap_or_else(|| panic!("missing Node frame in {lines:?}"))
            .clone()
    });
    assert!(frame.ends_with("throw%20here.mjs:2:9)"), "{frame}");
    run.panel.update(&mut run.cx, |panel, cx| {
        panel.open_location(panel.row_target(frame), cx)
    });
    run.cx.run_until_parked();
    run.window
        .update(&mut run.cx, |view, _, cx| {
            assert_eq!(view.tabs().active_path(), Some(path.as_path()));
            let caret = view.editor().unwrap().read(cx).caret();
            assert_eq!(caret, source.find("new Error").unwrap());
        })
        .unwrap();
    fs::remove_dir_all(run.root).unwrap();
}
