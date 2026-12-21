use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use gpui_kit::{AppContext as _, Context, EntityId, KeyBinding, Task, Window, actions};
use storm_analysis::{Name, SymbolLocation};
use storm_buffer::{Buffer, Point, Rope};
use storm_lsp::lsp_types::{
    GotoDefinitionParams, GotoDefinitionResponse, Location, PartialResultParams, Position,
    PositionEncodingKind, ReferenceContext, ReferenceParams, Uri, WorkDoneProgressParams,
    request::{GotoDefinition, References},
};

use crate::{EditorLocation, MainWindow};

actions!(
    openstorm,
    [GoToDefinition, FindUsages, NavigateBack, NavigateForward]
);

const MAX_SOURCE_BYTES: usize = 2 * 1024 * 1024;
const MAX_HISTORY: usize = 64;
const MAX_RESULTS: usize = 1000;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);

pub(super) fn key_bindings() -> Vec<KeyBinding> {
    let context = Some(MainWindow::KEY_CONTEXT);
    vec![
        KeyBinding::new("cmd-b", GoToDefinition, context),
        KeyBinding::new("alt-f7", FindUsages, context),
        KeyBinding::new("cmd-[", NavigateBack, context),
        KeyBinding::new("cmd-]", NavigateForward, context),
    ]
}

#[derive(Clone, PartialEq, Eq)]
struct Bookmark {
    path: PathBuf,
    point: Point,
}

// A reload can reuse the version and a split can share the rope.
struct Origin {
    bookmark: Bookmark,
    editor: EntityId,
    source: Rope,
    version: u64,
}

#[derive(Clone)]
pub(super) struct Destination {
    path: PathBuf,
    location: EditorLocation,
}

impl Destination {
    pub(super) fn symbol(path: PathBuf, name: Name) -> Self {
        Self {
            path,
            location: EditorLocation::Symbol(name),
        }
    }

    fn protocol(uri: Uri, position: Position, encoding: &PositionEncodingKind) -> Option<Self> {
        let path = storm_lsp::file_path(&uri)?.canonicalize().ok()?;
        Some(Self {
            path,
            location: EditorLocation::Protocol(position, encoding.clone()),
        })
    }

    pub(super) fn label(&self, root: Option<&Path>) -> String {
        let path = root
            .and_then(|root| self.path.strip_prefix(root).ok())
            .unwrap_or(&self.path)
            .display();
        match &self.location {
            EditorLocation::Symbol(name) => {
                format!("{} · {path} (byte {})", name.text, name.range.start)
            }
            EditorLocation::Protocol(position, _) => format!(
                "{path}:{}:{}",
                position.line.saturating_add(1),
                position.character.saturating_add(1)
            ),
            EditorLocation::Point(point) => {
                format!("{path}:{}:{}", point.line + 1, point.column + 1)
            }
        }
    }
}

impl From<SymbolLocation> for Destination {
    fn from(symbol: SymbolLocation) -> Self {
        Self::symbol(symbol.path, symbol.name)
    }
}

#[derive(Default)]
pub(super) struct Navigation {
    back: VecDeque<Bookmark>,
    forward: VecDeque<Bookmark>,
    cancellation: Arc<AtomicBool>,
    #[cfg(test)]
    hold: Option<reload::Hold>,
}

impl Drop for Navigation {
    fn drop(&mut self) {
        self.cancellation.store(true, Ordering::Release);
    }
}

fn remember(history: &mut VecDeque<Bookmark>, bookmark: Bookmark) {
    if history.back() != Some(&bookmark) {
        if history.len() == MAX_HISTORY {
            history.pop_front();
        }
        history.push_back(bookmark);
    }
}

pub(super) fn protocol_offset(
    buffer: &Buffer,
    position: Position,
    encoding: &PositionEncodingKind,
) -> Option<usize> {
    protocol_rope_offset(buffer.rope(), position, encoding)
}

pub(super) fn protocol_rope_offset(
    rope: &storm_buffer::Rope,
    position: Position,
    encoding: &PositionEncodingKind,
) -> Option<usize> {
    let line = position.line as usize;
    if line >= rope.len_lines() {
        return None;
    }
    let start = rope.line_to_char(line);
    let full = rope.line(line);
    let mut length = full.len_chars();
    if length > 0 && full.char(length - 1) == '\n' {
        length -= 1;
    }
    if length > 0 && full.char(length - 1) == '\r' {
        length -= 1;
    }
    let text = full.slice(..length);
    let column = position.character as usize;
    let mut units = 0;
    for (character, value) in text.chars().enumerate() {
        if units >= column {
            return (units == column).then_some(start + character);
        }
        units += match encoding.as_str() {
            "utf-8" => value.len_utf8(),
            "utf-16" => value.len_utf16(),
            _ => 1,
        };
    }
    (units == column).then_some(start + text.len_chars())
}

impl MainWindow {
    fn bookmark(&self, cx: &Context<Self>) -> Option<Bookmark> {
        let editor = self.editor()?.read(cx);
        Some(Bookmark {
            path: self.tabs().active_path()?.to_path_buf(),
            point: editor.buffer().offset_to_point(editor.caret()),
        })
    }

