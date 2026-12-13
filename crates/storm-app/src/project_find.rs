//! Find in Files over the watched project index.

use std::path::PathBuf;

use futures::{StreamExt as _, channel::mpsc};
use gpui_kit::{
    AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    KeyBinding, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, Window, actions, div,
};
use storm_buffer::Point;
use storm_search::{Cancel, FindOptions, Snapshot, find_in_files};
use storm_ui::{Picker, PickerEvent, PickerItem, Theme};

use super::MainWindow;

actions!(openstorm, [FindInFiles, ProjectFindNextField]);

pub(super) fn key_bindings() -> [KeyBinding; 2] {
    [
        KeyBinding::new("tab", ProjectFindNextField, Some("ProjectFind")),
        KeyBinding::new("shift-tab", ProjectFindNextField, Some("ProjectFind")),
    ]
}

pub(super) enum FindEvent {
    Open(PathBuf, Point),
    Dismiss,
}

#[derive(Clone, Copy)]
enum OptionField {
    Case,
    Word,
    Regex,
}

impl OptionField {
    fn get(self, options: &mut FindOptions) -> &mut bool {
        match self {
            Self::Case => &mut options.case_sensitive,
            Self::Word => &mut options.whole_word,
            Self::Regex => &mut options.regex,
        }
    }
}

pub(super) struct ProjectFind {
    theme: Theme,
    inputs: Option<(PathBuf, Snapshot)>,
    query: Entity<Picker>,
    mask: Entity<Picker>,
    _events: [Subscription; 2],
    options: FindOptions,
    hits: Vec<(PathBuf, Point)>,
    status: SharedString,
    cancel: Cancel,
    task: Option<Task<()>>,
}

impl EventEmitter<FindEvent> for ProjectFind {}

impl Drop for ProjectFind {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl ProjectFind {
    fn new(theme: Theme, inputs: Option<(PathBuf, Snapshot)>, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| Picker::new(theme, cx).with_placeholder("Find in Files"));
        let mask = cx.new(|cx| {
            Picker::new(theme, cx)
                .with_placeholder("File mask (optional)")
                .input_only()
        });
        let events = [
            cx.subscribe(&query, |find, _, event, cx| match event {
                PickerEvent::QueryChanged(query) => {
                    find.options.query.clone_from(query);
                    find.search(cx);
                }
                PickerEvent::Confirmed(index) => {
                    if let Some((path, point)) = find.hits.get(*index) {
                        cx.emit(FindEvent::Open(path.clone(), *point));
                    }
                }
                PickerEvent::Dismissed => cx.emit(FindEvent::Dismiss),
            }),
            cx.subscribe(&mask, |find, _, event, cx| match event {
                PickerEvent::QueryChanged(mask) => {
                    find.options.file_mask.clone_from(mask);
                    find.search(cx);
                }
                PickerEvent::Dismissed => cx.emit(FindEvent::Dismiss),
                PickerEvent::Confirmed(_) => {}
            }),
        ];
        let mut options = FindOptions::new("");
        options.max_results = 1000;
        let status = if inputs.is_some() {
            "".into()
        } else {
            "Open a project folder to search its files".into()
        };
        Self {
            theme,
            inputs,
            query,
            mask,
            _events: events,
            options,
            hits: Vec::new(),
            status,
            cancel: Cancel::new(),
            task: None,
        }
    }

    pub(super) fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        for input in [&self.query, &self.mask] {
            input.update(cx, |input, cx| input.set_theme(theme, cx));
        }
        cx.notify();
    }

    fn next_field(
        &mut self,
        _: &ProjectFindNextField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let query = self.query.read(cx).focus_handle().clone();
        let mask = self.mask.read(cx).focus_handle().clone();
        window.focus(
            if query.is_focused(window) {
                &mask
            } else {
                &query
            },
            cx,
        );
    }

    fn toggle(&mut self, field: OptionField, cx: &mut Context<Self>) {
        let enabled = field.get(&mut self.options);
        *enabled = !*enabled;
        self.search(cx);
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        self.cancel.cancel();
        self.task = None;
        self.hits.clear();
        self.query
            .update(cx, |picker, cx| picker.set_items(Vec::new(), cx));
        cx.notify();
        let Some((root, files)) = self.inputs.clone() else {
            return;
        };
        if self.options.query.is_empty() {
            self.status = "".into();
            return;
        }
        self.status = "Searching…".into();
        let options = self.options.clone();
        let cancel = Cancel::new();
        self.cancel = cancel.clone();
        let worker_cancel = cancel.clone();
        let (sender, mut receiver) = mpsc::unbounded();
        let work = cx.background_executor().spawn(async move {
            find_in_files(&root, &files, &options, &worker_cancel, |file| {
                let rows = file
                    .hits
                    .into_iter()
                    .map(|hit| {
                        let prefix = format!(
                            "{}:{}:{}  ",
                            file.path
                                .strip_prefix(&root)
                                .unwrap_or(&file.path)
                                .display(),
                            hit.line,
                            hit.column
                        );
                        let start = prefix.len();
                        let item = PickerItem {
                            label: format!("{prefix}{}", hit.preview).into(),
                            matches: std::iter::once(
                                start + hit.highlight.start..start + hit.highlight.end,
                            )
                            .collect(),
                        };
                        let point = Point::new(
                            hit.line.saturating_sub(1) as usize,
                            hit.column.saturating_sub(1),
                        );
                        (item, (file.path.clone(), point))
                    })
                    .collect::<Vec<_>>();
                let _ = sender.unbounded_send(rows);
            })
        });
        self.task = Some(cx.spawn(async move |entity, cx| {
            while let Some(rows) = receiver.next().await {
                if cancel.is_cancelled() {
                    return;
                }
                entity
                    .update(cx, |find, cx| {
                        let (items, hits): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
                        find.hits.extend(hits);
                        find.query
                            .update(cx, |picker, cx| picker.append_items(items, cx));
                    })
                    .ok();
            }
            let result = work.await;
            if !cancel.is_cancelled() {
                entity
                    .update(cx, |find, cx| {
                        find.status = match result {
                            Ok(summary) if summary.truncated => {
                                format!("First {} matches", summary.total_results).into()
                            }
                            Ok(summary) => format!("{} matches", summary.total_results).into(),
                            Err(error) => error.to_string().into(),
                        };
                        cx.notify();
                    })
                    .ok();
            }
        }));
    }
}

