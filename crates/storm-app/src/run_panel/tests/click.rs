use std::{cell::RefCell, rc::Rc};

use futures::channel::oneshot;
use gpui_kit::WindowHandle;

use super::*;

pub(in crate::run_panel) struct Hold {
    resolved: oneshot::Sender<SourceLocation>,
    release: oneshot::Receiver<()>,
}

impl Hold {
    pub(in crate::run_panel) async fn wait(self, location: &SourceLocation) {
        self.resolved.send(location.clone()).unwrap();
        self.release.await.unwrap();
    }
}

struct Held {
    release: oneshot::Sender<()>,
    task: Task<()>,
}

impl Held {
    fn deliver(self, cx: &TestAppContext) {
        self.release.send(()).unwrap();
        cx.run_until_parked();
        assert!(self.task.is_ready());
    }
}

struct Project {
    root: PathBuf,
    window: WindowHandle<MainWindow>,
    panel: Entity<RunPanel>,
    events: Rc<RefCell<Vec<SourceLocation>>>,
    _subscription: Subscription,
}

impl Project {
    async fn mount(name: &str, cx: &mut TestAppContext) -> Self {
        let root = crate::tests::temp_project(name);
        fs::write(root.join("first.js"), "first\n").unwrap();
        fs::write(root.join("second.js"), "one\nsecond\n").unwrap();
        let node = root.join("bin/node");
        fs::create_dir(root.join("bin")).unwrap();
        fs::write(
            root.join("output.js"),
            r#"#!/bin/sh
echo first.js:1:2
echo second.js:2:4
echo missing.js:2:4
while [ -e hold ]; do /bin/sleep 0.02; done
echo finished
"#,
        )
        .unwrap();
        std::os::unix::fs::symlink("/bin/sh", node).unwrap();
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        let panel = window
            .update(cx, |view, window, cx| {
                let panel = view.run_panel(window, cx).unwrap();
                panel.update(cx, |panel, _| panel.tools = isolated(&root.join("bin")));
                let config = Configuration {
                    name: "Click".into(),
                    cwd: PathBuf::new(),
                    target: storm_run::Target::Node {
                        file: "output.js".into(),
                    },
                    arguments: vec![],
                };
                view.start_run(config, window, cx);
                panel
            })
            .unwrap();
        let events = Rc::new(RefCell::new(Vec::new()));
        let log = events.clone();
        let subscription = cx.update(|cx| {
            cx.subscribe(&panel, move |_, location: &SourceLocation, _| {
                log.borrow_mut().push(location.clone());
            })
        });
        let project = Self {
            root,
            window,
            panel,
            events,
            _subscription: subscription,
        };
        project.wait(cx);
        project
    }

    fn wait(&self, cx: &TestAppContext) {
        self.wait_for(cx, |panel| {
            panel.status == "Exit code 0" && panel.cwd.as_ref() == Some(&self.root)
        });
    }

    fn wait_for(&self, cx: &TestAppContext, ready: impl Fn(&RunPanel) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            cx.run_until_parked();
            if self.panel.read_with(cx, |panel, _| ready(panel)) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Run did not reach expected state"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn click(&self, row: usize, cx: &mut TestAppContext) {
        self.panel.update(cx, |panel, cx| {
            let line = panel.output.as_ref().unwrap().lines[row].clone();
            panel.open_location(panel.row_target(line), cx);
        });
        cx.run_until_parked();
    }

    fn replace_with_decoy(&self, cx: &mut TestAppContext) {
        let retired = self.panel.read_with(cx, |panel, _| {
            let line = panel.output.as_ref().unwrap().lines[0].clone();
            assert_eq!(line.as_ref(), "first.js:1:2");
            panel.row_target(line)
        });
        let cwd = self.root.join("b");
        fs::create_dir(&cwd).unwrap();
        fs::write(cwd.join("first.js"), "decoy").unwrap();
        fs::write(cwd.join("second.js"), "one\nsecond\n").unwrap();
        fs::write(cwd.join("output.js"), "echo second.js:2:4\n").unwrap();
        self.panel.update(cx, |panel, cx| {
            let mut config = panel.configuration.clone().unwrap();
            config.cwd = "b".into();
            config.target = storm_run::Target::Node {
                file: "b/output.js".into(),
            };
            panel.start(config, cx);
        });
        self.wait_for(cx, |panel| {
            panel.status == "Exit code 0" && panel.cwd.as_ref() == Some(&cwd)
        });
        self.panel.update(cx, |panel, cx| {
            panel.open_location(retired.clone(), cx);
            assert!(panel.click_task.is_none());
        });
        cx.run_until_parked();
        assert!(self.events.borrow().is_empty());
        self.window
            .update(cx, |view, _, _| assert!(view.tabs().paths().is_empty()))
            .unwrap();

        // A second stale event must not cancel the fresh click before delivery.
        self.panel.update(cx, |panel, cx| {
            let line = panel.output.as_ref().unwrap().lines[0].clone();
            assert_eq!(line.as_ref(), "second.js:2:4");
            panel.open_location(panel.row_target(line), cx);
            panel.open_location(retired, cx);
        });
        cx.run_until_parked();
        self.assert_second(&cwd, cx);
    }