    pub(super) fn visit_destination(&mut self, destination: Destination, cx: &mut Context<Self>) {
        if let Some(bookmark) = self.bookmark(cx) {
            remember(&mut self.navigation.back, bookmark);
            self.navigation.forward.clear();
        }
        self.open_file_at_location(destination.path, Some(destination.location), cx);
    }

    pub(super) fn navigate_back(
        &mut self,
        _: &NavigateBack,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(target) = self.navigation.back.pop_back() {
            if let Some(bookmark) = self.bookmark(cx) {
                remember(&mut self.navigation.forward, bookmark);
            }
            self.open_file_at(target.path, Some(target.point), cx);
        }
    }

    pub(super) fn navigate_forward(
        &mut self,
        _: &NavigateForward,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(target) = self.navigation.forward.pop_back() {
            if let Some(bookmark) = self.bookmark(cx) {
                remember(&mut self.navigation.back, bookmark);
            }
            self.open_file_at(target.path, Some(target.point), cx);
        }
    }

    pub(super) fn go_to_definition(
        &mut self,
        _: &GoToDefinition,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.resolve_navigation(false, window, cx);
    }

    pub(super) fn find_usages(
        &mut self,
        _: &FindUsages,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.resolve_navigation(true, window, cx);
    }

    fn resolve_navigation(&mut self, usages: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.navigation.cancellation.store(true, Ordering::Release);
        let cancellation = Arc::new(AtomicBool::new(false));
        self.navigation.cancellation = cancellation.clone();
        let Some(bookmark) = self.bookmark(cx) else {
            return;
        };
        let Some(editor) = self.editor() else { return };
        let buffer = editor.read(cx).buffer();
        if !storm_analysis::is_supported(&bookmark.path)
            || buffer.rope().len_bytes() > MAX_SOURCE_BYTES
        {
            return;
        }
        let byte = buffer
            .rope()
            .char_to_byte(buffer.point_to_offset(bookmark.point));
        let snapshot = buffer.text_snapshot();
        let origin = Origin {
            bookmark,
            editor: editor.entity_id(),
            source: buffer.rope().clone(),
            version: buffer.version(),
        };
        drop(buffer);
        let index = self.project_navigation();
        let path = origin.bookmark.path.clone();
        let cancel_analysis = cancellation.clone();
        let local = cx.background_spawn(async move {
            let Some(facts) = storm_analysis::analyze(&path, &snapshot.text()) else {
                return Vec::new();
            };
            if usages {
                index
                    .usages(&path, &facts, byte as u32, &cancel_analysis)
                    .into_iter()
                    .map(Destination::from)
                    .collect()
            } else {
                index
                    .definition(&path, &facts, byte as u32, &cancel_analysis)
                    .into_iter()
                    .map(Destination::from)
                    .collect()
            }
        });
        #[cfg(test)]
        let mut hold = self.navigation.hold.take();
        cx.spawn_in(window, async move |entity, cx| {
            let mut destinations = local.await;
            #[cfg(test)]
            reload::pause(&mut hold, false, &destinations).await;
            if destinations.is_empty() && !cancellation.load(Ordering::Acquire) {
                let fallback = cx
                    .update(|_, cx| {
                        entity
                            .update(cx, |view, cx| {
                                view.navigation_is_current(&origin, cx)
                                    .then(|| {
                                        view.request_navigation(
                                            origin.bookmark.path.clone(),
                                            byte,
                                            usages,
                                            cx,
                                        )
                                    })
                                    .flatten()
                            })
                            .ok()
                            .flatten()
                    })
                    .ok()
                    .flatten();
                if let Some(fallback) = fallback {
                    destinations = fallback.await;
                    #[cfg(test)]
                    reload::pause(&mut hold, true, &destinations).await;
                }
            }
            if !cancellation.load(Ordering::Acquire) {
                let _ = cx.update(|window, cx| {
                    entity.update(cx, |view, cx| {
                        if view.navigation_is_current(&origin, cx) {
                            if usages {
                                view.show_usages(destinations, window, cx);
                            } else if let Some(destination) = destinations.into_iter().next() {
                                view.visit_destination(destination, cx);
                            }
                        }
                    })
                });
            }
        })
        .detach();
    }

    fn navigation_is_current(&self, origin: &Origin, cx: &Context<Self>) -> bool {
        let Some(editor) = self.editor() else {
            return false;
        };
        if editor.entity_id() != origin.editor
            || self.tabs().active_path() != Some(origin.bookmark.path.as_path())
        {
            return false;
        }
        let editor = editor.read(cx);
        let buffer = editor.buffer();
        buffer.version() == origin.version
            && buffer.rope().is_instance(&origin.source)
            && buffer.offset_to_point(editor.caret()) == origin.bookmark.point
    }

