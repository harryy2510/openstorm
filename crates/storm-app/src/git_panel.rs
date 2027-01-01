use std::{
    collections::BTreeMap,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, Context, Div, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    KeyBinding, MouseButton, ParentElement as _, Render, ScrollStrategy, Styled as _, Subscription,
    Task, UniformListScrollHandle, Window, actions, div, px, rgb, uniform_list,
};
use storm_buffer::{Buffer, Rope};
use storm_editor::LineChange;
use storm_git::{Changes, ContentDiff, DiffLayer, Head, Status, WorktreeAction, WorktreeStatus};
use storm_ui::Slot;
use storm_workspace::FileChange;

use crate::{MainWindow, search_picker::Mode};

pub(super) mod diff_rows;
mod history;

const PANEL: &str = "git";
pub(crate) const SCAN_DELAY: Duration = Duration::from_millis(240);

actions!(openstorm, [ToggleGit, RefreshGit]);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum GitText {
    Commit,
    CreateBranch,
    SwitchBranch,
}

impl GitText {
    pub(super) fn placeholder(self) -> &'static str {
        match self {
            Self::Commit => "Commit message for staged changes",
            Self::CreateBranch => "New branch name",
            Self::SwitchBranch => "Local branch to switch to",
        }
    }

    fn action(self, input: String) -> WorktreeAction {
        match self {
            Self::Commit => WorktreeAction::Commit(input),
            Self::CreateBranch => WorktreeAction::CreateBranch(input),
            Self::SwitchBranch => WorktreeAction::SwitchBranch(input),
        }
    }
}

pub(super) fn key_bindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new(
        "cmd-9",
        ToggleGit,
        Some(MainWindow::KEY_CONTEXT),
    )]
}

struct PendingGit {
    cancel: Arc<AtomicBool>,
    _task: Task<()>,
}

impl Drop for PendingGit {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Target {
    path: PathBuf,
    layer: DiffLayer,
    source: Option<PathBuf>,
}

impl Target {
    fn new(path: &Path, layer: DiffLayer, status: &Status) -> Self {
        Self {
            path: path.to_path_buf(),
            layer,
            source: match status {
                Status::RenamedFrom(source) | Status::CopiedFrom(source) => Some(source.clone()),
                _ => None,
            },
        }
    }

    fn columns(&self) -> (&'static str, &'static str) {
        match self.layer {
            DiffLayer::Staged => ("HEAD", "Index"),
            DiffLayer::Unstaged => ("Index", "Working tree"),
        }
    }
}

fn status_style(status: &Status) -> (&'static str, u32) {
    match status {
        Status::Added => ("Added", 0x53a66c),
        Status::Untracked => ("Untracked", 0x53a66c),
        Status::Deleted => ("Deleted", 0xdb6969),
        Status::Modified => ("Modified", 0x6496e5),
        Status::TypeChanged => ("Type changed", 0x6496e5),
        Status::Conflict => ("Conflict", 0xdb6969),
        Status::RenamedFrom(_) => ("Renamed", 0x6496e5),
        Status::CopiedFrom(_) => ("Copied", 0x6496e5),
    }
}

#[derive(Default)]
pub(super) struct ProjectGit {
    scan: Option<PendingGit>,
    status: Option<WorktreeStatus>,
    error: Option<String>,
    panel: Option<(Entity<GitPanel>, Subscription)>,
    selected: Option<Target>,
    diff_request: Option<PendingGit>,
    gutter_requests: BTreeMap<PathBuf, PendingGit>,
    action: Option<Task<()>>,
    action_output: Option<(bool, String)>,
    history_request: Option<PendingGit>,
    blame_request: Option<PendingGit>,
}

impl ProjectGit {
    pub(super) fn root(&self) -> Option<&Path> {
        self.status.as_ref().map(|status| status.root.as_path())
    }

    pub(super) fn path_style(&self, path: &Path) -> Option<(&'static str, u32)> {
        let snapshot = self.status.as_ref()?;
        let changes = snapshot
            .paths
            .get(path.strip_prefix(&snapshot.root).ok()?)?;
        Some(status_style(
            changes.unstaged.as_ref().or(changes.staged.as_ref())?,
        ))
    }
}

struct ChangeRow {
    target: Target,
    status: (&'static str, u32),
    label: String,
}

#[derive(Default)]
struct ChangeList {
    branch: String,
    rows: Vec<ChangeRow>,
    has_staged: bool,
}

impl ChangeList {
    fn build(status: &WorktreeStatus, cancelled: &AtomicBool) -> Self {
        let branch = match &status.head {
            Head::Branch(name) | Head::Unborn(name) => name.clone(),
            Head::Detached(commit) => format!("Detached at {}", &commit.to_string()[..8]),
        };
        let mut rows = Vec::new();
        let mut has_staged = false;
        for (path, changes) in &status.paths {
            if cancelled.load(Ordering::Relaxed) {
                return Self::default();
            }
            has_staged |= changes.staged.is_some();
            for layer in [DiffLayer::Staged, DiffLayer::Unstaged] {
                if let Some(value) = change_for(changes, layer) {
                    let target = Target::new(path, layer, value);
                    let label = match &target.source {
                        Some(source) => format!("{} → {}", source.display(), path.display()),
                        None => path.display().to_string(),
                    };
                    rows.push(ChangeRow {
                        target,
                        status: status_style(value),
                        label,
                    });
                }
            }
        }
        Self {
            branch,
            rows,
            has_staged,
        }
    }
}

struct GitPanel {
    branch: String,
    changes: Vec<ChangeRow>,
    selected: Option<Target>,
    notice: String,
    diff_rows: Vec<diff_rows::Row>,
    changes_scroll: UniformListScrollHandle,
    diff_scroll: UniformListScrollHandle,
    repo_loaded: bool,
    busy: bool,
    last_success: Option<bool>,
    has_staged: bool,
    history: Option<history::View>,
    history_columns: Option<(String, String)>,
}

impl GitPanel {
    fn new() -> Self {
        Self {
            branch: String::new(),
            changes: Vec::new(),
            selected: None,
            notice: String::new(),
            diff_rows: Vec::new(),
            changes_scroll: UniformListScrollHandle::new(),
            diff_scroll: UniformListScrollHandle::new(),
            repo_loaded: false,
            busy: false,
            last_success: None,
            has_staged: false,
            history: None,
            history_columns: None,
        }
    }

