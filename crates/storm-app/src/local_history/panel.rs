use std::{
    ops::Range,
    sync::atomic::{AtomicBool, Ordering},
};

use futures::StreamExt as _;
use gpui_kit::{
    Div, EventEmitter, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    Render, ScrollStrategy, Styled as _, Subscription, Task, UniformListScrollHandle, Window,
    actions, div, px, uniform_list,
};
use storm_buffer::{Buffer, Rope};
use storm_git::ContentDiff;
use storm_history::Version;
use storm_ui::Slot;

use super::*;
use crate::git_panel::diff_rows;

const PANEL: &str = "local-history";

actions!(openstorm, [ShowLocalHistory]);

pub(crate) struct Session {
    view: Entity<HistoryPanel>,
    editor: Entity<Editor>,
    path: PathBuf,
    relative: PathBuf,
    _list: Task<()>,
    _request: Task<()>,
    source: Option<(Rope, u64)>,
    _observer: Subscription,
    #[cfg(test)]
    hold: Option<freshness::Hold>,
    cancel: Arc<AtomicBool>,
    _events: Subscription,
}

impl Session {
    fn publish_versions(
        &mut self,
        result: storm_history::Result<Vec<Version>>,
        cx: &mut Context<MainWindow>,
    ) {
        self.view.update(cx, |panel, cx| {
            let versions = match result {
                Ok(versions) => versions,
                Err(error) => {
                    if panel.selected.is_none() {
                        panel.status = error.to_string();
                        cx.notify();
                    }
                    return;
                }
            };
            panel.versions = versions;
            if let Some(id) = panel.selected {
                if panel.versions.iter().any(|version| version.id == id) {
                    cx.notify();
                    return;
                }
                self.cancel.store(true, Ordering::Release);
                self.source = None;
                panel.clear_comparison(cx);
            }
            panel.status = if panel.versions.is_empty() {
                "No saved versions for this file".into()
            } else {
                "Select a saved version".into()
            };
            cx.notify();
        });
    }

    fn comparison_current(&mut self, cx: &mut Context<MainWindow>) -> bool {
        let Some((original, version)) = &self.source else {
            return false;
        };
        let editor = self.editor.read(cx);
        let buffer = editor.buffer();
        if buffer.version() == *version && buffer.rope().is_instance(original) {
            return true;
        }
        drop(buffer);
        self.cancel.store(true, Ordering::Release);
        self.source = None;
        self.view.update(cx, |panel, cx| {
            panel.clear_comparison(cx);
            panel.status = "Editor changed. Select a saved version to compare again.".into();
            cx.notify();
        });
        false
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

struct Restore {
    original: Rope,
    version: u64,
    text: String,
}

struct HistoryPanel {
    filename: String,
    versions: Vec<Version>,
    selected: Option<u64>,
    rows: Vec<diff_rows::Row>,
    scroll: UniformListScrollHandle,
    status: String,
    restore: Option<Restore>,
}

impl HistoryPanel {
    fn clear_comparison(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        self.restore = None;
        // Releasing every aligned row can cost as much as walking the file.
        if !self.rows.is_empty() {
            let rows = std::mem::take(&mut self.rows);
            cx.background_executor()
                .spawn(async move { drop(rows) })
                .detach();
        }
    }
}

#[derive(Clone, Copy)]
enum HistoryAction {
    Compare(u64),
    Restore,
    Close,
}

impl EventEmitter<HistoryAction> for HistoryPanel {}

fn button(
    label: impl Into<gpui_kit::SharedString>,
    action: HistoryAction,
    cx: &Context<HistoryPanel>,
) -> Div {
    div()
        .px_2()
        .cursor_pointer()
        .child(label.into())
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |_, _, _, cx| cx.emit(action)),
        )
}

