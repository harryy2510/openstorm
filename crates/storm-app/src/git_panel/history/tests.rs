use std::{
    fs,
    io::Write as _,
    process::{Command, Stdio},
};

use futures::channel::oneshot;
use gpui_kit::{Global, TestAppContext, WindowHandle};
use storm_workspace::ChangeKind;

use super::*;

fn command(dir: &Path) -> Command {
    let mut git = Command::new("git");
    git.current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "user.name=Nested",
            "-c",
            "user.email=nested@example.test",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
        ]);
    git
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = command(dir).args(args).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

// Populate both sides of the page boundary in one Git process.
fn revisions(root: &Path, count: usize) {
    let mut import = command(root)
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = import.stdin.take().unwrap();
    for n in 1..=count {
        let seconds = 1_700_000_000 + n;
        let subject = format!("version {n}");
        let text = format!("line {n}\n");
        writeln!(input, "commit refs/heads/main").unwrap();
        let who = "Nested <nested@example.test>";
        writeln!(input, "committer {who} {seconds} +0000").unwrap();
        writeln!(input, "data {}\n{subject}", subject.len()).unwrap();
        writeln!(input, "M 100644 inline same.txt").unwrap();
        writeln!(input, "data {}\n{text}\n", text.len()).unwrap();
    }
    drop(input);
    assert!(import.wait().unwrap().success());
    git(root, &["reset", "--hard", "HEAD"]);
}

struct Mounted {
    base: PathBuf,
    parent: PathBuf,
    nested: PathBuf,
    window: WindowHandle<MainWindow>,
    panel: Entity<GitPanel>,
}

