use std::{collections::HashSet, ops::Range, path::PathBuf, time::Duration};

use gpui_kit::{AppContext as _, Context, EntityId, KeyBinding, Window, actions};
use storm_analysis::{FileFacts, ScopeId};
use storm_buffer::{Buffer, Rope};
use storm_lsp::lsp_types::{
    CompletionItem, CompletionParams, CompletionResponse, CompletionTextEdit, InsertTextFormat,
    PositionEncodingKind, TextEdit,
    request::{Completion, ResolveCompletionItem},
};

use crate::{MainWindow, navigation::protocol_offset};

actions!(openstorm, [CompleteCode]);

const MAX_SUGGESTIONS: usize = 100;
const MAX_EDIT_COUNT: usize = 64;
const MAX_INSERT_BYTES: usize = 128 * 1024;
const MAX_SOURCE_BYTES: usize = 2 * 1024 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(3);

pub(super) fn key_bindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new(
        "ctrl-space",
        CompleteCode,
        Some(MainWindow::KEY_CONTEXT),
    )]
}

#[derive(Clone)]
pub(super) struct CompletionOrigin {
    editor: EntityId,
    generation: u64,
    path: PathBuf,
    prefix: Range<usize>,
    source: Rope,
    version: u64,
}

impl CompletionOrigin {
    fn current(&self, view: &MainWindow, cx: &Context<MainWindow>) -> bool {
        self.generation == view.completion_request
            && view.tabs().active_path() == Some(&self.path)
            && view.editor().is_some_and(|editor| {
                if editor.entity_id() != self.editor {
                    return false;
                }
                let editor = editor.read(cx);
                let buffer = editor.buffer();
                editor.selection() == (self.prefix.end..self.prefix.end)
                    && buffer.version() == self.version
                    && buffer.rope().is_instance(&self.source)
            })
    }
}

impl MainWindow {
    pub(super) fn show_completion(
        &mut self,
        _: &CompleteCode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self
            .tabs()
            .active_path()
            .filter(|path| storm_analysis::is_supported(path))
        else {
            return;
        };
        let Some(editor) = self.editor() else { return };
        let id = editor.entity_id();
        let editor = editor.read(cx);
        let buffer = editor.buffer();
        if !editor.selection().is_empty() || buffer.rope().len_bytes() > MAX_SOURCE_BYTES {
            return;
        }
        let caret = editor.caret();
        let start = prefix_start(&buffer, caret);
        let member = start
            .checked_sub(1)
            .is_some_and(|before| buffer.rope().char(before) == '.');
        let prefix = buffer.rope().slice(start..caret).to_string();
        let origin = CompletionOrigin {
            editor: id,
            generation: self.completion_request.wrapping_add(1),
            path: path.to_path_buf(),
            prefix: start..caret,
            source: buffer.rope().clone(),
            version: buffer.version(),
        };
        let byte = buffer.rope().char_to_byte(caret);
        let snapshot = buffer.text_snapshot();
        drop(buffer);
        self.completion_request = origin.generation;
        let pending = self.request_language::<Completion>(
            origin.path.clone(),
            byte,
            |position| CompletionParams {
                text_document_position: position,
                work_done_progress_params: Default::default(),
                partial_result_params: Default::default(),
                context: None,
            },
            cx,
        );
        let path = origin.path.clone();
        let work = cx.background_spawn(async move {
            let locals = if member {
                Vec::new()
            } else {
                storm_analysis::analyze(&path, &snapshot.text())
                    .map_or_else(Vec::new, |facts| local_candidates(&facts, byte as u32))
            };
            let resolved = if let Some(pending) = pending
                && let Ok(Ok((request, encoding))) = pending.await
            {
                request
                    .wait(IO_TIMEOUT)
                    .ok()
                    .flatten()
                    .map(|response| (response, encoding))
            } else {
                None
            };
            candidates(locals, resolved, &prefix)
        });
        #[cfg(test)]
        let hold = cx.default_global::<delivery::Holds>().suggestions.take();
        cx.spawn_in(window, async move |entity, cx| {
            let candidates = work.await;
            #[cfg(test)]
            if let Some(hold) = hold {
                hold.pause((origin.clone(), candidates.clone())).await;
            }
            let _ = cx.update(|window, cx| {
                entity.update(cx, |view, cx| {
                    if origin.current(view, cx) {
                        view.show_completion_items(origin, candidates, window, cx);
                    }
                })
            });
        })
        .detach();
    }

