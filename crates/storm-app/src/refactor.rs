//! Validates project edits before preview and again before committing any editor changes.

use std::{
    collections::{BTreeMap, HashMap},
    fs::File,
    io::Read as _,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use gpui_kit::{AppContext as _, Context, KeyBinding, PromptLevel, Task, Window, actions};
use storm_analysis::{ByteRange, ExtractKind};
use storm_buffer::{Buffer, Rope, Snapshot};
use storm_lsp::lsp_types::{
    DocumentChangeOperation, DocumentChanges, OneOf, PositionEncodingKind, RenameParams,
    TextDocumentEdit, TextEdit, WorkspaceEdit, request::Rename,
};
use storm_ui::PickerItem;
use storm_workspace::PaneId;

use crate::{
    MainWindow, file_move::FileMove, navigation::protocol_rope_offset, search_picker::Mode,
};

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

actions!(openstorm, [MoveFile, OptimizeImports]);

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
    movement: Option<FileMove>,
    move_sources: OpenSources,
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
    undo_move: Option<MoveUndo>,
    move_origin: Option<PathBuf>,
    move_in_flight: Option<FileMove>,
    move_preview: Option<(Arc<AtomicBool>, Task<()>)>,
    moved_disk: Option<(PathBuf, DiskText)>,
    preview_epoch: u64,
}

type DiskText = (Rope, bool);

enum MoveOperation {
    Apply(PaneId, RefactorPreview),
    Undo(DiskText, DiskText),
}

struct MoveUndo {
    movement: FileMove,
    document: OpenSource,
    disk: DiskText,
}

impl Drop for Refactoring {
    fn drop(&mut self) {
        self.cancel_move_preview();
    }
}

impl Refactoring {
    fn cancel_move_preview(&mut self) {
        if let Some((cancel, _)) = self.move_preview.take() {
            cancel.store(true, Ordering::Release);
        }
    }
}

