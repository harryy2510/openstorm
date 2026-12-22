use gpui_kit::{PromptLevel, SharedString};
use storm_git::{CommitSummary, HistoryCursor, LineBlame, MAX_COMPARISON_BYTES};

use super::*;

#[cfg(test)]
mod tests;

#[derive(Clone)]
pub(super) enum Action {
    Open { file_only: bool },
    Close,
    More,
    Select(usize),
    NextParent,
    Blame,
}

pub(super) struct View {
    root: PathBuf,
    path: Option<PathBuf>,
    file_only: bool,
    commits: Vec<CommitSummary>,
    cursor: Option<HistoryCursor>,
    selected: Option<usize>,
    parent: usize,
    busy: bool,
    truncated: bool,
}

impl View {
    fn title(&self) -> String {
        match (&self.path, self.file_only) {
            (Some(path), true) => format!("File History · {}", path.display()),
            (None, true) => "File History".into(),
            (_, false) => "Repository History".into(),
        }
    }

    pub(super) fn render(&self, cx: &Context<GitPanel>) -> impl IntoElement {
        uniform_list(
            "git-commit-history",
            self.commits.len(),
            cx.processor(|panel, range: Range<usize>, _, cx| {
                let Some(view) = &panel.history else {
                    return Vec::new();
                };
                range
                    .filter_map(|index| {
                        let commit = view.commits.get(index)?;
                        Some(
                            div()
                                .h(px(24.))
                                .px_2()
                                .flex()
                                .gap_2()
                                .items_center()
                                .cursor_pointer()
                                .overflow_hidden()
                                .when(view.selected == Some(index), |div| {
                                    div.bg(rgb(0x6496e5).opacity(0.23))
                                })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |_, _, _, cx| {
                                        cx.emit(PanelAction::History(Action::Select(index)));
                                    }),
                                )
                                .child(div().text_xs().flex_none().child(short(commit)))
                                .child(SharedString::from(format!(
                                    "{} · {}",
                                    commit.subject, commit.author
                                ))),
                        )
                    })
                    .collect()
            }),
        )
        .size_full()
    }
}

impl GitPanel {
    pub(super) fn history_toolbar(&self, cx: &Context<Self>) -> Div {
        let row = div()
            .h(px(24.))
            .px_2()
            .flex()
            .flex_none()
            .items_center()
            .gap_3();
        let button =
            |label, action, enabled| Self::button(label, PanelAction::History(action), enabled, cx);
        match &self.history {
            None => row
                .child(button(
                    "Repository History",
                    Action::Open { file_only: false },
                    self.repo_loaded,
                ))
                .child(button(
                    "File History",
                    Action::Open { file_only: true },
                    self.repo_loaded,
                ))
                .child(button(
                    "Blame Current Line",
                    Action::Blame,
                    self.repo_loaded,
                )),
            Some(view) => row
                .child(button("Working Tree", Action::Close, true))
                .child(view.title())
                .when(view.cursor.is_some(), |row| {
                    row.child(button("Load More", Action::More, !view.busy))
                })
                .when(view.busy, |row| row.child("Loading commits…"))
                .when(view.truncated, |row| row.child("History limit reached"))
                .when(
                    view.selected
                        .is_some_and(|index| view.commits[index].parents.len() > 1),
                    |row| row.child(button("Next Merge Parent", Action::NextParent, true)),
                ),
        }
    }

    pub(super) fn column_labels(&self) -> Option<(String, String)> {
        if self.history.is_some() {
            return self.history_columns.clone();
        }
        let (before, after) = self.selected.as_ref()?.columns();
        Some((before.into(), after.into()))
    }
}

fn short(commit: &CommitSummary) -> String {
    commit.id.to_string()[..8].to_owned()
}

impl MainWindow {
    fn active_git_file(&self, root: &Path) -> Option<PathBuf> {
        self.tabs()
            .active_path()?
            .strip_prefix(root)
            .ok()
            .map(Path::to_path_buf)
    }

