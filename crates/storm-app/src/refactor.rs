//! Validates project edits before preview and again before committing any editor changes.

use std::{
    collections::{BTreeMap, HashMap},
    fs::File,
    io::Read as _,
    ops::Range,
    path::{Path, PathBuf},
    time::Duration,
};

use gpui_kit::{AppContext as _, Context, KeyBinding, PromptLevel, Window, actions};
use storm_analysis::{ByteRange, ExtractKind};
use storm_buffer::{Buffer, Rope};
use storm_lsp::lsp_types::{
    DocumentChangeOperation, DocumentChanges, OneOf, PositionEncodingKind, RenameParams,
    TextDocumentEdit, TextEdit, WorkspaceEdit, request::Rename,
};
use storm_ui::PickerItem;
use storm_workspace::PaneId;

use crate::{MainWindow, navigation::protocol_rope_offset, search_picker::Mode};

actions!(
    openstorm,
    [
        RenameSymbol,
        ExtractVariable,
        ExtractFunction,
        UndoLastRefactoring
    ]
);

const MAX_FILES: usize = 64;
const MAX_EDITS: usize = 4096;
const MAX_BYTES: usize = 16 * 1024 * 1024;

type TextChanges = Vec<(Range<usize>, String)>;
pub(super) type OpenSources = HashMap<PathBuf, OpenSource>;

#[derive(Clone)]
pub(super) struct OpenSource {
    pub(super) rope: Rope,
    version: u64,
}

pub(super) struct PreparedFile {
    path: PathBuf,
    disk: Buffer,
    open: Option<OpenSource>,
    edits: TextChanges,
}

pub(super) struct RefactorPreview {
    files: Vec<PreparedFile>,
}

enum NamedOperation {
    Rename(usize),
    Extract(ByteRange, ExtractKind),
}

#[derive(Default)]
pub(super) struct Refactoring {
    undo: Vec<(PathBuf, OpenSource)>,
    origin: Option<(PathBuf, OpenSource, NamedOperation)>,
    preview: Option<(PaneId, RefactorPreview)>,
    generation: u64,
    disk_epoch: u64,
}

pub(super) fn key_bindings() -> Vec<KeyBinding> {
    let context = Some(MainWindow::KEY_CONTEXT);
    vec![
        KeyBinding::new("shift-f6", RenameSymbol, context),
        KeyBinding::new("alt-cmd-v", ExtractVariable, context),
        KeyBinding::new("alt-cmd-m", ExtractFunction, context),
        KeyBinding::new("ctrl-cmd-z", UndoLastRefactoring, context),
    ]
}

impl PreparedFile {
    fn source(&self) -> &Rope {
        self.open
            .as_ref()
            .map_or_else(|| self.disk.rope(), |source| &source.rope)
    }
}

impl RefactorPreview {
    /// A preview row describes the exact source line and the old and new spelling.
    pub(super) fn labels(&self, root: &Path) -> Vec<String> {
        self.files
            .iter()
            .flat_map(|file| {
                let path = file.path.strip_prefix(root).unwrap_or(&file.path);
                let source = file.source();
                file.edits.iter().map(move |(range, text)| {
                    let original = source
                        .slice(range.clone())
                        .chars()
                        .take(80)
                        .collect::<String>();
                    let before = original.split_whitespace().collect::<Vec<_>>().join(" ");
                    let after = text.chars().take(80).collect::<String>();
                    let after = after.split_whitespace().collect::<Vec<_>>().join(" ");
                    let line = source.char_to_line(range.start) + 1;
                    format!("{}:{line}  {before} → {after}", path.display())
                })
            })
            .collect()
    }

