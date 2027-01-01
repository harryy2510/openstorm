use std::{
    fs,
    path::{Path, PathBuf},
};

use gpui_kit::{TestAppContext, WindowHandle};
use storm_workspace::{ChangeKind, FileChange};

use crate::MainWindow;

const DISK: &str = ";\nimport { helper } from './helper';\nexport const value = helper;\n";
const DIRTY: &str = "x;\nimport { helper } from './helper';\nexport const value = helper;\n";
const MOVED: &str = "x;\nimport { helper } from '../lib/helper';\nexport const value = helper;\n";
const PREVIEW: [&str; 3] = [
    "Apply 2 edits",
    "Move lib/value.ts → deep/renamed.ts",
    "lib/value.ts:2  './helper' → '../lib/helper'",
];

struct Project {
    _dir: tempfile::TempDir,
    root: PathBuf,
    window: WindowHandle<MainWindow>,
    other: WindowHandle<MainWindow>,
    control: PathBuf,
}

async fn mount(root: &Path, cx: &mut TestAppContext) -> WindowHandle<MainWindow> {
    let open = cx.update(|cx| crate::open(Some(root.to_owned()), cx));
    cx.run_until_parked();
    open.await.unwrap()
}

impl Project {
    async fn new(cx: &mut TestAppContext, nested: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let root = base.join("app");
        let sibling = base.join("app-old");
        fs::create_dir_all(root.join("lib")).unwrap();
        fs::create_dir(root.join("deep")).unwrap();
        fs::create_dir(&sibling).unwrap();
        fs::write(root.join("lib/value.ts"), DISK).unwrap();
        fs::write(root.join("lib/helper.ts"), "export const helper = 1;").unwrap();
        let control = sibling.join("control.txt");
        fs::write(&control, "before").unwrap();
        let other = mount(&sibling, cx).await;
        other
            .update(cx, |view, _, cx| view.open_file(control.clone(), cx))
            .unwrap();
        cx.run_until_parked();
        other
            .update(cx, |view, _, cx| {
                assert_eq!(view.editors[&control].read(cx).buffer().rope(), "before");
            })
            .unwrap();
        if nested {
            fs::create_dir(root.join("nested")).unwrap();
            mount(&root.join("nested"), cx).await;
        }
        let window = mount(&root, cx).await;
        let source = root.join("lib/value.ts");
        window
            .update(cx, |view, _, cx| view.open_file(source, cx))
            .unwrap();
        cx.run_until_parked();
        cx.dispatch_action(window.into(), crate::editor_panes::SplitVertically);
        cx.simulate_keystrokes(window.into(), "x");
        cx.run_until_parked();
        let project = Self {
            _dir: dir,
            root,
            window,
            other,
            control,
        };
        project.check_split(cx, false);
        project
    }

    fn check_split(&self, cx: &mut TestAppContext, moved: bool) {
        let from = self.root.join("lib/value.ts");
        let to = self.root.join("deep/renamed.ts");
        let (path, absent, text) = if moved {
            (&to, &from, MOVED)
        } else {
            (&from, &to, DIRTY)
        };
        assert_eq!(fs::read_to_string(path).unwrap(), DISK);
        assert!(!absent.exists());
        self.window
            .update(cx, |view, _, cx| {
                assert_eq!(view.tabs().active_path(), Some(path.as_path()));
                assert!(!view.editors.contains_key(absent));
                assert_eq!(view.pane_editors.len(), 2);
                for (id, editors) in &view.pane_editors {
                    let tabs = view.panes.tabs(*id).unwrap();
                    assert!(tabs.contains(path));
                    assert!(!tabs.contains(absent));
                    let buffer = editors[path].read(cx).buffer();
                    assert_eq!(buffer.rope(), text);
                    assert!(buffer.is_modified());
                }
            })
            .unwrap();
    }

    fn rows(&self, cx: &mut TestAppContext, expected: &[&str]) {
        self.window
            .update(cx, |view, _, cx| {
                assert!(view.refactor_preview_is_open());
                let picker = view.search.picker().unwrap().read(cx);
                assert_eq!(picker.item_count(), expected.len());
                let rows = &view.search.refactor_rows;
                assert_eq!(rows.len(), expected.len());
                for (row, label) in rows.iter().zip(expected) {
                    assert_eq!(row.label.as_str(), *label);
                }
            })
            .unwrap();
    }

