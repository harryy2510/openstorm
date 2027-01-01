//! Find in Files over the watched project index.

use std::path::PathBuf;

use futures::{StreamExt as _, channel::mpsc};
use gpui_kit::{
    AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    KeyBinding, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, Window, actions, div,
};
use storm_buffer::Point;
use storm_search::{Cancel, FileEdits, FindOptions, Snapshot, find_in_files, replace_in_files};
use storm_ui::{Picker, PickerEvent, PickerItem, Theme};
use storm_workspace::FileChange;

use super::MainWindow;

#[cfg(test)]
mod focus;

actions!(
    openstorm,
    [
        FindInFiles,
        ReplaceInFiles,
        ProjectFindNextField,
        ProjectFindPreviousField,
        ProjectReplacePreview,
        ProjectReplaceApply
    ]
);

pub(super) fn key_bindings() -> [KeyBinding; 4] {
    [
        KeyBinding::new("tab", ProjectFindNextField, Some("ProjectFind")),
        KeyBinding::new("shift-tab", ProjectFindPreviousField, Some("ProjectFind")),
        KeyBinding::new("cmd-enter", ProjectReplacePreview, Some("ProjectReplace")),
        KeyBinding::new(
            "shift-cmd-enter",
            ProjectReplaceApply,
            Some("ProjectReplace"),
        ),
    ]
}

pub(super) enum FindEvent {
    Open(PathBuf, Point),
    Replace {
        generation: u64,
        plans: Vec<FileEdits>,
        cancel: Cancel,
    },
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

struct ReplaceControls {
    input: Entity<Picker>,
    _events: Subscription,
    text: String,
    plans: Option<Vec<FileEdits>>,
    status: SharedString,
    generation: u64,
    cancel: Cancel,
    task: Option<Task<()>>,
    applying: bool,
}

impl ReplaceControls {
    fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.cancel.cancel();
        self.task = None;
        self.plans = None;
        self.applying = false;
        self.status = "".into();
    }
}