    pub(super) fn from_bytes(
        root: &Path,
        open: &OpenSources,
        files: BTreeMap<PathBuf, Vec<(storm_analysis::Name, String)>>,
    ) -> Result<Self, String> {
        prepare(root, open, files, |source, edits| {
            edits
                .into_iter()
                .map(|(name, replacement)| {
                    let start = name.range.start as usize;
                    let end = name.range.end as usize;
                    if start > end || end > source.len_bytes() {
                        return None;
                    }
                    let range = source.byte_to_char(start)..source.byte_to_char(end);
                    (source.char_to_byte(range.start) == start
                        && source.char_to_byte(range.end) == end
                        && source.slice(range.clone()) == name.text.as_str())
                    .then_some((range, replacement))
                })
                .collect()
        })
    }

    pub(super) fn from_protocol(
        root: &Path,
        open: &OpenSources,
        workspace: WorkspaceEdit,
        encoding: &PositionEncodingKind,
    ) -> Result<Self, String> {
        let mut files = BTreeMap::new();
        let invalid = "The language server returned an unsupported workspace edit.";
        let mut insert = |uri, edits| {
            let path = storm_lsp::file_path(&uri).ok_or(invalid)?;
            if files.insert(path, edits).is_some() {
                return Err(invalid);
            }
            Ok(())
        };
        match (workspace.changes, workspace.document_changes) {
            (Some(changes), None) => {
                for (uri, edits) in changes {
                    insert(uri, edits)?;
                }
            }
            (None, Some(documents)) => {
                let documents = match documents {
                    DocumentChanges::Edits(edits) => edits,
                    DocumentChanges::Operations(operations) => operations
                        .into_iter()
                        .map(|operation| match operation {
                            DocumentChangeOperation::Edit(document) => Ok(document),
                            DocumentChangeOperation::Op(_) => Err(invalid),
                        })
                        .collect::<Result<Vec<_>, _>>()?,
                };
                for TextDocumentEdit {
                    text_document,
                    edits,
                } in documents
                {
                    // Versioned and annotated edits were not negotiated when starting the server.
                    if text_document.version.is_some() {
                        return Err(invalid.into());
                    }
                    let edits = edits
                        .into_iter()
                        .map(|edit| match edit {
                            OneOf::Left(edit) => Ok(edit),
                            OneOf::Right(_) => Err(invalid),
                        })
                        .collect::<Result<Vec<TextEdit>, _>>()?;
                    insert(text_document.uri, edits)?;
                }
            }
            _ => return Err(invalid.into()),
        }
        prepare(root, open, files, |source, edits| {
            edits
                .into_iter()
                .map(|edit| {
                    let start = protocol_rope_offset(source, edit.range.start, encoding)?;
                    let end = protocol_rope_offset(source, edit.range.end, encoding)?;
                    (start <= end).then_some((start..end, edit.new_text))
                })
                .collect()
        })
    }

    pub(super) fn refresh_disk(&self) -> Result<(), String> {
        let mut remaining = MAX_BYTES;
        for file in &self.files {
            let disk = read_project_file(&file.path, &mut remaining)?;
            if disk.has_bom() != file.disk.has_bom() || disk.rope() != file.disk.rope() {
                return Err(changed(&file.path));
            }
        }
        Ok(())
    }
}

fn changed(path: &Path) -> String {
    format!("{} changed. Create a new preview.", path.display())
}

fn read_project_file(path: &Path, remaining: &mut usize) -> Result<Buffer, String> {
    let mut read = || -> std::io::Result<Buffer> {
        if path.canonicalize()? != path {
            return Err(std::io::Error::other("the file path changed"));
        }
        let file = File::open(path)?;
        if !file.metadata()?.is_file() {
            return Err(std::io::Error::other("expected a regular file"));
        }
        let mut bytes = Vec::new();
        file.take(*remaining as u64 + 1).read_to_end(&mut bytes)?;
        *remaining = remaining
            .checked_sub(bytes.len())
            .ok_or_else(|| std::io::Error::other("the preview exceeds 16 MB"))?;
        Buffer::from_bytes(&bytes)
    };
    read().map_err(|error| format!("Could not read {}. {error}", path.display()))
}

