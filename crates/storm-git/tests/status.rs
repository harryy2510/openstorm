use std::{
    ffi::OsStr,
    fs,
    path::Path,
    process::{Command, Output},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use storm_git::{
    ContentDiff, DiffLayer, DiffSelection, Error, Head, Hunk, LineBlame, Status, blame_line,
    diff_commit_file, diff_file, history_page, worktree_status, worktree_status_in_directory,
};

fn git(path: &Path, args: &[&OsStr]) -> Output {
    Command::new("git")
        .current_dir(path)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "user.name=OpenStorm",
            "-c",
            "user.email=fixture@example.test",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap()
}

fn run(path: &Path, args: &[&str]) {
    let args: Vec<_> = args.iter().map(OsStr::new).collect();
    let output = git(path, &args);
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn initialize(path: &Path) {
    run(path, &["init", "-b", "main"]);
    for (name, body) in [
        ("double.txt", "before"),
        ("move.txt", "move me"),
        ("gone.txt", "delete me"),
    ] {
        fs::write(path.join(name), body).unwrap();
    }
    run(path, &["add", "."]);
    run(path, &["commit", "-m", "root"]);
}

#[test]
fn history_preserves_merge_parents_and_filters_by_path() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    initialize(root);
    run(root, &["switch", "-c", "topic"]);
    fs::write(root.join("double.txt"), "from topic").unwrap();
    run(root, &["commit", "-am", "topic change"]);
    run(root, &["switch", "main"]);
    run(root, &["commit", "--allow-empty", "-m", "main change"]);
    run(root, &["merge", "--no-ff", "-m", "merge topic", "topic"]);

    let cancel = AtomicBool::new(false);
    let all = history_page(root, None, None, &cancel).unwrap();
    let merge = &all.commits[0];
    assert_eq!(merge.subject, "merge topic");
    assert_eq!(merge.author, "OpenStorm");
    assert_eq!(merge.parents.len(), 2);
    for (parent, subject) in merge.parents.iter().zip(["main change", "topic change"]) {
        assert!(
            all.commits
                .iter()
                .any(|entry| entry.id == *parent && entry.subject == subject)
        );
    }

    let file = history_page(root, Some(Path::new("double.txt")), None, &cancel).unwrap();
    let subjects: Vec<_> = file
        .commits
        .iter()
        .map(|commit| commit.subject.as_str())
        .collect();
    assert_eq!(subjects, ["merge topic", "topic change", "root"]);
    assert!(file.next.is_none());
    assert!(!file.truncated);
    for (parent, before) in merge.parents.iter().zip(["before", "from topic"]) {
        let diff = diff_commit_file(
            root,
            merge.id,
            Some(*parent),
            Path::new("double.txt"),
            &cancel,
        )
        .unwrap();
        let ContentDiff::Text(diff) = diff else {
            panic!("expected a text diff");
        };
        assert_eq!(diff.before.as_deref(), Some(before));
        assert_eq!(diff.after.as_deref(), Some("from topic"));
    }
    let unknown = gix::ObjectId::from_hex(b"0123456789abcdef0123456789abcdef01234567").unwrap();
    assert!(diff_commit_file(root, unknown, None, Path::new("double.txt"), &cancel).is_err());
}

#[test]
fn sparse_path_history_reports_the_walk_limit() {
    use std::{io::Write as _, process::Stdio};

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    run(root, &["init", "-b", "main"]);
    // Feed the whole chain to one Git process. No commit touches the requested path.
    let mut import = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = import.stdin.take().unwrap();
    for seconds in 1_700_000_000..=1_700_005_000 {
        writeln!(input, "commit refs/heads/main").unwrap();
        writeln!(input, "committer Test <test@example.test> {seconds} +0000").unwrap();
        writeln!(input, "data 1\nx\n").unwrap();
    }
    drop(input);
    assert!(import.wait().unwrap().success());
    let cancel = AtomicBool::new(false);
    let page = history_page(root, Some(Path::new("absent.ts")), None, &cancel).unwrap();
    assert!(page.truncated);
    assert!(page.commits.is_empty());
    assert!(page.next.is_none());
}

#[test]
fn history_pages_remain_pinned_after_head_moves() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    initialize(root);
    for number in 1..=51 {
        run(
            root,
            &["commit", "--allow-empty", "-m", &format!("commit {number}")],
        );
    }
    let cancel = AtomicBool::new(false);
    let first = history_page(root, None, None, &cancel).unwrap();
    let cursor = first.next.expect("more than one page");
    assert_eq!(first.commits.len(), 50);
    assert_eq!(first.commits[0].subject, "commit 51");
    assert_eq!(first.commits[49].subject, "commit 2");
    run(root, &["commit", "--allow-empty", "-m", "new head"]);
    let second = history_page(root, None, Some(cursor), &cancel).unwrap();
    assert_eq!(second.commits.len(), 2);
    assert_eq!(second.commits[0].subject, "commit 1");
    assert_eq!(second.commits[1].subject, "root");
    assert!(second.next.is_none());
    assert!(!second.truncated);
}

