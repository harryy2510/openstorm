//! Lists fixes for current diagnostics and uses the refactoring preview to apply them.

use std::{collections::BTreeMap, path::PathBuf, time::Duration};

use gpui_kit::{AppContext as _, Context, KeyBinding, Window, actions};
use storm_analysis::{Name, lint::Fix};
use storm_lsp::lsp_types::{
    CodeActionContext, CodeActionKind, CodeActionOrCommand, CodeActionParams,
    CodeActionTriggerKind, PositionEncodingKind, Range, WorkspaceEdit, request::CodeActionRequest,
};
use storm_ui::PickerItem;
use storm_workspace::PaneId;

use crate::{
    MainWindow,
    refactor::{OpenSources, RefactorPreview},
    search_picker::Mode,
};

actions!(openstorm, [ShowQuickFixes]);

pub(super) fn key_bindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new(
        "alt-enter",
        ShowQuickFixes,
        Some(MainWindow::KEY_CONTEXT),
    )]
}

enum Change {
    Lint(Fix),
    TypeScript(WorkspaceEdit, PositionEncodingKind),
}

struct Candidate {
    title: String,
    change: Change,
}

pub(super) struct QuickFixContext {
    root: PathBuf,
    path: PathBuf,
    pane: PaneId,
    sources: OpenSources,
    candidates: Vec<Candidate>,
    epoch: u64,
}

impl MainWindow {
    pub(super) fn show_quick_fixes(
        &mut self,
        _: &ShowQuickFixes,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self
            .tabs()
            .active_path()
            .filter(|path| storm_analysis::is_supported(path))
            .map(PathBuf::from)
        else {
            return;
        };
        let Some(root) = self
            .tree()
            .map(|tree| tree.root())
            .or_else(|| path.parent())
            .map(PathBuf::from)
        else {
            return;
        };
        let Some(editor) = self.editor() else { return };
        let editor = editor.read(cx);
        let selection = editor.selection();
        let byte = editor.buffer().rope().char_to_byte(editor.caret());
        let pane = self.panes.active();
        let sources = self.refactor_sources(cx);
        let (diagnostics, lint) = self.problem_fixes(&path, selection, cx);
        self.open_search(Mode::QuickFix, window, cx);
        let ticket = self.refactor_ticket();
        self.set_refactor_rows(vec![PickerItem::new("Looking for quick fixes…")], cx);
        let request = (!diagnostics.is_empty())
            .then(|| {
                self.request_language::<CodeActionRequest>(
                    path.clone(),
                    byte,
                    move |position| {
                        let range = diagnostics.first().map_or_else(
                            || Range::new(position.position, position.position),
                            |diagnostic| diagnostic.range,
                        );
                        CodeActionParams {
                            text_document: position.text_document,
                            range,
                            context: CodeActionContext {
                                diagnostics,
                                only: Some(vec![CodeActionKind::QUICKFIX]),
                                trigger_kind: Some(CodeActionTriggerKind::INVOKED),
                            },
                            work_done_progress_params: Default::default(),
                            partial_result_params: Default::default(),
                        }
                    },
                    cx,
                )
            })
            .flatten();
        let plan = cx.background_spawn(async move {
            let mut candidates: Vec<_> = lint
                .into_iter()
                .map(|(rule, fix)| {
                    let title = fix
                        .title
                        .as_deref()
                        .map_or_else(|| format!("Fix {rule}"), str::to_owned);
                    Candidate {
                        title: format!("{title} · Oxlint"),
                        change: Change::Lint(fix),
                    }
                })
                .collect();
            if let Some(request) = request
                && let Ok(Ok((request, encoding))) = request.await
                && let Ok(Some(actions)) = request.wait(Duration::from_secs(3))
            {
                candidates.extend(
                    actions
                        .into_iter()
                        .filter_map(|action| {
                            let CodeActionOrCommand::CodeAction(action) = action else {
                                return None;
                            };
                            if action.disabled.is_some() || action.command.is_some() {
                                return None;
                            }
                            let title = action.title.chars().take(200).collect::<String>();
                            Some(Candidate {
                                title: format!("{title} · TypeScript"),
                                change: Change::TypeScript(action.edit?, encoding.clone()),
                            })
                        })
                        .take(24),
                );
            }
            QuickFixContext {
                root,
                path,
                pane,
                sources,
                candidates,
                epoch: ticket.1,
            }
        });
        cx.spawn_in(window, async move |entity, cx| {
            let fixes = plan.await;
            let _ = cx.update(|_, cx| {
                entity.update(cx, |view, cx| {
                    let current = view.refactor_ticket();
                    if current.0 != ticket.0 {
                        return;
                    }
                    if current.1 != ticket.1 {
                        view.set_refactor_rows(
                            vec![PickerItem::new(
                                "Project files changed. Open quick fixes again.",
                            )],
                            cx,
                        );
                        return;
                    }
                    let rows = if fixes.candidates.is_empty() {
                        vec![PickerItem::new("No quick fixes at the current selection")]
                    } else {
                        fixes
                            .candidates
                            .iter()
                            .map(|candidate| PickerItem::new(candidate.title.clone()))
                            .collect()
                    };
                    if view.set_refactor_rows(rows, cx) {
                        view.quick_fixes = Some(fixes);
                    }
                })
            });
        })
        .detach();
    }