fn prepare<T>(
    root: &Path,
    open: &OpenSources,
    files: BTreeMap<PathBuf, Vec<T>>,
    convert: impl Fn(&Rope, Vec<T>) -> Option<TextChanges>,
) -> Result<RefactorPreview, String> {
    if files.len() > MAX_FILES || files.values().map(Vec::len).sum::<usize>() > MAX_EDITS {
        return Err("The refactoring exceeds the preview limit.".into());
    }
    let mut remaining = MAX_BYTES;
    let mut prepared = Vec::new();
    for (path, changes) in files {
        if !path.starts_with(root) || !storm_analysis::is_supported(&path) {
            return Err("An edit targets a file outside this project's source files.".into());
        }
        let disk = read_project_file(&path, &mut remaining)?;
        let open = open.get(&path).cloned();
        let mut file = PreparedFile {
            path,
            disk,
            open,
            edits: Vec::new(),
        };
        let source = file.source();
        let mut edits = convert(source, changes).ok_or_else(|| changed(&file.path))?;
        edits.retain(|(range, text)| source.slice(range.clone()) != text.as_str());
        edits.sort_by_key(|(range, _)| (range.start, range.end));
        edits.dedup();
        if edits.windows(2).any(|pair| {
            let left = &pair[0].0;
            let right = &pair[1].0;
            left.end > right.start || left.start == right.start
        }) {
            return Err("The refactoring contains overlapping edits.".into());
        }
        if !edits.is_empty() {
            file.edits = edits;
            prepared.push(file);
        }
    }
    if prepared.is_empty() {
        return Err("There are no changes to apply.".into());
    }
    Ok(RefactorPreview { files: prepared })
}

impl MainWindow {
    pub(super) fn dismiss_refactor_preview(&mut self) {
        self.refactoring.generation = self.refactoring.generation.wrapping_add(1);
        self.refactoring.preview = None;
        self.refactoring.origin = None;
        self.quick_fixes = None;
    }

    pub(super) fn refactor_ticket(&self) -> (u64, u64) {
        (self.refactoring.generation, self.refactoring.disk_epoch)
    }

    pub(super) fn refactor_files_changed(&mut self) {
        self.refactoring.disk_epoch = self.refactoring.disk_epoch.wrapping_add(1);
    }

    pub(super) fn rename_symbol(
        &mut self,
        _: &RenameSymbol,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.begin_named_refactoring(None, window, cx);
    }

    pub(super) fn extract_variable(
        &mut self,
        _: &ExtractVariable,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.begin_named_refactoring(Some(ExtractKind::Variable), window, cx);
    }

    pub(super) fn extract_function(
        &mut self,
        _: &ExtractFunction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.begin_named_refactoring(Some(ExtractKind::Function), window, cx);
    }

    fn begin_named_refactoring(
        &mut self,
        extract: Option<ExtractKind>,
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
        let editor = editor.read(cx);
        let buffer = editor.buffer();
        if buffer.rope().len_bytes() > 2 * 1024 * 1024 {
            return;
        }
        let operation = if let Some(kind) = extract {
            let range = editor.selection();
            if range.is_empty() {
                drop(buffer);
                let _prompt = window.prompt(
                    PromptLevel::Info,
                    "Select a JavaScript or TypeScript expression to extract.",
                    None,
                    &["OK"],
                    cx,
                );
                return;
            }
            NamedOperation::Extract(
                buffer.rope().char_to_byte(range.start) as u32
                    ..buffer.rope().char_to_byte(range.end) as u32,
                kind,
            )
        } else {
            NamedOperation::Rename(buffer.rope().char_to_byte(editor.caret()))
        };
        let source = OpenSource {
            rope: buffer.rope().clone(),
            version: buffer.version(),
        };
        drop(buffer);
        let path = path.to_owned();
        self.open_search(Mode::RefactorName, window, cx);
        self.refactoring.origin = Some((path, source, operation));
    }