    fn request_navigation(
        &mut self,
        path: PathBuf,
        byte: usize,
        usages: bool,
        cx: &mut Context<Self>,
    ) -> Option<Task<Vec<Destination>>> {
        if usages {
            let response = self.request_language::<References>(
                path,
                byte,
                |position| ReferenceParams {
                    text_document_position: position,
                    work_done_progress_params: WorkDoneProgressParams::default(),
                    partial_result_params: PartialResultParams::default(),
                    context: ReferenceContext {
                        include_declaration: false,
                    },
                },
                cx,
            )?;
            return Some(cx.background_spawn(async move {
                let Ok(Ok((request, encoding))) = response.await else {
                    return Vec::new();
                };
                request
                    .wait(REQUEST_TIMEOUT)
                    .ok()
                    .flatten()
                    .into_iter()
                    .flatten()
                    .take(MAX_RESULTS)
                    .filter_map(|location| protocol_location(location, &encoding))
                    .collect()
            }));
        }
        let response = self.request_language::<GotoDefinition>(
            path,
            byte,
            |position| GotoDefinitionParams {
                text_document_position_params: position,
                work_done_progress_params: WorkDoneProgressParams::default(),
                partial_result_params: PartialResultParams::default(),
            },
            cx,
        )?;
        Some(cx.background_spawn(async move {
            let Ok(Ok((request, encoding))) = response.await else {
                return Vec::new();
            };
            let result = match request.wait(REQUEST_TIMEOUT).ok().flatten() {
                Some(GotoDefinitionResponse::Scalar(location)) => {
                    protocol_location(location, &encoding)
                }
                Some(GotoDefinitionResponse::Array(locations)) => locations
                    .into_iter()
                    .take(MAX_RESULTS)
                    .find_map(|location| protocol_location(location, &encoding)),
                Some(GotoDefinitionResponse::Link(links)) => {
                    links.into_iter().take(MAX_RESULTS).find_map(|link| {
                        Destination::protocol(
                            link.target_uri,
                            link.target_selection_range.start,
                            &encoding,
                        )
                    })
                }
                None => None,
            };
            result.into_iter().collect()
        }))
    }
}

fn protocol_location(location: Location, encoding: &PositionEncodingKind) -> Option<Destination> {
    Destination::protocol(location.uri, location.range.start, encoding)
}

#[cfg(test)]
mod reload;

#[cfg(test)]
mod tests {
    use std::{fs, time::Instant};

    use gpui_kit::{TestAppContext, VisualTestContext, WindowHandle};

    use super::*;

    fn select(view: &MainWindow, caret: usize, cx: &mut Context<MainWindow>) {
        view.editor()
            .unwrap()
            .update(cx, |editor, cx| editor.select_to(caret, false, cx));
    }

    fn assert_location(
        window: WindowHandle<MainWindow>,
        cx: &mut VisualTestContext,
        path: &Path,
        caret: usize,
    ) {
        window
            .update(cx, |view, _, cx| {
                assert_eq!(view.tabs().active_path(), Some(path));
                assert_eq!(view.editor().unwrap().read(cx).caret(), caret);
            })
            .unwrap();
    }

    #[gpui_kit::test]
    async fn alias_jumps_across_files_and_back_to_the_unicode_caret(cx: &mut TestAppContext) {
        let root = crate::tests::temp_project("navigation-history");
        let provider = root.join("provider.ts");
        let consumer = root.join("consumer.ts");
        let origin = "import {value as alias} from './provider';\nconst icon = '🚀'; alias();";
        let target = "const icon = '🚀'; export function value() {}";
        fs::write(&provider, target).unwrap();
        fs::write(&consumer, origin).unwrap();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        window
            .update(&mut cx, |view, _, cx| view.open_file(consumer.clone(), cx))
            .unwrap();
        cx.run_until_parked();
        let from = origin[..origin.rfind("alias").unwrap()].chars().count();
        let to = target[..target.find("value").unwrap()].chars().count();
        window
            .update(&mut cx, |view, _, cx| select(view, from, cx))
            .unwrap();
        cx.dispatch_action(GoToDefinition);
        cx.run_until_parked();
        assert_location(window, &mut cx, &provider, to);
        cx.dispatch_action(NavigateBack);
        assert_location(window, &mut cx, &consumer, from);
        cx.dispatch_action(NavigateForward);
        assert_location(window, &mut cx, &provider, to);
        cx.dispatch_action(FindUsages);
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        assert_location(window, &mut cx, &consumer, from);
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui_kit::test]
    #[ignore = "requires OPENSTORM_TYPESCRIPT7 pointing to a native TypeScript 7 binary"]
    async fn native_typescript_member_navigation_preserves_utf16_columns(cx: &mut TestAppContext) {
        let root = crate::tests::temp_project("navigation-ts-member");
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
        let from = source[..source.rfind("launch").unwrap()].chars().count();
        let to = source[..source.find("launch").unwrap()].chars().count();
        window
            .update(&mut cx, |view, _, cx| select(view, from, cx))
            .unwrap();
        cx.dispatch_action(GoToDefinition);
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            cx.run_until_parked();
            if window
                .update(&mut cx, |view, _, cx| {
                    view.editor().unwrap().read(cx).caret() == to
                })
                .unwrap()
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "TypeScript did not resolve the member"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_location(window, &mut cx, &path, to);
        fs::remove_dir_all(root).unwrap();
    }
}