    pub(super) fn choose_quick_fix(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut fixes) = self.quick_fixes.take() else {
            return;
        };
        if index >= fixes.candidates.len() {
            return;
        }
        let candidate = fixes.candidates.swap_remove(index);
        self.open_search(Mode::Refactor, window, cx);
        let ticket = self.refactor_ticket();
        if fixes.epoch != ticket.1 {
            self.set_refactor_rows(
                vec![PickerItem::new(
                    "Project files changed. Open quick fixes again.",
                )],
                cx,
            );
            return;
        }
        self.set_refactor_rows(vec![PickerItem::new("Preparing quick fix…")], cx);
        let pane = fixes.pane;
        let work = cx.background_spawn(async move { prepare_fix(fixes, candidate) });
        cx.spawn_in(window, async move |entity, cx| {
            let result = work.await;
            let _ = cx.update(|_, cx| {
                entity.update(cx, |view, cx| {
                    view.finish_refactor_preview(ticket, pane, result, cx);
                })
            });
        })
        .detach();
    }
}

fn prepare_fix(
    fixes: QuickFixContext,
    candidate: Candidate,
) -> Result<(RefactorPreview, Vec<String>), String> {
    let QuickFixContext {
        root,
        path,
        sources,
        ..
    } = fixes;
    let preview = match candidate.change {
        Change::Lint(fix) => {
            let original = sources
                .get(&path)
                .ok_or_else(|| "The source editor closed.".to_owned())?;
            let source = original.rope.to_string();
            let old = source
                .get(fix.range.clone())
                .ok_or_else(|| "The diagnostic changed.".to_owned())?;
            let name = Name {
                text: old.to_owned(),
                range: fix.range.start as u32..fix.range.end as u32,
            };
            RefactorPreview::from_bytes(
                &root,
                &sources,
                BTreeMap::from([(path, vec![(name, fix.replacement)])]),
            )?
        }
        Change::TypeScript(edit, encoding) => {
            RefactorPreview::from_protocol(&root, &sources, edit, &encoding)?
        }
    };
    let labels = preview.labels(&root);
    Ok((preview, labels))
}

#[cfg(test)]
mod tests {
    use std::{fs, time::Instant};

    use gpui_kit::{TestAppContext, VisualTestContext};

    use super::*;

    #[gpui_kit::test]
    #[ignore = "requires OPENSTORM_TYPESCRIPT7 pointing to a native TypeScript 7 binary"]
    async fn native_typescript_and_oxlint_quick_fixes_apply_with_undo(cx: &mut TestAppContext) {
        let root = crate::tests::temp_project("quick-fixes");
        let path = root.join("source.ts");
        let source = "export {};\ndebugger;\nconsole.log(provided);\n";
        fs::write(&path, source).unwrap();
        fs::write(root.join("provider.ts"), "export const provided = 42;\n").unwrap();
        fs::write(root.join("tsconfig.json"), "{}").unwrap();
        fs::write(
            root.join(".oxlintrc.json"),
            r#"{"rules":{"no-debugger":"error"}}"#,
        )
        .unwrap();
        cx.executor().allow_parking();
        let executor = cx.executor().clone();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        window
            .update(&mut cx, |view, _, cx| view.open_file(path.clone(), cx))
            .unwrap();
        cx.run_until_parked();

        for (symbol, language) in [("debugger", "Oxlint"), ("provided", "TypeScript")] {
            let offset = source[..source.find(symbol).unwrap()].chars().count() + 1;
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                executor.advance_clock(Duration::from_millis(300));
                cx.run_until_parked();
                if window
                    .update(&mut cx, |view, _, cx| {
                        let (types, lint) = view.problem_fixes(&path, offset..offset, cx);
                        if language == "Oxlint" {
                            !lint.is_empty()
                        } else {
                            !types.is_empty()
                        }
                    })
                    .unwrap()
                {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "diagnostic missing for {language}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            window
                .update(&mut cx, |view, _, cx| {
                    view.editor()
                        .unwrap()
                        .update(cx, |editor, cx| editor.select_to(offset, false, cx));
                })
                .unwrap();
            cx.simulate_keystrokes("alt-enter");
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                cx.run_until_parked();
                if let Some(titles) = window
                    .update(&mut cx, |view, _, _| {
                        view.quick_fixes.as_ref().map(|fixes| {
                            fixes
                                .candidates
                                .iter()
                                .map(|fix| fix.title.clone())
                                .collect::<Vec<_>>()
                        })
                    })
                    .unwrap()
                {
                    assert!(
                        titles
                            .first()
                            .is_some_and(|title| title.ends_with(language)),
                        "{titles:?}"
                    );
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "quick fixes missing for {language}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            cx.simulate_keystrokes("enter");
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                cx.run_until_parked();
                if window
                    .update(&mut cx, |view, _, _| view.has_refactor_preview())
                    .unwrap()
                {
                    break;
                }
                assert!(Instant::now() < deadline, "preview missing for {language}");
                std::thread::sleep(Duration::from_millis(10));
            }
            cx.simulate_keystrokes("enter");
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                cx.run_until_parked();
                if window
                    .update(&mut cx, |view, _, _| !view.refactor_preview_is_open())
                    .unwrap()
                {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "fix did not apply for {language}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            window
                .update(&mut cx, |view, _, cx| {
                    let result = view.editor().unwrap().read(cx).buffer().rope().to_string();
                    if language == "Oxlint" {
                        assert_eq!(result, source.replace("debugger;", ""));
                    } else {
                        assert!(result.contains("import { provided } from"), "{result}");
                        assert!(result.contains("./provider"), "{result}");
                    }
                    view.undo_refactoring(cx).unwrap();
                    assert_eq!(
                        view.editor().unwrap().read(cx).buffer().rope().to_string(),
                        source
                    );
                })
                .unwrap();
        }
        assert_eq!(fs::read_to_string(path).unwrap(), source);
        fs::remove_dir_all(root).unwrap();
    }
}