    pub(super) fn handle_history(
        &mut self,
        action: &Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = self.git.panel.as_ref().map(|(panel, _)| panel.clone()) else {
            return;
        };
        match action {
            Action::Open { file_only } => {
                let Some(root) = self.git.status.as_ref().map(|status| status.root.clone()) else {
                    return;
                };
                let path = self.active_git_file(&root);
                if *file_only && path.is_none() {
                    Self::prompt_for_git_file(window, cx);
                    return;
                }
                self.git.diff_request = None;
                panel.update(cx, |panel, cx| {
                    panel.select(None);
                    panel.history_columns = None;
                    panel.history = Some(View {
                        root,
                        path,
                        file_only: *file_only,
                        commits: Vec::new(),
                        cursor: None,
                        selected: None,
                        parent: 0,
                        busy: false,
                        truncated: false,
                    });
                    panel.notice = "Select a commit to compare the active file".into();
                    cx.notify();
                });
                self.load_history(panel, cx);
            }
            Action::Close => {
                self.git.history_request = None;
                self.git.diff_request = None;
                panel.update(cx, |panel, cx| {
                    panel.history = None;
                    panel.history_columns = None;
                    panel.select(None);
                    cx.notify();
                });
                self.select_git_diff(self.git.selected.clone(), cx);
            }
            Action::More => self.load_history(panel, cx),
            Action::Select(index) => self.compare_history_commit(panel, *index, 0, cx),
            Action::NextParent => {
                let Some(history) = panel.read(cx).history.as_ref() else {
                    return;
                };
                let Some(index) = history.selected else {
                    return;
                };
                let count = history.commits[index].parents.len();
                if count > 1 {
                    self.compare_history_commit(panel, index, (history.parent + 1) % count, cx);
                }
            }
            Action::Blame => self.blame_current_line(window, cx),
        }
    }

    fn load_history(&mut self, panel: Entity<GitPanel>, cx: &mut Context<Self>) {
        let Some(history) = panel.read(cx).history.as_ref() else {
            return;
        };
        if history.busy {
            return;
        }
        let root = history.root.clone();
        let path = history.file_only.then(|| history.path.clone()).flatten();
        let cursor = history.cursor;
        panel.update(cx, |panel, cx| {
            panel.history.as_mut().unwrap().busy = true;
            cx.notify();
        });
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let worker = cx.background_executor().spawn(async move {
            storm_git::history_page(&root, path.as_deref(), cursor, &worker_cancel)
        });
        let retired = Arc::clone(&cancel);
        #[cfg(test)]
        let hold = cx.default_global::<tests::Delivery>().0.take();
        let task = cx.spawn(async move |this, cx| {
            let result = worker.await;
            #[cfg(test)]
            if let Some(hold) = hold {
                hold.pause(result.is_ok()).await;
            }
            this.update(cx, |this, cx| {
                if retired.load(Ordering::Acquire) {
                    return;
                }
                this.git.history_request = None;
                panel.update(cx, |panel, cx| {
                    let Some(history) = &mut panel.history else {
                        return;
                    };
                    history.busy = false;
                    match result {
                        Ok(page) => {
                            history.commits.extend(page.commits);
                            history.cursor = page.next;
                            history.truncated = page.truncated;
                            if history.commits.is_empty() {
                                panel.notice = "No matching commits".into();
                            }
                        }
                        Err(error) => panel.notice = error.to_string(),
                    }
                    cx.notify();
                });
            })
            .ok();
        });
        self.git.history_request = Some(PendingGit {
            cancel,
            _task: task,
        });
    }