impl Mounted {
    async fn open(cx: &mut TestAppContext, name: &str, count: usize, merge: bool) -> Self {
        let base = crate::tests::temp_project(name);
        let parent = base.join("parent");
        let nested = parent.join("nested");
        fs::create_dir_all(&nested).unwrap();
        git(&parent, &["init", "-b", "main"]);
        fs::write(parent.join("same.txt"), "decoy\n").unwrap();
        fs::write(nested.join("same.txt"), "parent before\n").unwrap();
        git(&parent, &["add", "."]);
        git(&parent, &["commit", "-m", "parent root"]);
        fs::write(nested.join("same.txt"), "parent after\n").unwrap();
        git(&parent, &["commit", "-am", "parent edit"]);
        fs::write(parent.join("same.txt"), "modified decoy\n").unwrap();

        git(&nested, &["init", "-b", "main"]);
        revisions(&nested, count);
        if merge {
            git(&nested, &["switch", "-c", "topic"]);
            fs::write(nested.join("same.txt"), "topic\n").unwrap();
            git(&nested, &["commit", "-am", "topic edit"]);
            git(&nested, &["switch", "main"]);
            let merge_topic = ["merge", "--no-ff", "-m", "merge topic", "topic"];
            git(&nested, &merge_topic);
        }
        fs::write(nested.join("return.txt"), "working tree\n").unwrap();

        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(nested.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        let path = nested.join("same.txt");
        window
            .update(cx, |view, _, cx| view.open_file(path, cx))
            .unwrap();
        cx.run_until_parked();
        let panel = window
            .update(cx, |view, window, cx| {
                view.toggle_git(&ToggleGit, window, cx);
                view.git.panel.as_ref().unwrap().0.clone()
            })
            .unwrap();
        let run = Self {
            base,
            parent,
            nested,
            window,
            panel,
        };
        run.finish_scan(cx, Some(&run.nested));
        run
    }

    fn finish_scan(&self, cx: &mut TestAppContext, expected: Option<&Path>) {
        cx.run_until_parked();
        self.window
            .read_with(cx, |view, _| assert!(view.git.scan.is_some()))
            .unwrap();
        cx.executor().advance_clock(SCAN_DELAY);
        cx.run_until_parked();
        self.window
            .read_with(cx, |view, _| {
                assert!(view.git.scan.is_none());
                assert_eq!(view.git.root(), expected);
            })
            .unwrap();
    }

    fn refresh(&self, cx: &mut TestAppContext, expected: Option<&Path>) {
        let change = FileChange {
            path: self.nested.join(".git/HEAD"),
            kind: ChangeKind::Modified,
        };
        cx.update(|cx| crate::apply_changes(&[change], cx));
        self.finish_scan(cx, expected);
    }

    fn hide(&self, parent: bool) {
        fs::rename(self.nested.join(".git"), self.base.join("old")).unwrap();
        if parent {
            fs::rename(self.parent.join(".git"), self.base.join("outer")).unwrap();
        }
    }

    fn restore(&self, cx: &mut TestAppContext, lost: bool) {
        if lost {
            fs::rename(self.base.join("outer"), self.parent.join(".git")).unwrap();
        }
        fs::rename(self.base.join("old"), self.nested.join(".git")).unwrap();
        self.refresh(cx, Some(&self.nested));
    }

    fn act(&self, cx: &mut TestAppContext, action: Action) {
        self.panel
            .update(cx, |_, cx| cx.emit(PanelAction::History(action)));
        cx.run_until_parked();
    }

    fn select_return(&self, cx: &mut TestAppContext) {
        self.panel.update(cx, |panel, cx| {
            let mut rows = panel.changes.iter();
            let row = rows.find(|r| r.label == "return.txt").unwrap();
            cx.emit(PanelAction::Select(row.target.clone()));
        });
        cx.run_until_parked();
        self.panel.read_with(cx, |panel, _| {
            let after = panel.diff_rows[0].after.as_ref().unwrap();
            assert_eq!(after.text, "working tree");
        });
    }

    fn working_tree(&self, cx: &TestAppContext, lost: bool) {
        self.window
            .read_with(cx, |view, _| {
                assert!(view.git.selected.is_none());
                assert!(view.git.history_request.is_none());
                assert!(view.git.diff_request.is_none());
                assert!(view.git.blame_request.is_none());
            })
            .unwrap();
        self.panel.read_with(cx, |panel, _| {
            assert!(panel.history.is_none());
            assert!(panel.history_columns.is_none());
            assert!(panel.column_labels().is_none());
            assert!(panel.diff_rows.is_empty());
            assert!(panel.selected.is_none());
            assert_eq!(panel.repo_loaded, !lost);
            if lost {
                assert!(panel.changes.is_empty());
                assert_eq!(panel.notice, "No Git repository found");
            } else {
                assert_eq!(panel.notice, "Select a change to compare versions");
                for path in ["same.txt", "nested/same.txt", "nested/return.txt"] {
                    assert!(panel.changes.iter().any(|row| row.label == path), "{path}");
                }
            }
        });
        assert!(cx.pending_prompt().is_none());
    }
}

impl Drop for Mounted {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn comparison(panel: &GitPanel, before: &str, after: &str) {
    let row = &panel.diff_rows[0];
    assert_eq!(row.before.as_ref().unwrap().text, before);
    assert_eq!(row.after.as_ref().unwrap().text, after);
    assert!(panel.notice.is_empty());
    assert!(panel.column_labels().is_some());
}

#[gpui_kit::test]
async fn git_history_root(cx: &mut TestAppContext) {
    let run = Mounted::open(cx, "git-history-root", 52, true).await;
    for file_only in [false, true] {
        for lost in [false, true] {
            run.select_return(cx);
            run.act(cx, Action::Open { file_only });
            run.act(cx, Action::Select(0));
            run.panel.read_with(cx, |panel, _| {
                let history = panel.history.as_ref().unwrap();
                assert_eq!(history.file_only, file_only);
                assert_eq!(history.selected, Some(0));
                assert_eq!(history.commits[0].subject, "merge topic");
                assert_eq!(history.commits[0].parents.len(), 2);
                assert!(history.cursor.is_some());
                comparison(panel, "line 52", "topic");
            });
            run.hide(lost);
            run.refresh(cx, (!lost).then_some(run.parent.as_path()));
            run.working_tree(cx, lost);
            for action in [Action::More, Action::Select(0), Action::NextParent] {
                run.window
                    .update(cx, |view, window, cx| {
                        view.handle_history(&action, window, cx);
                        assert!(view.git.history_request.is_none());
                        assert!(view.git.diff_request.is_none());
                    })
                    .unwrap();
                cx.run_until_parked();
                run.working_tree(cx, lost);
            }
            if !lost {
                run.act(cx, Action::Open { file_only });
                run.act(cx, Action::Select(0));
                let ids = git(&run.parent, &["rev-list", "HEAD"]);
                run.panel.read_with(cx, |panel, _| {
                    let view = panel.history.as_ref().unwrap();
                    assert_eq!(view.path.as_deref(), Some(Path::new("nested/same.txt")));
                    assert!(view.cursor.is_none());
                    let actual = view.commits.iter().map(|c| c.id.to_string());
                    assert!(actual.eq(ids.lines()));
                    comparison(panel, "parent before", "parent after");
                });
            }
            run.restore(cx, lost);
        }
    }
}

#[gpui_kit::test]
async fn git_history_same_root(cx: &mut TestAppContext) {
    let run = Mounted::open(cx, "git-history-same-root", 52, false).await;
    let ids = git(&run.nested, &["rev-list", "HEAD"]);
    run.select_return(cx);
    run.act(cx, Action::Open { file_only: false });
    run.act(cx, Action::Select(0));
    let columns = run.panel.read_with(cx, |panel, _| {
        let history = panel.history.as_ref().unwrap();
        assert_eq!(history.commits.len(), 50);
        assert!(history.cursor.is_some());
        comparison(panel, "line 51", "line 52");
        panel.column_labels().unwrap()
    });
    git(&run.nested, &["commit", "--allow-empty", "-m", "new head"]);
    run.refresh(cx, Some(&run.nested));
    run.act(cx, Action::More);
    run.panel.read_with(cx, |panel, _| {
        let history = panel.history.as_ref().unwrap();
        assert_eq!(history.selected, Some(0));
        assert_eq!(history.commits.len(), 52);
        assert!(history.cursor.is_none());
        let actual = history.commits.iter().map(|c| c.id.to_string());
        assert!(actual.eq(ids.lines()));
        assert_eq!(panel.column_labels(), Some(columns));
        comparison(panel, "line 51", "line 52");
    });
    run.act(cx, Action::Close);
    run.panel.read_with(cx, |panel, _| {
        let selected = panel.selected.as_ref().unwrap();
        assert_eq!(selected.path, Path::new("return.txt"));
        let after = panel.diff_rows[0].after.as_ref().unwrap();
        assert_eq!(after.text, "working tree");
    });
}

#[derive(Default)]
pub(super) struct Delivery(pub(super) Option<Hold>);

impl Global for Delivery {}

pub(super) struct Hold {
    ready: oneshot::Sender<bool>,
    release: oneshot::Receiver<()>,
}

impl Hold {
    pub(super) async fn pause(self, success: bool) {
        self.ready.send(success).unwrap();
        self.release.await.unwrap();
    }
}

struct Pending {
    cancel: Arc<AtomicBool>,
    release: oneshot::Sender<()>,
    task: Task<()>,
}

impl Pending {
    fn finish(self, cx: &mut TestAppContext) {
        self.release.send(()).unwrap();
        cx.run_until_parked();
        assert!(self.task.is_ready());
    }
}

#[derive(Clone, Copy)]
enum Read {
    Page,
    Comparison,
    Blame,
}

impl Read {
    fn request(self, git: &mut ProjectGit) -> &mut PendingGit {
        match self {
            Self::Page => git.history_request.as_mut(),
            Self::Comparison => git.diff_request.as_mut(),
            Self::Blame => git.blame_request.as_mut(),
        }
        .unwrap()
    }