#[test]
fn blame_preserves_lf_authorship_in_a_crlf_checkout() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    initialize(root);
    let path = Path::new("lines.ts");
    fs::write(root.join(".gitattributes"), "*.ts text eol=crlf\n").unwrap();
    fs::write(root.join(path), "alpha\nbeta\ngamma\n").unwrap();
    run(root, &["add", ".gitattributes", "lines.ts"]);
    run(root, &["commit", "-m", "original lines"]);
    fs::remove_file(root.join(path)).unwrap();
    run(root, &["checkout", "--", "lines.ts"]);
    run(root, &["diff", "--exit-code"]);
    let blob = git(root, &["show".as_ref(), "HEAD:lines.ts".as_ref()]);
    assert_eq!(blob.stdout, b"alpha\nbeta\ngamma\n");
    let checkout = fs::read_to_string(root.join(path)).unwrap();
    assert_eq!(checkout, "alpha\r\nbeta\r\ngamma\r\n");

    let cancel = AtomicBool::new(false);
    let edited = "new\r\nalpha\r\nbeta edited\r\ngamma\r\n";
    for (text, line, original) in [(checkout.as_str(), 1, 1), (edited, 1, 0), (edited, 3, 2)] {
        let blame = blame_line(root, path, text, line, &cancel).unwrap();
        let LineBlame::Committed {
            commit,
            source_line,
        } = blame
        else {
            panic!("expected a committed line, got {blame:?}");
        };
        assert_eq!(commit.author, "OpenStorm");
        assert_eq!(commit.subject, "original lines");
        assert_eq!(source_line, original);
    }
    for line in [0, 2] {
        assert!(matches!(
            blame_line(root, path, edited, line, &cancel).unwrap(),
            LineBlame::Uncommitted
        ));
    }
}

#[test]
fn blame_maps_unchanged_lines_through_unsaved_edits() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    initialize(root);
    fs::write(root.join("double.txt"), "alpha\nbeta\ngamma\n").unwrap();
    run(
        root,
        &[
            "commit",
            "-am",
            "initial lines",
            "--author",
            "Alice <alice@example.test>",
        ],
    );
    fs::write(root.join("double.txt"), "alpha\nbeta\nchanged\n").unwrap();
    run(
        root,
        &[
            "commit",
            "-am",
            "edit last line",
            "--author",
            "Bob <bob@example.test>",
        ],
    );

    let editor = "new line\nalpha\nbeta edited\nchanged\n";
    let path = Path::new("double.txt");
    let cancel = AtomicBool::new(false);
    for (line, author, original) in [(1, "Alice", 0), (3, "Bob", 2)] {
        let blame = blame_line(root, path, editor, line, &cancel).unwrap();
        let LineBlame::Committed {
            commit,
            source_line,
        } = blame
        else {
            panic!("expected a committed line, got {blame:?}");
        };
        assert_eq!(commit.author, author);
        assert_eq!(source_line, original);
    }
    for line in [0, 2, 4] {
        assert!(matches!(
            blame_line(root, path, editor, line, &cancel).unwrap(),
            LineBlame::Uncommitted
        ));
    }
    assert!(matches!(
        blame_line(root, path, editor, 1, &AtomicBool::new(true)),
        Err(Error::Cancelled)
    ));
}