    pub(super) fn accept_completion(
        &mut self,
        origin: CompletionOrigin,
        candidate: Candidate,
        cx: &mut Context<Self>,
    ) {
        if !origin.current(self, cx) {
            return;
        }
        if let Candidate::Server(item, encoding) = &candidate
            && item.data.is_some()
            && item.additional_text_edits.is_none()
        {
            let original = item.clone();
            let Some(response) = self.request_language_document(
                origin.path.clone(),
                move |session, path| session.request::<ResolveCompletionItem>(path, |_| *original),
                cx,
            ) else {
                return;
            };
            let encoding = encoding.clone();
            let work = cx.background_spawn(async move {
                let Ok(Ok((request, _))) = response.await else {
                    return None;
                };
                request.wait(IO_TIMEOUT).ok()
            });
            #[cfg(test)]
            let hold = cx.default_global::<delivery::Holds>().resolution.take();
            cx.spawn(async move |entity, cx| {
                if let Some(resolved) = work.await {
                    #[cfg(test)]
                    if let Some(hold) = hold {
                        hold.pause(resolved.clone()).await;
                    }
                    let _ = entity.update(cx, |view, cx| {
                        if let Candidate::Server(mut original, _) = candidate {
                            original.additional_text_edits = resolved.additional_text_edits;
                            view.apply_completion(
                                origin,
                                Candidate::Server(original, encoding),
                                cx,
                            );
                        }
                    });
                }
            })
            .detach();
            return;
        }
        self.apply_completion(origin, candidate, cx);
    }

    fn apply_completion(
        &self,
        origin: CompletionOrigin,
        candidate: Candidate,
        cx: &mut Context<Self>,
    ) {
        if !origin.current(self, cx) {
            return;
        }
        if let Some(editor) = self.editor() {
            editor.update(cx, |editor, cx| {
                let edits = completion_edits(candidate, &editor.buffer(), origin.prefix);
                if let Some(edits) = edits {
                    editor.apply_replacements(&origin.source, edits, cx);
                }
            });
        }
    }
}

#[derive(Clone)]
pub(super) enum Candidate {
    Local(String),
    Server(Box<CompletionItem>, PositionEncodingKind),
}

impl Candidate {
    pub fn label(&self) -> &str {
        match self {
            Self::Local(name) => name,
            Self::Server(item, _) => &item.label,
        }
    }

    pub fn source(&self) -> Option<&str> {
        match self {
            Self::Local(_) => None,
            Self::Server(item, _) => item.label_details.as_ref()?.description.as_deref(),
        }
    }

    pub fn matches(&self, prefix: &str) -> bool {
        let filter = match self {
            Self::Local(name) => name,
            Self::Server(item, _) => item.filter_text.as_ref().unwrap_or(&item.label),
        };
        prefix.is_empty() || filter.to_lowercase().starts_with(&prefix.to_lowercase())
    }
}

pub(super) fn prefix_start(buffer: &Buffer, caret: usize) -> usize {
    let mut before = buffer.rope().chars_at(caret);
    before.reverse();
    caret
        - before
            .take(512)
            .take_while(|character| {
                character.is_alphanumeric()
                    || matches!(character, '_' | '$' | '\u{200c}' | '\u{200d}')
            })
            .count()
}