impl Render for HistoryPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let versions = uniform_list(
            "local-history-versions",
            self.versions.len(),
            cx.processor(|view, range: Range<usize>, _, cx| {
                range
                    .filter_map(|index| {
                        let version = view.versions.get(index)?;
                        let label = if version.deleted { "Deleted" } else { "Saved" };
                        let age = std::time::SystemTime::UNIX_EPOCH
                            .elapsed()
                            .unwrap_or_default()
                            .as_secs()
                            .saturating_sub(version.timestamp);
                        let age = match age {
                            0..=59 => "just now".into(),
                            60..=3_599 => format!("{} min ago", age / 60),
                            3_600..=86_399 => format!("{} h ago", age / 3_600),
                            _ => format!("{} d ago", age / 86_400),
                        };
                        let text = format!("{label} #{} · {age}", version.id);
                        let row = if version.deleted {
                            div().px_2().opacity(0.65).child(text)
                        } else {
                            button(text, HistoryAction::Compare(version.id), cx)
                        };
                        Some(row.h(px(24.)).overflow_hidden().opacity(
                            if view.selected == Some(version.id) {
                                1.
                            } else {
                                0.8
                            },
                        ))
                    })
                    .collect()
            }),
        )
        .size_full();
        let rows = uniform_list(
            "local-history-diff",
            self.rows.len(),
            cx.processor(|view, range: Range<usize>, _, _| {
                range
                    .filter_map(|index| view.rows.get(index))
                    .map(|row| diff_rows::render(row).w_full().min_w_0())
                    .collect()
            }),
        )
        .track_scroll(&self.scroll)
        .w_full()
        .min_w_0()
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
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(button("Close", HistoryAction::Close, cx))
                    .child(format!("Local History · {}", self.filename))
                    .children(
                        self.restore
                            .as_ref()
                            .map(|_| button("Restore Version", HistoryAction::Restore, cx)),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(div().w_1_3().min_w_0().h_full().child(versions))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .h(px(24.))
                                    .flex_none()
                                    .flex()
                                    .child(div().w_1_2().pl_2().child("Current editor"))
                                    .child(div().w_1_2().pl_2().child("Saved version")),
                            )
                            .child(div().px_2().child(self.status.clone()))
                            .child(rows),
                    ),
            )
    }
}

impl MainWindow {
    pub(crate) fn close_history_for_tab(
        &mut self,
        pane: storm_workspace::PaneId,
        path: &Path,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = &self.local_history_panel else {
            return;
        };
        // Split views share a document but own different editor entities.
        let editor = self.pane_editors.get(&pane).and_then(|tabs| tabs.get(path));
        if editor == Some(&session.editor) {
            self.close_local_history(cx);
        }
    }

    pub(crate) fn close_history_for_move(&mut self, from: &Path, cx: &mut Context<Self>) {
        if let Some(session) = &self.local_history_panel
            && session.path == from
        {
            self.close_local_history(cx);
        }
    }

    fn close_local_history(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.local_history_panel.take() else {
            return;
        };
        let view = session.view.clone();
        drop(session);
        // The dock retains even its hidden views. Release the snapshot and diff too.
        view.update(cx, |panel, cx| {
            panel.clear_comparison(cx);
            panel.versions = Vec::new();
        });
        if let Some(dock) = &self.dock
            && dock.read(cx).state().panel(Slot::Bottom) == Some(PANEL)
        {
            dock.update(cx, |dock, cx| dock.close(Slot::Bottom, cx));
        }
    }

    pub(crate) fn show_local_history(
        &mut self,
        _: &ShowLocalHistory,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(history) = self.local_history.clone() else {
            return;
        };
        let Some(path) = self.tabs().active_path().map(Path::to_path_buf) else {
            return;
        };
        let Some(relative) = history.relative(&path).map(Path::to_path_buf) else {
            return;
        };
        let Some(editor) = self.editor().cloned() else {
            return;
        };
        let filename = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned();
        let panel = cx.new(|_| HistoryPanel {
            filename,
            versions: Vec::new(),
            selected: None,
            rows: Vec::new(),
            scroll: UniformListScrollHandle::new(),
            status: "Loading versions…".into(),
            restore: None,
        });
        let events = cx.subscribe_in(&panel, window, |this, _, event, win, cx| match event {
            HistoryAction::Compare(id) => this.compare_local_history(*id, cx),
            HistoryAction::Restore => this.restore_local_history(win, cx),
            HistoryAction::Close => {
                this.close_local_history(cx);
                this.focus_active(win, cx);
            }
        });
        let list = Self::watch_history_list(history, relative.clone(), panel.clone(), cx);
        // Plain text editors and their splits notify even without language services.
        let observer = cx.observe(&editor, |this, editor, cx| {
            if let Some(session) = &mut this.local_history_panel
                && session.editor == editor
            {
                session.comparison_current(cx);
            }
        });
        self.local_history_panel = Some(Session {
            view: panel.clone(),
            editor,
            path,
            relative,
            _list: list,
            _request: Task::ready(()),
            source: None,
            _observer: observer,
            #[cfg(test)]
            hold: None,
            cancel: Arc::default(),
            _events: events,
        });
        let dock = self.dock(window, cx);
        dock.update(cx, |dock, cx| {
            dock.add_panel(PANEL, panel);
            dock.open(Slot::Bottom, PANEL, cx);
        });
        cx.notify();
    }