#[test]
fn staged_and_unstaged_diffs_read_distinct_versions() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    initialize(root);
    fs::write(root.join("double.txt"), "staged\r\nkeep\n").unwrap();
    run(root, &["add", "double.txt"]);
    fs::write(root.join("double.txt"), "stage two\r\nkeep\n").unwrap();
    run(root, &["mv", "move.txt", "moved.txt"]);
    fs::remove_file(root.join("gone.txt")).unwrap();
    fs::write(root.join("new.txt"), "new").unwrap();

    let read = |layer, path: &str, source: Option<&str>| {
        diff_file(
            root,
            layer,
            Path::new(path),
            source.map(Path::new),
            &AtomicBool::new(false),
        )
        .unwrap()
    };
    let ContentDiff::Text(staged) = read(DiffLayer::Staged, "double.txt", None) else {
        panic!("expected a staged text diff");
    };
    assert_eq!(staged.before.as_deref(), Some("before"));
    assert_eq!(staged.after.as_deref(), Some("staged\r\nkeep\n"));
    assert_eq!(
        staged.hunks,
        [Hunk {
            before: 0..1,
            after: 0..2
        }]
    );
    let ContentDiff::Text(unstaged) = read(DiffLayer::Unstaged, "double.txt", None) else {
        panic!("expected an unstaged text diff");
    };
    assert_eq!(unstaged.before, staged.after);
    assert_eq!(unstaged.after.as_deref(), Some("stage two\r\nkeep\n"));
    assert_eq!(
        unstaged.hunks,
        [Hunk {
            before: 0..1,
            after: 0..1
        }]
    );
    let ContentDiff::Text(rename) = read(DiffLayer::Staged, "moved.txt", Some("move.txt")) else {
        panic!("expected a rename diff");
    };
    assert_eq!(rename.before.as_deref(), Some("move me"));
    assert_eq!(rename.before, rename.after);
    assert!(rename.hunks.is_empty());
    let ContentDiff::Text(deleted) = read(DiffLayer::Unstaged, "gone.txt", None) else {
        panic!("expected a deleted text diff");
    };
    assert_eq!(deleted.before.as_deref(), Some("delete me"));
    assert!(deleted.after.is_none());
    let ContentDiff::Text(added) = read(DiffLayer::Unstaged, "new.txt", None) else {
        panic!("expected an added text diff");
    };
    assert!(added.before.is_none());
    assert_eq!(added.after.as_deref(), Some("new"));
    fs::write(root.join("new.txt"), b"binary\0content").unwrap();
    assert_eq!(
        read(DiffLayer::Unstaged, "new.txt", None),
        ContentDiff::Binary
    );
    fs::write(root.join("new.txt"), vec![b'x'; 1024 * 1024 + 1]).unwrap();
    assert_eq!(
        read(DiffLayer::Unstaged, "new.txt", None),
        ContentDiff::TooLarge
    );
}

#[test]
fn saving_either_side_drops_the_old_diff_and_rejects_late_results() {
    let mut selection = DiffSelection::default();
    let old = selection.select("right.ts".into(), Some("left.ts".into()));
    assert!(selection.publish(&old, ContentDiff::Unsupported));
    assert!(!selection.invalidate(Path::new("other.ts")));
    assert!(selection.result().is_some());
    assert!(selection.invalidate(Path::new("left.ts")));
    assert!(old.load(Ordering::Acquire));
    assert!(selection.result().is_none());
    let new = selection.select("right.ts".into(), None);
    assert!(!selection.publish(&old, ContentDiff::Unsupported));
    assert!(selection.publish(&new, ContentDiff::TooLarge));
    assert_eq!(selection.result(), Some(&ContentDiff::TooLarge));
}