    pub(super) fn build_named_refactor_preview(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((path, source, operation)) = self.refactoring.origin.take() else {
            return;
        };
        let Some(root) = self
            .tree
            .as_ref()
            .map(storm_workspace::ProjectTree::root)
            .or_else(|| path.parent())
            .map(Path::to_owned)
        else {
            return;
        };
        let pane = self.panes.active();
        let open = self.refactor_sources(cx);
        self.open_search(Mode::Refactor, window, cx);
        let generation = self.refactoring.generation.wrapping_add(1);
        self.refactoring.generation = generation;
        self.refactoring.preview = None;
        if !open.get(&path).is_some_and(|open| {
            open.version == source.version && open.rope.is_instance(&source.rope)
        }) {
            self.set_refactor_rows(vec![PickerItem::new(changed(&path))], cx);
            return;
        }
        if !storm_analysis::valid_rename_name(&name) {
            self.set_refactor_rows(
                vec![PickerItem::new(
                    "Enter a valid JavaScript or TypeScript identifier.",
                )],
                cx,
            );
            return;
        }
        let (progress, server_position) = match &operation {
            NamedOperation::Rename(byte) => ("Preparing rename…", Some(*byte)),
            NamedOperation::Extract(..) => ("Preparing extraction…", None),
        };
        self.set_refactor_rows(vec![PickerItem::new(progress)], cx);
        let epoch = self.refactoring.disk_epoch;
        let local_path = path.clone();
        let local_name = name.clone();
        let local = cx.background_spawn(async move {
            let text = source.rope.to_string();
            match operation {
                NamedOperation::Rename(byte) => {
                    storm_analysis::rename_binding(&local_path, &text, byte as u32, &local_name)
                }
                NamedOperation::Extract(range, kind) => {
                    storm_analysis::extract_expression(&local_path, &text, range, &local_name, kind)
                        .map(Some)
                }
            }
        });
        cx.spawn_in(window, async move |entity, cx| {
            let result = match local.await {
                Ok(Some(edits)) => {
                    cx.background_executor()
                        .spawn({
                            let root = root.clone();
                            async move {
                                RefactorPreview::from_bytes(
                                    &root,
                                    &open,
                                    BTreeMap::from([(path, edits)]),
                                )
                            }
                        })
                        .await
                }
                Ok(None) => {
                    let request = cx
                        .update(|_, cx| {
                            entity.update(cx, |view, cx| {
                                let byte = server_position?;
                                if view.refactoring.generation != generation
                                    || view.refactoring.disk_epoch != epoch
                                {
                                    return None;
                                }
                                view.request_language::<Rename>(
                                    path,
                                    byte,
                                    |position| RenameParams {
                                        text_document_position: position,
                                        new_name: name,
                                        work_done_progress_params: Default::default(),
                                    },
                                    cx,
                                )
                            })
                        })
                        .ok()
                        .and_then(Result::ok)
                        .flatten();
                    if let Some(request) = request {
                        cx.background_executor()
                            .spawn({
                                let root = root.clone();
                                async move {
                                    let (request, encoding) = request
                                        .await
                                        .map_err(|_| {
                                            "The TypeScript request was interrupted.".to_owned()
                                        })?
                                        .map_err(|error| error.to_string())?;
                                    let edit = request
                                        .wait(Duration::from_secs(5))
                                        .map_err(|error| error.to_string())?
                                        .ok_or_else(|| {
                                            "TypeScript found no rename for this symbol.".to_owned()
                                        })?;
                                    RefactorPreview::from_protocol(&root, &open, edit, &encoding)
                                }
                            })
                            .await
                    } else {
                        Err("This symbol needs a running TypeScript language server.".into())
                    }
                }
                Err(message) => Err(message.into()),
            };
            let result = result.map(|preview| {
                let labels = preview.labels(&root);
                (preview, labels)
            });
            let _ = cx.update(|_, cx| {
                entity.update(cx, |view, cx| {
                    view.finish_refactor_preview((generation, epoch), pane, result, cx);
                })
            });
        })
        .detach();
    }