pub(super) fn key_bindings() -> Vec<KeyBinding> {
    let context = Some(MainWindow::KEY_CONTEXT);
    vec![
        KeyBinding::new("f6", MoveFile, context),
        KeyBinding::new("ctrl-alt-o", OptimizeImports, context),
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
        let move_label = self.movement.as_ref().map(|movement| {
            let from = movement.from.strip_prefix(root).unwrap_or(&movement.from);
            let to = movement.to.strip_prefix(root).unwrap_or(&movement.to);
            format!("Move {} → {}", from.display(), to.display())
        });
        move_label
            .into_iter()
            .chain(self.files.iter().flat_map(|file| {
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
            }))
            .collect()
    }

    pub(super) fn from_bytes(
        root: &Path,
        open: &OpenSources,
        files: BTreeMap<PathBuf, Vec<(storm_analysis::Name, String)>>,
    ) -> Result<Self, String> {
        Self::from_byte_plan(root, open, files, None)
    }

    fn from_byte_plan(
        root: &Path,
        open: &OpenSources,
        mut files: storm_analysis::ImportMoveEdits,
        movement: Option<FileMove>,
    ) -> Result<Self, String> {
        if let Some(movement) = &movement {
            files.entry(movement.from.clone()).or_default();
        }
        prepare(root, open, files, movement, |source, edits| {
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
        prepare(root, open, files, None, |source, edits| {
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
    movement: Option<FileMove>,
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
        if !edits.is_empty()
            || movement
                .as_ref()
                .is_some_and(|movement| movement.from == file.path)
        {
            file.edits = edits;
            prepared.push(file);
        }
    }
    if prepared.is_empty() {
        return Err("There are no changes to apply.".into());
    }
    Ok(RefactorPreview {
        files: prepared,
        move_sources: if movement.is_some() {
            open.clone()
        } else {
            OpenSources::new()
        },
        movement,
    })
}

impl MainWindow {
    pub(super) fn dismiss_refactor_preview(&mut self) {
        self.refactoring.generation = self.refactoring.generation.wrapping_add(1);
        self.refactoring.preview = None;
        self.refactoring.move_origin = None;
        self.refactoring.cancel_move_preview();
        self.refactoring.origin = None;
        self.quick_fixes = None;
    }

    pub(super) fn refactor_ticket(&self) -> (u64, u64) {
        (self.refactoring.generation, self.refactoring.disk_epoch)
    }

    pub(super) fn refactor_files_changed(&mut self) {
        self.refactoring.disk_epoch = self.refactoring.disk_epoch.wrapping_add(1);
    }

    pub(super) fn moving_file(&self, path: &Path) -> bool {
        self.refactoring
            .move_in_flight
            .as_ref()
            .is_some_and(|movement| path == movement.from || path == movement.to)
    }

    pub(super) fn file_move_pending(&self) -> bool {
        self.refactoring.move_in_flight.is_some()
    }

    pub(super) fn moved_disk_text(&self, path: &Path) -> Option<DiskText> {
        self.refactoring
            .moved_disk
            .as_ref()
            .and_then(|(file, disk)| (file == path).then(|| disk.clone()))
    }

    pub(super) fn forget_moved_disk_text(&mut self, path: &Path) {
        if self
            .refactoring
            .moved_disk
            .as_ref()
            .is_some_and(|(file, _)| file == path)
        {
            self.refactoring.moved_disk = None;
        }
    }

    pub(super) fn optimize_imports(
        &mut self,
        _: &OptimizeImports,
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
        let path = path.to_owned();
        let Some(root) = self
            .tree
            .as_ref()
            .map(storm_workspace::ProjectTree::root)
            .or_else(|| path.parent())
            .map(Path::to_owned)
        else {
            return;
        };
        let open = self.refactor_sources(cx);
        let Some(source) = open
            .get(&path)
            .filter(|source| source.rope.len_bytes() <= 2 * 1024 * 1024)
        else {
            return;
        };
        let source = source.rope.clone();
        let pane = self.panes.active();
        self.open_search(Mode::Refactor, window, cx);
        self.set_refactor_rows(vec![PickerItem::new("Checking imports…")], cx);
        let ticket = self.refactor_ticket();
        let work = cx.background_spawn(async move {
            let edits = storm_analysis::optimize_imports(&path, &source.to_string())?;
            if edits.is_empty() {
                return Err("No unused imports to remove.".into());
            }
            let preview =
                RefactorPreview::from_bytes(&root, &open, BTreeMap::from([(path, edits)]))?;
            let labels = preview.labels(&root);
            Ok((preview, labels))
        });
        cx.spawn(async move |entity, cx| {
            let result = work.await;
            let _ = entity.update(cx, |view, cx| {
                view.finish_refactor_preview(ticket, pane, result, cx)
            });
        })
        .detach();
    }

    pub(super) fn move_file(&mut self, _: &MoveFile, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.tree.as_ref().map(storm_workspace::ProjectTree::root) else {
            return;
        };
        let Some(path) = self
            .tabs()
            .active_path()
            .filter(|path| path.starts_with(root) && storm_analysis::is_supported(path))
        else {
            return;
        };
        let path = path.to_path_buf();
        self.open_search(Mode::MovePath, window, cx);
        self.refactoring.move_origin = Some(path);
    }

    pub(super) fn build_move_preview(
        &mut self,
        input: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.refactoring.move_origin.take() else {
            return;
        };
        let Some(root) = self
            .tree
            .as_ref()
            .map(storm_workspace::ProjectTree::root)
            .map(Path::to_path_buf)
        else {
            return;
        };
        self.open_search(Mode::Refactor, window, cx);
        let movement = match FileMove::new(&root, path, input) {
            Ok(movement) => movement,
            Err(message) => {
                self.set_refactor_rows(vec![PickerItem::new(message)], cx);
                return;
            }
        };
        let open = self.refactor_sources(cx);
        let pane = self.panes.active();
        let ticket = self.refactor_ticket();
        self.set_refactor_rows(vec![PickerItem::new("Checking imports…")], cx);
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let work = cx.background_spawn(async move {
            let total: usize = open
                .iter()
                .filter(|(path, _)| path.starts_with(&root))
                .map(|(_, source)| source.rope.len_bytes())
                .sum();
            if total > MAX_BYTES {
                return Err("The open files exceed the move preview limit.".into());
            }
            let index = storm_analysis::ProjectIndex::build(&root, &stop)
                .map_err(|error| error.to_string())?;
            let overlay = open
                .iter()
                .filter(|(path, _)| path.starts_with(&root))
                .map(|(path, source)| (path.clone(), source.rope.to_string()))
                .collect();
            let edits = index.move_imports(&movement.from, &movement.to, &overlay, &stop)?;
            let preview = RefactorPreview::from_byte_plan(&root, &open, edits, Some(movement))?;
            let labels = preview.labels(&root);
            Ok((preview, labels))
        });
        let task = cx.spawn(async move |entity, cx| {
            let result = work.await;
            let _ = entity.update(cx, |view, cx| {
                view.finish_refactor_preview(ticket, pane, result, cx)
            });
        });
        self.refactoring.move_preview = Some((cancel, task));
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
        self.open_search(Mode::Rename, window, cx);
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
                    self.refactoring.preview_epoch = ticket.1;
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
        if let Some(movement) = preview.movement.clone() {
            if self.refactoring.preview_epoch != self.refactoring.disk_epoch {
                self.set_refactor_rows(
                    vec![PickerItem::new(
                        "Project files changed. Create a new preview.",
                    )],
                    cx,
                );
                return;
            }
            if let Err(message) =
                self.start_file_move(movement, MoveOperation::Apply(pane, preview), window, cx)
            {
                self.set_refactor_rows(vec![PickerItem::new(message)], cx);
            }
            return;
        }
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
        if self.refactoring.move_in_flight.is_some() {
            return Err("A file move is in progress.".into());
        }
        self.can_apply(pane, &preview, cx)?;
        self.apply_edits(pane, preview, cx);
        self.refactoring.undo_move = None;
        Ok(())
    }

    fn can_apply(
        &self,
        pane: PaneId,
        preview: &RefactorPreview,
        cx: &Context<Self>,
    ) -> Result<(), String> {
        if self.panes.tabs(pane).is_none() {
            return Err("The editor pane closed. Create a new preview.".into());
        }
        if preview.movement.is_some()
            && (preview.move_sources.len() != self.editors.len()
                || preview.move_sources.iter().any(|(path, source)| {
                    !self.editors.get(path).is_some_and(|editor| {
                        let buffer = editor.read(cx).buffer();
                        buffer.version() == source.version
                            && buffer.rope().is_instance(&source.rope)
                    })
                }))
        {
            return Err("Open files changed. Create a new preview.".into());
        }
        for file in &preview.files {
            let ready = match (self.editors.get(&file.path), &file.open) {
                (Some(editor), Some(source)) => {
                    let editor = editor.read(cx);
                    let buffer = editor.buffer();
                    editor.can_apply_edits()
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
        Ok(())
    }

    fn apply_edits(&mut self, pane: PaneId, preview: RefactorPreview, cx: &mut Context<Self>) {
        let previous = self
            .panes
            .tabs(pane)
            .and_then(|tabs| tabs.active_path())
            .map(Path::to_path_buf);
        let mut undo = Vec::new();
        for file in preview.files {
            if file.edits.is_empty() {
                continue;
            }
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
    }

    pub(super) fn undo_last_refactoring(
        &mut self,
        _: &UndoLastRefactoring,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = if let Some(undo) = &self.refactoring.undo_move {
            let movement = undo.movement.reversed();
            let current = self.editors.get(&movement.from).map(|editor| {
                let buffer = editor.read(cx).buffer();
                (buffer.rope().clone(), buffer.has_bom())
            });
            match current {
                Some(current) => self.start_file_move(
                    movement,
                    MoveOperation::Undo(undo.disk.clone(), current),
                    window,
                    cx,
                ),
                None => Err(changed(&movement.from)),
            }
        } else {
            self.undo_refactoring(cx)
        };
        if let Err(message) = result {
            let _prompt = window.prompt(PromptLevel::Info, &message, None, &["OK"], cx);
        }
    }

    pub(super) fn undo_refactoring(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        if self.refactoring.move_in_flight.is_some() || self.refactoring.undo_move.is_some() {
            return Err("Use Undo Last Refactoring to undo a file move.".into());
        }
        if self.refactoring.undo.is_empty() {
            return Err("There is no refactoring to undo.".into());
        }
        self.can_undo_edits(cx)?;
        self.undo_edits(cx);
        Ok(())
    }

    fn can_undo_edits(&self, cx: &Context<Self>) -> Result<(), String> {
        for (path, source) in &self.refactoring.undo {
            if !self.editors.get(path).is_some_and(|editor| {
                let editor = editor.read(cx);
                let buffer = editor.buffer();
                editor.can_apply_edits()
                    && buffer.can_undo_version(source.version)
                    && buffer.rope().is_instance(&source.rope)
            }) {
                return Err(changed(path));
            }
        }
        Ok(())
    }

    fn undo_edits(&mut self, cx: &mut Context<Self>) {
        for (path, source) in std::mem::take(&mut self.refactoring.undo) {
            self.editors[&path].update(cx, |editor, cx| {
                let undone = editor.undo_replacements(source.version, cx);
                assert!(undone, "preflight checked every undo group");
            });
        }
        cx.notify();
    }

    fn can_move_file(
        &self,
        movement: &FileMove,
        operation: &MoveOperation,
        cx: &Context<Self>,
    ) -> Result<(), String> {
        let Some(editor) = self
            .editors
            .get(&movement.from)
            .map(|editor| editor.read(cx))
        else {
            return Err(changed(&movement.from));
        };
        if !editor.can_apply_edits()
            || self.editors.contains_key(&movement.to)
            || self.reloading.contains_key(&movement.from)
            || self.closing_after_save.contains_key(&movement.from)
            || self
                .panes
                .all_tabs()
                .any(|tabs| tabs.has_conflict(&movement.from))
        {
            return Err(changed(&movement.from));
        }
        match operation {
            MoveOperation::Apply(pane, preview) => self.can_apply(*pane, preview, cx),
            MoveOperation::Undo(..) => {
                let expected = &self
                    .refactoring
                    .undo_move
                    .as_ref()
                    .ok_or_else(|| changed(&movement.from))?
                    .document;
                let buffer = editor.buffer();
                if buffer.version() != expected.version
                    || !buffer.rope().is_instance(&expected.rope)
                {
                    return Err(changed(&movement.from));
                }
                self.can_undo_edits(cx)
            }
        }
    }

    fn start_file_move(
        &mut self,
        movement: FileMove,
        operation: MoveOperation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.file_move_pending() {
            return Err("A file move is in progress.".into());
        }
        self.can_move_file(&movement, &operation, cx)?;
        self.editors[&movement.from].update(cx, |editor, _| editor.begin_path_move());
        self.refactoring.move_in_flight = Some(movement.clone());
        self.set_refactor_rows(vec![PickerItem::new("Moving file…")], cx);
        let generation = self.refactoring.generation;
        let source = movement.clone();
        let history = self.local_history.clone();
        let prepare = cx.background_spawn(async move {
            let verify = || check_move_disk(&source, &operation);
            let checked = match &history {
                Some(history) => history.prepare_move(&source, verify),
                None => verify().map(|(disk, _)| disk),
            };
            let result = checked.and_then(|disk| {
                let identity = source.rename(None).inspect_err(|_| {
                    if let Some(history) = &history {
                        history.cancel_move();
                    }
                })?;
                Ok((disk, identity))
            });
            (operation, result)
        });
        let history = self.local_history.clone();
        cx.spawn_in(window, async move |entity, cx| {
            let (operation, result) = prepare.await;
            let mut rollback = None;
            let failure = match result {
                Ok((disk, identity)) => {
                    rollback = Some(identity);
                    let applied = cx.update(|window, cx| {
                        entity.update(cx, |view, cx| {
                            if matches!(operation, MoveOperation::Apply(..))
                                && view.refactoring.generation != generation
                            {
                                return Err("The move preview was dismissed.".into());
                            }
                            view.can_move_file(&movement, &operation, cx)?;
                            view.finish_file_move(&movement, operation, disk, cx);
                            if view.refactoring.generation == generation
                                && view.refactor_preview_is_open()
                            {
                                view.close_search(window, cx);
                            }
                            Ok::<_, String>(())
                        })
                    });
                    match applied.ok().and_then(Result::ok) {
                        Some(Ok(())) => return,
                        Some(Err(message)) => message,
                        None => "The project window closed during the move.".to_owned(),
                    }
                }
                Err(message) => message,
            };
            let rollback_error = if let Some(identity) = rollback {
                let reverse = movement.reversed();
                cx.background_executor()
                    .spawn(async move {
                        let result = reverse.rename(Some(identity));
                        if let Some(history) = history {
                            history.cancel_move();
                        }
                        result
                    })
                    .await
                    .err()
            } else {
                None
            };
            let _ = cx.update(|window, cx| {
                entity.update(cx, |view, cx| {
                    view.refactoring.move_in_flight = None;
                    let message = if let Some(error) = rollback_error {
                        view.panes.set_conflict(&movement.from, true);
                        if let Some(editor) = view.editors.get(&movement.from) {
                            editor.update(cx, |editor, cx| editor.abort_path_move(cx));
                        }
                        format!("{failure} The file could not be moved back. {error}")
                    } else {
                        if let Some(editor) = view.editors.get(&movement.from) {
                            editor.update(cx, |editor, cx| editor.finish_path_move(None, cx));
                        }
                        failure
                    };
                    if !view.set_refactor_rows(vec![PickerItem::new(message.clone())], cx) {
                        let _prompt = window.prompt(PromptLevel::Info, &message, None, &["OK"], cx);
                    }
                })
            });
        })
        .detach();
        Ok(())
    }

    fn finish_file_move(
        &mut self,
        movement: &FileMove,
        operation: MoveOperation,
        disk: DiskText,
        cx: &mut Context<Self>,
    ) {
        let moving_forward = match operation {
            MoveOperation::Apply(pane, preview) => {
                self.apply_edits(pane, preview, cx);
                true
            }
            MoveOperation::Undo(..) => {
                self.undo_edits(cx);
                false
            }
        };
        // Changing the path can immediately start a queued save.
        self.commit_history_move(cx);
        self.move_editor_document(movement, cx);
        for (path, _) in &mut self.refactoring.undo {
            if *path == movement.from {
                *path = movement.to.clone();
            }
        }
        self.refactoring.undo_move = moving_forward.then(|| {
            let buffer = self.editors[&movement.to].read(cx).buffer();
            MoveUndo {
                movement: movement.clone(),
                disk: disk.clone(),
                document: OpenSource {
                    rope: buffer.rope().clone(),
                    version: buffer.version(),
                },
            }
        });
        self.refactoring.moved_disk = Some((movement.to.clone(), disk));
        self.apply_changes(
            &[
                storm_workspace::FileChange {
                    path: movement.from.clone(),
                    kind: storm_workspace::ChangeKind::Removed,
                },
                storm_workspace::FileChange {
                    path: movement.to.clone(),
                    kind: storm_workspace::ChangeKind::Created,
                },
            ],
            cx,
        );
        self.refactoring.move_in_flight = None;
        cx.notify();
    }
}

fn check_move_disk(
    movement: &FileMove,
    operation: &MoveOperation,
) -> Result<(DiskText, Snapshot), String> {
    match operation {
        MoveOperation::Apply(_, preview) => {
            preview.refresh_disk()?;
            let source = preview
                .files
                .iter()
                .find(|file| file.path == movement.from)
                .expect("the source file is part of every move preview");
            let disk = (source.disk.rope().clone(), source.disk.has_bom());
            Ok((disk, source.disk.text_snapshot()))
        }
        MoveOperation::Undo(prior, current) => {
            let mut remaining = MAX_BYTES;
            let buffer = read_project_file(&movement.from, &mut remaining)?;
            let disk = (buffer.rope().clone(), buffer.has_bom());
            if &disk != prior && &disk != current {
                return Err(changed(&movement.from));
            }
            Ok((disk, buffer.text_snapshot()))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, time::Instant};

    use gpui_kit::{TestAppContext, VisualTestContext};

    use super::*;

    #[gpui_kit::test]
    async fn moving_a_file_updates_imports_and_undoes_across_panes(cx: &mut TestAppContext) {
        let root = crate::tests::temp_project("move-file");
        fs::create_dir(root.join("lib")).unwrap();
        fs::create_dir(root.join("deep")).unwrap();
        let source = root.join("lib/value.ts");
        let destination = root.join("deep/renamed.ts");
        let entry = root.join("main.ts");
        let value_text = "import { helper } from './helper';\nexport const value = helper;\n";
        fs::write(&source, value_text).unwrap();
        fs::write(root.join("lib/helper.ts"), "export const helper = 1;\n").unwrap();
        fs::write(&entry, "export { value } from './lib/value.js';\n").unwrap();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        window
            .update(&mut cx, |view, _, cx| view.open_file(source.clone(), cx))
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |view, window, cx| {
                view.split_right(&crate::editor_panes::SplitVertically, window, cx);
            })
            .unwrap();

        cx.simulate_keystrokes("f6");
        window
            .update(&mut cx, |view, window, cx| {
                view.build_move_preview("deep/renamed.ts", window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, _| {
                let (_, preview) = view.refactoring.preview.as_ref().unwrap();
                assert_eq!(
                    preview.labels(&root)[0],
                    "Move lib/value.ts → deep/renamed.ts"
                );
            })
            .unwrap();
        assert!(source.exists());

        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                assert_eq!(
                    view.panes
                        .all_tabs()
                        .filter(|tabs| tabs.contains(&destination))
                        .count(),
                    2
                );
                assert_eq!(view.tabs().active_path(), Some(destination.as_path()));
                assert_eq!(
                    view.editors[&destination].read(cx).buffer().rope(),
                    "import { helper } from '../lib/helper';\nexport const value = helper;\n"
                );
                assert_eq!(
                    view.editors[&entry].read(cx).buffer().rope(),
                    "export { value } from './deep/renamed.js';\n"
                );
            })
            .unwrap();
        assert!(!source.exists());
        assert_eq!(fs::read_to_string(&destination).unwrap(), value_text);

        cx.simulate_keystrokes("ctrl-cmd-z");
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                assert_eq!(
                    view.panes
                        .all_tabs()
                        .filter(|tabs| tabs.contains(&source))
                        .count(),
                    2
                );
                assert_eq!(view.editors[&source].read(cx).buffer().rope(), value_text);
                assert_eq!(
                    view.editors[&entry].read(cx).buffer().rope(),
                    "export { value } from './lib/value.js';\n"
                );
            })
            .unwrap();
        assert!(!destination.exists());
        assert_eq!(fs::read_to_string(source).unwrap(), value_text);
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn moving_a_file_refuses_a_collision_created_after_preview(cx: &mut TestAppContext) {
        let root = crate::tests::temp_project("move-collision");
        let source = root.join("from.ts");
        let destination = root.join("to.ts");
        fs::write(&source, "export const source = 1;").unwrap();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        window
            .update(&mut cx, |view, _, cx| view.open_file(source.clone(), cx))
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes("f6");
        window
            .update(&mut cx, |view, window, cx| {
                view.build_move_preview("to.ts", window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, _| assert!(view.has_refactor_preview()))
            .unwrap();
        fs::write(&destination, "export const existing = 2;").unwrap();

        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                assert!(!view.file_move_pending());
                assert!(view.refactor_preview_is_open());
                assert!(view.refactoring.undo_move.is_none());
                assert_eq!(view.tabs().active_path(), Some(source.as_path()));
                assert_eq!(
                    view.editors[&source].read(cx).buffer().rope(),
                    "export const source = 1;"
                );
            })
            .unwrap();
        assert_eq!(
            fs::read_to_string(&source).unwrap(),
            "export const source = 1;"
        );
        assert_eq!(
            fs::read_to_string(&destination).unwrap(),
            "export const existing = 2;"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    async fn optimize_imports_previews_preserves_side_effects_and_undoes(cx: &mut TestAppContext) {
        let root = crate::tests::temp_project("optimize-imports");
        let path = root.join("demo.ts");
        let source = "import { unused } from './setup';\nimport type { Used, Spare } from './types';\nexport const value: Used = 1;\n";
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

        cx.simulate_keystrokes("ctrl-alt-o");
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                assert!(view.has_refactor_preview());
                assert_eq!(view.editor().unwrap().read(cx).buffer().rope(), source);
            })
            .unwrap();

        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                assert_eq!(
                    view.editor().unwrap().read(cx).buffer().rope(),
                    "import './setup';\nimport type { Used } from './types';\nexport const value: Used = 1;\n"
                );
                view.undo_refactoring(cx).unwrap();
                assert_eq!(view.editor().unwrap().read(cx).buffer().rope(), source);
            })
            .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), source);
        fs::remove_dir_all(root).unwrap();
    }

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