    fn set_status(&mut self, status: Option<&WorktreeStatus>, error: Option<&str>, scanning: bool) {
        self.repo_loaded = status.is_some() && !scanning;
        if self.selected.is_none() && self.history.is_none() {
            self.notice = match (status, error, scanning) {
                (_, _, true) => "Reading Git status…".into(),
                (_, Some(error), _) => error.to_owned(),
                (None, _, _) => "No Git repository found".into(),
                (Some(_), _, _) if self.changes.is_empty() => "No changes".into(),
                _ => "Select a change to compare versions".into(),
            };
        }
    }

    fn select(&mut self, target: Option<Target>) {
        self.selected = target;
        self.notice = "Loading diff…".into();
        self.diff_rows.clear();
    }

    fn button(label: &'static str, action: PanelAction, enabled: bool, cx: &Context<Self>) -> Div {
        div()
            .text_xs()
            .child(label)
            .when(!enabled, |item| item.opacity(0.5))
            .when(enabled, |item| {
                item.cursor_pointer().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_, _, _, cx| cx.emit(action.clone())),
                )
            })
    }
}

#[derive(Clone)]
enum PanelAction {
    Select(Target),
    Refresh,
    StageSelected,
    Input(GitText),
    ShowOutput,
    History(history::Action),
}

impl EventEmitter<PanelAction> for GitPanel {}

impl Render for GitPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let can_act = self.repo_loaded && !self.busy;
        let changes = uniform_list(
            "git-changes",
            self.changes.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                range
                    .filter_map(|index| {
                        let row = this.changes.get(index)?;
                        let target = row.target.clone();
                        let layer = if target.layer == DiffLayer::Staged {
                            "Staged"
                        } else {
                            "Unstaged"
                        };
                        let selected = this.selected.as_ref() == Some(&target);
                        Some(
                            div()
                                .h(px(24.))
                                .px_2()
                                .flex()
                                .items_center()
                                .gap_2()
                                .cursor_pointer()
                                .overflow_hidden()
                                .when(selected, |div| div.bg(rgb(0x6496e5).opacity(0.23)))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |_, _, _, cx| {
                                        cx.emit(PanelAction::Select(target.clone()));
                                    }),
                                )
                                .child(div().flex_none().opacity(0.7).text_xs().child(layer))
                                .child(
                                    div()
                                        .flex_none()
                                        .text_xs()
                                        .text_color(rgb(row.status.1))
                                        .child(row.status.0),
                                )
                                .child(div().min_w_0().flex_none().child(row.label.clone())),
                        )
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.changes_scroll)
        .size_full();
        let files = match &self.history {
            Some(history) => history.render(cx).into_any_element(),
            None => changes.into_any_element(),
        };

        let diff = uniform_list(
            "git-diff",
            self.diff_rows.len(),
            cx.processor(|this, range: Range<usize>, _, _| {
                range
                    .filter_map(|index| this.diff_rows.get(index).map(diff_rows::render))
                    .collect()
            }),
        )
        .track_scroll(&self.diff_scroll)
        .flex_1()
        .min_h_0();

        div()
            .size_full()
            .flex()
            .flex_col()
            .text_sm()
            .child(
                div()
                    .h(px(28.))
                    .px_2()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_3()
                    .child("Git")
                    .child(self.branch.clone())
                    .child(Self::button(
                        "Refresh",
                        PanelAction::Refresh,
                        !self.busy,
                        cx,
                    ))
                    .children(self.selected.as_ref().map(|target| {
                        let label = if target.layer == DiffLayer::Staged {
                            "Unstage"
                        } else {
                            "Stage"
                        };
                        Self::button(label, PanelAction::StageSelected, can_act, cx)
                    }))
                    .child(Self::button(
                        "Commit Staged",
                        PanelAction::Input(GitText::Commit),
                        can_act && self.has_staged,
                        cx,
                    ))
                    .child(Self::button(
                        "New Branch",
                        PanelAction::Input(GitText::CreateBranch),
                        can_act,
                        cx,
                    ))
                    .child(Self::button(
                        "Switch Branch",
                        PanelAction::Input(GitText::SwitchBranch),
                        can_act,
                        cx,
                    ))
                    .children(self.last_success.map(|success| {
                        let label = if success {
                            "Git output"
                        } else {
                            "Git action failed"
                        };
                        Self::button(label, PanelAction::ShowOutput, true, cx)
                    }))
                    .when(self.busy, |item| item.child("Running Git…")),
            )
            .child(self.history_toolbar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(div().w_1_3().min_w_0().h_full().child(files))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .children(self.column_labels().map(|(before, after)| {
                                div()
                                    .h(px(24.))
                                    .flex()
                                    .flex_none()
                                    .child(div().w_1_2().pl_2().child(before))
                                    .child(div().w_1_2().pl_2().child(after))
                            }))
                            .when(self.notice.is_empty(), |div| div.child(diff))
                            .when(!self.notice.is_empty(), |body| {
                                body.child(div().px_2().child(self.notice.clone()))
                            }),
                    ),
            )
    }
}

pub(crate) async fn git_worker<T: Send + 'static>(
    executor: &gpui_kit::BackgroundExecutor,
    observer: crate::perf::Observer,
    scan: impl FnOnce() -> T + Send + 'static,
) -> T {
    executor.timer(SCAN_DELAY).await;
    executor
        .spawn(async move {
            let _scan = crate::perf::Scan::Git.start(&observer);
            scan()
        })
        .await
}