    fn watch_history_list(
        history: Arc<LocalHistory>,
        relative: PathBuf,
        view: Entity<HistoryPanel>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let mut updates = history.watch_versions(relative.clone());
        cx.spawn(async move |this, cx| {
            loop {
                #[cfg(test)]
                let list_hold = live_saves::start_read();
                let store = history.clone();
                let path = relative.clone();
                let result = cx
                    .background_spawn(async move {
                        let limit = Limits::default().entries as usize;
                        store.with_history(|stored| stored.versions(&path, limit))
                    })
                    .await;
                #[cfg(test)]
                if let Some(hold) = list_hold {
                    hold.ready.send(result.is_ok()).unwrap();
                    hold.release.await.unwrap();
                }
                // A commit during the read supersedes even a successful result.
                if updates.try_recv().is_ok() {
                    continue;
                }
                let _ = this.update(cx, |this, cx| {
                    let Some(session) = &mut this.local_history_panel else {
                        return;
                    };
                    if session.view == view {
                        session.publish_versions(result, cx);
                    }
                });
                if updates.next().await.is_none() {
                    break;
                }
            }
        })
    }

    fn compare_local_history(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(history) = self.local_history.clone() else {
            return;
        };
        let Some(session) = self.local_history_panel.as_mut() else {
            return;
        };
        let original = session.editor.read(cx).buffer().rope().clone();
        let version = session.editor.read(cx).buffer().version();
        let had_bom = session.editor.read(cx).buffer().has_bom();
        session.cancel.store(true, Ordering::Release);
        session.cancel = Arc::default();
        session.source = Some((original.clone(), version));
        let cancel = Arc::clone(&session.cancel);
        let ticket = cancel.clone();
        let relative = session.relative.clone();
        let view = session.view.clone();
        view.update(cx, |view, cx| {
            view.clear_comparison(cx);
            view.selected = Some(id);
            view.status = "Loading comparison…".into();
            cx.notify();
        });
        let read = cx.background_executor().spawn(async move {
            if cancel.load(Ordering::Acquire) {
                return Err("Comparison cancelled".into());
            }
            let bytes = history
                .with_history(|stored| stored.content(&relative, id))
                .map_err(|error| error.to_string())?
                .ok_or("This version is no longer available")?;
            if original.len_bytes() > storm_git::MAX_COMPARISON_BYTES
                || bytes.len() > storm_git::MAX_COMPARISON_BYTES
            {
                return Err("File is too large to compare".into());
            }
            if cancel.load(Ordering::Acquire) {
                return Err("Comparison cancelled".into());
            }
            let stored = Buffer::from_bytes(&bytes).map_err(|error| error.to_string())?;
            let bom_unchanged = stored.has_bom() == had_bom;
            let text = stored.rope().to_string();
            let current = original.to_string();
            let diff = storm_git::compare_text_versions(current, text.clone(), &cancel)
                .map_err(|error| error.to_string())?;
            let ContentDiff::Text(diff) = diff else {
                return Err("The selected versions cannot be compared".into());
            };
            let (rows, first_change) = diff_rows::align_history(diff);
            let restore = (bom_unchanged && first_change.is_some()).then_some(Restore {
                original,
                version,
                text,
            });
            let status = if !bom_unchanged {
                "Restore is unavailable because the byte-order mark differs"
            } else if first_change.is_none() {
                "No changes"
            } else {
                ""
            };
            Ok((rows, first_change, restore, status))
        });
        #[cfg(test)]
        let hold = session.hold.take();
        session._request = cx.spawn(async move |this, cx| {
            let result = read.await;
            #[cfg(test)]
            if let Some(hold) = hold {
                hold.ready.send(result.is_ok()).unwrap();
                hold.release.await.unwrap();
            }
            let _ = this.update(cx, |this, cx| {
                let current = this.local_history_panel.as_mut().is_some_and(|session| {
                    Arc::ptr_eq(&session.cancel, &ticket) && session.comparison_current(cx)
                });
                if !current {
                    cx.background_executor()
                        .spawn(async move { drop(result) })
                        .detach();
                    return;
                }
                view.update(cx, |view, cx| {
                    match result {
                        Ok((rows, first_change, restore, status)) => {
                            view.rows = rows;
                            view.restore = restore;
                            view.status = status.into();
                            if let Some(row) = first_change {
                                view.scroll.scroll_to_item(row, ScrollStrategy::Top);
                            }
                        }
                        Err(error) => view.status = error,
                    }
                    cx.notify();
                });
            });
        });
    }