    pub(super) fn finish_refactor_preview(
        &mut self,
        ticket: (u64, u64),
        pane: PaneId,
        result: Result<(RefactorPreview, Vec<String>), String>,
        cx: &mut Context<Self>,
    ) {
        if self.refactoring.generation != ticket.0 {
            return;
        }
        if self.refactoring.disk_epoch != ticket.1 {
            self.set_refactor_rows(
                vec![PickerItem::new(
                    "Project files changed. Create a new preview.",
                )],
                cx,
            );
            return;
        }
        match result {
            Ok((preview, labels)) => {
                let rows =
                    std::iter::once(PickerItem::new(format!("Apply {} edits", labels.len())))
                        .chain(labels.into_iter().map(PickerItem::new))
                        .collect();
                if self.set_refactor_rows(rows, cx) {
                    self.refactoring.preview = Some((pane, preview));
                }
            }
            Err(message) => {
                self.set_refactor_rows(vec![PickerItem::new(message)], cx);
            }
        }
    }

    pub(super) fn confirm_refactor_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((pane, preview)) = self.refactoring.preview.take() else {
            return;
        };
        self.set_refactor_rows(vec![PickerItem::new("Checking affected files…")], cx);
        let generation = self.refactoring.generation;
        let check = cx.background_spawn(async move { preview.refresh_disk().map(|()| preview) });
        cx.spawn_in(window, async move |entity, cx| {
            let result = check.await;
            let _ = cx.update(|window, cx| {
                entity.update(cx, |view, cx| {
                    if view.refactoring.generation != generation || !view.refactor_preview_is_open()
                    {
                        return;
                    }
                    match result.and_then(|preview| view.apply_refactoring(pane, preview, cx)) {
                        Ok(()) => view.close_search(window, cx),
                        Err(message) => {
                            view.set_refactor_rows(vec![PickerItem::new(message)], cx);
                        }
                    }
                })
            });
        })
        .detach();
    }

    #[cfg(test)]
    pub(super) fn has_refactor_preview(&self) -> bool {
        self.refactoring.preview.is_some()
    }

    pub(super) fn refactor_sources(&self, cx: &Context<Self>) -> OpenSources {
        self.editors
            .iter()
            .map(|(path, editor)| {
                let buffer = editor.read(cx).buffer();
                (
                    path.clone(),
                    OpenSource {
                        rope: buffer.rope().clone(),
                        version: buffer.version(),
                    },
                )
            })
            .collect()
    }

    pub(super) fn apply_refactoring(
        &mut self,
        pane: PaneId,
        preview: RefactorPreview,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.panes.tabs(pane).is_none() {
            return Err("The editor pane closed. Create a new preview.".into());
        }
        for file in &preview.files {
            let ready = match (self.editors.get(&file.path), &file.open) {
                (Some(editor), Some(source)) => {
                    let editor = editor.read(cx);
                    let buffer = editor.buffer();
                    !editor.is_saving()
                        && buffer.version() == source.version
                        && buffer.rope().is_instance(&source.rope)
                        && buffer.replacements_fit_history(&file.edits)
                }
                (None, None) => file.disk.replacements_fit_history(&file.edits),
                _ => false,
            };
            if !ready
                || self.reloading.contains_key(&file.path)
                || self
                    .panes
                    .all_tabs()
                    .any(|tabs| tabs.has_conflict(&file.path))
            {
                return Err(changed(&file.path));
            }
        }
        let previous = self
            .panes
            .tabs(pane)
            .and_then(|tabs| tabs.active_path())
            .map(Path::to_path_buf);
        let mut undo = Vec::new();
        for file in preview.files {
            let source = file.source().clone();
            if file.open.is_none() {
                self.add_tab(pane, file.path.clone(), file.disk, cx);
            }
            let snapshot = self.editors[&file.path].update(cx, |editor, cx| {
                let applied = editor.apply_replacements(&source, file.edits, cx);
                assert!(
                    applied,
                    "preflight checked every replacement range and document"
                );
                let buffer = editor.buffer();
                OpenSource {
                    rope: buffer.rope().clone(),
                    version: buffer.version(),
                }
            });
            undo.push((file.path, snapshot));
        }
        self.refactoring.undo = undo;
        if let Some(path) = previous
            && self.tabs().active_path() != Some(&path)
        {
            self.activate_file(pane, path, cx);
        }
        Ok(())
    }

    pub(super) fn undo_last_refactoring(
        &mut self,
        _: &UndoLastRefactoring,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(message) = self.undo_refactoring(cx) {
            let _prompt = window.prompt(PromptLevel::Info, &message, None, &["OK"], cx);
        }
    }

    pub(super) fn undo_refactoring(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        if self.refactoring.undo.is_empty() {
            return Err("There is no refactoring to undo.".into());
        }
        for (path, source) in &self.refactoring.undo {
            if !self.editors.get(path).is_some_and(|editor| {
                let editor = editor.read(cx);
                let buffer = editor.buffer();
                !editor.is_saving()
                    && buffer.can_undo_version(source.version)
                    && buffer.rope().is_instance(&source.rope)
            }) {
                return Err(changed(path));
            }
        }
        for (path, source) in std::mem::take(&mut self.refactoring.undo) {
            self.editors[&path].update(cx, |editor, cx| {
                let undone = editor.undo_replacements(source.version, cx);
                assert!(undone, "preflight checked every undo group");
            });
        }
        cx.notify();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, time::Instant};

    use gpui_kit::{TestAppContext, VisualTestContext};

    use super::*;

    #[gpui_kit::test]
    async fn extract_variable_previews_applies_and_undoes_without_saving(cx: &mut TestAppContext) {
        let root = crate::tests::temp_project("extract-variable");
        let path = root.join("demo.ts");
        let source = "const icon = '🚀';\nconst result = 21 * 2;\n";
        fs::write(&path, source).unwrap();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        window
            .update(&mut cx, |view, _, cx| view.open_file(path.clone(), cx))
            .unwrap();
        cx.run_until_parked();
        let start = source[..source.find("21").unwrap()].chars().count();
        window
            .update(&mut cx, |view, _, cx| {
                view.editor().unwrap().update(cx, |editor, cx| {
                    editor.select_to(start, false, cx);
                    editor.select_to(start + "21 * 2".len(), true, cx);
                });
            })
            .unwrap();
        cx.simulate_keystrokes("alt-cmd-v a n s w e r enter");
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                let (_, preview) = view
                    .refactoring
                    .preview
                    .as_ref()
                    .expect("extraction preview");
                assert_eq!(
                    preview.labels(&root),
                    [
                        "demo.ts:2   → const answer = (21 * 2);",
                        "demo.ts:2  21 * 2 → answer",
                    ]
                );
                assert_eq!(
                    view.editor().unwrap().read(cx).buffer().rope().to_string(),
                    source
                );
            })
            .unwrap();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                assert_eq!(
                    view.editor().unwrap().read(cx).buffer().rope().to_string(),
                    "const icon = '🚀';\nconst answer = (21 * 2);\nconst result = answer;\n"
                );
                view.undo_refactoring(cx).unwrap();
                assert_eq!(
                    view.editor().unwrap().read(cx).buffer().rope().to_string(),
                    source
                );
            })
            .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), source);
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn staged_edits_reject_a_stale_buffer_and_undo_both_files(cx: &mut TestAppContext) {
        let root = crate::tests::temp_project("refactor-stale");
        let first = root.join("first.ts");
        let second = root.join("second.ts");
        let source = "const value = '🚀';";
        fs::write(&first, source).unwrap();
        fs::write(&second, source).unwrap();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        window
            .update(&mut cx, |view, _, cx| view.open_file(second.clone(), cx))
            .unwrap();
        cx.run_until_parked();
        let plans = || {
            [first.clone(), second.clone()]
                .into_iter()
                .map(|path| {
                    (
                        path,
                        vec![(
                            storm_analysis::Name {
                                text: "value".into(),
                                range: 6..11,
                            },
                            "renamed".into(),
                        )],
                    )
                })
                .collect()
        };
        window
            .update(&mut cx, |view, _, cx| {
                let pane = view.panes.active();
                let invalid =
                    RefactorPreview::from_bytes(&root, &view.refactor_sources(cx), plans())
                        .unwrap();
                let editor = view.editors[&second].clone();
                editor.update(cx, |editor, cx| {
                    let rope = editor.buffer().rope().clone();
                    assert!(editor.apply_replacements(
                        &rope,
                        vec![(0..0, "// modified\n".into())],
                        cx
                    ));
                });
                assert!(view.apply_refactoring(pane, invalid, cx).is_err());
                assert!(!view.editors.contains_key(&first));
                assert_eq!(fs::read_to_string(&first).unwrap(), source);

                let source = editor.read(cx).buffer().rope().clone();
                let rename = |offset| {
                    (
                        storm_analysis::Name {
                            text: "value".into(),
                            range: offset..offset + 5,
                        },
                        "renamed".into(),
                    )
                };
                let staged = RefactorPreview::from_bytes(
                    &root,
                    &view.refactor_sources(cx),
                    BTreeMap::from([
                        (first.clone(), vec![rename(6)]),
                        (second.clone(), vec![rename(18)]),
                    ]),
                )
                .unwrap();
                staged.refresh_disk().unwrap();
                assert_eq!(
                    staged.labels(&root),
                    [
                        "first.ts:1  value → renamed",
                        "second.ts:2  value → renamed"
                    ]
                );
                view.apply_refactoring(pane, staged, cx).unwrap();
                assert_eq!(
                    view.editors[&first].read(cx).buffer().rope().to_string(),
                    "const renamed = '🚀';"
                );
                assert_eq!(
                    view.editors[&second].read(cx).buffer().rope().to_string(),
                    "// modified\nconst renamed = '🚀';"
                );
                view.undo_refactoring(cx).unwrap();
                assert_eq!(
                    view.editors[&first].read(cx).buffer().rope().to_string(),
                    "const value = '🚀';"
                );
                assert_eq!(
                    view.editors[&second].read(cx).buffer().rope().to_string(),
                    source.to_string()
                );
            })
            .unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    #[ignore = "requires OPENSTORM_TYPESCRIPT7 pointing to a native TypeScript 7 binary"]
    async fn native_typescript_member_rename_previews_then_applies(cx: &mut TestAppContext) {
        let root = crate::tests::temp_project("rename-member");
        let path = root.join("member.ts");
        let source = "const icon = '🚀'; const ship = { launch() {} }; ship.launch();";
        fs::write(&path, source).unwrap();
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
        let offset = source[..source.rfind("launch").unwrap()].chars().count();
        window
            .update(&mut cx, |view, _, cx| {
                view.editor()
                    .unwrap()
                    .update(cx, |editor, cx| editor.select_to(offset, false, cx));
            })
            .unwrap();
        cx.simulate_keystrokes("shift-f6 d e p a r t enter");
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            cx.run_until_parked();
            let preview = window
                .update(&mut cx, |view, _, cx| {
                    assert_eq!(
                        view.editor().unwrap().read(cx).buffer().rope().to_string(),
                        source
                    );
                    view.refactoring
                        .preview
                        .as_ref()
                        .map(|(_, preview)| preview.labels(&root))
                })
                .unwrap();
            if let Some(preview) = preview {
                assert_eq!(
                    preview,
                    [
                        "member.ts:1  launch → depart",
                        "member.ts:1  launch → depart"
                    ]
                );
                break;
            }
            assert!(
                Instant::now() < deadline,
                "TypeScript rename did not make a preview"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                assert_eq!(
                    view.editor().unwrap().read(cx).buffer().rope().to_string(),
                    source.replace("launch", "depart")
                );
            })
            .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), source);
        fs::remove_dir_all(root).unwrap();
    }
}