impl MainWindow {
    pub(crate) fn perf_compare_worktree(&mut self, path: &Path, cx: &mut Context<Self>) -> bool {
        let Some(change) = self
            .git
            .status
            .as_ref()
            .and_then(|status| status.paths.get(path))
            .and_then(|changes| changes.unstaged.as_ref())
        else {
            return false;
        };
        self.select_git_diff(Some(Target::new(path, DiffLayer::Unstaged, change)), cx);
        true
    }

    pub(crate) fn perf_worktree_diff_ready(&self, cx: &Context<Self>, expected: &str) -> bool {
        let Some((panel, _)) = &self.git.panel else {
            return false;
        };
        panel.read(cx).diff_rows.iter().any(|row| {
            let before = row.before.as_ref().map(|side| side.text.as_str());
            let after = row.after.as_ref().map(|side| side.text.as_str());
            before == Some("before") && after == Some(expected)
        })
    }

    fn git_directory(&self) -> Option<PathBuf> {
        self.tree()
            .map(|tree| tree.root().to_path_buf())
            .or_else(|| self.tabs().active_path()?.parent().map(Path::to_path_buf))
    }

    pub(super) fn toggle_git(
        &mut self,
        _: &ToggleGit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dock = self.dock(window, cx);
        if dock.read(cx).state().panel(Slot::Bottom) == Some(PANEL) {
            dock.update(cx, |dock, cx| dock.close(Slot::Bottom, cx));
            self.focus_active(window, cx);
            cx.notify();
            return;
        }
        if self.git.panel.is_none() {
            let panel = cx.new(|_| GitPanel::new());
            let actions =
                cx.subscribe_in(&panel, window, |this, _, action, window, cx| match action {
                    PanelAction::Refresh => this.scan_git(cx),
                    PanelAction::Select(target) => this.select_git_diff(Some(target.clone()), cx),
                    PanelAction::StageSelected => this.stage_selected(cx),
                    PanelAction::Input(kind) => this.open_search(Mode::GitText(*kind), window, cx),
                    PanelAction::ShowOutput => {
                        if let Some((success, detail)) = &this.git.action_output {
                            let title = if *success {
                                "Git output"
                            } else {
                                "Git action failed"
                            };
                            drop(window.prompt(
                                gpui_kit::PromptLevel::Info,
                                title,
                                Some(detail),
                                &["OK"],
                                cx,
                            ));
                        }
                    }
                    PanelAction::History(action) => this.handle_history(action, window, cx),
                });
            dock.update(cx, |dock, _| dock.add_panel(PANEL, panel.clone()));
            self.git.panel = Some((panel, actions));
        }
        dock.update(cx, |dock, cx| dock.open(Slot::Bottom, PANEL, cx));
        self.scan_git(cx);
        cx.notify();
    }

    pub(super) fn refresh_git(&mut self, _: &RefreshGit, _: &mut Window, cx: &mut Context<Self>) {
        self.scan_git(cx);
    }

    pub(super) fn git_files_changed(&mut self, changes: &[FileChange], cx: &mut Context<Self>) {
        let directory = if self.git.panel.is_some() {
            self.git.status.as_ref().map(|status| status.root.clone())
        } else {
            None
        }
        .or_else(|| self.git_directory());
        if directory.is_some_and(|root| changes.iter().any(|change| change.path.starts_with(&root)))
        {
            self.scan_git(cx);
        }
    }