#[test]
fn reports_both_dirty_layers_rename_deletion_and_exact_path_bytes() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    initialize(root);
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("double.txt"), "staged edit").unwrap();
    run(root, &["add", "double.txt"]);
    fs::write(root.join("double.txt"), "unstaged edit after staging").unwrap();
    fs::write(root.join("added.txt"), "new staged file").unwrap();
    run(root, &["add", "added.txt"]);
    run(root, &["mv", "move.txt", "sub/moved.txt"]);
    fs::remove_file(root.join("gone.txt")).unwrap();
    fs::write(root.join("sub/untracked.ts"), "let x = 1;").unwrap();
    let unicode = Path::new("sub/café-😀.ts");
    fs::write(root.join(unicode), "export {};").unwrap();
    // APFS rejects invalid UTF-8 before a worktree scan can see it.
    #[cfg(target_os = "linux")]
    let non_utf8 = {
        use std::os::unix::ffi::OsStrExt as _;
        let name = Path::new(OsStr::from_bytes(b"bad-\xff.ts"));
        fs::write(root.join(name), "export {};").unwrap();
        name
    };

    let status = worktree_status(&root.join("sub"), Arc::default()).unwrap();
    assert_eq!(
        status.root.canonicalize().unwrap(),
        root.canonicalize().unwrap()
    );
    assert_eq!(status.head, Head::Branch("main".into()));
    assert_eq!(
        status.paths[Path::new("double.txt")].staged,
        Some(Status::Modified)
    );
    assert_eq!(
        status.paths[Path::new("double.txt")].unstaged,
        Some(Status::Modified)
    );
    assert_eq!(
        status.paths[Path::new("added.txt")].staged,
        Some(Status::Added)
    );
    assert_eq!(
        status.paths[Path::new("gone.txt")].unstaged,
        Some(Status::Deleted)
    );
    assert_eq!(
        status.paths[Path::new("sub/moved.txt")].staged,
        Some(Status::RenamedFrom("move.txt".into()))
    );
    assert_eq!(
        status.paths[Path::new("sub/untracked.ts")].unstaged,
        Some(Status::Untracked)
    );
    assert_eq!(status.paths[unicode].unstaged, Some(Status::Untracked));
    #[cfg(target_os = "linux")]
    assert_eq!(status.paths[non_utf8].unstaged, Some(Status::Untracked));
}

#[test]
fn scopes_automatic_status_to_a_literal_directory_in_the_parent_worktree() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    initialize(root);
    let project = root.join("packages/app[1]");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::create_dir_all(root.join("packages/app1")).unwrap();
    fs::write(project.join("src/tracked.ts"), "first").unwrap();
    run(root, &["add", "--", ":(literal)packages/app[1]"]);
    run(root, &["commit", "-m", "tracked project"]);
    fs::write(project.join("src/tracked.ts"), "changed").unwrap();
    fs::write(project.join("src/untracked.ts"), "new").unwrap();
    fs::write(root.join("packages/app1/outside.ts"), "outside").unwrap();
    fs::remove_file(root.join("gone.txt")).unwrap();
    run(root, &["add", "--", "gone.txt"]);
    fs::create_dir(root.join("output")).unwrap();
    fs::write(root.join("output/generated.ts"), "generated").unwrap();
    fs::write(root.join(".git/info/exclude"), "/output/\n").unwrap();

    let status = worktree_status_in_directory(&project, Arc::default()).unwrap();
    assert_eq!(
        status.root.canonicalize().unwrap(),
        root.canonicalize().unwrap()
    );
    assert_eq!(status.paths.len(), 2);
    assert_eq!(
        status.paths[Path::new("packages/app[1]/src/tracked.ts")].unstaged,
        Some(Status::Modified)
    );
    assert_eq!(
        status.paths[Path::new("packages/app[1]/src/untracked.ts")].unstaged,
        Some(Status::Untracked)
    );

    let full = worktree_status(&project, Arc::default()).unwrap();
    assert_eq!(full.paths.len(), 4);
    assert_eq!(
        full.paths[Path::new("gone.txt")].staged,
        Some(Status::Deleted)
    );
    let ignored = worktree_status_in_directory(&root.join("output"), Arc::default()).unwrap();
    assert!(ignored.paths.is_empty());
}

#[test]
fn detached_linked_worktree_uses_its_own_index() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("repo");
    fs::create_dir(&root).unwrap();
    initialize(&root);
    let other = directory.path().join("worktree");
    let output = git(
        &root,
        &[
            OsStr::new("worktree"),
            OsStr::new("add"),
            OsStr::new("--detach"),
            other.as_os_str(),
        ],
    );
    assert!(output.status.success());
    fs::write(
        other.join("double.txt"),
        "only changed in the linked worktree",
    )
    .unwrap();
    let status = worktree_status(&other, Arc::default()).unwrap();
    assert!(matches!(status.head, Head::Detached(_)));
    assert_eq!(
        status.paths[Path::new("double.txt")].unstaged,
        Some(Status::Modified)
    );
    assert!(
        worktree_status(&root, Arc::default())
            .unwrap()
            .paths
            .is_empty()
    );
}