    fn running(&self, cx: &mut TestAppContext) {
        fs::write(self.root.join("hold"), "").unwrap();
        self.panel.update(cx, RunPanel::rerun);
        self.wait_for(cx, |panel| {
            panel.status == "Running" && panel.output.as_ref().unwrap().lines.len() == 3
        });
    }

    fn suspend(&self, cx: &mut TestAppContext) -> oneshot::Sender<()> {
        let (resolved, mut ready) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        self.panel.update(cx, |panel, _| {
            panel.hold_click = Some(Hold {
                resolved,
                release: wait,
            });
        });
        self.click(0, cx);
        let location = ready.try_recv().unwrap().unwrap();
        assert_eq!(location.path, self.root.join("first.js"));
        assert_eq!((location.line, location.column), (0, 1));
        release
    }

    fn hold(&self, cx: &mut TestAppContext) -> Held {
        let release = self.suspend(cx);
        // Keep the continuation alive to exercise delivery even after cancellation.
        let task = self
            .panel
            .update(cx, |panel, _| panel.click_task.take().unwrap());
        assert!(!task.is_ready());
        Held { release, task }
    }

    fn second_only(&self, cx: &mut TestAppContext) {
        self.assert_second(&self.root, cx);
    }

    fn assert_second(&self, cwd: &Path, cx: &mut TestAppContext) {
        let path = cwd.join("second.js");
        let events = self.events.borrow();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].path, path);
        assert_eq!((events[0].line, events[0].column), (1, 3));
        self.window
            .update(cx, |view, _, cx| {
                assert_eq!(view.tabs().paths(), std::slice::from_ref(&path));
                assert_eq!(view.tabs().active_path(), Some(path.as_path()));
                assert_eq!(view.editor().unwrap().read(cx).caret(), "one\nsec".len());
            })
            .unwrap();
    }
}

#[gpui_kit::test]
async fn run_click_order(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(crate::init);
    let project = Project::mount("run-click-order", cx).await;
    let first = project.hold(cx);
    project.click(1, cx);
    project.second_only(cx);
    first.deliver(cx);
    project.second_only(cx);

    project.events.borrow_mut().clear();
    let first = project.hold(cx);
    project.click(2, cx);
    first.deliver(cx);
    assert!(project.events.borrow().is_empty());
    // Also leave the actual task in the panel and verify it gets cancelled.
    let release = project.suspend(cx);
    project.click(2, cx);
    assert!(release.is_canceled());
    assert!(project.events.borrow().is_empty());
    fs::remove_dir_all(project.root).unwrap();
}

#[gpui_kit::test]
async fn run_click_generation(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(crate::init);
    let replacement = Project::mount("run-click-replacement", cx).await;
    replacement.replace_with_decoy(cx);
    fs::remove_dir_all(replacement.root).unwrap();

    let project = Project::mount("run-click-generation", cx).await;
    let other = Project::mount("run-click-other", cx).await;
    let old = project.hold(cx);
    let independent = other.hold(cx);
    project.panel.update(cx, RunPanel::rerun);
    project.wait(cx);
    independent.deliver(cx);
    assert_eq!(other.events.borrow().len(), 1);
    assert_eq!(other.events.borrow()[0].path, other.root.join("first.js"));
    old.deliver(cx);
    assert!(project.events.borrow().is_empty());
    project.click(1, cx);
    project.second_only(cx);

    project.running(cx);
    let queued = project.hold(cx);
    project.panel.update(cx, |panel, cx| {
        panel.rerun(cx);
        assert!(panel.queued.is_some());
        let line = panel.output.as_ref().unwrap().lines[0].clone();
        panel.open_location(panel.row_target(line), cx);
        assert!(panel.click_task.is_none());
    });
    queued.deliver(cx);
    fs::remove_file(project.root.join("hold")).unwrap();
    project.wait(cx);
    project.second_only(cx);

    project.running(cx);
    let current = project.hold(cx);
    fs::remove_file(project.root.join("hold")).unwrap();
    project.wait(cx);
    project.panel.read_with(cx, |panel, _| {
        let lines = &panel.output.as_ref().unwrap().lines;
        assert_eq!(lines[3].as_ref(), "finished");
    });
    current.deliver(cx);
    assert_eq!(project.events.borrow().len(), 2);
    let first = project.root.join("first.js");
    assert_eq!(project.events.borrow()[1].path, first);

    let held = project.hold(cx);
    let weak = project.panel.downgrade();
    drop(project.panel);
    project
        .window
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert!(weak.upgrade().is_none());
    held.deliver(cx);
    assert_eq!(project.events.borrow().len(), 2);
    fs::remove_dir_all(project.root).unwrap();
    fs::remove_dir_all(other.root).unwrap();
}
