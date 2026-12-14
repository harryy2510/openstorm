use std::{collections::BTreeMap, path::PathBuf, time::Duration};

use gpui_kit::{AppContext as _, Context, Entity, KeyBinding, Window, actions};
use storm_buffer::Rope;
use storm_editor::Editor;
use storm_lsp::lsp_types::{
    Documentation, Hover, HoverContents, HoverParams, InlayHint, InlayHintLabel, InlayHintParams,
    MarkedString, Position, Range, SignatureHelp, SignatureHelpParams, TextDocumentIdentifier,
    TextDocumentPositionParams,
    request::{HoverRequest, InlayHintRequest, Request, SignatureHelpRequest},
};

use crate::MainWindow;

actions!(
    openstorm,
    [QuickDocumentation, ParameterInfo, ShowInlayHints]
);

const IO_TIMEOUT: Duration = Duration::from_secs(3);

pub(super) fn key_bindings() -> Vec<KeyBinding> {
    let context = Some(MainWindow::KEY_CONTEXT);
    vec![
        KeyBinding::new("f1", QuickDocumentation, context),
        KeyBinding::new("ctrl-shift-space", ParameterInfo, context),
        KeyBinding::new("ctrl-shift-i", ShowInlayHints, context),
    ]
}

struct DocumentView {
    path: PathBuf,
    editor: Entity<Editor>,
    source: Rope,
    caret: usize,
    version: u64,
}

impl DocumentView {
    fn current(&self, view: &MainWindow, cx: &Context<MainWindow>, require_caret: bool) -> bool {
        view.tabs().active_path() == Some(&self.path)
            && view.editor().is_some_and(|editor| editor == &self.editor)
            && {
                let editor = self.editor.read(cx);
                let buffer = editor.buffer();
                (!require_caret || editor.caret() == self.caret)
                    && buffer.version() == self.version
                    && buffer.rope().is_instance(&self.source)
            }
    }
}

impl MainWindow {
    fn type_document(&self, cx: &Context<Self>) -> Option<DocumentView> {
        let path = self.tabs().active_path()?.to_path_buf();
        let editor = self.editor()?.clone();
        let view = editor.read(cx);
        let caret = view.caret();
        let buffer = view.buffer();
        let source = buffer.rope().clone();
        let version = buffer.version();
        drop(buffer);
        Some(DocumentView {
            path,
            editor,
            source,
            caret,
            version,
        })
    }

    pub(super) fn quick_documentation(
        &mut self,
        _: &QuickDocumentation,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_type_card::<HoverRequest>(
            |position| HoverParams {
                text_document_position_params: position,
                work_done_progress_params: Default::default(),
            },
            |response| response.map(hover_text),
            cx,
        );
    }

    pub(super) fn parameter_info(
        &mut self,
        _: &ParameterInfo,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_type_card::<SignatureHelpRequest>(
            |position| SignatureHelpParams {
                text_document_position_params: position,
                work_done_progress_params: Default::default(),
                context: None,
            },
            |response| response.and_then(signature_text),
            cx,
        );
    }

    fn show_type_card<R: Request>(
        &mut self,
        params: impl FnOnce(TextDocumentPositionParams) -> R::Params + Send + 'static,
        text: impl FnOnce(R::Result) -> Option<String> + Send + 'static,
        cx: &mut Context<Self>,
    ) where
        R::Result: Send + 'static,
    {
        let Some(document) = self.type_document(cx) else {
            return;
        };
        let Some(response) = self.request_language::<R>(
            document.path.clone(),
            document.source.char_to_byte(document.caret),
            params,
            cx,
        ) else {
            return;
        };
        self.type_card_request = self.type_card_request.wrapping_add(1);
        let generation = self.type_card_request;
        let work = cx.background_spawn(async move {
            let (request, _) = response.await.ok()?.ok()?;
            let text = text(request.wait(IO_TIMEOUT).ok()?)?;
            Some(bounded_text(&text, 10, 112))
        });
        cx.spawn(async move |entity, cx| {
            let Some(text) = work.await.filter(|text| !text.is_empty()) else {
                return;
            };
            let _ = entity.update(cx, |view, cx| {
                if view.type_card_request == generation && document.current(view, cx, true) {
                    document.editor.update(cx, |editor, cx| {
                        editor.show_type_information(document.source, document.caret, text, cx);
                    });
                }
            });
        })
        .detach();
    }