impl Render for ProjectFind {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = self.theme.colors();
        let buttons = [
            ("Match case", OptionField::Case),
            ("Whole word", OptionField::Word),
            ("Regex", OptionField::Regex),
        ]
        .map(|(label, field)| {
            let chosen = *field.get(&mut self.options);
            div()
                .id(label)
                .px_2()
                .py_1()
                .rounded_sm()
                .bg(if chosen {
                    colors.selection
                } else {
                    colors.surface
                })
                .on_click(cx.listener(move |find, _, window, cx| {
                    find.toggle(field, cx);
                    let query = find.query.read(cx).focus_handle().clone();
                    window.focus(&query, cx);
                }))
                .child(label)
        });
        div()
            .key_context("ProjectFind")
            .on_action(cx.listener(Self::next_field))
            .flex()
            .flex_col()
            .bg(colors.surface)
            .text_color(colors.foreground)
            .child(div().flex().items_center().p_1().gap_1().children(buttons))
            .child(self.mask.clone())
            .child(self.query.clone())
            .children((!self.status.is_empty()).then(|| {
                div()
                    .px_2()
                    .py_1()
                    .text_color(colors.muted)
                    .child(self.status.clone())
            }))
    }
}

impl MainWindow {
    pub(super) fn open_project_find(
        &mut self,
        _: &FindInFiles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_search(window, cx);
        let theme = Theme::from_appearance(window.appearance());
        let inputs = self.project_find_inputs();
        let find = cx.new(|cx| ProjectFind::new(theme, inputs, cx));
        let events = cx.subscribe_in(&find, window, |view, _, event, window, cx| {
            view.project_find = None;
            view.focus_active(window, cx);
            if let FindEvent::Open(path, point) = event {
                view.open_file_at(path.clone(), Some(*point), cx);
            }
            cx.notify();
        });
        let query = find.read(cx).query.read(cx).focus_handle().clone();
        window.focus(&query, cx);
        self.project_find = Some((find, events));
        cx.notify();
    }

    pub(super) fn refresh_project_find(&mut self, cx: &mut Context<Self>) {
        if let Some((find, _)) = &self.project_find {
            let inputs = self.project_find_inputs();
            find.update(cx, |find, cx| {
                find.inputs = inputs;
                find.search(cx);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use gpui_kit::TestAppContext;

    use super::*;

    #[gpui_kit::test]
    async fn filters_files_and_opens_at_the_matching_char_column(cx: &mut TestAppContext) {
        let root = crate::tests::temp_project("project-find");
        let target = root.join("guide.md");
        let text = "intro\nλ need this\n";
        fs::write(&target, text).unwrap();
        fs::write(root.join("another.txt"), text).unwrap();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();

        cx.simulate_keystrokes(window.into(), "shift-cmd-f n e e d");
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                let find = view.project_find.as_ref().unwrap().0.read(cx);
                assert_eq!(find.hits.len(), 2);
            })
            .unwrap();

        cx.simulate_keystrokes(window.into(), "tab g u i d e . m d tab");
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                let find = view.project_find.as_ref().unwrap().0.read(cx);
                assert_eq!(find.options.file_mask, "guide.md");
                assert_eq!(find.hits, [(target.clone(), Point::new(1, 2))]);
            })
            .unwrap();

        cx.simulate_keystrokes(window.into(), "enter");
        cx.run_until_parked();
        window
            .update(cx, |view, window, cx| {
                assert!(view.project_find.is_none());
                assert_eq!(view.tabs().active_path(), Some(target.as_path()));
                let editor = view.editor().unwrap().read(cx);
                assert_eq!(editor.caret(), 8);
                assert!(editor.focus_handle().is_focused(window));
            })
            .unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}