    fn restore_local_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = &mut self.local_history_panel else {
            return;
        };
        if !session.comparison_current(cx) {
            return;
        }
        let Some(restore) = session.view.update(cx, |view, _| view.restore.take()) else {
            return;
        };
        session.source = None;
        let editor = session.editor.clone();
        let edits = vec![(0..restore.original.len_chars(), restore.text)];
        let view = session.view.clone();
        let active = self.panes.active_tabs().active_path() == Some(session.path.as_path());
        let restored = active
            && self.editor() == Some(&editor)
            && editor.update(cx, |editor, cx| {
                let buffer = editor.buffer();
                if buffer.version() != restore.version || !buffer.replacements_fit_history(&edits) {
                    return false;
                }
                drop(buffer);
                editor.apply_replacements(&restore.original, edits, cx)
            });
        view.update(cx, |view, cx| {
            view.clear_comparison(cx);
            view.status = if restored {
                "Restored in editor. Undo to bring back your previous text.".into()
            } else {
                "Could not apply this preview. Select the version again to compare with the current editor.".into()
            };
            cx.notify();
        });
        if restored {
            self.focus_active(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{TestAppContext, VisualTestContext};

    #[gpui_kit::test]
    async fn preview_keeps_dirty_text_rejects_stale_restore_and_undoes_a_fresh_restore(
        cx: &mut TestAppContext,
    ) {
        let fixture = crate::tests::temp_project("local-history-preview");
        let root = fixture.join("project");
        fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let path = root.join("notes.txt");
        fs::write(&path, "disk content\n").unwrap();
        let history = Arc::new(LocalHistory::new(&root, &fixture.join("history")));
        let (version, bom) = history
            .with_history(|stored| {
                let file = Path::new("notes.txt");
                let version = stored.saved(file, b"older content\n")?.unwrap();
                let bom = stored.saved(file, b"\xef\xbb\xbfwith BOM\n")?.unwrap();
                Ok((version, bom))
            })
            .unwrap();

        cx.update(crate::init);
        let task = cx.update(|cx| crate::open(Some(root), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        window
            .update(&mut cx, |view, _, cx| {
                view.local_history = Some(history);
                view.open_file(path.clone(), cx);
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes("x");
        cx.dispatch_action(ShowLocalHistory);
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                let panel = view.local_history_panel.as_ref().unwrap().view.read(cx);
                assert_eq!(panel.versions, [bom, version]);
            })
            .unwrap();
        let act = |action: HistoryAction, cx: &mut VisualTestContext| {
            window
                .update(cx, |view, _, cx| {
                    view.local_history_panel
                        .as_ref()
                        .unwrap()
                        .view
                        .update(cx, |_, cx| cx.emit(action));
                })
                .unwrap();
            cx.run_until_parked();
        };
        let text = |cx: &mut VisualTestContext| {
            window
                .update(cx, |view, _, cx| {
                    view.editor().unwrap().read(cx).buffer().rope().to_string()
                })
                .unwrap()
        };

        act(HistoryAction::Compare(bom.id), &mut cx);
        window
            .update(&mut cx, |view, _, cx| {
                let panel = view.local_history_panel.as_ref().unwrap().view.read(cx);
                assert!(panel.restore.is_none());
                assert!(panel.status.contains("byte-order mark"));
            })
            .unwrap();
        act(HistoryAction::Compare(version.id), &mut cx);
        assert_eq!(text(&mut cx), "xdisk content\n");
        window
            .update(&mut cx, |view, _, cx| {
                let panel = view.local_history_panel.as_ref().unwrap().view.read(cx);
                assert_eq!(panel.rows[0].before.as_ref().unwrap().text, "xdisk content");
                assert_eq!(panel.rows[0].after.as_ref().unwrap().text, "older content");
            })
            .unwrap();
        cx.simulate_keystrokes("y");
        act(HistoryAction::Restore, &mut cx);
        assert_eq!(text(&mut cx), "xydisk content\n");

        act(HistoryAction::Compare(version.id), &mut cx);
        act(HistoryAction::Restore, &mut cx);
        assert_eq!(text(&mut cx), "older content\n");
        assert_eq!(fs::read_to_string(path).unwrap(), "disk content\n");
        cx.simulate_keystrokes("cmd-z");
        assert_eq!(text(&mut cx), "xydisk content\n");
        act(HistoryAction::Close, &mut cx);
        window
            .update(&mut cx, |view, _, _| {
                assert!(view.local_history_panel.is_none());
            })
            .unwrap();
        fs::remove_dir_all(fixture).unwrap();
    }

    #[gpui_kit::test]
    async fn closing_the_source_discards_hidden_history_and_reopens_fresh(cx: &mut TestAppContext) {
        let fixture = crate::tests::temp_project("local-history-reopen");
        let root = fixture.join("project");
        fs::create_dir(&root).unwrap();
        let path = root.join("a.txt");
        let other = root.join("b.txt");
        fs::write(&path, "original\n").unwrap();
        fs::write(&other, "other\n").unwrap();
        let history = Arc::new(LocalHistory::new(&root, &fixture.join("history")));
        let version = history
            .with_history(|stored| stored.saved(Path::new("a.txt"), b"saved\n"))
            .unwrap()
            .unwrap();
        cx.update(crate::init);
        let task = cx.update(|cx| crate::open(Some(root), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        window
            .update(&mut cx, |view, _, cx| {
                view.local_history = Some(history);
                view.open_file(other.clone(), cx);
            })
            .unwrap();
        cx.run_until_parked();
        let preview = |cx: &mut VisualTestContext| {
            window
                .update(cx, |view, _, cx| view.open_file(path.clone(), cx))
                .unwrap();
            cx.run_until_parked();
            cx.dispatch_action(ShowLocalHistory);
            cx.run_until_parked();
            window
                .update(cx, |view, _, cx| view.compare_local_history(version.id, cx))
                .unwrap();
            cx.run_until_parked();
        };
        preview(&mut cx);
        let (old, cancel, editor) = window
            .update(&mut cx, |view, _, cx| {
                let session = view.local_history_panel.as_ref().unwrap();
                assert!(session.view.read(cx).restore.is_some());
                (
                    session.view.clone(),
                    Arc::clone(&session.cancel),
                    session.editor.downgrade(),
                )
            })
            .unwrap();
        cx.dispatch_action(crate::git_panel::ToggleGit);
        cx.run_until_parked();
        cx.dispatch_action(crate::CloseTab);
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                assert_eq!(view.tabs().active_path(), Some(other.as_path()));
                assert!(view.local_history_panel.is_none());
                assert!(cancel.load(Ordering::Acquire));
                assert!(old.read(cx).restore.is_none());
                assert!(old.read(cx).rows.is_empty());
                let dock = view.dock.as_ref().unwrap().read(cx);
                assert_eq!(dock.state().panel(Slot::Bottom), Some("git"));
            })
            .unwrap();

        fs::write(&path, "reopened\n").unwrap();
        preview(&mut cx);
        assert!(editor.upgrade().is_none());
        window
            .update(&mut cx, |_, _, cx| {
                old.update(cx, |_, cx| cx.emit(HistoryAction::Restore));
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                let session = view.local_history_panel.as_ref().unwrap();
                let panel = session.view.read(cx);
                assert!(panel.restore.is_some());
                assert_eq!(panel.rows[0].before.as_ref().unwrap().text, "reopened");
                assert_eq!(panel.rows[0].after.as_ref().unwrap().text, "saved");
                let buffer = session.editor.read(cx).buffer();
                assert_eq!(buffer.rope().to_string(), "reopened\n");
            })
            .unwrap();
        cx.dispatch_action(crate::CloseTab);
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                assert!(view.local_history_panel.is_none());
                let dock = view.dock.as_ref().unwrap().read(cx);
                assert!(!dock.state().is_open(Slot::Bottom));
            })
            .unwrap();
        fs::remove_dir_all(fixture).unwrap();
    }
}

#[cfg(test)]
mod freshness;
#[cfg(test)]
mod live_saves;
#[cfg(test)]
mod moves;