    fn compare_history_commit(
        &mut self,
        panel: Entity<GitPanel>,
        index: usize,
        parent_index: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = &panel.read(cx).history else {
            return;
        };
        let Some(commit) = view.commits.get(index) else {
            return;
        };
        let (id, parent) = (commit.id, commit.parents.get(parent_index).copied());
        let columns = (
            parent.map_or_else(|| "Initial commit".into(), |id| id.to_string()[..8].into()),
            short(commit),
        );
        let root = view.root.clone();
        let path = if view.file_only {
            view.path.clone()
        } else {
            self.active_git_file(&root)
        };
        self.git.diff_request = None;
        panel.update(cx, |panel, cx| {
            let view = panel.history.as_mut().unwrap();
            view.selected = Some(index);
            view.parent = parent_index;
            panel.history_columns = Some(columns);
            panel.diff_rows.clear();
            panel.notice = if path.is_some() {
                "Loading diff…"
            } else {
                "Open a file to compare its history"
            }
            .into();
            cx.notify();
        });
        let Some(path) = path else { return };
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let worker = cx.background_executor().spawn(async move {
            match storm_git::diff_commit_file(&root, id, parent, &path, &worker_cancel) {
                Ok(ContentDiff::Text(diff)) => Ok(diff_rows::align(diff)),
                Ok(ContentDiff::Binary) => Err("Binary file".into()),
                Ok(ContentDiff::TooLarge) => Err("File is too large to compare".into()),
                Ok(_) => Err("This file type cannot be compared".into()),
                Err(error) => Err(error.to_string()),
            }
        });
        let retired = Arc::clone(&cancel);
        #[cfg(test)]
        let hold = cx.default_global::<tests::Delivery>().0.take();
        let task = cx.spawn(async move |this, cx| {
            let result = worker.await;
            #[cfg(test)]
            if let Some(hold) = hold {
                hold.pause(result.is_ok()).await;
            }
            this.update(cx, |this, cx| {
                if retired.load(Ordering::Acquire) {
                    return;
                }
                this.git.diff_request = None;
                panel.update(cx, |panel, cx| {
                    match result {
                        Ok((rows, first_change)) => {
                            panel.diff_rows = rows;
                            panel.notice = first_change.map_or_else(
                                || "No line changes".into(),
                                |row| {
                                    panel.diff_scroll.scroll_to_item(row, ScrollStrategy::Top);
                                    String::new()
                                },
                            );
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

    fn prompt_for_git_file(window: &mut Window, cx: &mut Context<Self>) {
        drop(window.prompt(
            PromptLevel::Info,
            "Git",
            Some("Open a file in this repository first"),
            &["OK"],
            cx,
        ));
    }

    fn blame_current_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.git.status.as_ref().map(|status| status.root.clone()) else {
            return;
        };
        let target = self.active_git_file(&root).zip(self.editor().cloned());
        let Some((path, editor)) = target else {
            Self::prompt_for_git_file(window, cx);
            return;
        };
        let absolute = root.join(&path);
        let current = editor.read(cx);
        let caret = current.caret();
        let snapshot = current.buffer().text_snapshot();
        self.git.blame_request = None;
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        // Reload can replace the buffer without changing its version or caret.
        let source = current.buffer().rope().clone();
        let worker = cx.background_executor().spawn(async move {
            if snapshot.len_bytes() > MAX_COMPARISON_BYTES {
                return Ok(LineBlame::Unsupported);
            }
            let mut saved_text = Vec::with_capacity(snapshot.len_bytes());
            snapshot.write_to(&mut saved_text)?;
            let saved_text = String::from_utf8(saved_text).map_err(std::io::Error::other)?;
            let editor_text = saved_text.strip_prefix('\u{feff}').unwrap_or(&saved_text);
            let line = editor_text
                .chars()
                .take(caret)
                .filter(|ch| *ch == '\n')
                .count();
            storm_git::blame_line(&root, &path, &saved_text, line, &worker_cancel)
        });
        let retired = Arc::clone(&cancel);
        #[cfg(test)]
        let hold = cx.default_global::<tests::Delivery>().0.take();
        self.git.blame_request = Some(PendingGit {
            cancel,
            _task: cx.spawn_in(window, async move |this, cx| {
                let result = worker.await;
                #[cfg(test)]
                if let Some(hold) = hold {
                    hold.pause(result.is_ok()).await;
                }
                this.update_in(cx, |this, window, cx| {
                    if retired.load(Ordering::Acquire) {
                        return;
                    }
                    this.git.blame_request = None;
                    if this.editor() != Some(&editor)
                        || this.tabs().active_path() != Some(absolute.as_path())
                        || !editor.read(cx).buffer().rope().is_instance(&source)
                        || editor.read(cx).caret() != caret
                    {
                        return;
                    }
                    let detail = match result {
                        Ok(LineBlame::Committed {
                            commit,
                            source_line,
                        }) => {
                            format!(
                                "{} · {}\n{}\nOriginal line {}",
                                commit.author,
                                short(&commit),
                                commit.subject,
                                source_line + 1
                            )
                        }
                        Ok(LineBlame::Uncommitted) => "This line has no committed version".into(),
                        Ok(LineBlame::Unsupported) => {
                            "This file is too large or is not supported".into()
                        }
                        Err(error) => error.to_string(),
                    };
                    drop(window.prompt(PromptLevel::Info, "Git Blame", Some(&detail), &["OK"], cx));
                })
                .ok();
            }),
        });
    }
}