pub(super) fn local_candidates(facts: &FileFacts, byte: u32) -> Vec<String> {
    let enclosing = facts
        .scopes
        .iter()
        .enumerate()
        .rev()
        .find(|(_, scope)| scope.range.start <= byte && byte <= scope.range.end)
        .map(|(index, _)| ScopeId(index));
    let mut scope = enclosing;
    let mut visible = HashSet::new();
    while let Some(id) = scope {
        if !visible.insert(id.0) {
            break;
        }
        scope = facts.scopes.get(id.0).and_then(|current| current.parent);
    }
    let mut names: Vec<_> = facts
        .bindings
        .iter()
        .filter(|binding| visible.contains(&binding.scope.0))
        .map(|binding| binding.name.text.clone())
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

pub(super) fn candidates(
    locals: Vec<String>,
    response: Option<(CompletionResponse, PositionEncodingKind)>,
    prefix: &str,
) -> Vec<Candidate> {
    let mut ranked = Vec::new();
    if let Some((response, encoding)) = response {
        let mut items = match response {
            CompletionResponse::Array(items) => items,
            CompletionResponse::List(list) => list.items,
        };
        items.sort_by(|first, second| {
            first
                .sort_text
                .as_ref()
                .unwrap_or(&first.label)
                .cmp(second.sort_text.as_ref().unwrap_or(&second.label))
        });
        ranked.extend(
            items
                .into_iter()
                .filter(|item| item.insert_text_format != Some(InsertTextFormat::SNIPPET))
                .map(|item| Candidate::Server(Box::new(item), encoding.clone())),
        );
    }
    ranked.extend(locals.into_iter().map(Candidate::Local));
    let mut seen = HashSet::new();
    ranked
        .into_iter()
        .filter(|item| item.matches(prefix))
        .filter(|item| seen.insert((item.label().to_owned(), item.source().map(str::to_owned))))
        .take(MAX_SUGGESTIONS)
        .collect()
}

pub(super) fn completion_edits(
    candidate: Candidate,
    buffer: &Buffer,
    prefix: Range<usize>,
) -> Option<Vec<(Range<usize>, String)>> {
    let (main, additional, encoding) = match candidate {
        Candidate::Local(name) => return Some(vec![(prefix, name)]),
        Candidate::Server(item, encoding) => {
            if item.insert_text_format == Some(InsertTextFormat::SNIPPET) {
                return None;
            }
            let main = match item.text_edit {
                Some(CompletionTextEdit::Edit(edit)) => {
                    let (range, text) = protocol_edit(buffer, &encoding, edit)?;
                    if range.start > prefix.end || range.end < prefix.end {
                        return None;
                    }
                    (range, text)
                }
                Some(CompletionTextEdit::InsertAndReplace(edit)) => {
                    let (range, text) = protocol_edit(
                        buffer,
                        &encoding,
                        TextEdit::new(edit.insert, edit.new_text),
                    )?;
                    if range.start > prefix.end || range.end != prefix.end {
                        return None;
                    }
                    (range, text)
                }
                None => (prefix, item.insert_text.unwrap_or(item.label)),
            };
            (
                main,
                item.additional_text_edits.unwrap_or_default(),
                encoding,
            )
        }
    };
    if additional.len() >= MAX_EDIT_COUNT {
        return None;
    }
    let mut edits = Vec::with_capacity(additional.len() + 1);
    edits.push(main);
    for edit in additional {
        edits.push(protocol_edit(buffer, &encoding, edit)?);
    }
    edits.sort_by_key(|(range, _)| (range.start, range.end));
    if edits
        .windows(2)
        .any(|pair| pair[0].0.end > pair[1].0.start || pair[0].0.start == pair[1].0.start)
        || edits.iter().map(|(_, text)| text.len()).sum::<usize>() > MAX_INSERT_BYTES
    {
        return None;
    }
    Some(edits)
}

fn protocol_edit(
    buffer: &Buffer,
    encoding: &PositionEncodingKind,
    edit: TextEdit,
) -> Option<(Range<usize>, String)> {
    let start = protocol_offset(buffer, edit.range.start, encoding)?;
    let end = protocol_offset(buffer, edit.range.end, encoding)?;
    (start <= end).then_some((start..end, edit.new_text))
}

#[cfg(test)]
mod delivery;

#[cfg(test)]
mod tests {
    use std::{fs, time::Instant};

    use gpui_kit::{TestAppContext, VisualTestContext};
    use storm_lsp::lsp_types::{CompletionItemLabelDetails, Position, Range as LspRange};

    use super::*;

    #[test]
    fn existing_symbol_is_unique_and_auto_import_sources_stay_distinct() {
        let from = |description: Option<&str>| CompletionItem {
            label: "serialize".into(),
            label_details: description.map(|description| CompletionItemLabelDetails {
                detail: None,
                description: Some(description.into()),
            }),
            ..Default::default()
        };
        let results = candidates(
            vec!["serialize".into(), "session".into(), "other".into()],
            Some((
                CompletionResponse::Array(vec![
                    from(None),
                    from(Some("./first")),
                    from(Some("./first")),
                    from(Some("./second")),
                ]),
                PositionEncodingKind::UTF16,
            )),
            "se",
        );
        assert_eq!(
            results
                .iter()
                .map(|item| (item.label(), item.source()))
                .collect::<Vec<_>>(),
            [
                ("serialize", None),
                ("serialize", Some("./first")),
                ("serialize", Some("./second")),
                ("session", None)
            ]
        );
        assert!(matches!(results[0], Candidate::Server(..)));
    }

    #[test]
    fn overlapping_additional_edit_is_rejected() {
        let candidate = Candidate::Server(
            Box::new(CompletionItem {
                label: "serialize".into(),
                additional_text_edits: Some(vec![TextEdit::new(
                    LspRange::new(Position::new(0, 7), Position::new(0, 8)),
                    "x".into(),
                )]),
                ..Default::default()
            }),
            PositionEncodingKind::UTF16,
        );
        assert!(completion_edits(candidate, &Buffer::new("'🚀'; ser"), 5..8).is_none());
    }

    #[gpui_kit::test]
    #[ignore = "requires OPENSTORM_TYPESCRIPT7 pointing to a native TypeScript 7 binary"]
    async fn native_typescript_completion_applies_import_as_one_undo(cx: &mut TestAppContext) {
        let root = crate::tests::temp_project("completion-ts-import");
        let path = root.join("main.ts");
        let source = "export {};\nconst icon = '🚀';\nserialize();\n";
        fs::write(&path, source).unwrap();
        fs::write(
            root.join("provider.ts"),
            "export function serializeMessage(message: string) { return message; }",
        )
        .unwrap();
        fs::write(root.join("tsconfig.json"), r#"{"include":["*.ts"]}"#).unwrap();
        cx.executor().allow_parking();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        window
            .update(&mut cx, |view, _, cx| view.open_file(path.clone(), cx))
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                let end = source[..source.rfind('(').unwrap()].chars().count();
                view.editor()
                    .unwrap()
                    .update(cx, |editor, cx| editor.select_to(end, false, cx));
            })
            .unwrap();
        cx.run_until_parked();
        cx.dispatch_action(CompleteCode);
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            cx.run_until_parked();
            if window
                .update(&mut cx, |view, _, _| view.search.picker().is_some())
                .unwrap()
            {
                break;
            }
            assert!(Instant::now() < deadline, "completion picker never opened");
            std::thread::sleep(Duration::from_millis(10));
        }
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        let modified = loop {
            cx.run_until_parked();
            let text = window
                .update(&mut cx, |view, _, cx| {
                    view.editor().unwrap().read(cx).buffer().rope().to_string()
                })
                .unwrap();
            if text != source {
                break text;
            }
            assert!(
                Instant::now() < deadline,
                "completion did not edit the document"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(modified.contains("import { serializeMessage } from \"./provider\";"));
        assert!(modified.contains("serializeMessage();"));
        cx.simulate_keystrokes("cmd-z");
        window
            .update(&mut cx, |view, _, cx| {
                assert_eq!(
                    view.editor().unwrap().read(cx).buffer().rope().to_string(),
                    source
                );
            })
            .unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), source);
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn accepting_old_completion_after_edit_leaves_newer_text_alone(cx: &mut TestAppContext) {
        let root = crate::tests::temp_project("completion-stale");
        let path = root.join("main.ts");
        fs::write(&path, "ser").unwrap();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        window
            .update(&mut cx, |view, _, cx| view.open_file(path.clone(), cx))
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                let generation = view.completion_request;
                let origin = view.editor().unwrap().update(cx, |editor, cx| {
                    editor.select_to(3, false, cx);
                    let buffer = editor.buffer();
                    let origin = CompletionOrigin {
                        editor: cx.entity_id(),
                        generation,
                        path: path.clone(),
                        prefix: 0..3,
                        source: buffer.rope().clone(),
                        version: buffer.version(),
                    };
                    drop(buffer);
                    editor.apply_replacements(&origin.source, vec![(0..1, "z".into())], cx);
                    assert_eq!(editor.caret(), 3);
                    origin
                });
                view.accept_completion(origin, Candidate::Local("serialize".into()), cx);
                assert_eq!(
                    view.editor().unwrap().read(cx).buffer().rope().to_string(),
                    "zer"
                );
            })
            .unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}