impl Drop for ReplaceControls {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

pub(super) struct ProjectFind {
    theme: Theme,
    inputs: Option<(PathBuf, Snapshot)>,
    query: Entity<Picker>,
    mask: Entity<Picker>,
    _events: [Subscription; 2],
    replace: Option<ReplaceControls>,
    options: FindOptions,
    hits: Vec<(PathBuf, Point)>,
    #[cfg(test)]
    first_row: Option<PickerItem>,
    #[cfg(test)]
    hold_preview: Option<futures::channel::oneshot::Receiver<()>>,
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
    fn new(
        theme: Theme,
        inputs: Option<(PathBuf, Snapshot)>,
        replacing: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| Picker::new(theme, cx).with_placeholder("Find in Files"));
        let replace = replacing.then(|| {
            let input = cx.new(|cx| {
                Picker::new(theme, cx)
                    .with_placeholder("Replace with")
                    .input_only()
            });
            let events = cx.subscribe(&input, |find: &mut Self, _, event, cx| match event {
                PickerEvent::QueryChanged(text) => {
                    if let Some(replace) = &mut find.replace {
                        replace.text.clone_from(text);
                        replace.invalidate();
                        cx.notify();
                    }
                }
                PickerEvent::Confirmed(_) => {}
                PickerEvent::Dismissed => cx.emit(FindEvent::Dismiss),
            });
            ReplaceControls {
                input,
                _events: events,
                text: String::new(),
                plans: None,
                status: "".into(),
                generation: 0,
                cancel: Cancel::new(),
                task: None,
                applying: false,
            }
        });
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
            replace,
            options,
            hits: Vec::new(),
            #[cfg(test)]
            first_row: None,
            #[cfg(test)]
            hold_preview: None,
            status,
            cancel: Cancel::new(),
            task: None,
        }
    }

    pub(super) fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        for input in [&self.query, &self.mask]
            .into_iter()
            .chain(self.replace.iter().map(|replace| &replace.input))
        {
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
        self.cycle_field(false, window, cx);
    }

    fn previous_field(
        &mut self,
        _: &ProjectFindPreviousField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cycle_field(true, window, cx);
    }

    fn cycle_field(&self, backward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let fields: Vec<_> = [&self.query, &self.mask]
            .into_iter()
            .chain(self.replace.iter().map(|replace| &replace.input))
            .map(|field| field.read(cx).focus_handle().clone())
            .collect();
        let next = if let Some(index) = fields.iter().position(|field| field.is_focused(window)) {
            let distance = if backward { fields.len() - 1 } else { 1 };
            (index + distance) % fields.len()
        } else {
            0
        };
        window.focus(&fields[next], cx);
    }

    fn toggle(&mut self, field: OptionField, cx: &mut Context<Self>) {
        let enabled = field.get(&mut self.options);
        *enabled = !*enabled;
        self.search(cx);
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        if let Some(replace) = &mut self.replace {
            replace.invalidate();
        }
        self.cancel.cancel();
        self.task = None;
        self.hits.clear();
        #[cfg(test)]
        {
            self.first_row = None;
        }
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
                        #[cfg(test)]
                        if find.hits.is_empty() {
                            find.first_row = items.first().cloned();
                        }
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

    #[cfg(test)]
    pub(super) fn assert_ignore_results(&self, expected: Option<PathBuf>, cx: &gpui_kit::App) {
        assert_eq!(self.query.read(cx).query(), "need");
        assert_eq!(self.mask.read(cx).query(), "*.ts");
        let rows = self.query.read(cx).item_count();
        assert_eq!(rows, usize::from(expected.is_some()));
        if let Some(path) = expected {
            assert_eq!(self.hits, [(path, Point::new(0, 0))]);
            assert_eq!(&*self.status, "1 matches");
        } else {
            assert!(self.hits.is_empty());
            assert!(self.status.is_empty());
            assert!(self.inputs.is_none());
            assert!(self.task.is_none());
        }
    }

    fn preview_replacements(&mut self, cx: &mut Context<Self>) {
        let (Some((root, files)), Some(replace)) = (self.inputs.clone(), &mut self.replace) else {
            return;
        };
        if self.options.query.is_empty() || replace.applying {
            return;
        }
        replace.invalidate();
        replace.status = "Preparing replacements…".into();
        let generation = replace.generation;
        let options = self.options.clone();
        let text = replace.text.clone();
        let cancel = Cancel::new();
        replace.cancel = cancel.clone();
        let work = cx.background_executor().spawn(async move {
            let mut plans = Vec::new();
            let summary = replace_in_files(&root, &files, &options, &text, &cancel, |file| {
                plans.push(file);
            });
            (summary, plans)
        });
        #[cfg(test)]
        let hold = self.hold_preview.take();
        replace.task = Some(cx.spawn(async move |entity, cx| {
            let (summary, plans) = work.await;
            #[cfg(test)]
            if let Some(hold) = hold {
                assert!(!plans.is_empty());
                hold.await.unwrap();
            }
            entity
                .update(cx, |find, cx| {
                    let Some(replace) = &mut find.replace else {
                        return;
                    };
                    if replace.generation != generation {
                        return;
                    }
                    replace.task = None;
                    replace.status = match summary {
                        Ok(summary) if summary.cancelled => "Preview cancelled".into(),
                        Ok(summary) if summary.truncated => {
                            "Too many matches. Narrow the search and preview again.".into()
                        }
                        Ok(_) if plans.is_empty() => "No matches to replace".into(),
                        Ok(summary) => {
                            let status = format!(
                                "{} matches in {} files",
                                summary.total_results,
                                plans.len()
                            );
                            replace.plans = Some(plans);
                            status.into()
                        }
                        Err(error) => error.to_string().into(),
                    };
                    cx.notify();
                })
                .ok();
        }));
        cx.notify();
    }

    fn apply_preview(&mut self, cx: &mut Context<Self>) {
        let Some(replace) = &mut self.replace else {
            return;
        };
        let Some(plans) = replace.plans.take() else {
            return;
        };
        replace.applying = true;
        replace.status = "Checking files…".into();
        cx.emit(FindEvent::Replace {
            generation: replace.generation,
            plans,
            cancel: replace.cancel.clone(),
        });
        cx.notify();
    }

    pub(super) fn preview_is_current(&self, generation: u64) -> bool {
        self.replace
            .as_ref()
            .is_some_and(|replace| replace.generation == generation && replace.applying)
    }

    pub(super) fn finish_replace(&mut self, result: Result<usize, String>, cx: &mut Context<Self>) {
        if let Some(replace) = &mut self.replace {
            replace.invalidate();
            replace.status = match result {
                Ok(0) => "Matches already contain the replacement text".into(),
                Ok(count) => {
                    format!("Changes in {count} files. Review and save when ready.").into()
                }
                Err(error) => error.into(),
            };
            cx.notify();
        }
    }

    pub(super) fn files_changed(&mut self, changes: &[FileChange], cx: &mut Context<Self>) {
        if let Some(replace) = &mut self.replace
            && (replace.task.is_some() || replace.plans.is_some() || replace.applying)
            && self
                .inputs
                .as_ref()
                .is_some_and(|(root, _)| changes.iter().any(|change| change.path.starts_with(root)))
        {
            replace.invalidate();
            replace.status = "Project files changed. Preview the replacements again.".into();
            cx.notify();
        }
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
            .key_context(if self.replace.is_some() {
                "ProjectFind ProjectReplace"
            } else {
                "ProjectFind"
            })
            .on_action(cx.listener(Self::next_field))
            .on_action(cx.listener(Self::previous_field))
            .on_action(
                cx.listener(|find, _: &ProjectReplacePreview, _, cx| find.preview_replacements(cx)),
            )
            .on_action(cx.listener(|find, _: &ProjectReplaceApply, _, cx| find.apply_preview(cx)))
            .flex()
            .flex_col()
            .bg(colors.surface)
            .text_color(colors.foreground)
            .child(div().flex().items_center().p_1().gap_1().children(buttons))
            .child(self.mask.clone())
            .children(self.replace.as_ref().map(|replace| {
                div().flex().flex_col().child(replace.input.clone()).child(
                    div()
                        .flex()
                        .items_center()
                        .p_1()
                        .gap_1()
                        .children(
                            (self.inputs.is_some()
                                && !self.options.query.is_empty()
                                && !replace.applying)
                                .then(|| {
                                    div()
                                        .id("preview-project-replacements")
                                        .px_2()
                                        .py_1()
                                        .rounded_sm()
                                        .bg(colors.selection)
                                        .on_click(cx.listener(|find, _, _, cx| {
                                            find.preview_replacements(cx)
                                        }))
                                        .child("Preview replacements")
                                }),
                        )
                        .children(replace.plans.is_some().then(|| {
                            div()
                                .id("apply-project-replacements")
                                .px_2()
                                .py_1()
                                .rounded_sm()
                                .bg(colors.selection)
                                .on_click(cx.listener(|find, _, _, cx| find.apply_preview(cx)))
                                .child("Apply to Editors")
                        }))
                        .child(
                            div()
                                .px_2()
                                .text_color(colors.muted)
                                .child(replace.status.clone()),
                        ),
                )
            }))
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
        self.show_project_find(false, window, cx);
    }

    pub(super) fn open_project_replace(
        &mut self,
        _: &ReplaceInFiles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_project_find(true, window, cx);
    }

    fn show_project_find(&mut self, replacing: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.close_search(window, cx);
        let theme = Theme::effective(window.appearance(), cx);
        let inputs = self.project_find_inputs();
        let find = cx.new(|cx| ProjectFind::new(theme, inputs, replacing, cx));
        let events = cx.subscribe_in(
            &find,
            window,
            |view, panel, event, window, cx| match event {
                FindEvent::Replace {
                    generation,
                    plans,
                    cancel,
                } => {
                    view.stage_project_replacements(
                        panel.clone(),
                        *generation,
                        plans.clone(),
                        cancel.clone(),
                        cx,
                    );
                }
                FindEvent::Open(..) | FindEvent::Dismiss => {
                    view.project_find = None;
                    view.focus_active(window, cx);
                    if let FindEvent::Open(path, point) = event {
                        view.open_file_at(path.clone(), Some(*point), cx);
                    }
                    cx.notify();
                }
            },
        );
        let query = find.read(cx).query.read(cx).focus_handle().clone();
        window.focus(&query, cx);
        self.project_find = Some((find, events));
        cx.notify();
    }

    pub(super) fn invalidate_project_find(&mut self, cx: &mut Context<Self>) {
        if let Some((find, _)) = &self.project_find {
            find.update(cx, |find, cx| {
                // With no snapshot, search clears the picker without starting a worker.
                find.inputs = None;
                find.status = "".into();
                find.search(cx);
            });
        }
    }

    pub(super) fn refresh_project_find(&mut self, cx: &mut Context<Self>) {
        if !self.runtime.active {
            return;
        }
        if let Some((find, _)) = &self.project_find {
            let inputs = self.project_find_inputs();
            find.update(cx, |find, cx| {
                find.inputs = inputs;
                find.search(cx);
            });
        }
    }

    pub(super) fn pause_project_find(&mut self, cx: &mut Context<Self>) {
        if let Some((find, _)) = &self.project_find {
            find.update(cx, |find, cx| {
                find.inputs = None;
                find.status = "".into();
                // Clear rows and confirmation targets without starting another search.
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
    async fn find_cr_enter(cx: &mut TestAppContext) {
        let root = crate::tests::temp_project("find-cr-enter");
        let target = root.join("guide.md");
        let source = "a\rλ need\r\nnext\n";
        fs::write(&target, source).unwrap();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();

        cx.simulate_keystrokes(window.into(), "shift-cmd-f n e e d");
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                let find = view.project_find.as_ref().unwrap().0.read(cx);
                assert_eq!(find.hits, [(target.clone(), Point::new(1, 2))]);
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "enter");
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                assert!(view.project_find.is_none());
                assert_eq!(view.tabs().active_path(), Some(target.as_path()));
                assert_eq!(view.editor().unwrap().read(cx).caret(), 4);
            })
            .unwrap();

        cx.simulate_keystrokes(window.into(), "shift-cmd-r n e e d tab tab x cmd-enter");
        cx.run_until_parked();
        cx.simulate_keystrokes(window.into(), "shift-cmd-enter");
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                let buffer = view.editors[&target].read(cx).buffer();
                assert_eq!(buffer.rope().to_string(), "a\rλ x\r\nnext\n");
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "escape cmd-z");
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                let buffer = view.editors[&target].read(cx).buffer();
                assert_eq!(buffer.rope().to_string(), source);
            })
            .unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn find_bom_navigation(cx: &mut TestAppContext) {
        let root = crate::tests::temp_project("find-bom-navigation");
        let target = root.join("guide.md");
        fs::write(&target, "\u{feff}λ need\r\nnext\r\n").unwrap();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();

        cx.simulate_keystrokes(window.into(), "shift-cmd-f n e e d");
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                let find = view.project_find.as_ref().unwrap().0.read(cx);
                assert_eq!(find.hits, [(target.clone(), Point::new(0, 2))]);
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "enter");
        cx.run_until_parked();
        window
            .update(cx, |view, window, cx| {
                assert!(view.project_find.is_none());
                assert_eq!(view.tabs().active_path(), Some(target.as_path()));
                let editor = view.editor().unwrap().read(cx);
                assert_eq!(editor.caret(), 2);
                assert!(editor.focus_handle().is_focused(window));
            })
            .unwrap();
        fs::remove_dir_all(root).unwrap();
    }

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

    fn preview_groups(
        window: gpui_kit::WindowHandle<MainWindow>,
        cx: &mut TestAppContext,
        pattern: &str,
        first: &std::path::Path,
        expected: [usize; 2],
    ) {
        window
            .update(cx, |view, _, cx| {
                let panel = &view.project_find.as_ref().unwrap().0;
                panel.update(cx, |find, cx| {
                    find.options.regex = true;
                    find.options.query = pattern.into();
                    find.replace.as_mut().unwrap().text = "$1$1".into();
                    find.search(cx);
                });
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes(window.into(), "cmd-enter");
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                let panel = &view.project_find.as_ref().unwrap().0;
                panel.update(cx, |find, _| {
                    let plans = find.replace.as_mut().unwrap().plans.as_mut().unwrap();
                    assert_eq!(plans.len(), 2);
                    // Exercise both orders independently of directory enumeration.
                    plans.sort_by_key(|plan| plan.path != first);
                    assert_eq!(plans[0].path, first);
                    for (plan, count) in plans.iter().zip(expected) {
                        assert_eq!(plan.edits.len(), count);
                        for edit in &plan.edits {
                            assert_eq!(edit.replacement.len(), 2 * (edit.end - edit.start));
                        }
                    }
                });
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "shift-cmd-enter");
        cx.run_until_parked();
    }

    fn assert_undo_error(view: &MainWindow, cx: &gpui_kit::App) {
        let find = view.project_find.as_ref().unwrap().0.read(cx);
        let replace = find.replace.as_ref().unwrap();
        assert!(!replace.applying);
        let message = replace.status.to_lowercase();
        assert!(message.contains("large.txt"), "{message}");
        assert!(message.contains("undo"), "{message}");
        assert!(message.contains("narrow"), "{message}");
    }

    #[gpui_kit::test]
    async fn project_replace_undo_limit(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let large_text = format!("pλ\r\n{}\n", "x".repeat(5 * 1024 * 1024));
        let small_text = "pλ\r\nxx\n";
        for (split, large_first) in [(false, false), (true, false), (false, true)] {
            let name = format!("project-undo-{split}-{large_first}");
            let root = crate::tests::temp_project(&name);
            let small = root.join("small.txt");
            let large = root.join("large.txt");
            fs::write(&small, small_text).unwrap();
            fs::write(&large, &large_text).unwrap();
            let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
            cx.run_until_parked();
            let window = open.await.unwrap();
            window
                .update(cx, |view, _, cx| {
                    for (path, text) in [(&small, small_text), (&large, large_text.as_str())] {
                        if *path == large && !split {
                            continue;
                        }
                        // A saved edit leaves real history and matches the disk snapshot.
                        let mut buffer = storm_buffer::Buffer::new(&text[1..]);
                        buffer.insert(0, "p");
                        buffer.mark_saved(buffer.version());
                        view.add_tab(view.panes.active(), path.clone(), buffer, cx);
                    }
                })
                .unwrap();
            cx.run_until_parked();
            if split {
                cx.dispatch_action(window.into(), crate::SplitVertically);
                cx.run_until_parked();
            }
            let (tabs, selections) = window
                .update(cx, |view, _, cx| {
                    let tabs = view.panes.all_tabs().cloned().collect::<Vec<_>>();
                    let mut selections = Vec::new();
                    for editor in view.pane_editors.values().flat_map(|pane| pane.values()) {
                        let end = 1 + selections.len();
                        editor.update(cx, |editor, cx| editor.select_to(end, true, cx));
                        selections.push((editor.clone(), end));
                    }
                    assert_eq!(selections.len(), if split { 3 } else { 1 });
                    (tabs, selections)
                })
                .unwrap();
            cx.simulate_keystrokes(window.into(), "shift-cmd-r");
            cx.run_until_parked();
            let first = if large_first { &large } else { &small };
            preview_groups(window, cx, "(x+)", first, [1, 1]);
            window
                .update(cx, |view, _, cx| {
                    assert_undo_error(view, cx);
                    assert_eq!(view.panes.all_tabs().cloned().collect::<Vec<_>>(), tabs);
                    assert_eq!(view.editors.len(), if split { 2 } else { 1 });
                    for (editor, end) in selections {
                        assert_eq!(editor.read(cx).selection(), 0..end);
                        assert_eq!(editor.read(cx).caret(), end);
                    }
                    for (path, editor) in &view.editors {
                        let text = if *path == small {
                            small_text
                        } else {
                            &large_text
                        };
                        editor.update(cx, |editor, cx| {
                            let version = editor.buffer().version();
                            assert_eq!(version, 1);
                            assert!(!editor.buffer().is_modified());
                            assert!(editor.buffer().rope() == text);
                            assert!(editor.undo_replacements(version, cx));
                            assert!(editor.buffer().rope() == &text[1..]);
                        });
                    }
                })
                .unwrap();
            assert!(fs::read(&small).unwrap() == small_text.as_bytes());
            assert!(fs::read(&large).unwrap() == large_text.as_bytes());
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[gpui_kit::test]
    async fn project_replace_undo_fit(cx: &mut TestAppContext) {
        let root = crate::tests::temp_project("project-undo-fit");
        let small = root.join("small.txt");
        let large = root.join("large.txt");
        // Each doubled run costs 4.5 MiB plus one record. Together they exceed D12.
        let run = "x".repeat(1536 * 1024);
        let source = format!("\u{feff}λ\r\nA{run}\nB{run}\r終");
        let small_text = "λ\r\nAx\nAxx\r終";
        fs::write(&large, &source).unwrap();
        fs::write(&small, small_text).unwrap();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        cx.simulate_keystrokes(window.into(), "shift-cmd-r");
        cx.run_until_parked();
        preview_groups(window, cx, "([AB]x+)", &small, [2, 2]);
        window
            .update(cx, |view, _, cx| {
                assert_undo_error(view, cx);
                assert!(view.editors.is_empty());
                assert!(view.tabs().is_empty());
            })
            .unwrap();
        preview_groups(window, cx, "(Ax+)", &small, [2, 1]);
        window
            .update(cx, |view, _, cx| {
                let changed = format!("\u{feff}λ\r\nA{run}A{run}\nB{run}\r終");
                let cases = [
                    (&small, small_text, "λ\r\nAxAx\nAxxAxx\r終"),
                    (&large, source.as_str(), changed.as_str()),
                ];
                for (path, original, expected) in cases {
                    view.editors[path].update(cx, |editor, cx| {
                        let mut bytes = Vec::new();
                        editor.buffer().write_to(&mut bytes).unwrap();
                        assert!(bytes == expected.as_bytes());
                        assert!(editor.buffer().is_modified());
                        let version = editor.buffer().version();
                        assert!(editor.undo_replacements(version, cx));
                        bytes.clear();
                        editor.buffer().write_to(&mut bytes).unwrap();
                        assert!(bytes == original.as_bytes());
                        assert!(!editor.buffer().is_modified());
                        assert!(!editor.buffer().can_undo());
                    });
                    assert!(fs::read(path).unwrap() == original.as_bytes());
                }
            })
            .unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn project_replacement_updates_editors_and_undoes_one_file_at_a_time(
        cx: &mut TestAppContext,
    ) {
        let root = crate::tests::temp_project("project-replace");
        let first = root.join("guide.md");
        let second = root.join("notes.md");
        let source = "λ need this and need that\r\n";
        fs::write(&first, source).unwrap();
        fs::write(&second, source).unwrap();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();

        cx.simulate_keystrokes(
            window.into(),
            "shift-cmd-r n e e d tab tab w a n t cmd-enter",
        );
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                assert!(view.editors.is_empty());
                let find = view.project_find.as_ref().unwrap().0.read(cx);
                let replace = find.replace.as_ref().unwrap();
                assert_eq!(replace.text, "want");
                assert_eq!(replace.plans.as_ref().unwrap().len(), 2);
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "shift-cmd-enter");
        cx.run_until_parked();
        let active = window
            .update(cx, |view, _, cx| {
                for path in [&first, &second] {
                    let buffer = view.editors[path].read(cx).buffer();
                    assert_eq!(buffer.rope().to_string(), "λ want this and want that\r\n");
                    assert!(buffer.is_modified());
                }
                view.tabs().active_path().unwrap().to_path_buf()
            })
            .unwrap();
        assert_eq!(fs::read_to_string(&first).unwrap(), source);
        assert_eq!(fs::read_to_string(&second).unwrap(), source);

        cx.simulate_keystrokes(window.into(), "escape cmd-z");
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                assert_eq!(
                    view.editors[&active].read(cx).buffer().rope().to_string(),
                    source
                );
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "alt-cmd-s");
        cx.run_until_parked();
        let saved = if active == first { second } else { first };
        assert_eq!(fs::read_to_string(&active).unwrap(), source);
        assert_eq!(
            fs::read_to_string(&saved).unwrap(),
            "λ want this and want that\r\n"
        );
        fs::remove_dir_all(root).unwrap();
    }
}