#[test]
fn unresolved_merges_and_cancelled_scans_are_visible() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    initialize(root);
    run(root, &["checkout", "-b", "other"]);
    fs::write(root.join("double.txt"), "other\n").unwrap();
    run(root, &["commit", "-am", "other branch"]);
    run(root, &["checkout", "main"]);
    fs::write(root.join("double.txt"), "main\n").unwrap();
    run(root, &["commit", "-am", "main branch"]);
    assert!(
        !git(root, &[OsStr::new("merge"), OsStr::new("other")])
            .status
            .success()
    );
    let status = worktree_status(root, Arc::default()).unwrap();
    assert_eq!(
        status.paths[Path::new("double.txt")].unstaged,
        Some(Status::Conflict)
    );
    assert!(matches!(
        worktree_status(root, Arc::new(AtomicBool::new(true))),
        Err(Error::Cancelled)
    ));
}

#[test]
fn actions_stage_explicit_paths_and_preserve_unselected_changes() {
    use storm_git::{WorktreeAction, act};

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    initialize(root);
    for (name, text) in [
        ("-option.txt", "literal"),
        ("ordinary.txt", "unselected"),
        ("*.txt", "pattern"),
    ] {
        fs::write(root.join(name), text).unwrap();
    }
    let status = |root| worktree_status(root, Arc::new(AtomicBool::new(false))).unwrap();
    let stage = act(
        root,
        WorktreeAction::Stage(vec!["-option.txt".into(), "*.txt".into()]),
    )
    .unwrap();
    assert!(stage.status.success(), "{}", stage.detail());
    let state = status(root);
    assert_eq!(
        state.paths[Path::new("-option.txt")].staged,
        Some(Status::Added)
    );
    assert_eq!(state.paths[Path::new("*.txt")].staged, Some(Status::Added));
    assert_eq!(
        state.paths[Path::new("ordinary.txt")].unstaged,
        Some(Status::Untracked)
    );
    let unstage = act(root, WorktreeAction::Unstage(vec!["*.txt".into()])).unwrap();
    assert!(unstage.status.success(), "{}", unstage.detail());
    let state = status(root);
    assert_eq!(
        state.paths[Path::new("-option.txt")].staged,
        Some(Status::Added)
    );
    assert_eq!(
        state.paths[Path::new("*.txt")].unstaged,
        Some(Status::Untracked)
    );
    assert_eq!(fs::read_to_string(root.join("*.txt")).unwrap(), "pattern");
}