    pub(super) fn scan_git(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self.git_directory() else {
            return;
        };
        self.git.scan.take();
        self.git.gutter_requests.clear();
        if !self
            .git
            .panel
            .as_ref()
            .is_some_and(|(panel, _)| panel.read(cx).history.is_some())
        {
            self.git.diff_request = None;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let active = Arc::clone(&cancel);
        let needs_rows = self.git.panel.is_some();
        let read_status = if needs_rows || self.tree().is_none() {
            storm_git::worktree_status
        } else {
            storm_git::worktree_status_in_directory
        };
        let executor = cx.background_executor().clone();
        let task = cx.spawn(async move |this, cx| {
            let result = git_worker(&executor, Default::default(), move || {
                let status = read_status(&dir, Arc::clone(&active))?;
                let changes = needs_rows.then(|| ChangeList::build(&status, &active));
                Ok((status, changes))
            })
            .await;
            this.update(cx, |this, cx| {
                this.git.scan = None;
                let (status, changes, error) = match result {
                    Ok((status, changes)) => (Some(status), changes, None),
                    Err(storm_git::Error::NotRepository) => (None, None, None),
                    Err(error) => (None, None, Some(format!("Git status unavailable: {error}"))),
                };
                // Relative paths can also exist in a newly discovered parent repository.
                let next_root = status.as_ref().map(|next| next.root.as_path());
                let root_changed = this.git.root() != next_root;
                if root_changed {
                    this.git.selected = None;
                    this.git.history_request = None;
                    this.git.diff_request = None;
                    this.git.blame_request = None;
                }
                this.git.status = status;
                this.git.error = error;
                if let Some((panel, _)) = &this.git.panel {
                    panel.update(cx, |panel, _| {
                        if root_changed {
                            panel.history = None;
                            panel.history_columns = None;
                        }
                        let changes = changes.unwrap_or_default();
                        panel.branch = changes.branch;
                        panel.changes = changes.rows;
                        panel.has_staged = changes.has_staged;
                    });
                }
                let selection = this.git.selected.as_ref().and_then(|target| {
                    let status = this.git.status.as_ref()?;
                    let change = change_for(status.paths.get(&target.path)?, target.layer)?;
                    Some(Target::new(&target.path, target.layer, change))
                });
                let paths: Vec<_> = this.editors.keys().cloned().collect();
                for path in paths {
                    this.git_gutter(&path, cx);
                }
                this.select_git_diff(selection, cx);
                cx.notify();
            })
            .ok();
        });
        self.git.scan = Some(PendingGit {
            cancel,
            _task: task,
        });
        self.sync_git_panel(cx);
    }

    fn sync_git_panel(&self, cx: &mut Context<Self>) {
        if let Some((panel, _)) = &self.git.panel {
            panel.update(cx, |panel, cx| {
                panel.set_status(
                    self.git.status.as_ref(),
                    self.git.error.as_deref(),
                    self.git.scan.is_some(),
                );
                panel.busy = self.git.action.is_some();
                panel.last_success = self.git.action_output.as_ref().map(|output| output.0);
                cx.notify();
            });
        }
    }

    fn stage_selected(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.git.selected.as_ref() else {
            return;
        };
        let mut paths = vec![target.path.clone()];
        if let Some(source) = &target.source
            && self
                .git
                .status
                .as_ref()
                .and_then(|status| status.paths.get(&target.path))
                .and_then(|changes| change_for(changes, target.layer))
                == Some(&Status::RenamedFrom(source.clone()))
        {
            paths.push(source.clone());
        }
        let action = match target.layer {
            DiffLayer::Staged => WorktreeAction::Unstage(paths),
            DiffLayer::Unstaged => WorktreeAction::Stage(paths),
        };
        self.run_git_action(action, cx);
    }

    pub(super) fn confirm_git_text(
        &mut self,
        kind: GitText,
        input: String,
        cx: &mut Context<Self>,
    ) -> bool {
        // A watcher refresh can start while the user is entering a message.
        // Keep the text open until the action can use the refreshed status.
        if self.git.scan.is_some() || self.git.action.is_some() || self.git.status.is_none() {
            return false;
        }
        self.run_git_action(kind.action(input), cx);
        true
    }

    fn run_git_action(&mut self, action: WorktreeAction, cx: &mut Context<Self>) {
        if self.git.action.is_some() || self.git.scan.is_some() {
            return;
        }
        let Some(root) = self.git.status.as_ref().map(|status| status.root.clone()) else {
            return;
        };
        let switches = matches!(action, WorktreeAction::SwitchBranch(_));
        if switches
            && (self.panes.has_modified()
                || self
                    .editors
                    .values()
                    .any(|editor| editor.read(cx).is_saving()))
        {
            self.git.action_output = Some((
                false,
                "Save editor changes before switching branches.".into(),
            ));
            self.sync_git_panel(cx);
            return;
        }
        self.git.action_output = None;
        let worker = cx
            .background_executor()
            .spawn(async move { storm_git::act(&root, action) });
        self.git.action = Some(cx.spawn(async move |this, cx| {
            let result = worker.await;
            this.update(cx, |this, cx| {
                this.git.action = None;
                let output = match result {
                    Ok(output) => {
                        if switches && output.status.success() {
                            let paths: Vec<_> = this.editors.keys().cloned().collect();
                            for path in paths {
                                this.reload_path(&path, cx);
                            }
                        }
                        (output.status.success(), output.detail())
                    }
                    Err(error) => (false, error.to_string()),
                };
                this.git.action_output = Some(output);
                this.scan_git(cx);
            })
            .ok();
        }));
        self.sync_git_panel(cx);
    }

    fn select_git_diff(&mut self, target: Option<Target>, cx: &mut Context<Self>) {
        let Some((panel, _)) = self.git.panel.as_ref() else {
            return;
        };
        let panel = panel.clone();
        if panel.read(cx).history.is_some() {
            // Keep the return target current without replacing the commit comparison.
            self.git.selected = target;
            self.sync_git_panel(cx);
            return;
        }
        let root = self.git.status.as_ref().map(|status| status.root.clone());
        self.git.selected = target.clone();
        self.git.diff_request = None;
        panel.update(cx, |panel, cx| {
            panel.select(target.clone());
            cx.notify();
        });
        self.sync_git_panel(cx);
        let (Some(target), Some(root)) = (target, root) else {
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let active = Arc::clone(&cancel);
        let worker = cx.background_executor().spawn(async move {
            let result = storm_git::diff_file(
                &root,
                target.layer,
                &target.path,
                target.source.as_deref(),
                &active,
            );
            match result {
                Ok(ContentDiff::Text(diff)) => Ok(diff_rows::align(diff)),
                Ok(ContentDiff::Binary) => Err("Binary file".into()),
                Ok(ContentDiff::TooLarge) => Err("File is too large to compare".into()),
                Ok(ContentDiff::Unsupported) => Err("This file type cannot be compared".into()),
                Ok(ContentDiff::Conflict) => {
                    Err("Resolve the index conflict to compare this file".into())
                }
                Err(error) => Err(error.to_string()),
            }
        });
        let task = cx.spawn(async move |this, cx| {
            let result = worker.await;
            this.update(cx, |this, cx| {
                this.git.diff_request = None;
                panel.update(cx, |panel, cx| {
                    match result {
                        Ok((rows, first_change)) => {
                            panel.diff_rows = rows;
                            panel.notice = if first_change.is_some() {
                                String::new()
                            } else {
                                "No line changes".into()
                            };
                            if let Some(row) = first_change {
                                panel.diff_scroll.scroll_to_item(row, ScrollStrategy::Top);
                            }
                        }
                        Err(message) => panel.notice = message,
                    }
                    cx.notify();
                });
            })
            .ok();
        });
        self.git.diff_request = Some(PendingGit {
            cancel,
            _task: task,
        });
    }

    pub(super) fn git_gutter(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.git.gutter_requests.remove(path);
        let Some(editor) = self.editors.get(path) else {
            return;
        };
        let source = editor.read(cx).buffer().rope().clone();
        let target = self.git.status.as_ref().and_then(|snapshot| {
            let relative = path.strip_prefix(&snapshot.root).ok()?;
            let changes = snapshot.paths.get(relative)?;
            for layer in [DiffLayer::Unstaged, DiffLayer::Staged] {
                if let Some(change) = change_for(changes, layer) {
                    return Some((snapshot.root.clone(), Target::new(relative, layer, change)));
                }
            }
            None
        });
        let Some((root, target)) = target else {
            self.publish_git_gutter(path, source, BTreeMap::new(), cx);
            return;
        };
        let path = path.to_path_buf();
        let request_path = path.clone();
        let expected = source.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let active = Arc::clone(&cancel);
        let work = cx.background_executor().spawn(async move {
            let result = storm_git::diff_file(
                &root,
                target.layer,
                &target.path,
                target.source.as_deref(),
                &active,
            );
            let Ok(ContentDiff::Text(diff)) = result else {
                return BTreeMap::new();
            };
            // The diff source may have changed since this editor last loaded it.
            let matches = diff
                .after
                .as_ref()
                .is_some_and(|text| Buffer::new(text).rope() == &expected);
            if !matches {
                return BTreeMap::new();
            }
            let mut lines = BTreeMap::new();
            for hunk in diff.hunks {
                if hunk.after.is_empty() {
                    let line = (hunk.after.start as usize).min(expected.len_lines() - 1);
                    lines.insert(line, LineChange::Deleted);
                } else {
                    let change = if hunk.before.is_empty() {
                        LineChange::Added
                    } else {
                        LineChange::Modified
                    };
                    lines.extend(hunk.after.map(|line| (line as usize, change)));
                }
            }
            lines
        });
        let task = cx.spawn(async move |this, cx| {
            let lines = work.await;
            this.update(cx, |this, cx| {
                this.git.gutter_requests.remove(&request_path);
                this.publish_git_gutter(&request_path, source, lines, cx);
            })
            .ok();
        });
        self.git.gutter_requests.insert(
            path,
            PendingGit {
                cancel,
                _task: task,
            },
        );
    }

    fn publish_git_gutter(
        &self,
        path: &Path,
        source: Rope,
        lines: BTreeMap<usize, LineChange>,
        cx: &mut Context<Self>,
    ) {
        let lines = Arc::new(lines);
        let Some(owner) = self.editors.get(path) else {
            return;
        };
        if !owner.read(cx).buffer().rope().is_instance(&source) {
            return;
        }
        owner.update(cx, |editor, cx| {
            editor.set_changed_lines(source.clone(), Arc::clone(&lines), cx)
        });
        for editor in self
            .pane_editors
            .values()
            .filter_map(|editors| editors.get(path))
        {
            if editor != owner {
                editor.update(cx, |editor, cx| {
                    editor.set_changed_lines(source.clone(), Arc::clone(&lines), cx)
                });
            }
        }
    }
}

fn change_for(changes: &Changes, layer: DiffLayer) -> Option<&Status> {
    match layer {
        DiffLayer::Staged => changes.staged.as_ref(),
        DiffLayer::Unstaged => changes.unstaged.as_ref(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{TestAppContext, VisualTestContext};
    use std::{fs, process::Command};
    use storm_workspace::ChangeKind;

    fn painted_modified_markers(window: &Window) -> usize {
        let blue = gpui_kit::solid_background(gpui_kit::rgb(0x4c8ee8));
        let width = px(3.).scale(window.scale_factor());
        window
            .painted_quads()
            .iter()
            .filter(|quad| quad.bounds.size.width == width && quad.background == blue)
            .count()
    }

    fn git(dir: &Path, args: &[&str]) -> Vec<u8> {
        let output = Command::new("git")
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        output.stdout
    }

    #[gpui_kit::test]
    async fn git_history_before_refresh(cx: &mut TestAppContext) {
        use history::Action;

        let parent = crate::tests::temp_project("git-before-refresh");
        let nested = parent.join("nested");
        fs::create_dir(&nested).unwrap();
        for (dir, author) in [(&parent, "Parent"), (&nested, "Nested")] {
            git(dir, &["init", "-b", "main"]);
            git(dir, &["config", "user.name", author]);
            git(dir, &["config", "user.email", "fixture@example.test"]);
            git(dir, &["config", "commit.gpgsign", "false"]);
            git(dir, &["config", "core.hooksPath", ".git/test-hooks"]);
            fs::write(dir.join("notes.txt"), "same line\n").unwrap();
            git(dir, &["add", "--", "notes.txt"]);
            git(dir, &["commit", "-m", author]);
        }
        let short = |rev: &str| {
            let hash = git(&nested, &["rev-parse", rev]);
            String::from_utf8(hash[..8].to_vec()).unwrap()
        };
        let file_tip = short("HEAD");
        git(&nested, &["commit", "--allow-empty", "-m", "nested tip"]);
        let repo_tip = short("HEAD");

        let executor = cx.executor();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(nested.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        window
            .update(cx, |view, _, cx| {
                view.open_file(nested.join("notes.txt"), cx)
            })
            .unwrap();
        cx.run_until_parked();
        cx.dispatch_action(window.into(), ToggleGit);
        cx.run_until_parked();
        executor.advance_clock(SCAN_DELAY);
        cx.run_until_parked();

        let dispatch = |cx: &mut TestAppContext, action: Action| {
            window
                .update(cx, |view, _, cx| {
                    assert_eq!(view.git.root(), Some(nested.as_path()));
                    assert!(view.git.scan.is_none());
                    let panel = &view.git.panel.as_ref().unwrap().0;
                    panel.update(cx, |_, cx| cx.emit(PanelAction::History(action)));
                })
                .unwrap();
            cx.run_until_parked();
        };
        for removed in [false, true] {
            if removed {
                // Headless windows receive only injected watcher batches. Hold the refresh.
                fs::rename(nested.join(".git"), parent.join("saved-git")).unwrap();
            }
            for (file_only, expected) in [(false, &repo_tip), (true, &file_tip)] {
                dispatch(cx, Action::Open { file_only });
                // A leaked commit would make Select populate the comparison columns.
                dispatch(cx, Action::Select(0));
                window
                    .update(cx, |view, _, cx| {
                        let panel = view.git.panel.as_ref().unwrap().0.read(cx);
                        assert!(panel.history.is_some());
                        if removed {
                            assert_eq!(panel.notice, "No Git repository found");
                            assert!(panel.column_labels().is_none());
                            assert!(panel.diff_rows.is_empty());
                        } else {
                            assert_eq!(&panel.column_labels().unwrap().1, expected);
                            if file_only {
                                let line = panel.diff_rows[0].after.as_ref().unwrap();
                                assert_eq!(line.text, "same line");
                            } else {
                                assert_eq!(panel.notice, "No line changes");
                            }
                        }
                    })
                    .unwrap();
                dispatch(cx, Action::Close);
            }
            dispatch(cx, Action::Blame);
            let (title, detail) = cx.pending_prompt().unwrap();
            assert_eq!(title, "Git Blame");
            if removed {
                assert_eq!(detail, "No Git repository found");
            } else {
                assert_eq!(
                    detail,
                    format!("Nested · {file_tip}\nNested\nOriginal line 1")
                );
            }
            cx.simulate_prompt_answer("OK");
            assert!(cx.pending_prompt().is_none());
        }
        fs::remove_dir_all(parent).unwrap();
    }

    #[gpui_kit::test]
    async fn a_pending_commit_cannot_follow_a_refresh_into_the_parent(cx: &mut TestAppContext) {
        let parent = crate::tests::temp_project("git-prompt-root");
        let nested = parent.join("nested");
        fs::create_dir(&nested).unwrap();
        for dir in [&parent, &nested] {
            git(dir, &["init", "-b", "main"]);
            git(dir, &["config", "user.name", "OpenStorm"]);
            git(dir, &["config", "user.email", "fixture@example.test"]);
            git(dir, &["config", "commit.gpgsign", "false"]);
            git(dir, &["config", "core.hooksPath", ".git/test-hooks"]);
            git(dir, &["commit", "--allow-empty", "-m", "initial"]);
            fs::write(dir.join("same.txt"), "staged").unwrap();
            git(dir, &["add", "--", "same.txt"]);
        }
        let head = git(&parent, &["rev-parse", "HEAD"]);
        let index = git(&parent, &["ls-files", "--stage"]);
        let executor = cx.executor();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(nested.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        window
            .update(cx, |view, window, cx| {
                view.toggle_git(&ToggleGit, window, cx);
                assert!(view.git.scan.is_some());
            })
            .unwrap();
        cx.run_until_parked();
        executor.advance_clock(SCAN_DELAY);
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                assert_eq!(view.git.root(), Some(nested.as_path()));
                let panel = &view.git.panel.as_ref().unwrap().0;
                let target = panel.read(cx).changes[0].target.clone();
                panel.update(cx, |_, cx| {
                    cx.emit(PanelAction::Select(target));
                    cx.emit(PanelAction::Input(GitText::Commit));
                });
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes(window.into(), "s a v e");
        fs::rename(nested.join(".git"), parent.join("saved-git")).unwrap();
        let path = nested.join("same.txt");
        fs::write(&path, "updated").unwrap();
        window
            .update(cx, |view, _, cx| {
                assert!(view.git.selected.is_some());
                let change = FileChange {
                    path,
                    kind: ChangeKind::Modified,
                };
                view.apply_changes(&[change], cx);
            })
            .unwrap();
        cx.run_until_parked();
        executor.advance_clock(SCAN_DELAY);
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                assert!(view.git.scan.is_none());
                assert_eq!(view.git.root(), Some(parent.as_path()));
                assert!(view.git.selected.is_none());
                let panel = view.git.panel.as_ref().unwrap().0.read(cx);
                assert!(panel.has_staged);
                assert!(panel.selected.is_none());
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "enter");
        cx.run_until_parked();
        let (message, _) = cx.pending_prompt().unwrap();
        assert_eq!(message, "The Git repository changed");
        cx.simulate_prompt_answer("OK");
        assert_eq!(git(&parent, &["rev-parse", "HEAD"]), head);
        assert_eq!(git(&parent, &["ls-files", "--stage"]), index);
        fs::remove_dir_all(parent).unwrap();
    }

    #[gpui_kit::test]
    async fn external_worktree_edits_update_the_gutter_and_selected_versions(
        cx: &mut TestAppContext,
    ) {
        let root = crate::tests::temp_project("git-worktree");
        let path = root.join("notes.txt");
        let git = |args: &[&str]| {
            let result = Command::new("git")
                .current_dir(&root)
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
                .unwrap();
            assert!(
                result.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
        };
        git(&["init", "-b", "main"]);
        fs::write(&path, "original\nkept\n").unwrap();
        git(&["add", "--", "notes.txt"]);
        git(&["commit", "-m", "fixture"]);
        let executor = cx.executor();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        window
            .update(&mut cx, |view, _, cx| view.open_file(path.clone(), cx))
            .unwrap();
        cx.run_until_parked();

        let change = FileChange {
            path: path.clone(),
            kind: ChangeKind::Modified,
        };
        fs::write(&path, "from disk\nkept\n").unwrap();
        window
            .update(&mut cx, |view, _, cx| {
                view.apply_changes(std::slice::from_ref(&change), cx)
            })
            .unwrap();
        cx.run_until_parked();
        executor.advance_clock(SCAN_DELAY);
        cx.run_until_parked();
        window
            .update(&mut cx, |view, window, cx| {
                assert_eq!(painted_modified_markers(window), 1);
                assert_eq!(view.git.path_style(&path).unwrap().0, "Modified");
                assert_eq!(
                    view.editor().unwrap().read(cx).changed_line(0),
                    Some(LineChange::Modified)
                );
                assert_eq!(view.editor().unwrap().read(cx).changed_line(1), None);
            })
            .unwrap();

        cx.dispatch_action(ToggleGit);
        cx.run_until_parked();
        executor.advance_clock(SCAN_DELAY);
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                let panel = &view.git.panel.as_ref().unwrap().0;
                let target = panel.read(cx).changes[0].target.clone();
                assert_eq!(target.columns(), ("Index", "Working tree"));
                panel.update(cx, |_, cx| cx.emit(PanelAction::Select(target)));
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |view, window, cx| {
                assert_eq!(painted_modified_markers(window), 1);
                let panel = view.git.panel.as_ref().unwrap().0.read(cx);
                let row = &panel.diff_rows[0];
                assert_eq!(row.before.as_ref().unwrap().text, "original");
                assert_eq!(row.after.as_ref().unwrap().text, "from disk");
            })
            .unwrap();

        window
            .update(&mut cx, |view, _, cx| {
                let panel = &view.git.panel.as_ref().unwrap().0;
                panel.update(cx, |_, cx| cx.emit(PanelAction::StageSelected));
            })
            .unwrap();
        cx.run_until_parked();
        executor.advance_clock(SCAN_DELAY);
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                assert!(view.git.action_output.as_ref().unwrap().0);
                let panel = &view.git.panel.as_ref().unwrap().0;
                let target = panel.read(cx).changes[0].target.clone();
                assert_eq!(target.columns(), ("HEAD", "Index"));
                panel.update(cx, |_, cx| cx.emit(PanelAction::Select(target)));
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                let panel = &view.git.panel.as_ref().unwrap().0;
                panel.update(cx, |_, cx| cx.emit(PanelAction::StageSelected));
            })
            .unwrap();
        cx.run_until_parked();
        executor.advance_clock(SCAN_DELAY);
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                assert!(view.git.action_output.as_ref().unwrap().0);
                let panel = &view.git.panel.as_ref().unwrap().0;
                assert_eq!(
                    panel.read(cx).changes[0].target.columns(),
                    ("Index", "Working tree")
                );
                panel.update(cx, |_, cx| {
                    cx.emit(PanelAction::Input(GitText::CreateBranch))
                });
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes("t o p i c enter");
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, _| {
                assert!(view.git.action_output.as_ref().unwrap().0);
            })
            .unwrap();
        git(&["show-ref", "--verify", "refs/heads/topic"]);

        fs::write(&path, "original\nkept\n").unwrap();
        window
            .update(&mut cx, |view, _, cx| view.apply_changes(&[change], cx))
            .unwrap();
        cx.run_until_parked();
        executor.advance_clock(SCAN_DELAY);
        cx.run_until_parked();
        window
            .update(&mut cx, |view, window, cx| {
                assert_eq!(painted_modified_markers(window), 0);
                assert!(view.git.path_style(&path).is_none());
                assert!(view.editor().unwrap().read(cx).changed_line(0).is_none());
                let panel = view.git.panel.as_ref().unwrap().0.read(cx);
                assert!(panel.diff_rows.is_empty());
                assert_eq!(panel.notice, "No changes");
            })
            .unwrap();
        git(&["config", "user.name", "OpenStorm"]);
        git(&["config", "user.email", "fixture@example.test"]);
        git(&["config", "core.hooksPath", ".git/test-hooks"]);
        git(&["config", "commit.gpgsign", "false"]);
        fs::write(root.join("new.txt"), "on topic").unwrap();
        git(&["add", "--", "new.txt"]);
        window
            .update(&mut cx, |view, _, cx| {
                let panel = &view.git.panel.as_ref().unwrap().0;
                panel.update(cx, |_, cx| {
                    cx.emit(PanelAction::Input(GitText::SwitchBranch))
                });
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes("t o p i c enter");
        cx.run_until_parked();
        executor.advance_clock(SCAN_DELAY);
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                let panel = &view.git.panel.as_ref().unwrap().0;
                assert_eq!(panel.read(cx).branch, "topic");
                assert!(panel.read(cx).has_staged);
                panel.update(cx, |_, cx| cx.emit(PanelAction::Input(GitText::Commit)));
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes("f i r s t enter");
        cx.run_until_parked();
        executor.advance_clock(SCAN_DELAY);
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                assert!(view.git.action_output.as_ref().unwrap().0);
                let panel = view.git.panel.as_ref().unwrap().0.read(cx);
                assert_eq!(panel.branch, "topic");
                assert!(!panel.has_staged);
                assert!(panel.changes.is_empty());
            })
            .unwrap();
        git(&["show", "topic:new.txt"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn git_panel_tracks_worktree_changes_and_compares_commits_with_scrolled_blame(
        cx: &mut TestAppContext,
    ) {
        let root = crate::tests::temp_project("git-history-worktree");
        let path = root.join("notes.txt");
        let git = |args: &[&str]| {
            let result = Command::new("git")
                .current_dir(&root)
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
                .unwrap();
            assert!(
                result.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
        };
        git(&["init", "-b", "main"]);
        fs::write(&path, "original\nkept\n").unwrap();
        let other = root.join("other.txt");
        fs::write(&other, "other file\n").unwrap();
        git(&["add", "--", "notes.txt", "other.txt"]);
        git(&["commit", "-m", "fixture"]);
        let executor = cx.executor();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        window
            .update(&mut cx, |view, _, cx| view.open_file(path.clone(), cx))
            .unwrap();
        cx.run_until_parked();

        let change = FileChange {
            path: path.clone(),
            kind: ChangeKind::Modified,
        };
        fs::write(&path, "from disk\nkept\n").unwrap();
        window
            .update(&mut cx, |view, _, cx| {
                view.apply_changes(std::slice::from_ref(&change), cx)
            })
            .unwrap();
        cx.run_until_parked();
        executor.advance_clock(SCAN_DELAY);
        cx.run_until_parked();
        window
            .update(&mut cx, |view, window, cx| {
                assert_eq!(painted_modified_markers(window), 1);
                assert_eq!(view.git.path_style(&path).unwrap().0, "Modified");
                assert_eq!(
                    view.editor().unwrap().read(cx).changed_line(0),
                    Some(LineChange::Modified)
                );
                assert_eq!(view.editor().unwrap().read(cx).changed_line(1), None);
            })
            .unwrap();

        cx.dispatch_action(ToggleGit);
        cx.run_until_parked();
        executor.advance_clock(SCAN_DELAY);
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                let panel = &view.git.panel.as_ref().unwrap().0;
                let target = panel.read(cx).changes[0].target.clone();
                assert_eq!(target.columns(), ("Index", "Working tree"));
                panel.update(cx, |_, cx| cx.emit(PanelAction::Select(target)));
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |view, window, cx| {
                assert_eq!(painted_modified_markers(window), 1);
                let panel = view.git.panel.as_ref().unwrap().0.read(cx);
                let row = &panel.diff_rows[0];
                assert_eq!(row.before.as_ref().unwrap().text, "original");
                assert_eq!(row.after.as_ref().unwrap().text, "from disk");
            })
            .unwrap();

        let history = |cx: &mut VisualTestContext, action: history::Action| {
            window
                .update(cx, |view, _, cx| {
                    let panel = &view.git.panel.as_ref().unwrap().0;
                    panel.update(cx, |_, cx| cx.emit(PanelAction::History(action)));
                })
                .unwrap();
            cx.run_until_parked();
        };
        history(&mut cx, history::Action::Open { file_only: false });
        window
            .update(&mut cx, |view, _, cx| view.open_file(other.clone(), cx))
            .unwrap();
        cx.run_until_parked();
        history(&mut cx, history::Action::Select(0));
        window
            .update(&mut cx, |view, _, cx| {
                let panel = view.git.panel.as_ref().unwrap().0.read(cx);
                let row = &panel.diff_rows[0];
                assert_eq!(row.after.as_ref().unwrap().text, "other file");
                view.open_file(path.clone(), cx);
            })
            .unwrap();
        cx.run_until_parked();

        // The selected worktree change is reverted while commit history is visible.
        fs::write(&path, "original\nkept\n").unwrap();
        window
            .update(&mut cx, |view, _, cx| view.apply_changes(&[change], cx))
            .unwrap();
        cx.run_until_parked();
        executor.advance_clock(SCAN_DELAY);
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                let panel = view.git.panel.as_ref().unwrap().0.read(cx);
                assert!(panel.history.is_some());
                let row = &panel.diff_rows[0];
                assert_eq!(row.after.as_ref().unwrap().text, "other file");
                assert!(view.git.selected.is_none());
            })
            .unwrap();
        history(&mut cx, history::Action::Close);
        window
            .update(&mut cx, |view, window, cx| {
                assert_eq!(painted_modified_markers(window), 0);
                assert!(view.git.path_style(&path).is_none());
                assert!(view.editor().unwrap().read(cx).changed_line(0).is_none());
                let panel = view.git.panel.as_ref().unwrap().0.read(cx);
                assert!(panel.diff_rows.is_empty());
                assert_eq!(panel.notice, "No changes");
            })
            .unwrap();

        let body = (0..200)
            .map(|number| format!("line {number}\n"))
            .collect::<String>();
        fs::write(&path, &body).unwrap();
        git(&[
            "commit",
            "-am",
            "Add lines",
            "--author",
            "Alice <alice@example.test>",
        ]);
        let revised = body.replace("line 190\n", "line 190 from Bob\n");
        fs::write(&path, &revised).unwrap();
        git(&[
            "commit",
            "-am",
            "Change one line",
            "--author",
            "Bob <bob@example.test>",
        ]);
        window
            .update(&mut cx, |view, _, cx| {
                view.apply_changes(
                    &[FileChange {
                        path: path.clone(),
                        kind: ChangeKind::Modified,
                    }],
                    cx,
                )
            })
            .unwrap();
        cx.run_until_parked();
        executor.advance_clock(SCAN_DELAY);
        cx.run_until_parked();

        history(&mut cx, history::Action::Open { file_only: true });
        window
            .update(&mut cx, |view, _, cx| view.open_file(other.clone(), cx))
            .unwrap();
        cx.run_until_parked();
        history(&mut cx, history::Action::Select(0));
        window
            .update(&mut cx, |view, _, cx| {
                let panel = view.git.panel.as_ref().unwrap().0.read(cx);
                assert!(panel.diff_rows.iter().any(|row| {
                    row.before
                        .as_ref()
                        .is_some_and(|side| side.text == "line 190")
                        && row
                            .after
                            .as_ref()
                            .is_some_and(|side| side.text == "line 190 from Bob")
                }));
                view.open_file(path.clone(), cx);
            })
            .unwrap();
        cx.run_until_parked();
        history(&mut cx, history::Action::Close);
        window
            .update(&mut cx, |view, _, cx| {
                let editor = view.editor().unwrap().clone();
                let offset = revised.find("line 190 from Bob").unwrap();
                editor.update(cx, |editor, cx| {
                    editor.select_to(offset, false, cx);
                    assert!(editor.scroll_top() > 0.);
                });
            })
            .unwrap();
        history(&mut cx, history::Action::Blame);
        let (title, detail) = cx.pending_prompt().unwrap();
        assert_eq!(title, "Git Blame");
        assert!(detail.starts_with("Bob · "), "{detail}");
        assert!(detail.ends_with("Original line 191"), "{detail}");
        cx.simulate_prompt_answer("OK");

        // Reload before the worker can publish. Both buffers have the initial version.
        let replacement = revised.replace("from Bob", "from Eve");
        let reloaded = Buffer::from_bytes(replacement.as_bytes()).unwrap();
        window
            .update(&mut cx, |view, window, cx| {
                view.handle_history(&history::Action::Blame, window, cx);
                assert!(view.git.blame_request.is_some());
                view.editor().unwrap().update(cx, |editor, cx| {
                    let caret = editor.caret();
                    let version = editor.buffer().version();
                    assert!(editor.reload_from_disk(reloaded, cx));
                    assert_eq!(editor.caret(), caret);
                    assert_eq!(editor.buffer().version(), version);
                });
            })
            .unwrap();
        cx.run_until_parked();
        assert!(cx.pending_prompt().is_none());

        let outside = crate::tests::temp_project("git-outside");
        let external = outside.join("external.txt");
        fs::write(&external, "outside the repository").unwrap();
        window
            .update(&mut cx, |view, _, cx| view.open_file(external, cx))
            .unwrap();
        cx.run_until_parked();
        history(&mut cx, history::Action::Blame);
        let (_, detail) = cx.pending_prompt().unwrap();
        assert_eq!(detail, "Open a file in this repository first");
        cx.simulate_prompt_answer("OK");
        fs::remove_dir_all(outside).unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}
