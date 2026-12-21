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
            &node,
            "#!/bin/sh\necho first.js:1:2\necho second.js:2:4\necho missing.js:2:4\n",
        )
        .unwrap();
        fs::set_permissions(node, fs::Permissions::from_mode(0o700)).unwrap();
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
                        file: "first.js".into(),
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
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            cx.run_until_parked();
            if self.panel.read_with(cx, |panel, _| {
                panel.status == "Exit code 0" && panel.cwd.as_ref() == Some(&self.root)
            }) {
                break;
            }
            assert!(Instant::now() < deadline, "Run did not exit");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn click(&self, row: usize, cx: &mut TestAppContext) {
        self.panel.update(cx, |panel, cx| {
            let line = panel.output.as_ref().unwrap().lines[row].clone();
            panel.open_location(line, cx);
        });
        cx.run_until_parked();
    }

    fn hold(&self, cx: &mut TestAppContext) -> Held {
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
        // Keep the continuation alive to exercise delivery even after cancellation.
        let task = self
            .panel
            .update(cx, |panel, _| panel.click_task.take().unwrap());
        assert!(!task.is_ready());
        Held { release, task }
    }

    fn second_only(&self, cx: &mut TestAppContext) {
        let path = self.root.join("second.js");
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
    fs::remove_dir_all(project.root).unwrap();
}

#[gpui_kit::test]
async fn run_click_generation(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(crate::init);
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
    assert_eq!(project.events.borrow().len(), 1);
    fs::remove_dir_all(project.root).unwrap();
    fs::remove_dir_all(other.root).unwrap();
}