#[cfg(unix)]
#[test]
fn actions_honor_hooks_refresh_head_and_protect_dirty_branch_switches() {
    use std::os::unix::fs::PermissionsExt as _;
    use storm_git::{WorktreeAction, act};

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    initialize(root);
    run(root, &["config", "user.name", "OpenStorm"]);
    run(root, &["config", "user.email", "fixture@example.test"]);
    run(root, &["config", "commit.gpgsign", "false"]);
    run(root, &["config", "core.hooksPath", ".git/test-hooks"]);
    let created = act(root, WorktreeAction::CreateBranch("previous".into())).unwrap();
    assert!(created.status.success(), "{}", created.detail());
    fs::write(root.join("double.txt"), "staged change").unwrap();
    let staged = act(root, WorktreeAction::Stage(vec!["double.txt".into()])).unwrap();
    assert!(staged.status.success(), "{}", staged.detail());
    let hook = root.join(".git/test-hooks/pre-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(
        &hook,
        "#!/bin/sh\necho 'fixture hook rejected commit' >&2\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let before = git(root, &["rev-parse".as_ref(), "HEAD".as_ref()]).stdout;
    let rejected = act(root, WorktreeAction::Commit("checked message".into())).unwrap();
    assert!(!rejected.status.success());
    assert!(rejected.detail().contains("fixture hook rejected commit"));
    assert_eq!(
        git(root, &["rev-parse".as_ref(), "HEAD".as_ref()]).stdout,
        before
    );
    fs::write(&hook, "#!/bin/sh\nexit 0\n").unwrap();
    let committed = act(root, WorktreeAction::Commit("checked message".into())).unwrap();
    assert!(committed.status.success(), "{}", committed.detail());
    let state = || worktree_status(root, Arc::new(AtomicBool::new(false))).unwrap();
    assert!(state().paths.is_empty());
    assert_eq!(state().head, Head::Branch("main".into()));
    assert_ne!(
        git(root, &["rev-parse".as_ref(), "HEAD".as_ref()]).stdout,
        before
    );
    fs::write(root.join("double.txt"), "uncommitted work").unwrap();
    let blocked = act(root, WorktreeAction::SwitchBranch("previous".into())).unwrap();
    assert!(!blocked.status.success());
    assert_eq!(state().head, Head::Branch("main".into()));
    assert_eq!(
        fs::read_to_string(root.join("double.txt")).unwrap(),
        "uncommitted work"
    );
    fs::write(root.join("double.txt"), "staged change").unwrap();
    let switched = act(root, WorktreeAction::SwitchBranch("previous".into())).unwrap();
    assert!(switched.status.success(), "{}", switched.detail());
    assert_eq!(state().head, Head::Branch("previous".into()));
    assert_eq!(
        fs::read_to_string(root.join("double.txt")).unwrap(),
        "before"
    );
}

#[test]
fn actions_unstage_an_unborn_branch_without_changing_the_worktree() {
    use storm_git::{WorktreeAction, act};

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    run(root, &["init", "-b", "main"]);
    fs::write(root.join("first.txt"), "draft").unwrap();
    run(root, &["add", "--", "first.txt"]);
    let status = act(root, WorktreeAction::Unstage(vec!["first.txt".into()])).unwrap();
    assert!(status.status.success(), "{}", status.detail());
    let state = worktree_status(root, Arc::new(AtomicBool::new(false))).unwrap();
    assert_eq!(
        state.paths[Path::new("first.txt")].unstaged,
        Some(Status::Untracked)
    );
    assert_eq!(fs::read_to_string(root.join("first.txt")).unwrap(), "draft");
}

#[test]
fn a_missing_nested_repository_never_redirects_actions_to_its_parent() {
    use storm_git::{WorktreeAction, act};

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    initialize(root);
    let nested = root.join("nested");
    fs::create_dir(&nested).unwrap();
    fs::write(root.join("double.txt"), "parent change").unwrap();
    let action = WorktreeAction::Stage(vec!["double.txt".into()]);
    assert!(matches!(act(&nested, action), Err(Error::NotRepository)));
    let state = worktree_status(root, Arc::default()).unwrap();
    assert_eq!(state.paths[Path::new("double.txt")].staged, None);
}

#[test]
fn commit_uses_the_index_and_leaves_later_edits_on_disk() {
    use storm_git::{WorktreeAction, act};

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    initialize(root);
    run(root, &["config", "user.name", "OpenStorm"]);
    run(root, &["config", "user.email", "fixture@example.test"]);
    run(root, &["config", "commit.gpgsign", "false"]);
    run(root, &["config", "core.hooksPath", ".git/test-hooks"]);
    fs::write(root.join("double.txt"), "staged version").unwrap();
    run(root, &["add", "--", "double.txt"]);
    fs::write(root.join("double.txt"), "later edit").unwrap();
    fs::write(root.join("move.txt"), "unrelated").unwrap();
    let output = act(root, WorktreeAction::Commit("-message".into())).unwrap();
    assert!(output.status.success(), "{}", output.detail());
    let recorded = git(root, &["show".as_ref(), "HEAD:double.txt".as_ref()]);
    assert_eq!(recorded.stdout, b"staged version");
    assert_eq!(fs::read(root.join("double.txt")).unwrap(), b"later edit");
    let status = worktree_status(root, Arc::default()).unwrap();
    for path in ["double.txt", "move.txt"] {
        let changes = &status.paths[Path::new(path)];
        assert_eq!(changes.staged, None);
        assert_eq!(changes.unstaged, Some(Status::Modified));
    }
}

#[test]
fn git_read_parent() {
    let directory = tempfile::tempdir().unwrap();
    let parent = directory.path();
    initialize(parent);
    for _ in 0..49 {
        run(parent, &["commit", "--allow-empty", "-m", "padding"]);
    }
    let file = Path::new("double.txt");
    fs::write(parent.join(file), "shared\n").unwrap();
    run(parent, &["commit", "-am", "shared change"]);
    // The parent can resolve every object, including the cursor's original head.
    run(parent, &["worktree", "add", "--detach", "nested"]);
    let nested = parent.join("nested");
    let root = worktree_status(&nested, Arc::default()).unwrap().root;
    let cancel = AtomicBool::new(false);
    let first = history_page(&root, None, None, &cancel).unwrap();
    let cursor = first.next.unwrap();
    let shared = &first.commits[0];
    assert_eq!(shared.subject, "shared change");
    let base = Some(shared.parents[0]);
    fs::write(parent.join(file), "parent\n").unwrap();
    run(parent, &["commit", "-am", "parent only"]);
    fs::rename(nested.join(".git"), parent.join("saved-git")).unwrap();

    for page in [None, Some(cursor)] {
        assert!(matches!(
            history_page(&root, None, page, &cancel),
            Err(Error::NotRepository)
        ));
    }
    assert!(matches!(
        history_page(&root, Some(file), None, &cancel),
        Err(Error::NotRepository)
    ));
    assert!(matches!(
        blame_line(&root, file, "parent\n", 0, &cancel),
        Err(Error::NotRepository)
    ));
    assert!(matches!(
        diff_commit_file(&root, shared.id, base, file, &cancel),
        Err(Error::NotRepository)
    ));

    let parent_page = history_page(parent, None, None, &cancel).unwrap();
    assert_eq!(parent_page.commits[0].subject, "parent only");
    assert_eq!(parent_page.commits[1].id, shared.id);
    let continued = history_page(parent, None, Some(cursor), &cancel).unwrap();
    assert_eq!(continued.commits.len(), 1);
    assert_eq!(continued.commits[0].subject, "root");
    let blame = blame_line(parent, file, "parent\n", 0, &cancel).unwrap();
    let LineBlame::Committed {
        commit,
        source_line,
    } = blame
    else {
        panic!("expected parent attribution");
    };
    assert_eq!(commit.id, parent_page.commits[0].id);
    assert_eq!(source_line, 0);
    let diff = diff_commit_file(parent, shared.id, base, file, &cancel).unwrap();
    let ContentDiff::Text(diff) = diff else {
        panic!("expected shared comparison");
    };
    assert_eq!(diff.before.as_deref(), Some("before"));
    assert_eq!(diff.after.as_deref(), Some("shared\n"));
}

#[test]
fn git_read_root() {
    let directory = tempfile::tempdir().unwrap();
    let repo = directory.path().join("repo");
    fs::create_dir(&repo).unwrap();
    initialize(&repo);
    let file = Path::new("src/notes.txt");
    fs::create_dir(repo.join("src")).unwrap();
    fs::write(repo.join(file), "tracked\n").unwrap();
    run(&repo, &["add", "--", "src"]);
    run(&repo, &["commit", "-m", "add notes"]);
    let root = worktree_status(&repo, Arc::default()).unwrap().root;
    let cancel = AtomicBool::new(false);
    let page = history_page(&root, None, None, &cancel).unwrap();
    let tip = &page.commits[0];
    let base = Some(tip.parents[0]);
    let saved = directory.path().join("saved-git");
    fs::rename(repo.join(".git"), &saved).unwrap();
    assert!(history_page(&root, None, None, &cancel).is_err());
    assert!(blame_line(&root, file, "tracked\n", 0, &cancel).is_err());
    assert!(diff_commit_file(&root, tip.id, base, file, &cancel).is_err());
    fs::rename(saved, repo.join(".git")).unwrap();

    run(&repo, &["worktree", "add", "--detach", "../linked"]);
    for tree in [repo, directory.path().join("linked")] {
        let src = tree.join("src");
        fs::write(src.join("inside"), "in").unwrap();
        fs::write(tree.join("outside"), "out").unwrap();
        let full = worktree_status(&src, Arc::default()).unwrap();
        let scoped = worktree_status_in_directory(&src, Arc::default()).unwrap();
        assert!(full.paths.contains_key(Path::new("outside")));
        assert!(!scoped.paths.contains_key(Path::new("outside")));
        for status in [full, scoped] {
            assert!(status.paths.contains_key(Path::new("src/inside")));
            let root = &status.root;
            assert_eq!(root.canonicalize().unwrap(), tree.canonicalize().unwrap());
            let file_page = history_page(root, Some(file), None, &cancel).unwrap();
            assert_eq!(file_page.commits.len(), 1);
            assert_eq!(file_page.commits[0].id, tip.id);
            assert!(matches!(
                blame_line(root, file, "tracked\n", 0, &cancel).unwrap(),
                LineBlame::Committed { commit, source_line: 0 } if commit.id == tip.id
            ));
            let diff = diff_commit_file(root, tip.id, base, file, &cancel).unwrap();
            let ContentDiff::Text(diff) = diff else {
                panic!("expected new file");
            };
            assert_eq!(diff.before, None);
            assert_eq!(diff.after.as_deref(), Some("tracked\n"));
        }
    }
}