    fn hold(self, run: &Mounted, cx: &mut TestAppContext, error: bool) -> Pending {
        let open = Action::Open { file_only: true };
        if matches!(self, Self::Comparison) {
            run.act(cx, open.clone());
        }
        if error {
            // Complete a real failing read while the old status is still accepted.
            run.hide(true);
        }
        let (ready, mut held) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        cx.update(|cx| {
            cx.default_global::<Delivery>().0 = Some(Hold {
                ready,
                release: wait,
            });
        });
        let action = match self {
            Self::Page => open,
            Self::Comparison => Action::Select(0),
            Self::Blame => Action::Blame,
        };
        run.act(cx, action);
        assert_eq!(held.try_recv().unwrap(), Some(!error));
        // Retain the publisher independently so dropping PendingGit alone
        // cannot hide a missing guard at foreground delivery.
        run.window
            .update(cx, |view, _, _| {
                let request = self.request(&mut view.git);
                Pending {
                    cancel: request.cancel.clone(),
                    release,
                    task: std::mem::replace(&mut request._task, Task::ready(())),
                }
            })
            .unwrap()
    }

    fn check_fresh(self, run: &Mounted, cx: &mut TestAppContext, fresh: Pending) {
        run.window
            .update(cx, |view, _, _| {
                let request = self.request(&mut view.git);
                assert!(Arc::ptr_eq(&request.cancel, &fresh.cancel));
                assert!(!fresh.cancel.load(Ordering::Acquire));
            })
            .unwrap();
        assert!(cx.pending_prompt().is_none());
        run.panel.read_with(cx, |panel, _| {
            assert!(panel.diff_rows.is_empty());
            match self {
                Self::Page => {
                    let page = panel.history.as_ref().unwrap();
                    assert!(page.busy);
                    assert!(page.commits.is_empty());
                    assert_eq!(panel.notice, "Select a commit to compare the active file");
                }
                Self::Comparison => assert_eq!(panel.notice, "Loading diff…"),
                Self::Blame => assert_eq!(panel.notice, "Select a change to compare versions"),
            }
        });
        fresh.finish(cx);
        match self {
            Self::Page => run.panel.read_with(cx, |panel, _| {
                let page = panel.history.as_ref().unwrap();
                assert!(!page.busy);
                assert_eq!(page.commits.len(), 2);
                assert_eq!(page.commits[0].subject, "version 2");
                assert_eq!(page.commits[1].subject, "version 1");
            }),
            Self::Comparison => run.panel.read_with(cx, |panel, _| {
                comparison(panel, "line 1", "line 2");
            }),
            Self::Blame => {
                let (title, detail) = cx.pending_prompt().unwrap();
                assert_eq!(title, "Git Blame");
                let head = git(&run.nested, &["rev-parse", "HEAD"]);
                let short = &head[..8];
                let expected = format!("Nested · {short}\nversion 2\nOriginal line 1");
                assert_eq!(detail, expected);
                cx.simulate_prompt_answer("OK");
            }
        }
        assert!(cx.pending_prompt().is_none());
    }
}

#[gpui_kit::test]
async fn git_history_late(cx: &mut TestAppContext) {
    let run = Mounted::open(cx, "git-history-late", 2, false).await;
    let (editor, source, caret) = run
        .window
        .read_with(cx, |view, cx| {
            let editor = view.editor().unwrap();
            let current = editor.read(cx);
            let source = current.buffer().rope().clone();
            (editor.clone(), source, current.caret())
        })
        .unwrap();
    let unchanged = |cx: &TestAppContext| {
        run.window
            .read_with(cx, |view, cx| {
                assert!(view.editor() == Some(&editor));
                let path = run.nested.join("same.txt");
                assert_eq!(view.tabs().active_path(), Some(path.as_path()));
                assert!(editor.read(cx).buffer().rope().is_instance(&source));
                assert_eq!(editor.read(cx).caret(), caret);
            })
            .unwrap();
    };
    for read in [Read::Page, Read::Comparison, Read::Blame] {
        for lost in [false, true] {
            for error in [false, true] {
                for aba in [false, true] {
                    let old = read.hold(&run, cx, error);
                    if !error {
                        run.hide(lost);
                    } else if !lost {
                        fs::rename(run.base.join("outer"), run.parent.join(".git")).unwrap();
                    }
                    run.refresh(cx, (!lost).then_some(run.parent.as_path()));
                    assert!(old.cancel.load(Ordering::Acquire));
                    unchanged(cx);
                    run.working_tree(cx, lost);
                    if aba {
                        run.restore(cx, lost);
                        let fresh = read.hold(&run, cx, false);
                        unchanged(cx);
                        old.finish(cx);
                        read.check_fresh(&run, cx, fresh);
                        if !matches!(read, Read::Blame) {
                            run.act(cx, Action::Close);
                        }
                    } else {
                        old.finish(cx);
                        run.working_tree(cx, lost);
                        run.restore(cx, lost);
                    }
                }
            }
        }
    }
}