    fn start(&self, cx: &mut TestAppContext, displayed: bool) {
        cx.simulate_keystrokes(self.window.into(), "f6");
        self.window
            .update(cx, |view, window, cx| {
                view.build_move_preview("deep/renamed.ts", window, cx);
            })
            .unwrap();
        if displayed {
            cx.run_until_parked();
            self.rows(cx, &PREVIEW);
        } else {
            // Complete the real import scan, holding its foreground delivery.
            for _ in 0..1000 {
                if !cx.dispatcher.tick(true) {
                    self.rows(cx, &["Checking imports…"]);
                    return;
                }
            }
            panic!("move preview worker did not settle");
        }
    }

    fn deliver(&self, cx: &mut TestAppContext, importer: Option<&Path>) {
        fs::write(&self.control, "after").unwrap();
        let mut batch = vec![FileChange {
            path: self.control.clone(),
            kind: ChangeKind::Modified,
        }];
        if let Some(path) = importer {
            let sibling = self.control.parent().unwrap();
            batch.extend((0..256).map(|i| FileChange {
                path: sibling.join(format!("noise-{i}.txt")),
                kind: ChangeKind::Modified,
            }));
            batch.insert(
                128,
                FileChange {
                    path: path.to_owned(),
                    kind: ChangeKind::Created,
                },
            );
        }
        cx.update(|cx| crate::apply_changes(&batch, cx));
        cx.run_until_parked();
        self.other
            .update(cx, |view, _, cx| {
                let buffer = view.editors[&self.control].read(cx).buffer();
                assert_eq!(buffer.rope(), "after");
                assert!(!buffer.is_modified());
            })
            .unwrap();
    }

    fn key(&self, cx: &mut TestAppContext, key: &str) {
        cx.simulate_keystrokes(self.window.into(), key);
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
async fn move_other_project_write(cx: &mut TestAppContext) {
    cx.update(crate::init);
    for displayed in [false, true] {
        let project = Project::new(cx, false).await;
        project.start(cx, displayed);
        project.deliver(cx, None);
        project.rows(cx, &PREVIEW);
        project.key(cx, "enter");
        project.check_split(cx, true);
        project.key(cx, "ctrl-cmd-z");
        project.check_split(cx, false);
    }
}

#[gpui_kit::test]
async fn move_own_project_write(cx: &mut TestAppContext) {
    cx.update(crate::init);
    for (nested, displayed) in [(false, false), (false, true), (true, false), (true, true)] {
        let project = Project::new(cx, nested).await;
        let before = project
            .window
            .update(cx, |view, _, cx| {
                let buffer = view.editor().unwrap().read(cx).buffer();
                (buffer.version(), buffer.rope().clone())
            })
            .unwrap();
        project.start(cx, displayed);
        let (name, prefix) = if nested {
            ("nested/new.ts", "../")
        } else {
            ("new.ts", "./")
        };
        let importer = project.root.join(name);
        let original = format!("export {{ value }} from '{prefix}lib/value';");
        fs::write(&importer, &original).unwrap();
        project.deliver(cx, Some(&importer));
        if displayed {
            project.key(cx, "enter");
        }
        project.rows(cx, &["Project files changed. Create a new preview."]);
        project.check_split(cx, false);
        project
            .window
            .update(cx, |view, _, cx| {
                let buffer = view.editor().unwrap().read(cx).buffer();
                assert_eq!(buffer.version(), before.0);
                assert!(buffer.rope().is_instance(&before.1));
                assert!(!view.has_refactor_preview());
                assert!(!view.file_move_pending());
                assert!(view.refactoring.undo_move.is_none());
                assert_eq!(view.editors.len(), 1);
            })
            .unwrap();
        assert_eq!(fs::read_to_string(&importer).unwrap(), original);

        project.key(cx, "escape");
        project.start(cx, false);
        cx.run_until_parked();
        let row = format!("{name}:1  '{prefix}lib/value' → '{prefix}deep/renamed'");
        project.rows(cx, &["Apply 3 edits", PREVIEW[1], PREVIEW[2], &row]);
        project.key(cx, "enter");
        project.check_split(cx, true);
        project
            .window
            .update(cx, |view, _, cx| {
                let buffer = view.editors[&importer].read(cx).buffer();
                let updated = format!("export {{ value }} from '{prefix}deep/renamed';");
                assert_eq!(buffer.rope(), updated.as_str());
                assert!(buffer.is_modified());
            })
            .unwrap();
        assert_eq!(fs::read_to_string(importer).unwrap(), original);
    }
}