    pub(super) fn show_inlay_hints(
        &mut self,
        _: &ShowInlayHints,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = self.type_document(cx) else {
            return;
        };
        let caret_line = document.source.char_to_line(document.caret);
        let first = caret_line.saturating_sub(100);
        let last = (caret_line + 100).min(document.source.len_lines() - 1);
        let source = document.source.clone();
        let Some(response) = self.request_language_document(
            document.path.clone(),
            move |session, path| {
                let final_line = source.line(last);
                let breaks = final_line
                    .chars_at(final_line.len_chars())
                    .reversed()
                    .take(2)
                    .take_while(|ch| matches!(ch, '\r' | '\n'))
                    .count();
                let final_line = final_line.slice(..final_line.len_chars() - breaks);
                let column = match session.position_encoding().as_str() {
                    "utf-8" => final_line.len_bytes(),
                    "utf-32" => final_line.len_chars(),
                    _ => final_line.len_utf16_cu(),
                };
                session.request::<InlayHintRequest>(path, |uri| InlayHintParams {
                    text_document: TextDocumentIdentifier::new(uri),
                    work_done_progress_params: Default::default(),
                    range: Range::new(
                        Position::new(first as u32, 0),
                        Position::new(last as u32, column as u32),
                    ),
                })
            },
            cx,
        ) else {
            return;
        };
        self.inlay_hint_request = self.inlay_hint_request.wrapping_add(1);
        let generation = self.inlay_hint_request;
        let work = cx.background_spawn(async move {
            let (request, _) = response.await.ok()?.ok()?;
            Some(hint_lines(
                request.wait(IO_TIMEOUT).ok()?.unwrap_or_default(),
                first..=last,
            ))
        });
        cx.spawn(async move |entity, cx| {
            let Some(hints) = work.await else { return };
            let _ = entity.update(cx, |view, cx| {
                if view.inlay_hint_request == generation && document.current(view, cx, false) {
                    document.editor.update(cx, |editor, cx| {
                        editor.show_inlay_hints(document.source, hints, cx);
                    });
                }
            });
        })
        .detach();
    }
}

fn hover_text(hover: Hover) -> String {
    fn marked(value: MarkedString) -> String {
        match value {
            MarkedString::String(text) => text,
            MarkedString::LanguageString(marked) => marked.value,
        }
    }
    match hover.contents {
        HoverContents::Scalar(value) => marked(value),
        HoverContents::Array(values) => values
            .into_iter()
            .take(10)
            .map(marked)
            .collect::<Vec<_>>()
            .join("\n"),
        HoverContents::Markup(markup) => markup.value,
    }
}

fn signature_text(help: SignatureHelp) -> Option<String> {
    let signature = help
        .signatures
        .get(help.active_signature.unwrap_or_default() as usize)
        .or_else(|| help.signatures.first())?;
    let active = signature
        .active_parameter
        .or(help.active_parameter)
        .unwrap_or_default() as usize;
    let parameter_doc = signature
        .parameters
        .as_ref()
        .and_then(|params| params.get(active))
        .and_then(|parameter| parameter.documentation.as_ref());
    let documentation = parameter_doc.or(signature.documentation.as_ref());
    let mut label = bounded_text(&signature.label, 3, 112);
    if let Some(documentation) = documentation {
        label.push('\n');
        let documentation = match documentation {
            Documentation::String(text) => text,
            Documentation::MarkupContent(markup) => &markup.value,
        };
        label.push_str(&bounded_text(documentation, 7, 112));
    }
    Some(label)
}

fn hint_lines(
    mut hints: Vec<InlayHint>,
    range: std::ops::RangeInclusive<usize>,
) -> BTreeMap<usize, String> {
    hints.sort_by_key(|hint| hint.position);
    let mut lines = BTreeMap::<usize, String>::new();
    for hint in hints
        .into_iter()
        .filter(|hint| range.contains(&(hint.position.line as usize)))
        .take(256)
    {
        let text = match hint.label {
            InlayHintLabel::String(text) => bounded_text(&text, 1, 80),
            InlayHintLabel::LabelParts(parts) => parts
                .iter()
                .flat_map(|part| part.value.chars())
                .take(80)
                .collect(),
        };
        if !text.trim().is_empty() {
            let line = lines.entry(hint.position.line as usize).or_default();
            if line.len() < 160 {
                if !line.is_empty() {
                    line.push_str("   ");
                }
                line.push_str(text.trim());
            }
        }
    }
    lines
}

fn bounded_text(text: &str, lines: usize, columns: usize) -> String {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("```"))
        .take(lines)
        .map(|line| {
            let mut chars = line.chars().filter(|ch| !ch.is_control());
            let mut line: String = chars.by_ref().take(columns).collect();
            if chars.next().is_some() {
                line.push('…');
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}
