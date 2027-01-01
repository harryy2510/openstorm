use std::cell::{Cell, Ref, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::Future;
use std::io;
use std::ops::Bound::{Excluded, Included};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{
    App, AppContext as _, Bounds, ContentMask, Context, DispatchPhase, Entity, EntityId,
    EventEmitter, FocusHandle, Global, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent,
    LineLayout, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _,
    Pixels, Render, ScrollEvent, ShapedLine, SharedString, Styled as _, Subscription, Task,
    TextAlign, TextRun, WeakEntity, Window, WindowAppearance, canvas, div, fill, font, point, px,
    rgb, size,
};
use storm_buffer::{Buffer, Point, Rope, Snapshot};
use storm_syntax::{Appearance, Language, TextEdit, Theme, TokenKind};

use crate::actions::{self, Command};
use crate::edit::{self, Change};
use crate::highlight::{
    Delivery, Highlighter, JobOutput, StyledLine, history_text_edit, style_line_from, text_edit,
};
use crate::layout::wrap::{Row, WrapMap};
use crate::layout::{Layout, Metrics, display_column, window_start};
use crate::motion::{self, Motion};

#[cfg(feature = "scroll-work")]
use crate::scroll_work::{Phase, Probe};

mod cursors;
mod find_bar;
mod fold;
#[cfg(test)]
mod highlight_return;
mod horizontal;
mod ink;
mod reformat;
mod rows;
#[cfg(all(feature = "scroll-work", test))]
mod scroll_frame;
#[cfg(all(feature = "scroll-work", test))]
mod scroll_work_tests;
mod structure;
mod wrap;

use find_bar::{FindBar, FindControl, FindTarget};
use reformat::Formatting;
use rows::RowEdit;
use wrap::Wrap;

pub const FONT_FAMILY: &str = "JetBrains Mono";
/// IntelliJ's default editor font size and line spacing.
const FONT_SIZE: f32 = 13.;
const LINE_SPACING: f32 = 1.2;
const CARET_WIDTH: f32 = 2.;
/// How often a drag outside the editor scrolls it and extends the selection.
const AUTOSCROLL_INTERVAL: Duration = Duration::from_millis(16);

#[derive(Clone, Debug, PartialEq)]
pub struct EditorFont {
    pub family: SharedString,
    pub size: f32,
}

impl Default for EditorFont {
    fn default() -> Self {
        Self {
            family: FONT_FAMILY.into(),
            size: FONT_SIZE,
        }
    }
}

impl Global for EditorFont {}

/// The scroll step per autoscroll tick for a pointer `y` pixels from the top
/// of an editor `height` pixels tall, or 0 while it is inside. The step grows
/// with the distance, between a quarter and four lines.
fn autoscroll_delta(y: f32, height: f32, line_height: f32) -> f64 {
    let over = if y < 0. {
        y
    } else if y > height {
        y - height
    } else {
        return 0.;
    };
    let step = (over.abs() * 0.25).clamp(line_height * 0.25, line_height * 4.);
    f64::from(step.copysign(over))
}

type SaveFuture = Pin<Box<dyn Future<Output = io::Result<()>> + Send>>;
/// Writes a snapshot to a path. It runs on the background executor.
type Saver = Rc<dyn Fn(Snapshot, PathBuf) -> SaveFuture>;

fn write_snapshot(snapshot: Snapshot, path: PathBuf) -> SaveFuture {
    Box::pin(async move { snapshot.save(&path) })
}

/// The token palette that goes with a window appearance.
fn syntax_theme(appearance: WindowAppearance) -> Theme {
    Theme::for_appearance(match appearance {
        WindowAppearance::Light | WindowAppearance::VibrantLight => Appearance::Light,
        WindowAppearance::Dark | WindowAppearance::VibrantDark => Appearance::Dark,
    })
}

fn token_color(theme: &Theme, kind: TokenKind) -> Hsla {
    let color = theme.color(kind);
    rgb((u32::from(color.r) << 16) | (u32::from(color.g) << 8) | u32::from(color.b)).into()
}

/// What one painted frame of an editor showed, for a [`PaintProbe`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Painted {
    /// Some visible text had syntax colors.
    pub highlighted: bool,
}

/// Called at the end of every paint of an editor, inside the window's draw. The perf harness
/// uses it for first highlight and scroll timing. Typing also requires a matching [`ViewProbe`].
pub type PaintProbe = Rc<dyn Fn(Painted)>;

/// Content captured with the shaped rows. Focus is checked again after drawing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PaintedView {
    pub version: u64,
    pub bytes: usize,
    pub lines: usize,
    pub caret: usize,
    /// Count and last (display row, error) from the painted problem gutter.
    pub problem_count: usize,
    pub last_problem: Option<(usize, bool)>,
    pub before_caret: Option<char>,
    pub caret_visible: bool,
    /// Whether this editor still owned focus at the end of paint.
    pub focused: bool,
    /// Whether the shaped revision and caret were still current at paint end.
    pub current: bool,
    pub row: usize,
    pub left: usize,
    pub wrap: bool,
    pub has_breaks: bool,
    pub ready: bool,
}

/// Successful editor paint evidence for typing and large-file probes.
pub type ViewProbe = Rc<dyn Fn(PaintedView)>;

/// Editor colors of the JetBrains light and dark themes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EditorColors {
    pub background: Hsla,
    pub text: Hsla,
    pub line_number: Hsla,
    pub caret_row: Hsla,
    pub selection: Hsla,
    pub caret: Hsla,
}

impl EditorColors {
    pub fn for_appearance(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self {
                background: rgb(0xffffff).into(),
                text: rgb(0x080808).into(),
                line_number: rgb(0xaeb3c2).into(),
                caret_row: rgb(0xf5f8fe).into(),
                selection: rgb(0xa6d2ff).into(),
                caret: rgb(0x000000).into(),
            },
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self {
                background: rgb(0x1e1f22).into(),
                text: rgb(0xbcbec4).into(),
                line_number: rgb(0x4b5059).into(),
                caret_row: rgb(0x26282e).into(),
                selection: rgb(0x214283).into(),
                caret: rgb(0xced0d6).into(),
            },
        }
    }
}

#[derive(Clone, Copy)]
struct DocumentEdit {
    start: usize,
    end: usize,
    inserted: usize,
    syntax: TextEdit,
    rows: RowEdit,
    column: usize,
}

impl DocumentEdit {
    fn new(
        range: Range<usize>,
        inserted: usize,
        syntax: TextEdit,
        before: usize,
        column: usize,
        rope: &Rope,
    ) -> Self {
        Self {
            start: range.start,
            end: range.end,
            inserted,
            syntax,
            rows: RowEdit::new(range.start, inserted, syntax, before, rope),
            column,
        }
    }
}

fn move_offset(offset: usize, start: usize, end: usize, inserted: usize) -> usize {
    if offset <= start {
        offset
    } else if offset < end {
        start + (offset - start).min(inserted)
    } else {
        offset - (end - start) + inserted
    }
}

#[derive(Clone, Copy)]
enum DocumentChange {
    Edit(DocumentEdit),
    Reload { length: usize },
    Save,
}

// GPUI delivers events in order after the update. By then the shared buffer already
// contains the last edit. History versions can repeat on undo, redo or reload.
#[derive(Clone, Copy, Default)]
struct DocumentChanges {
    revision: u64,
}

#[derive(Clone, Copy)]
struct DocumentEvent {
    source: EntityId,
    revision: u64,
    change: DocumentChange,
}

impl EventEmitter<DocumentEvent> for DocumentChanges {}

#[derive(Clone, Copy)]
pub enum TextChanged {
    Edit,
    Reload,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LineChange {
    Added,
    Modified,
    Deleted,
}

impl EventEmitter<TextChanged> for Editor {}

/// The one-based line hit in a document, independent of subsequent focus and motion.
pub struct BreakpointRequested(pub u32);

impl EventEmitter<BreakpointRequested> for Editor {}

/// The saved test resolved in the issuing view when its click reaches the queue head.
#[derive(Clone)]
pub struct TestRunRequested {
    pub line: usize,
    pub name: SharedString,
}

impl EventEmitter<TestRunRequested> for Editor {}

enum GutterAction {
    Breakpoint,
    RunTest,
    Expand,
}

// Store pointer coordinates until preceding edits and scrolls have executed.
// A hit-tested offset belongs to the old buffer and can select unrelated text.
enum Input {
    OpenFind(bool, gpui_kit::AnyWindowHandle, u64),
    Find(FindControl),
    AwaitFind,
    WrapMode(bool),
    Command(Command),
    ResumeMove(Motion, bool),
    GoTo(usize, usize),
    Text(String),
    Select(usize, bool),
    Click(gpui_kit::Point<Pixels>, bool, bool),
    Drag(gpui_kit::Point<Pixels>),
    Scroll(f64, f32),
    Gutter(GutterAction, Rope, usize, gpui_kit::Point<Pixels>),
}

/// A text editor over one buffer: caret, selection and vertical scrolling.
pub struct Editor {
    buffer: Rc<RefCell<Buffer>>,
    emit_text_changes: bool,
    type_information: Option<(Rope, usize, SharedString)>,
    inlay_hints: Option<(Rope, BTreeMap<usize, SharedString>)>,
    problem_lines: Option<(Rope, Arc<BTreeMap<usize, bool>>)>,
    changed_lines: Option<(Rope, Arc<BTreeMap<usize, LineChange>>)>,
    test_lines: Option<(Rope, Arc<BTreeMap<usize, SharedString>>)>,
    breakpoints: Option<Arc<BTreeSet<u32>>>,
    /// A signal is only needed once there is a second view of this buffer.
    document_changes: Option<Entity<DocumentChanges>>,
    document_subscription: Option<Subscription>,
    #[cfg(test)]
    shared_refreshes: usize,
    #[cfg(test)]
    horizontal_launches: usize,
    /// Saving is serialized by the window's original editor for this path.
    save_owner: Option<WeakEntity<Editor>>,
    path: Option<PathBuf>,
    anchor: usize,
    head: usize,
    secondary: Vec<cursors::Cursor>,
    scroll_top: f64,
    left: usize,
    horizontal: horizontal::Horizontal,
    horizontal_remainder: f32,
    wrap: Wrap,
    // A vertical motion can require a new layout. Consume each wait once,
    // then resume in the foreground even if the pane is no longer painted.
    layout_wait: Option<Task<()>>,
    #[cfg(any(test, feature = "test-support"))]
    test_row_step: Option<usize>,
    input: VecDeque<Input>,
    // One entry per queued event, shared by every view of this buffer. Keep
    // the payload in its view and avoid a strong reference back to the owner.
    input_order: Rc<RefCell<VecDeque<WeakEntity<Editor>>>>,
    replaying: bool,
    queued_edit: bool,
    // The document owner outlives closed splits. Retain each waiting view
    // until it has applied its input. Its link back to the owner is weak.
    pending_splits: Vec<Entity<Editor>>,
    save_after_input: bool,
    /// Up and down retain a cell column with wrap on, a char column otherwise.
    goal_column: Option<usize>,
    selection_history: Vec<(usize, usize)>,
    go_to_input: Option<String>,
    find: Option<FindBar>,
    queued_find: FindTarget,
    find_focus_revision: u64,
    selecting: bool,
    /// The last pointer position of a drag, in window coordinates.
    pointer: gpui_kit::Point<Pixels>,
    autoscroll: Option<Task<()>>,
    bounds: Bounds<Pixels>,
    metrics: Metrics,
    font: EditorFont,
    /// Reset only when the font or size changes.
    measured: bool,
    blank: Option<ink::Blank>,
    focus_handle: FocusHandle,
    saver: Saver,
    /// A save is writing. Saves of one buffer never overlap, so the saved
    /// version follows the order of the writes on disk.
    saving: bool,
    /// An actual disk write can replace the version Undo just restored.
    writing: Option<u64>,
    /// Shared by splits. Unlike a buffer version this never rewinds on Undo.
    edit_generation: Rc<Cell<u64>>,
    /// Cmd+S was pressed while a save was writing: save again when it ends.
    save_again: bool,
    /// A queued close response expires with its request or any newer edit.
    close_again: std::rc::Weak<u64>,
    path_move_pending: bool,
    save_task: Option<Task<()>>,
    save_error: Option<String>,
    format_on_save: bool,
    formatting: Option<Formatting>,
    #[cfg(any(test, feature = "test-support"))]
    held_format: Option<Option<Result<reformat::Formatted, String>>>,
    format_error: Option<String>,
    /// Syntax colors, for a path with a known language.
    highlighter: Option<Highlighter>,
    viewport: RefCell<Option<PreparedViewport>>,
    #[cfg(test)]
    rows_styled: std::cell::Cell<usize>,
    /// The reparse that runs on the background executor, if any.
    highlight_task: Option<Task<()>>,
    brackets: structure::Brackets,
    folds: fold::Folds,
    #[cfg(feature = "scroll-work")]
    scroll_control: bool,
    #[cfg(feature = "scroll-work")]
    work: Option<Probe>,
    #[cfg(all(feature = "scroll-work", test))]
    observation: Option<scroll_frame::Observer>,
    #[cfg(test)]
    palettes: Option<highlight_return::Palettes>,
    #[cfg(test)]
    held: Option<Option<JobOutput>>,
    paint_probe: Option<PaintProbe>,
    view_probe: Option<ViewProbe>,
}

#[cfg(test)]
thread_local! {
    static ROW_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Instrument the rope cursor before clipping or any iterator adapters.
fn row_chars(slice: storm_buffer::RopeSlice<'_>, left: usize) -> impl Iterator<Item = char> {
    slice.chars_at(left).inspect(count_row_char)
}

fn count_row_char(_: &char) {
    #[cfg(test)]
    ROW_VISITS.set(ROW_VISITS.get() + 1);
}

// Releasing the last tree owner walks its descendants. Detach the disposal task
// so a follow-up parse or closing the editor cannot cancel it.
pub(super) fn editor_highlighter(
    path: &Path,
    executor: &gpui_kit::BackgroundExecutor,
    dispose: impl FnOnce(storm_syntax::SyntaxTree) + Clone + Send + Sync + 'static,
) -> Option<Highlighter> {
    let mut highlighter = Highlighter::for_path(path)?;
    let executor = executor.clone();
    highlighter.set_disposer(move |tree| {
        let dispose = dispose.clone();
        executor.spawn(async move { dispose(tree) }).detach();
    });
    Some(highlighter)
}

impl Editor {
    pub fn new(buffer: Buffer, path: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        Self::with_document(Rc::new(RefCell::new(buffer)), path, cx)
    }

    fn with_document(
        buffer: Rc<RefCell<Buffer>>,
        path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Self {
        let highlighter = path
            .as_deref()
            .and_then(|path| editor_highlighter(path, cx.background_executor(), drop));
        Self {
            buffer,
            emit_text_changes: false,
            type_information: None,
            inlay_hints: None,
            problem_lines: None,
            changed_lines: None,
            test_lines: None,
            breakpoints: None,
            document_changes: None,
            document_subscription: None,
            #[cfg(test)]
            shared_refreshes: 0,
            #[cfg(test)]
            horizontal_launches: 0,
            save_owner: None,
            path,
            anchor: 0,
            head: 0,
            secondary: Vec::new(),
            scroll_top: 0.,
            left: 0,
            horizontal: horizontal::Horizontal::default(),
            horizontal_remainder: 0.,
            wrap: Wrap::default(),
            layout_wait: None,
            #[cfg(any(test, feature = "test-support"))]
            test_row_step: None,
            input: VecDeque::new(),
            input_order: Rc::default(),
            replaying: false,
            queued_edit: false,
            pending_splits: Vec::new(),
            save_after_input: false,
            goal_column: None,
            selection_history: Vec::new(),
            go_to_input: None,
            find: None,
            queued_find: FindTarget::Current,
            find_focus_revision: 0,
            selecting: false,
            pointer: gpui_kit::Point::default(),
            autoscroll: None,
            bounds: Bounds::default(),
            metrics: Metrics {
                line_height: FONT_SIZE * LINE_SPACING,
                cell_width: FONT_SIZE * 0.6,
            },
            font: EditorFont::default(),
            measured: false,
            blank: None,
            focus_handle: cx.focus_handle(),
            saver: Rc::new(write_snapshot),
            saving: false,
            writing: None,
            edit_generation: Rc::default(),
            save_again: false,
            close_again: std::rc::Weak::new(),
            path_move_pending: false,
            save_task: None,
            save_error: None,
            format_on_save: false,
            formatting: None,
            #[cfg(any(test, feature = "test-support"))]
            held_format: None,
            format_error: None,
            highlighter,
            viewport: RefCell::default(),
            #[cfg(test)]
            rows_styled: std::cell::Cell::new(0),
            highlight_task: None,
            brackets: structure::Brackets::default(),
            folds: fold::Folds::default(),
            #[cfg(feature = "scroll-work")]
            scroll_control: false,
            #[cfg(feature = "scroll-work")]
            work: None,
            #[cfg(all(feature = "scroll-work", test))]
            observation: None,
            #[cfg(test)]
            palettes: None,
            #[cfg(test)]
            held: None,
            paint_probe: None,
            view_probe: None,
        }
    }

    /// Creates a view with independent caret, selection and scroll state. The original editor
    /// owns all saves and must stay alive as long as another view of the document is open.
    pub fn split(&mut self, cx: &mut Context<Self>) -> Entity<Self> {
        let changes = self.document_changes.clone().unwrap_or_else(|| {
            let changes = cx.new(|_| DocumentChanges::default());
            self.subscribe_document(&changes, cx);
            changes
        });
        let owner = self.save_owner.clone().unwrap_or_else(|| cx.weak_entity());
        cx.new(|cx| {
            let mut view = Self::with_document(self.buffer.clone(), self.path.clone(), cx);
            view.save_owner = Some(owner);
            view.edit_generation = self.edit_generation.clone();
            view.input_order = self.input_order.clone();
            view.anchor = self.anchor;
            view.head = self.head;
            view.scroll_top = self.scroll_top;
            view.left = self.left;
            view.wrap = self.split_wrap();
            view.problem_lines = self.problem_lines.clone();
            view.changed_lines = self.changed_lines.clone();
            view.test_lines = self.test_lines.clone();
            view.breakpoints = self.breakpoints.clone();
            view.subscribe_document(&changes, cx);
            view
        })
    }

    fn subscribe_document(&mut self, changes: &Entity<DocumentChanges>, cx: &mut Context<Self>) {
        self.document_changes = Some(changes.clone());
        let subscription = cx.subscribe(changes, |editor, changes, event, cx| {
            if event.source != cx.entity_id() {
                let current = event.revision == changes.read(cx).revision;
                editor.document_changed(event.change, current, cx);
            }
        });
        self.document_subscription = Some(subscription);
    }

    fn publish_document(&self, change: DocumentChange, cx: &mut Context<Self>) {
        self.emit_text_change(change, cx);
        if let Some(changes) = &self.document_changes {
            let source = cx.entity_id();
            changes.update(cx, |changes, cx| {
                if !matches!(change, DocumentChange::Save) {
                    changes.revision += 1;
                }
                cx.emit(DocumentEvent {
                    source,
                    revision: changes.revision,
                    change,
                });
            });
        }
    }

    fn document_changed(&mut self, change: DocumentChange, current: bool, cx: &mut Context<Self>) {
        self.emit_text_change(change, cx);
        match change {
            DocumentChange::Edit(edit) => {
                self.advance_wrap_anchor(edit);
                self.horizontal.advance_index(edit);
                self.shift_cursors(edit.start, edit.end, edit.inserted);
                self.folds.edit(edit.rows);
                if let Some(highlighter) = &mut self.highlighter {
                    highlighter.record_edit(edit.syntax);
                }
            }
            DocumentChange::Reload { length } => {
                self.viewport.take();
                self.wrap.reset_source();
                self.horizontal = horizontal::Horizontal::default();
                self.folds.reset();
                self.secondary.clear();
                self.formatting = None;
                self.format_error = None;
                self.head = self.head.min(length);
                self.anchor = self.anchor.min(length);
                if let Some(highlighter) = &mut self.highlighter {
                    highlighter.reset();
                }
            }
            DocumentChange::Save => {
                cx.notify();
                return;
            }
        }
        // The intermediate cursor and fold coordinates belong to older revisions.
        // Never consult the live rope for them or start a search for each delta.
        if !current {
            return;
        }
        #[cfg(test)]
        {
            self.shared_refreshes += 1;
        }
        self.scroll_top = self.layout().clamp_scroll(self.scroll_top);
        self.horizontal.finish_edit(self.buffer.borrow().rope());
        self.sync_wrap(cx);
        self.clamp_horizontal(cx);
        self.selection_history.clear();
        self.goal_column = None;
        self.restart_find(cx);
        self.cancel_edited_format();
        cx.notify();
    }

    pub fn enable_text_changes(&mut self) {
        self.emit_text_changes = true;
    }

    fn emit_text_change(&self, change: DocumentChange, cx: &mut Context<Self>) {
        if self.emit_text_changes {
            match change {
                DocumentChange::Edit(_) => cx.emit(TextChanged::Edit),
                DocumentChange::Reload { .. } => cx.emit(TextChanged::Reload),
                DocumentChange::Save => {}
            }
        }
    }

    /// Sets or clears the function called after each paint. Without one, painting does no
    /// extra work.
    pub fn set_paint_probe(&mut self, probe: Option<PaintProbe>) {
        self.paint_probe = probe;
    }

    /// Capture viewport evidence only for sessions that request it.
    pub fn set_view_probe(&mut self, probe: ViewProbe) {
        self.view_probe = Some(probe);
    }

    /// Whether a save is writing or waiting for accepted input.
    pub fn is_saving(&self) -> bool {
        self.saving || self.save_after_input || self.close_again.strong_count() != 0
    }

    /// Check the document owner, including edits still waiting on a split's layout.
    pub fn has_unsaved_changes(&self, cx: &App) -> bool {
        let queued = |view: &Entity<Editor>| view.read(cx).queued_edit;
        let pending = self.pending_splits.iter().any(queued);
        let buffer = self.buffer.borrow();
        let writing_other = self.writing.is_some_and(|v| v != buffer.version());
        buffer.is_modified() || writing_other || self.queued_edit || pending
    }

    /// Identifies the input accepted by a close prompt, including queued edits.
    pub fn edit_generation(&self) -> u64 {
        self.edit_generation.get()
    }

    fn record_edit(&self) {
        if !self.replaying {
            self.edit_generation.set(self.edit_generation.get() + 1);
        }
    }

    fn waiting_for_input(&self) -> bool {
        !self.input.is_empty() || !self.pending_splits.is_empty()
    }

    /// Why the last save failed, until a save succeeds.
    pub fn save_error(&self) -> Option<&str> {
        self.save_error.as_deref()
    }

    /// Suspend a mounted test's write before running the normal saver and observers.
    #[cfg(feature = "test-support")]
    pub fn before_write<F>(&mut self, gate: impl Fn() -> F + 'static)
    where
        F: Future<Output = io::Result<()>> + Send + 'static,
    {
        let saver = Rc::clone(&self.saver);
        self.saver = Rc::new(move |snapshot, path| {
            let wait = gate();
            let write = saver(snapshot, path);
            Box::pin(async move {
                wait.await?;
                write.await
            })
        });
    }

    /// Observe the exact snapshot after a successful disk write, on the save worker.
    pub fn observe_saved(&mut self, observer: impl Fn(&Snapshot, &Path) + Send + Sync + 'static) {
        let saver = Rc::clone(&self.saver);
        let observer = Arc::new(observer);
        self.saver = Rc::new(move |snapshot, path| {
            let write = saver(snapshot.clone(), path.clone());
            let observer = Arc::clone(&observer);
            Box::pin(async move {
                write.await?;
                observer(&snapshot, &path);
                Ok(())
            })
        });
    }

    pub fn buffer(&self) -> Ref<'_, Buffer> {
        self.buffer.borrow()
    }

    pub fn show_type_information(
        &mut self,
        source: Rope,
        caret: usize,
        text: String,
        cx: &mut Context<Self>,
    ) {
        self.type_information = Some((source, caret, text.into()));
        cx.notify();
    }

    pub fn show_inlay_hints(
        &mut self,
        source: Rope,
        by_line: BTreeMap<usize, String>,
        cx: &mut Context<Self>,
    ) {
        self.inlay_hints = Some((
            source,
            by_line
                .into_iter()
                .map(|(line, text)| (line, text.into()))
                .collect(),
        ));
        cx.notify();
    }

    fn visible_type_information(&self) -> Option<&SharedString> {
        let (source, caret, text) = self.type_information.as_ref()?;
        (self.head == *caret && self.buffer.borrow().rope().is_instance(source)).then_some(text)
    }

    fn current_hints(&self) -> Option<&BTreeMap<usize, SharedString>> {
        let (source, by_line) = self.inlay_hints.as_ref()?;
        self.buffer
            .borrow()
            .rope()
            .is_instance(source)
            .then_some(by_line)
    }

    /// Marks lines with problems. An error takes precedence over a warning.
    pub fn set_problem_lines(
        &mut self,
        source: Rope,
        lines: Arc<BTreeMap<usize, bool>>,
        cx: &mut Context<Self>,
    ) {
        self.problem_lines = (!lines.is_empty()).then_some((source, lines));
        cx.notify();
    }

    fn current_problem_lines(&self) -> Option<&BTreeMap<usize, bool>> {
        let (source, lines) = self.problem_lines.as_ref()?;
        self.buffer
            .borrow()
            .rope()
            .is_instance(source)
            .then_some(lines)
    }

    pub fn set_changed_lines(
        &mut self,
        source: Rope,
        lines: Arc<BTreeMap<usize, LineChange>>,
        cx: &mut Context<Self>,
    ) {
        if lines.is_empty() && self.changed_lines.is_none() {
            return;
        }
        self.changed_lines = (!lines.is_empty()).then_some((source, lines));
        cx.notify();
    }

    pub fn changed_line(&self, line: usize) -> Option<LineChange> {
        self.current_changed_lines()?.get(&line).copied()
    }

    fn current_changed_lines(&self) -> Option<&BTreeMap<usize, LineChange>> {
        let (source, lines) = self.changed_lines.as_ref()?;
        self.buffer
            .borrow()
            .rope()
            .is_instance(source)
            .then_some(lines)
    }

    pub fn set_test_lines(
        &mut self,
        source: Rope,
        lines: Arc<BTreeMap<usize, SharedString>>,
        cx: &mut Context<Self>,
    ) {
        if self.test_lines.is_none() && lines.is_empty() {
            return;
        }
        self.test_lines = (!lines.is_empty()).then_some((source, lines));
        cx.notify();
    }

    fn current_test_lines(&self) -> Option<&Arc<BTreeMap<usize, SharedString>>> {
        let (source, lines) = self.test_lines.as_ref()?;
        let buffer = self.buffer.borrow();
        (!buffer.is_modified() && buffer.rope().is_instance(source)).then_some(lines)
    }

    pub fn test_at_caret(&self) -> Option<(usize, SharedString)> {
        let line = self.buffer.borrow().offset_to_point(self.head).line;
        self.current_test_lines()?
            .get(&line)
            .cloned()
            .map(|name| (line, name))
    }

    pub fn supports_breakpoints(&self) -> bool {
        matches!(
            self.path.as_deref().and_then(Language::from_path),
            Some(Language::JavaScript | Language::TypeScript | Language::Tsx)
        )
    }

    pub fn set_breakpoints(&mut self, lines: Option<Arc<BTreeSet<u32>>>, cx: &mut Context<Self>) {
        if self.breakpoints != lines {
            self.breakpoints = lines;
            cx.notify();
        }
    }

    /// Preflight a snapshot edit against every pane before changing any document.
    /// A queued keystroke has no buffer version until its layout is ready.
    pub fn can_apply_edits(&self) -> bool {
        !self.is_saving() && self.input_order.borrow().is_empty()
    }

    /// Apply replacements prepared from a clone of the current text as a single undo step.
    /// A clone of the rope shares its root until a mutation or a reload changes it.
    pub fn apply_replacements(
        &mut self,
        source: &Rope,
        edits: Vec<(Range<usize>, String)>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.can_apply_edits() || !self.buffer.borrow().rope().is_instance(source) {
            return false;
        }
        let mut last_end = 0;
        for (range, _) in &edits {
            if range.start < last_end || range.start > range.end || range.end > source.len_chars() {
                return false;
            }
            last_end = range.end;
        }
        self.secondary.clear();
        self.buffer.borrow_mut().start_group();
        for (range, text) in edits.into_iter().rev() {
            let (start, end) = (range.start, range.end);
            let inserted = self.edit_buffer(range, &text, cx).len();
            self.head = move_offset(self.head, start, end, inserted);
            self.anchor = move_offset(self.anchor, start, end, inserted);
        }
        self.buffer.borrow_mut().end_group();
        self.after_change(cx);
        true
    }

    /// Revert a grouped refactoring after its transaction has checked all buffers.
    pub fn undo_replacements(&mut self, version: u64, cx: &mut Context<Self>) -> bool {
        if !self.can_apply_edits() || !self.buffer.borrow().can_undo_version(version) {
            return false;
        }
        self.edit_history(false, cx);
        true
    }

    fn edit_history(&mut self, redo: bool, cx: &mut Context<Self>) {
        let highlighter = &mut self.highlighter;
        let folds = &mut self.folds;
        let shared = self.document_changes.is_some();
        let track = shared || self.horizontal.has_index();
        let horizontal = &mut self.horizontal;
        let mut edits = Vec::new();
        // The next history callback sees the rope immediately after the previous
        // mutation. Keep only its scalar inputs until we can finish the mapping.
        let mut pending = None;
        let mut finish = |rope: &Rope, previous| {
            if let Some((range, inserted, syntax, before, column)) = previous {
                let edit = DocumentEdit::new(range, inserted, syntax, before, column, rope);
                horizontal.advance_index(edit);
                folds.edit(edit.rows);
                if shared {
                    edits.push(edit);
                }
            }
        };
        let record = |rope: &Rope, range: Range<usize>, inserted: storm_buffer::RopeSlice<'_>| {
            if highlighter.is_some() || track {
                finish(rope, pending.take());
                let syntax = history_text_edit(rope, range.clone(), inserted);
                if let Some(highlighter) = highlighter {
                    highlighter.record_edit(syntax);
                }
                let column = range.start - rope.line_to_char(syntax.start.row);
                let before = rope.len_lines();
                pending = Some((range, inserted.len_chars(), syntax, before, column));
            }
        };
        let changed = if !redo {
            self.buffer.borrow_mut().undo_with(record)
        } else {
            self.buffer.borrow_mut().redo_with(record)
        };
        finish(self.buffer.borrow().rope(), pending);
        for edit in edits {
            self.publish_document(DocumentChange::Edit(edit), cx);
        }
        if let Some(range) = changed {
            // Shared views already publish each edit through publish_document.
            if !shared && self.emit_text_changes {
                cx.emit(TextChanged::Edit);
            }
            self.record_edit();
            self.horizontal.finish_edit(self.buffer.borrow().rope());
            self.set_caret(range.end, cx);
        }
    }

    /// Replaces the buffer from disk when no unsaved change or in-flight save would be lost.
    pub fn reload_from_disk(&mut self, buffer: Buffer, cx: &mut Context<Self>) -> bool {
        if self.buffer.borrow().is_modified()
            || self.is_saving()
            || self.waiting_for_input()
            || self
                .save_owner
                .as_ref()
                .and_then(WeakEntity::upgrade)
                .is_some_and(|owner| owner.read(cx).waiting_for_input())
        {
            return false;
        }
        let length = buffer.len_chars();
        *self.buffer.borrow_mut() = buffer;
        // A newly loaded buffer can have the same version as its predecessor.
        self.viewport.take();
        self.wrap.reset_source();
        self.horizontal = horizontal::Horizontal::default();
        self.folds.reset();
        self.secondary.clear();
        self.publish_document(DocumentChange::Reload { length }, cx);
        self.formatting = None;
        self.format_error = None;
        self.head = self.head.min(length);
        self.anchor = self.anchor.min(length);
        if let Some(highlighter) = &mut self.highlighter {
            highlighter.reset();
        }
        self.after_change(cx);
        true
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    /// The caret offset.
    pub fn caret(&self) -> usize {
        self.head
    }

    /// The selected range, ordered. Empty when nothing is selected.
    pub fn selection(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    pub fn scroll_top(&self) -> f64 {
        self.scroll_top
    }

    pub fn layout(&self) -> Layout {
        let buffer = self.buffer.borrow();
        let lines = buffer.line_count();
        Layout::new(
            self.metrics,
            self.row_count(&buffer),
            self.scroll_top,
            self.bounds.size.height.as_f32(),
        )
        .with_gutter_lines(lines)
        .with_left(self.left)
        .with_origins(&self.horizontal.origins)
    }

    /// Moves the caret to `offset`. With `extend`, the selection anchor stays.
    pub fn select_to(&mut self, offset: usize, extend: bool, cx: &mut Context<Self>) {
        if self.should_queue_input() && !self.only_find_wait() {
            let selection = Input::Select(offset, extend);
            self.queue_input(selection, cx);
            return;
        }
        self.apply_selection(offset, extend, cx);
    }

    fn apply_selection(&mut self, offset: usize, extend: bool, cx: &mut Context<Self>) {
        self.secondary.clear();
        self.set_head(offset, extend);
        self.selection_history.clear();
        self.goal_column = None;
        self.reveal_caret();
        self.sync_horizontal(cx);
        cx.notify();
    }

    fn set_head(&mut self, offset: usize, extend: bool) {
        self.head = offset.min(self.buffer.borrow().len_chars());
        if !extend {
            self.anchor = self.head;
        }
        self.cancel_moved_format();
    }

    /// Scrolls the least that shows the caret's line.
    fn reveal_caret(&mut self) {
        let caret = self.buffer.borrow().offset_to_point(self.head);
        self.folds.unfold(caret.line, false);
        self.request_wrap_reveal();
        if let Some(display) = self.display_row(&self.buffer.borrow(), caret) {
            self.scroll_top = self.layout().scroll_to_reveal(display);
        }
        self.reveal_column(caret);
    }

    /// Runs one editor action.
    pub(crate) fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        if self.go_to_input.is_some() {
            self.run_go_to_command(command, cx);
            return;
        }
        if self.find_action(command, window, cx) {
            return;
        }
        self.editor_command(command, cx);
    }

    fn should_queue_input(&self) -> bool {
        !self.replaying && !self.input_order.borrow().is_empty()
    }

    fn queue_input(&mut self, input: Input, cx: &mut Context<Self>) {
        if self.replaying {
            // A second layout wait replaces the current motion in place.
            // Its slot in the document order is still at the front.
            self.input.push_back(input);
            return;
        }
        self.input_order.borrow_mut().push_back(cx.weak_entity());
        let first = self.input.is_empty();
        let edit = match &input {
            Input::Text(_) | Input::Find(FindControl::Replace(_)) | Input::AwaitFind => true,
            Input::Command(command) => matches!(
                command,
                Command::Backspace
                    | Command::DeleteForward
                    | Command::DeleteLine
                    | Command::DuplicateLine
                    | Command::Newline
                    | Command::Tab
                    | Command::Outdent
                    | Command::ToggleLineComment
                    | Command::MoveLine(_)
                    | Command::Undo
                    | Command::Redo
                    | Command::Reformat
            ),
            _ => false,
        };
        if edit {
            self.record_edit();
        }
        self.input.push_back(input);
        if !first && (!edit || self.queued_edit) {
            return;
        }
        self.queued_edit |= edit;
        if let Some(owner) = &self.save_owner {
            let view = cx.entity();
            let _ = owner.update(cx, |owner, cx| {
                if !owner.pending_splits.contains(&view) {
                    owner.pending_splits.push(view);
                }
                cx.notify();
            });
        } else {
            cx.notify();
        }
    }

    fn finish_input(&mut self, cx: &mut Context<Self>) {
        if !self.waiting_for_input() {
            let save = std::mem::take(&mut self.save_after_input);
            self.resume_save(save, cx);
        }
        cx.notify();
    }

    fn drain_input(&mut self, cx: &mut Context<Self>) {
        let mut input = std::mem::take(&mut self.input);
        while let Some(next) = input.pop_front() {
            self.replaying = true;
            match next {
                Input::OpenFind(replace, handle, revision) => {
                    self.replay_find(replace, handle, revision, cx);
                }
                Input::Find(control) => self.run_find_control(control, cx),
                Input::AwaitFind => {}
                Input::WrapMode(enabled) => self.set_soft_wrap(enabled, cx),
                Input::ResumeMove(motion, select) => self.apply_motion(motion, select, cx),
                Input::GoTo(line, column) => self.jump_to_line(line, column, cx),
                Input::Command(command) => self.editor_command(command, cx),
                Input::Text(text) => self.type_text(&text, cx),
                Input::Gutter(action, source, offset, at) => {
                    self.replay_gutter(action, source, offset, at, cx);
                }
                Input::Select(offset, extend) => self.select_to(offset, extend, cx),
                Input::Click(at, extend, toggle) => self.pointer_click(at, extend, toggle, cx),
                Input::Drag(at) => self.extend_to_pointer(at, cx),
                Input::Scroll(y, x) => {
                    self.scroll_by(y, cx);
                    self.scroll_horizontal(x, cx);
                }
            }
            self.replaying = false;
            // Adjacent controls can invalidate the in-flight replacement. Move
            // its wait to the last such control, never past another pane or edit.
            if self.awaiting_find()
                && matches!(input.front(), Some(Input::Find(_)))
                && self
                    .input_order
                    .borrow()
                    .get(1)
                    .is_some_and(|view| view.entity_id() == cx.entity_id())
            {
                self.input.pop_front();
            }
            if !self.input.is_empty() {
                self.input.append(&mut input);
                return;
            }
            let mut order = self.input_order.borrow_mut();
            order.pop_front();
            if let Some(view) = order.front()
                && view.entity_id() != cx.entity_id()
            {
                // Deliver document edits to the next view before it consults
                // its selection. A nested update would see the old offsets.
                let view = view.clone();
                cx.defer(move |cx| {
                    let _ = view.update(cx, Editor::drain_input);
                });
                if !input.is_empty() {
                    self.input = input;
                    return;
                }
                break;
            }
        }
        self.queued_find = FindTarget::Current;
        self.queued_edit = false;
        if let Some(owner) = &self.save_owner {
            let id = cx.entity_id();
            let _ = owner.update(cx, |owner, cx| {
                owner.pending_splits.retain(|view| view.entity_id() != id);
                owner.finish_input(cx);
            });
        } else {
            self.finish_input(cx);
        }
    }

    fn editor_command(&mut self, command: Command, cx: &mut Context<Self>) {
        // Prompt input stays local. Only a committed jump depends on document order.
        if command != Command::GoToLine && self.should_queue_input() {
            self.queue_input(Input::Command(command), cx);
            return;
        }
        match command {
            Command::Move(motion, select) => self.move_caret(motion, select, cx),
            Command::ToggleSoftWrap => {
                self.set_soft_wrap(!self.wrap.enabled, cx);
            }
            Command::Backspace => self.delete_selection_or(motion::prev_char, cx),
            Command::DeleteForward => self.delete_selection_or(motion::next_char, cx),
            Command::DeleteLine => {
                let (range, line) = motion::delete_lines(&self.buffer.borrow(), &self.selection());
                let column = self.buffer.borrow().offset_to_point(self.head).column;
                self.edit_buffer(range, "", cx);
                let line = line.min(self.buffer.borrow().line_count() - 1);
                let caret = self
                    .buffer
                    .borrow()
                    .point_to_offset(Point::new(line, column));
                self.set_caret(caret, cx);
            }
            Command::DuplicateLine => {
                self.secondary.clear();
                let copy = motion::duplicate(&self.buffer.borrow(), &self.selection(), self.head);
                self.edit_buffer(copy.at..copy.at, &copy.text, cx);
                self.anchor = copy.anchor;
                self.head = copy.head;
                self.after_change(cx);
            }
            Command::Newline => {
                let unit = edit::indent_unit(&self.buffer.borrow());
                if !self.secondary.is_empty() {
                    self.newline_at_cursors(&unit, cx);
                    return;
                }
                let change = edit::newline(&self.buffer.borrow(), self.anchor, self.head, &unit);
                self.apply_edit(change, cx);
            }
            Command::Tab | Command::Outdent => {
                let unit = edit::indent_unit(&self.buffer.borrow());
                if command == Command::Tab && !self.secondary.is_empty() {
                    self.type_at_cursors(&unit, cx);
                    return;
                }
                let change = if command == Command::Outdent {
                    edit::outdent_lines(&self.buffer.borrow(), self.anchor, self.head, &unit)
                } else if self.anchor == self.head {
                    self.insert_text(&unit, cx);
                    return;
                } else {
                    edit::indent_lines(&self.buffer.borrow(), self.anchor, self.head, &unit)
                };
                if let Some(change) = change {
                    self.apply_edit(change, cx);
                }
            }
            Command::ToggleLineComment => {
                let style = self
                    .path
                    .as_deref()
                    .and_then(Language::from_path)
                    .and_then(Language::comment_style);
                let change = style.and_then(|style| {
                    edit::toggle_comment(&self.buffer.borrow(), self.anchor, self.head, style)
                });
                if let Some(change) = change {
                    self.apply_edit(change, cx);
                }
            }
            Command::MoveLine(down) => {
                let change = edit::move_lines(&self.buffer.borrow(), self.anchor, self.head, down);
                if let Some(change) = change {
                    self.apply_edit(change, cx);
                }
            }
            Command::ExtendSelection | Command::ShrinkSelection => {
                self.resize_selection(command == Command::ExtendSelection, cx);
            }
            Command::MatchingBrace => self.sync_brackets(true, cx),
            Command::Collapse => self.fold_scope(cx),
            Command::Expand => self.unfold_scope(cx),
            Command::CaretsOnSelectedLines => self.carets_on_selected_lines(cx),
            Command::GoToLine => {
                self.go_to_input = Some(String::new());
                cx.notify();
            }
            Command::DismissGoToLine if !self.secondary.is_empty() => {
                self.secondary.clear();
                cx.notify();
            }
            Command::DismissGoToLine | Command::FindNext(_) => cx.propagate(),
            Command::OpenFind(_) => unreachable!("handled by find_action"),
            Command::Undo | Command::Redo => {
                self.edit_history(command == Command::Redo, cx);
            }
            Command::Reformat => {
                self.secondary.clear();
                self.format_buffer(None, cx);
            }
            Command::Save => self.save(cx),
        }
    }

    fn apply_edit(&mut self, change: Change, cx: &mut Context<Self>) {
        self.secondary.clear();
        self.edit_buffer(change.range, &change.text, cx);
        self.anchor = change.anchor;
        self.head = change.head;
        self.after_change(cx);
    }

    fn resize_selection(&mut self, grow: bool, cx: &mut Context<Self>) {
        self.secondary.clear();
        if grow {
            let Some(range) = edit::next_selection(&self.buffer.borrow(), &self.selection()) else {
                return;
            };
            self.selection_history.push((self.anchor, self.head));
            (self.anchor, self.head) = if self.anchor <= self.head {
                (range.start, range.end)
            } else {
                (range.end, range.start)
            };
        } else if let Some(selection) = self.selection_history.pop() {
            (self.anchor, self.head) = selection;
        } else {
            return;
        }
        self.cancel_moved_format();
        self.goal_column = None;
        self.reveal_caret();
        self.sync_horizontal(cx);
        cx.notify();
    }

    fn run_go_to_command(&mut self, command: Command, cx: &mut Context<Self>) {
        match command {
            Command::DismissGoToLine => self.go_to_input = None,
            Command::Backspace => {
                if let Some(input) = &mut self.go_to_input {
                    input.pop();
                }
            }
            Command::Newline => {
                if let Some((line, column)) = self
                    .go_to_input
                    .as_deref()
                    .and_then(edit::parse_line_column)
                {
                    self.go_to_input = None;
                    if self.should_queue_input() {
                        self.queue_input(Input::GoTo(line, column), cx);
                    } else {
                        self.jump_to_line(line, column, cx);
                        return;
                    }
                }
            }
            _ => return,
        }
        cx.notify();
    }

    fn jump_to_line(&mut self, line: usize, column: usize, cx: &mut Context<Self>) {
        let caret = edit::go_to(&self.buffer.borrow(), line, column);
        self.set_caret(caret, cx);
    }

    /// Provide a deterministic visual row step and a foreground layout delay.
    #[cfg(any(test, feature = "test-support"))]
    pub fn delay_next_row(&mut self, step: usize) {
        self.test_row_step = Some(step);
        self.layout_wait = Some(Task::ready(()));
    }

    fn move_caret(&mut self, motion: Motion, select: bool, cx: &mut Context<Self>) {
        let command = Command::Move(motion, select);
        if self.should_queue_input() {
            self.queue_input(Input::Command(command), cx);
            return;
        }
        if matches!(motion, Motion::Up | Motion::Down)
            && let Some(layout) = self.layout_wait.take()
        {
            self.queue_input(Input::ResumeMove(motion, select), cx);
            cx.spawn(async move |editor, cx| {
                layout.await;
                let _ = editor.update(cx, Editor::drain_input);
            })
            .detach();
            return;
        }
        self.apply_motion(motion, select, cx);
    }

    fn apply_motion(&mut self, motion: Motion, select: bool, cx: &mut Context<Self>) {
        if matches!(motion, Motion::Up | Motion::Down) && self.wait_for_wrap(cx) {
            self.queue_input(Input::ResumeMove(motion, select), cx);
            return;
        }
        if !self.secondary.is_empty() {
            self.move_secondary_cursors(motion, select, cx);
            return;
        }
        let selection = self.selection();
        let goal = self
            .goal_column
            .unwrap_or_else(|| self.vertical_goal(&self.buffer.borrow(), self.head));
        // Without Shift, left and right collapse a selection to its edge.
        let to = match motion {
            Motion::Left if !select && !selection.is_empty() => selection.start,
            Motion::Right if !select && !selection.is_empty() => selection.end,
            _ => self.motion_target(self.head, goal, motion),
        };
        self.set_head(to, select);
        self.selection_history.clear();
        self.reveal_caret();
        self.sync_horizontal(cx);
        self.goal_column = matches!(motion, Motion::Up | Motion::Down).then_some(goal);
        cx.notify();
    }

    fn vertical_goal(&self, buffer: &Buffer, head: usize) -> usize {
        let point = buffer.offset_to_point(head);
        if self.wrap_map(buffer).is_none() {
            return point.column;
        }
        let Some(display) = self.display_row(buffer, point) else {
            return point.column;
        };
        let row = self.visual_row(buffer, display);
        display_column(
            row.chars(buffer),
            point.column.saturating_sub(row.columns.start),
            self.layout().cells_in(self.bounds.size.width.as_f32()),
        )
    }

    fn motion_target(&self, head: usize, goal: usize, motion: Motion) -> usize {
        let buffer = self.buffer.borrow();
        #[cfg(any(test, feature = "test-support"))]
        if let Some(step) = self.test_row_step {
            match motion {
                Motion::Down => return (head + step).min(buffer.len_chars()),
                Motion::Up => return head.saturating_sub(step),
                _ => {}
            }
        }
        let wrapped = self.wrap_map(&buffer).is_some();
        if matches!(motion, Motion::Up | Motion::Down) && (wrapped || self.folds.has_folds()) {
            let at = buffer.offset_to_point(head);
            if let Some(display) = self.display_row(&buffer, at) {
                let adjacent = match motion {
                    Motion::Up => display.checked_sub(1),
                    _ => Some(display + 1).filter(|next| *next < self.row_count(&buffer)),
                };
                if let Some(display) = adjacent {
                    let row = self.visual_row(&buffer, display);
                    return if wrapped {
                        row.offset_at_cell(&buffer, goal as f32)
                    } else {
                        buffer.point_to_offset(Point::new(row.line, goal))
                    };
                }
            }
            return if motion == Motion::Up {
                0
            } else {
                buffer.len_chars()
            };
        }
        motion::target(&buffer, head, goal, motion)
    }

    /// Deletes the selection, or the span from the caret to `step` of it.
    fn delete_selection_or(&mut self, step: fn(&Buffer, usize) -> usize, cx: &mut Context<Self>) {
        if !self.secondary.is_empty() {
            self.delete_at_cursors(step, cx);
            return;
        }
        let mut range = self.selection();
        if range.is_empty() {
            let to = step(&self.buffer.borrow(), self.head);
            range = to.min(self.head)..to.max(self.head);
        }
        self.replace(range, "", cx);
    }

    /// Types `text` over the selection.
    fn insert_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.should_queue_input() {
            self.queue_input(Input::Text(text.to_owned()), cx);
            return;
        }
        self.replace(self.selection(), text, cx);
    }

    fn replace(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        let inserted = self.edit_buffer(range, text, cx);
        self.set_caret(inserted.end, cx);
    }

    /// Replaces the chars `range` with `text` in the buffer and tells the highlighter. Every
    /// text change but undo and redo goes through here.
    fn edit_buffer(
        &mut self,
        range: Range<usize>,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Range<usize> {
        let changed = !range.is_empty() || !text.is_empty();
        if changed {
            self.record_edit();
        }
        let mut buffer = self.buffer.borrow_mut();
        let track = self.document_changes.is_some() || self.horizontal.has_index();
        let record = changed && (self.highlighter.is_some() || track);
        let coordinates = record.then(|| {
            let syntax = text_edit(buffer.rope(), range.clone(), text);
            let column = range.start - buffer.rope().line_to_char(syntax.start.row);
            (syntax, buffer.line_count(), column)
        });
        let wrap_source = self.wrap_map(&buffer).map(|_| buffer.rope().clone());
        let inserted = buffer.edit(range.clone(), text);
        let edit = coordinates.map(|(syntax, before, column)| {
            let rope = buffer.rope();
            let edit =
                DocumentEdit::new(range.clone(), inserted.len(), syntax, before, column, rope);
            self.horizontal.advance_index(edit);
            self.horizontal.finish_edit(rope);
            edit
        });
        drop(buffer);
        if let Some(source) = wrap_source {
            self.update_wrap_after_edit(&source, range, inserted.clone());
        }
        if let Some(edit) = edit {
            self.folds.edit(edit.rows);
            if let Some(highlighter) = &mut self.highlighter {
                highlighter.record_edit(edit.syntax);
            }
            self.publish_document(DocumentChange::Edit(edit), cx);
        } else if changed && self.emit_text_changes {
            cx.emit(TextChanged::Edit);
        }
        inserted
    }

    /// Starts the background reparse the buffer needs, if there is one and none is running:
    /// after an edit, or when the visible lines have no colors yet. Cheap when there is
    /// nothing to do, so the paint step calls it on every frame.
    fn sync_highlights(&mut self, cx: &mut Context<Self>) {
        self.update_highlights(None, cx);
    }

    fn update_highlights(&mut self, output: Option<JobOutput>, cx: &mut Context<Self>) {
        #[cfg(feature = "scroll-work")]
        let _sync = Probe::time(&self.work, Phase::Sync);
        let visible = self.layout().visible_lines();
        let buffer = self.buffer.borrow();
        let regions = (self.folds.has_folds()
            || self.wrap_map(&buffer).is_some_and(WrapMap::has_breaks))
        .then(|| self.visible_source_lines(&buffer, visible.clone()));
        let Some(highlighter) = &mut self.highlighter else {
            return;
        };
        let regions = regions.as_deref().unwrap_or(std::slice::from_ref(&visible));
        let mut retained = false;
        if let Some(output) = output {
            match highlighter.finish_visible(output, buffer.rope(), regions) {
                Delivery::Accepted => {
                    #[cfg(all(feature = "scroll-work", test))]
                    if let Some(observer) = &mut self.observation {
                        observer.accept(highlighter.scroll_coverage());
                    }
                    #[cfg(feature = "scroll-work")]
                    if let Some(probe) = &self.work {
                        probe.job(true);
                    }
                    // A new syntax window can recolor unchanged text.
                    self.viewport.take();
                    cx.notify();
                }
                Delivery::Retained => retained = true,
                Delivery::Disabled => {
                    self.viewport.take();
                    cx.notify();
                }
                Delivery::Stale => {}
            }
        }
        // Partial coverage needs a follow-up even though we skipped the redraw.
        let Some(job) = highlighter.request_regions(buffer.rope(), regions) else {
            if retained {
                drop(buffer);
                self.sync_brackets(false, cx);
                self.sync_fold(cx);
            }
            return;
        };
        drop(buffer);
        #[cfg(test)]
        if let Some(palettes) = &self.palettes {
            let incremental = job.incremental_edit();
            palettes.incremental.borrow_mut().push(incremental);
        }
        #[cfg(all(feature = "scroll-work", test))]
        if let Some(observer) = &mut self.observation {
            observer.launched += 1;
        }
        let work = cx.background_executor().spawn(async move { job.run() });
        #[cfg(feature = "scroll-work")]
        if let Some(probe) = &self.work {
            probe.job(false);
        }
        self.highlight_task = Some(cx.spawn(async move |this, cx| {
            let output = work.await;
            this.update(cx, |editor, cx| editor.finish_highlight(output, cx))
                .ok();
        }));
    }

    /// A job came back. It is dropped if the text changed since it started, and then the
    /// edits that came in meanwhile start the next one.
    fn finish_highlight(&mut self, output: JobOutput, cx: &mut Context<Self>) {
        #[cfg(test)]
        if let Some(slot) = &mut self.held {
            *slot = Some(output);
            return;
        }
        self.update_highlights(Some(output), cx);
    }

    /// Look up the first byte once. Adjacent rows share a byte boundary, even
    /// when a line is clipped or ends in CRLF. Only style visible cells.
    fn styled_rows<'a>(
        &'a self,
        rope: &'a Rope,
        visible: Range<usize>,
        max_cells: usize,
    ) -> impl Iterator<Item = (usize, StyledLine)> + 'a {
        let mut byte = rope.line_to_byte(visible.start);
        // A sequential cursor avoids a tree descent per row, but Ropey's cursor
        // walks every byte in a line. Keep indexed access for minified files.
        let end = rope.line_to_byte(visible.end);
        let mut rows = (end - byte <= 16 * 1024).then(|| rope.lines_at(visible.start));
        visible.map(move |line| {
            #[cfg(test)]
            self.rows_styled.set(self.rows_styled.get() + 1);
            let slice = match &mut rows {
                Some(rows) => rows.next().expect("visible lines are inside the rope"),
                None => rope.line(line),
            };
            let left = window_start(slice, self.left);
            let start = if left == 0 {
                byte
            } else {
                byte + slice.char_to_byte(left)
            };
            byte += slice.len_bytes();
            let spans = match &self.highlighter {
                Some(highlighter) => highlighter.spans_for(start..byte),
                None => &[],
            };
            let chars = row_chars(slice, left).take_while(|&ch| !matches!(ch, '\r' | '\n'));
            let phase = self.horizontal.origins.get(&line).copied().unwrap_or(0);
            (line, style_line_from(chars, start, spans, max_cells, phase))
        })
    }

    #[cfg(test)]
    fn styled_line(&self, line: usize, max_cells: usize) -> StyledLine {
        let buffer = self.buffer.borrow();
        let mut rows = self.styled_rows(buffer.rope(), line..line + 1, max_cells);
        rows.next().unwrap().1
    }

    fn styled_row(&self, buffer: &Buffer, row: &Row, start: usize, max_cells: usize) -> StyledLine {
        use crate::highlight::style_line;

        let rope = buffer.rope();
        let chars = rope.chars_at(start).take(row.columns.len());
        // Plain and oversized documents have no syntax spans. Avoid two rope
        // lookups per row when there are no byte offsets to match.
        if let Some(highlighter) = &self.highlighter
            && !highlighter.spans().is_empty()
        {
            let from = rope.char_to_byte(start);
            let to = rope.char_to_byte(start + row.columns.len());
            return style_line(chars, from, highlighter.spans_for(from..to), max_cells);
        }
        style_line(chars, 0, &[], max_cells)
    }

    fn set_caret(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.secondary.clear();
        self.set_head(offset, false);
        self.after_change(cx);
    }

    fn after_change(&mut self, cx: &mut Context<Self>) {
        self.selection_history.clear();
        self.goal_column = None;
        self.sync_wrap(cx);
        self.reveal_caret();
        self.sync_horizontal(cx);
        self.restart_find(cx);
        self.cancel_edited_format();
        cx.notify();
    }

    /// Typed text. Keys held with Cmd, Ctrl or Fn are shortcuts, not text,
    /// and keys that make control chars (Enter, Tab) have their own actions.
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if modifiers.platform && self.find_input_shortcut(&keystroke.key, window, cx) {
            cx.stop_propagation();
            return;
        }
        if modifiers.platform || modifiers.control || modifiers.function {
            return;
        }
        let Some(text) = keystroke.key_char.as_deref() else {
            return;
        };
        if text.is_empty() || text.chars().any(char::is_control) {
            return;
        }
        if self.type_find(text, window, cx) {
            cx.stop_propagation();
            return;
        }
        self.type_text(text, cx);
        cx.stop_propagation();
    }

    fn type_text(&mut self, text: &str, cx: &mut Context<Self>) {
        // Text already queued for the document must not enter a newer prompt.
        if !self.replaying
            && let Some(input) = &mut self.go_to_input
        {
            input.extend(
                text.chars()
                    .filter(|ch| ch.is_ascii_digit() || *ch == ':')
                    .take(48usize.saturating_sub(input.len())),
            );
            cx.notify();
        } else if self.should_queue_input() {
            self.queue_input(Input::Text(text.to_owned()), cx);
        } else if !self.secondary.is_empty() {
            self.type_at_cursors(text, cx);
        } else if matches!(text, "(" | ")" | "[" | "]" | "{" | "}" | "\"" | "'" | "`") {
            let change = edit::typed(&self.buffer.borrow(), self.anchor, self.head, text);
            self.apply_edit(change, cx);
        } else {
            self.replace(self.selection(), text, cx);
        }
    }

    /// Saves the buffer to its path on the background executor. Saves of one
    /// buffer are serialized: while one is writing, Cmd+S only asks for
    /// another when it ends, with the text as it is then. Completions then
    /// arrive in write order and `mark_saved` never moves back to an older
    /// version. A buffer without a path, or without changes, is not written.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        if let Some(owner) = self.save_owner.clone() {
            owner.update(cx, Editor::save).ok();
            return;
        }
        if self.waiting_for_input() {
            self.save_after_input = true;
            return;
        }
        if self.saving || self.path_move_pending {
            self.save_again = true;
            return;
        }
        if !self.buffer.borrow().is_modified() {
            return;
        }
        let Some(path) = self.path.clone() else {
            return;
        };
        if self.format_on_save && self.format_buffer(Some(path.clone()), cx) {
            self.saving = true;
            return;
        }
        self.start_save(path, cx);
    }

    /// Keep the returned input generation alive while closing this owner.
    /// A close response must never redirect a queued write to newer input.
    pub fn save_for_close(&mut self, cx: &mut Context<Self>) -> Rc<u64> {
        let accepted = Rc::new(self.edit_generation());
        if self.saving && self.writing.is_none() {
            // Join the formatter without requesting another ordinary Save.
            self.bind_format_close(&accepted, false);
        } else {
            self.close_again = Rc::downgrade(&accepted);
            self.resume_save(false, cx);
        }
        accepted
    }

    /// Keeps a save from writing the old path while the project moves this document.
    pub fn begin_path_move(&mut self) {
        debug_assert!(self.save_owner.is_none() && !self.saving && !self.path_move_pending);
        self.path_move_pending = true;
    }

    /// Preserves the shared buffer and per-pane editor state when its filename changes.
    pub fn finish_path_move(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        if let Some(path) = path {
            self.path = Some(path);
        }
        if std::mem::take(&mut self.path_move_pending) && std::mem::take(&mut self.save_again) {
            self.save(cx);
        }
        cx.notify();
    }

    pub fn abort_path_move(&mut self, cx: &mut Context<Self>) {
        self.path_move_pending = false;
        self.save_again = false;
        cx.notify();
    }

    fn start_save(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.saving = true;
        self.save_again = false;
        let snapshot = self.buffer.borrow_mut().snapshot();
        let version = snapshot.version();
        self.writing = Some(version);
        let write = cx.background_executor().spawn((self.saver)(snapshot, path));
        self.save_task = Some(cx.spawn(async move |this, cx| {
            let result = write.await;
            this.update(cx, |editor, cx| editor.finish_save(version, result, cx))
                .ok();
        }));
    }

    fn finish_save(&mut self, version: u64, result: io::Result<()>, cx: &mut Context<Self>) {
        self.saving = false;
        self.writing = None;
        match result {
            Ok(()) => {
                self.buffer.borrow_mut().mark_saved(version);
                self.save_error = None;
            }
            Err(error) => {
                eprintln!("openstorm: could not save: {error}");
                self.save_error = Some(error.to_string());
            }
        }
        let save = std::mem::take(&mut self.save_again);
        self.resume_save(save, cx);
        self.publish_document(DocumentChange::Save, cx);
        cx.notify();
    }

    fn resume_save(&mut self, explicit: bool, cx: &mut Context<Self>) {
        if self.saving || self.waiting_for_input() {
            if explicit {
                self.save(cx);
            }
            return;
        }
        let close = std::mem::take(&mut self.close_again)
            .upgrade()
            .filter(|accepted| **accepted == self.edit_generation());
        if explicit || close.is_some() {
            self.save(cx);
            if let Some(accepted) = close {
                self.bind_format_close(&accepted, !explicit);
            }
        }
    }

    #[cfg(feature = "scroll-work")]
    pub fn configure_scroll_control(&mut self, probe: Option<Probe>) {
        self.scroll_control = true;
        self.work = probe;
    }

    pub fn scroll_by(&mut self, delta: f64, cx: &mut Context<Self>) {
        if self.should_queue_input() {
            self.queue_input(Input::Scroll(delta, 0.), cx);
            return;
        }
        if delta != 0. {
            self.wrap.manual_scroll(delta);
        }
        let scroll_top = self.layout().clamp_scroll(self.scroll_top + delta);
        if scroll_top != self.scroll_top {
            self.scroll_top = scroll_top;
            self.scroll_viewport(cx);
            cx.notify();
        }
    }

    fn update_bounds(&mut self, bounds: Bounds<Pixels>, cx: &mut Context<Self>) {
        let old = self.bounds.size;
        let keep_visible = self.wrap.enabled
            && old != bounds.size
            && self.layout_ready()
            && self.wrap_caret_visible();
        self.bounds = bounds;
        self.sync_wrap(cx);
        if self.wrap.enabled {
            if keep_visible {
                self.reveal_caret();
            }
            return;
        }
        if old != bounds.size {
            let caret = self.buffer.borrow().offset_to_point(self.head);
            let visible = self.layout().visible_lines();
            let display = self.folds.display_line(caret.line);
            if display.is_none_or(|row| !visible.contains(&row)) {
                self.scroll_viewport(cx);
                return;
            }
            if old.width != bounds.size.width {
                self.reveal_column(caret);
            }
        }
        self.sync_horizontal(cx);
    }

    fn local(&self, position: gpui_kit::Point<Pixels>) -> (f32, f32) {
        let local = position - self.bounds.origin;
        (local.x.as_f32(), local.y.as_f32())
    }

    // Use the gap between the numbered gutter and the text. Breakpoints and
    // fold controls occupy the gutter itself. Reject blank space below EOF.
    fn test_gutter_hit(&self, layout: &Layout, x: f32, y: f32) -> bool {
        let display = layout.line_at_y(y);
        (layout.gutter_width()..layout.text_left()).contains(&x)
            && (layout.line_y(display)..layout.line_y(display + 1)).contains(&y)
            && self.current_test_lines().is_some_and(|lines| {
                let row = self.visual_row(&self.buffer.borrow(), display);
                row.columns.start == 0 && lines.contains_key(&row.line)
            })
    }

    fn painted_row(&self, buffer: &Buffer, display: usize) -> Row {
        let mut row = self.visual_row(buffer, display);
        if self.left != 0 {
            row.columns.start = window_start(buffer.rope().line(row.line), self.left);
        }
        row
    }

    fn hit_test_row(&self, layout: &Layout, x: f32, y: f32) -> (usize, usize, bool) {
        let buffer = self.buffer.borrow();
        let row = self.visual_row(&buffer, layout.line_at_y(y));
        let x = x.min(self.bounds.size.width.as_f32());
        if !self.wrap.enabled {
            return (layout.hit_test_line(&buffer, x, row.line), row.line, true);
        }
        let cell = (x - layout.text_left()) / layout.metrics.cell_width;
        (
            row.offset_at_cell(&buffer, cell),
            row.line,
            row.columns.start == 0,
        )
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        if self.should_queue_input() && self.find_pending() {
            self.queued_find = FindTarget::Editor;
        }
        self.find_focus_revision = self.find_focus_revision.wrapping_add(1);
        self.selecting = false;
        self.autoscroll = None;
        let (x, y) = self.local(event.position);
        let layout = self.layout();
        let (offset, line, first) = self.hit_test_row(&layout, x, y);
        let display = layout.line_at_y(y);
        let in_row = first && (layout.line_y(display)..layout.line_y(display + 1)).contains(&y);
        let breakpoint = in_row && Layout::BREAKPOINT_LANE.contains(&x);
        let fold = in_row && layout.fold_marker_span().contains(&x);
        let action = if breakpoint && self.supports_breakpoints() {
            Some(GutterAction::Breakpoint)
        } else if self.test_gutter_hit(&layout, x, y) {
            Some(GutterAction::RunTest)
        } else if fold && self.folds.begins_after(line) {
            Some(GutterAction::Expand)
        } else {
            None
        };
        if let Some(action) = action {
            if self.should_queue_input() || self.wait_for_wrap(cx) {
                let source = self.buffer().rope().clone();
                let click = Input::Gutter(action, source, offset, event.position);
                self.queue_input(click, cx);
                return;
            }
            self.select_to(offset, false, cx);
            match action {
                GutterAction::Breakpoint => {
                    window.dispatch_action(Box::new(actions::ToggleBreakpoint), cx);
                }
                GutterAction::RunTest => {
                    window.dispatch_action(Box::new(actions::RunCurrentTest), cx);
                }
                GutterAction::Expand => self.editor_command(Command::Expand, cx),
            }
            return;
        }
        let toggle = event.modifiers.alt && event.modifiers.shift;
        self.selecting = !toggle;
        self.pointer = event.position;
        self.pointer_click(event.position, event.modifiers.shift, toggle, cx);
    }

    fn replay_gutter(
        &mut self,
        action: GutterAction,
        source: Rope,
        offset: usize,
        at: gpui_kit::Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self.wait_for_wrap(cx) {
            self.queue_input(Input::Gutter(action, source, offset, at), cx);
            return;
        }
        // Reflow moves the painted marker, but its source offset stays valid.
        // After an edit only a breakpoint can target the newly hit row.
        let unchanged = self.buffer().rope().is_instance(&source);
        if unchanged {
            self.select_to(offset, false, cx);
        } else {
            let (x, y) = self.local(at);
            let layout = self.layout();
            let (offset, _, first) = self.hit_test_row(&layout, x, y);
            let row = layout.line_at_y(y);
            self.select_to(offset, false, cx);
            if !matches!(action, GutterAction::Breakpoint)
                || !first
                || !(layout.line_y(row)..layout.line_y(row + 1)).contains(&y)
            {
                return;
            }
        }
        let line = self.buffer().offset_to_point(self.head).line;
        match action {
            GutterAction::Breakpoint => {
                if let Ok(line) = u32::try_from(line + 1) {
                    let request = BreakpointRequested(line);
                    if let Some(owner) = &self.save_owner {
                        let _ = owner.update(cx, |_, cx| cx.emit(request));
                    } else {
                        cx.emit(request);
                    }
                }
            }
            GutterAction::RunTest => {
                if let Some((line, name)) = self.test_at_caret() {
                    let request = TestRunRequested { line, name };
                    if let Some(owner) = &self.save_owner {
                        let _ = owner.update(cx, |_, cx| cx.emit(request));
                    } else {
                        cx.emit(request);
                    }
                }
            }
            GutterAction::Expand if self.folds.begins_after(line) => self.unfold_scope(cx),
            GutterAction::Expand => {}
        }
    }

    fn pointer_offset(&self, at: gpui_kit::Point<Pixels>) -> usize {
        let (x, y) = self.local(at);
        let layout = self.layout();
        self.hit_test_row(&layout, x, y).0
    }

    fn pointer_click(
        &mut self,
        at: gpui_kit::Point<Pixels>,
        extend: bool,
        toggle: bool,
        cx: &mut Context<Self>,
    ) {
        if self.should_queue_input() || self.wait_for_wrap(cx) {
            self.queue_input(Input::Click(at, extend, toggle), cx);
            return;
        }
        let offset = self.pointer_offset(at);
        if toggle {
            self.toggle_caret(offset, cx);
        } else {
            self.select_to(offset, extend, cx);
        }
    }

    /// A pointer move anywhere in the window. GPUI element listeners only
    /// fire while the pointer is over the element, so a drag is followed
    /// with a window-level listener (see `paint`).
    fn pointer_moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if !self.selecting {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.selecting = false;
            self.autoscroll = None;
            return;
        }
        self.pointer = event.position;
        self.extend_to_pointer(self.pointer, cx);
        if self.autoscroll_step() == 0. {
            self.autoscroll = None;
        } else {
            self.start_autoscroll(cx);
        }
    }

    fn pointer_released(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        if event.button == MouseButton::Left && self.selecting {
            self.selecting = false;
            self.autoscroll = None;
            if event.position != self.pointer {
                self.extend_to_pointer(event.position, cx);
            }
        }
    }

    fn extend_to_pointer(&mut self, at: gpui_kit::Point<Pixels>, cx: &mut Context<Self>) {
        if self.should_queue_input() || self.wait_for_wrap(cx) {
            // Every press and scroll is a separate entry. Never merge past it.
            let same_view = self
                .input_order
                .borrow()
                .back()
                .is_some_and(|view| view.entity_id() == cx.entity_id());
            if same_view && let Some(Input::Drag(last)) = self.input.back_mut() {
                *last = at;
            } else {
                self.queue_input(Input::Drag(at), cx);
            }
            return;
        }
        let offset = self.pointer_offset(at);
        self.set_head(offset, true);
        self.goal_column = None;
        cx.notify();
    }

    fn autoscroll_step(&self) -> f64 {
        let (_, y) = self.local(self.pointer);
        autoscroll_delta(
            y,
            self.bounds.size.height.as_f32(),
            self.metrics.line_height,
        )
    }

    /// While the pointer stays above or below the editor, no move events
    /// arrive, so a timer keeps scrolling and extending the selection.
    fn start_autoscroll(&mut self, cx: &mut Context<Self>) {
        if self.autoscroll.is_some() {
            return;
        }
        self.autoscroll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(AUTOSCROLL_INTERVAL).await;
                match this.update(cx, |editor, cx| editor.autoscroll_tick(cx)) {
                    Ok(true) => {}
                    _ => break,
                }
            }
        }));
    }

    /// One autoscroll step. Returns whether to keep going.
    fn autoscroll_tick(&mut self, cx: &mut Context<Self>) -> bool {
        let delta = self.autoscroll_step();
        if !self.selecting || delta == 0. {
            self.autoscroll = None;
            return false;
        }
        self.scroll_by(delta, cx);
        self.extend_to_pointer(self.pointer, cx);
        true
    }

    fn scroll_wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(self.metrics.line_height));
        let y = -f64::from(delta.y.as_f32());
        let x = -delta.x.as_f32();
        if !self.should_queue_input() {
            self.scroll_by(y, cx);
            self.scroll_horizontal(x, cx);
        } else {
            self.queue_input(Input::Scroll(y, x), cx);
        }
    }

    /// Measures the active font and keeps the first visible row when it changes.
    fn measure(&mut self, window: &Window, cx: &App) {
        if let Some(font) = cx
            .try_global::<EditorFont>()
            .filter(|font| *font != &self.font)
        {
            self.font = font.clone();
            let line_height = self.font.size * LINE_SPACING;
            self.scroll_top *= f64::from(line_height / self.metrics.line_height);
            self.metrics = Metrics {
                line_height,
                cell_width: self.font.size * 0.6,
            };
            self.measured = false;
        }
        if self.measured {
            return;
        }
        self.measured = true;
        let text_system = window.text_system();
        let font_id = text_system.resolve_font(&font(self.font.family.clone()));
        self.blank = ink::measure(window, &self.font, font_id);
        if let Ok(advance) = text_system.advance(font_id, px(self.font.size), 'm') {
            let cell_width = advance.width.as_f32();
            if cell_width > 0. {
                self.metrics.cell_width = cell_width;
            }
        }
    }
}

type PreparedLine = (usize, Rc<ColoredLine>, Option<Rc<ShapedLine>>);

#[derive(PartialEq)]
struct RowStyle {
    window: gpui_kit::AnyWindowHandle,
    appearance: WindowAppearance,
    font: EditorFont,
    metrics: Metrics,
    cells: usize,
    version: u64,
    syntax_version: Option<u64>,
}

struct PreparedViewport {
    style: RowStyle,
    visible: Range<usize>,
    lines: Rc<Vec<PreparedLine>>,
}

/// Everything the paint step needs, shaped during prepaint.
struct Frame {
    #[cfg(all(feature = "scroll-work", test))]
    prepared: Option<scroll_frame::Prepared>,
    #[cfg(feature = "scroll-work")]
    work: Option<Probe>,
    layout: Layout,
    blank: Option<ink::Blank>,
    colors: EditorColors,
    lines: Rc<Vec<PreparedLine>>,
    gutter: Vec<(usize, GutterMarker)>,
    inlay_hints: Vec<(gpui_kit::Point<Pixels>, ShapedLine)>,
    selection: Vec<Bounds<Pixels>>,
    brackets: [Option<Bounds<Pixels>>; 2],
    find_hits: Vec<Bounds<Pixels>>,
    caret: Option<Bounds<Pixels>>,
    secondary_carets: Vec<Bounds<Pixels>>,
    caret_row: Option<Bounds<Pixels>>,
    probe: Option<(PaintProbe, Painted)>,
    view: Option<(ViewProbe, PaintedView)>,
}

enum GutterMarker {
    Problem(bool),
    Change(LineChange),
    Breakpoint,
    Test,
    Fold,
}

impl Editor {
    /// A plain viewport skips the entire gutter pass. For annotated files,
    /// walk only visible entries, sharing one sparse list across all lanes.
    fn gutter_markers(
        &self,
        buffer: &Buffer,
        ranges: &[Range<usize>],
        visible: &Range<usize>,
        wrapped: bool,
    ) -> Vec<(usize, GutterMarker)> {
        let problems = self.current_problem_lines();
        let changes = self.current_changed_lines();
        let tests = self.current_test_lines();
        let folded = self.folds.has_folds();
        let mut gutter = Vec::new();
        if !folded
            && problems.is_none()
            && changes.is_none()
            && tests.is_none()
            && self.breakpoints.is_none()
        {
            return gutter;
        }
        let mut first_display = visible.start;
        for range in ranges {
            let mut push = |line: usize, marker| {
                let display = if wrapped {
                    let Some(row) = self.display_row(buffer, Point::new(line, 0)) else {
                        return;
                    };
                    // The viewport can start on a continuation of this line.
                    if !visible.contains(&row) {
                        return;
                    }
                    row
                } else {
                    first_display + (line - range.start)
                };
                gutter.push((display, marker));
            };
            if let Some(problems) = problems {
                for (&line, &error) in problems.range(range.clone()) {
                    push(line, GutterMarker::Problem(error));
                }
            }
            if let Some(changes) = changes {
                for (&line, &change) in changes.range(range.clone()) {
                    push(line, GutterMarker::Change(change));
                }
            }
            if let Some(markers) = &self.breakpoints {
                // DAP lines are one-based. Exclude lines hidden by folds.
                let first = u32::try_from(range.start).unwrap_or(u32::MAX);
                let last = u32::try_from(range.end).unwrap_or(u32::MAX);
                for &line in markers.range((Excluded(first), Included(last))) {
                    push(line as usize - 1, GutterMarker::Breakpoint);
                }
            }
            if let Some(tests) = tests {
                for (&line, _) in tests.range(range.clone()) {
                    push(line, GutterMarker::Test);
                }
            }
            if folded && !range.is_empty() && self.folds.begins_after(range.end - 1) {
                push(range.end - 1, GutterMarker::Fold);
            }
            first_display += range.len();
        }
        gutter
    }
}

/// A line shaped once in one run, with its syntax colors kept aside as `(bytes, color)` runs.
///
/// GPUI's `shape_line` starts a new font run at every color change, and the shaping cache is
/// keyed by those runs. On macOS each run is shaped on its own, so a line with a dozen colors
/// cost a dozen shapes, and a line that gained its colors was shaped again. Shaping the text in
/// one run and coloring the glyphs at paint time keeps the cost of a line to one shape, cached
/// by its text alone.
struct ColoredLine {
    #[cfg(all(feature = "scroll-work", test))]
    trace: Option<scroll_frame::Trace>,
    #[cfg(test)]
    text: String,
    layout: Arc<LineLayout>,
    colors: Vec<(usize, Hsla)>,
}

impl Editor {
    fn frame(
        &self,
        origin: gpui_kit::Point<Pixels>,
        appearance: WindowAppearance,
        focused: bool,
        window: &mut Window,
    ) -> Frame {
        #[cfg(feature = "scroll-work")]
        let _rows = Probe::time(&self.work, Phase::Rows);
        let colors = EditorColors::for_appearance(appearance);
        let layout = self.layout();
        let line_height = px(layout.metrics.line_height);
        let width = self.bounds.size.width;
        // A full final row has no continuation for its trailing caret.
        let caret_x = |x: f32| {
            if self.wrap.enabled {
                x.min((width.as_f32() - CARET_WIDTH).max(0.))
            } else {
                x
            }
        };
        // Share the selected font across the frame, including hints and line numbers.
        let text_system = window.text_system();
        let font_size = px(self.font.size);
        let hint_size = px(self.font.size - 1.);
        let mut run = [TextRun {
            len: 0,
            font: font(self.font.family.clone()),
            color: colors.text,
            background_color: None,
            underline: None,
            strikethrough: None,
        }];
        let row = |line: usize| {
            Bounds::new(
                origin + point(px(0.), px(layout.line_y(line))),
                size(width, line_height),
            )
        };
        let buffer = self.buffer.borrow();
        let selection = self.selection();
        let caret = buffer.offset_to_point(self.head);
        // Only the cells that fit on screen are copied, shaped and measured,
        // so the cost of a frame does not grow with line length.
        let max_cells = layout.cells_in(width.as_f32());
        let visible = layout.visible_lines();
        let brackets = self.bracket_offsets().map_or([None; 2], |offsets| {
            offsets.map(|offset| {
                let at = buffer.offset_to_point(offset);
                let display = self.display_row(&buffer, at)?;
                if !visible.contains(&display) {
                    return None;
                }
                let row = self.painted_row(&buffer, display);
                let start = row.offset(&buffer);
                let span = layout.for_line(at.line).selection_span(
                    row.chars(&buffer),
                    start,
                    row.columns.len(),
                    &(offset..offset + 1),
                    max_cells,
                )?;
                Some(Bounds::new(
                    origin + point(px(span.start), px(layout.line_y(display))),
                    size(px(span.end - span.start), line_height),
                ))
            })
        });

        let theme = syntax_theme(appearance);

        #[cfg(all(feature = "scroll-work", test))]
        let mut prepared = self
            .observation
            .as_ref()
            .map(|observer| observer.prepare(self.bounds, &layout, window));
        let mut lines = Vec::with_capacity(visible.len());
        let mut inlay_hints = Vec::new();
        let hints = self.current_hints();
        let mut selection_rects = Vec::new();
        let mut secondary_carets = Vec::new();
        let mut find_rects = Vec::new();
        let folded = self.folds.has_folds();
        let has_selection = !selection.is_empty() || !self.secondary.is_empty();
        let rope = buffer.rope();
        let wrapped = self.wrap_map(&buffer).is_some_and(WrapMap::has_breaks);
        // A plain viewport borrows one range. Start a new rope cursor only
        // where a fold separates two runs of visible source lines.
        let map_rows = folded || wrapped;
        let ranges = map_rows.then(|| self.visible_source_lines(&buffer, visible.clone()));
        let ranges = ranges.as_deref().unwrap_or(std::slice::from_ref(&visible));
        let gutter = self.gutter_markers(&buffer, ranges, &visible, wrapped);
        // Only plain source rows have stable display indices and tab origins.
        // Keep one viewport, without retaining a rope snapshot across edits.
        let plain = !folded && !self.wrap.enabled && self.left == 0;
        let reusable = plain && self.horizontal.origins.is_empty();
        // Prepared scroll evidence traces every row, so each frame shapes its own.
        #[cfg(all(feature = "scroll-work", test))]
        let reusable = reusable && prepared.is_none();
        let style = RowStyle {
            window: window.window_handle(),
            appearance,
            font: self.font.clone(),
            metrics: self.metrics,
            cells: max_cells,
            version: buffer.version(),
            syntax_version: self.highlighter.as_ref().map(Highlighter::version),
        };
        let previous = self.viewport.take();
        let previous = previous.filter(|old| reusable && old.style == style);
        // Seek directly to the exposed strip on either side of the overlap.
        let mut missing = [visible.clone(), 0..0];
        let ranges = if let Some(old) = &previous {
            missing[0].end = old.visible.start.clamp(visible.start, visible.end);
            missing[1] = old.visible.end.clamp(visible.start, visible.end)..visible.end;
            &missing[..]
        } else {
            ranges
        };
        let mut whole_rows = ranges
            .iter()
            .filter(|range| !range.is_empty())
            .flat_map(|range| self.styled_rows(rope, range.clone(), max_cells));
        for display in visible.clone() {
            let cached = previous.as_ref().filter(|v| v.visible.contains(&display));
            let (line, shaped, number, segment) = if let Some(old) = cached {
                let (_, shaped, number) = &old.lines[display - old.visible.start];
                #[cfg(feature = "scroll-work")]
                if let Some(probe) = &self.work
                    && number.is_some()
                {
                    probe.reused(display);
                }
                (display, shaped.clone(), number.clone(), None)
            } else {
                let (line, styled, segment) = if wrapped {
                    let row = self.visual_row(&buffer, display);
                    let start = row.offset(&buffer);
                    let styled = self.styled_row(&buffer, &row, start, max_cells);
                    (row.line, styled, Some((row, start)))
                } else {
                    let (line, styled) = whole_rows.next().unwrap();
                    (line, styled, None)
                };
                let first = segment
                    .as_ref()
                    .is_none_or(|(row, _)| row.columns.start == 0);
                let StyledLine { text, runs } = styled;
                let line_colors = runs
                    .into_iter()
                    .map(|(bytes, kind)| {
                        let color = kind.map_or(colors.text, |kind| token_color(&theme, kind));
                        (bytes, color)
                    })
                    .collect();
                run[0].len = text.len();
                run[0].color = colors.text;
                let shaped = Rc::new(ColoredLine {
                    #[cfg(all(feature = "scroll-work", test))]
                    trace: prepared.as_mut().map(|sample| sample.shape(line, &text)),
                    layout: text_system.layout_line(text.as_str(), font_size, &run, None),
                    colors: line_colors,
                    #[cfg(test)]
                    text,
                });
                #[cfg(feature = "scroll-work")]
                if let Some(probe) = &self.work {
                    probe.row(display, false);
                }
                let number = first.then(|| {
                    #[cfg(feature = "scroll-work")]
                    if let Some(probe) = &self.work {
                        probe.row(display, true);
                    }
                    let number = SharedString::from((line + 1).to_string());
                    run[0].len = number.len();
                    run[0].color = colors.line_number;
                    Rc::new(text_system.shape_line(number, font_size, &run, None))
                });
                (line, shaped, number, segment)
            };
            let last = segment.as_ref().is_none_or(|(row, _)| row.last);
            let y = px(layout.line_y(display));
            run[0].color = colors.line_number;
            if last
                && let Some(hint) = hints.and_then(|hints| hints.get(&line))
                && self.left <= buffer.line_len(line)
            {
                let x =
                    px(layout.text_left() + layout.metrics.cell_width * 2.) + shaped.layout.width;
                if x < width {
                    run[0].len = hint.len();
                    let glyphs = text_system.shape_line(hint.clone(), hint_size, &run, None);
                    inlay_hints.push((point(x, y), glyphs));
                }
            }
            lines.push((display, shaped, number));

            let hits = self.find_hits(display);
            if !has_selection && hits.is_empty() {
                continue;
            }
            // Plain scrolling needs no character offsets for selection or find overlays.
            let (start, len) = match segment {
                Some((row, start)) => (start, row.columns.len()),
                None => {
                    let len = buffer.line_len(line);
                    if self.left > len {
                        continue;
                    }
                    let left = window_start(rope.line(line), self.left);
                    (rope.line_to_char(line) + left, len - left)
                }
            };
            let layout = layout.for_line(line);
            let chars = || rope.chars_at(start).take(len);
            let row_selection = |range: &Range<usize>| {
                let end = if last {
                    range.end
                } else {
                    range.end.min(start + len)
                };
                (range.start < end)
                    .then(|| {
                        layout.selection_span(chars(), start, len, &(range.start..end), max_cells)
                    })
                    .flatten()
            };
            for (_, range) in hits {
                // A regex can start between CR and LF. Keep the exact hit
                // for navigation, but both characters share one painted cell.
                let mut from = range.start;
                if last && from > start + len && from < rope.line_to_char(line + 1) {
                    from = start + len;
                }
                let span = if range.is_empty() {
                    let end = start + len + usize::from(last);
                    if !(start..end).contains(&from) {
                        continue;
                    }
                    let x = layout.caret_x(chars(), from - start, max_cells);
                    Some(x..x + CARET_WIDTH)
                } else {
                    row_selection(&(from..range.end))
                };
                if let Some(span) = span {
                    find_rects.push(Bounds::new(
                        origin + point(px(span.start), y),
                        size(px(span.end - span.start), line_height),
                    ));
                }
            }
            if let Some(span) = row_selection(&selection) {
                selection_rects.push(Bounds::new(
                    origin + point(px(span.start), y),
                    size(px(span.end - span.start), line_height),
                ));
            }
            let first = self
                .secondary
                .partition_point(|cursor| cursor.range().end < start);
            for cursor in &self.secondary[first..] {
                let selection = cursor.range();
                if selection.start > start + len {
                    break;
                }
                if let Some(span) = row_selection(&selection) {
                    selection_rects.push(Bounds::new(
                        origin + point(px(span.start), y),
                        size(px(span.end - span.start), line_height),
                    ));
                }
                if focused && (start..start + len + usize::from(last)).contains(&cursor.head) {
                    let x = layout.caret_x(chars(), cursor.head - start, max_cells);
                    secondary_carets.push(Bounds::new(
                        origin + point(px(caret_x(x)), y),
                        size(px(CARET_WIDTH), line_height),
                    ));
                }
            }
        }

        let lines = Rc::new(lines);
        if reusable {
            self.viewport.replace(Some(PreparedViewport {
                style,
                visible: visible.clone(),
                lines: lines.clone(),
            }));
        }

        let caret_display = self
            .display_row(&buffer, caret)
            .filter(|line| visible.contains(line));
        let caret_bounds = caret_display.filter(|_| focused).and_then(|display| {
            if self.left > buffer.line_len(caret.line) {
                return None;
            }
            let row = self.painted_row(&buffer, display);
            let x = layout.for_line(caret.line).caret_x(
                row.chars(&buffer),
                caret.column.checked_sub(row.columns.start)?,
                max_cells,
            );
            Some(Bounds::new(
                origin + point(px(caret_x(x)), px(layout.line_y(display))),
                size(px(CARET_WIDTH), line_height),
            ))
        });
        Frame {
            #[cfg(all(feature = "scroll-work", test))]
            prepared,
            #[cfg(feature = "scroll-work")]
            work: self.work.clone(),
            view: self.view_probe.clone().map(|probe| {
                let painted = PaintedView {
                    version: buffer.version(),
                    focused: false,
                    current: false,
                    bytes: rope.len_bytes(),
                    lines: buffer.line_count(),
                    caret: self.head,
                    problem_count: 0,
                    last_problem: None,
                    before_caret: self.head.checked_sub(1).map(|offset| rope.char(offset)),
                    caret_visible: caret_bounds.is_some_and(|rect| {
                        self.left <= caret.column
                            && rect.origin.x >= origin.x + px(layout.text_left())
                            && rect.origin.x + rect.size.width <= origin.x + width
                    }),
                    row: visible.start,
                    left: self.left,
                    wrap: self.soft_wrap(),
                    has_breaks: wrapped,
                    ready: self.layout_ready()
                        && lines.iter().any(|(_, line, _)| line.layout.width > px(0.)),
                };
                (probe, painted)
            }),
            layout: layout.clone(),
            blank: self.blank,
            colors,
            lines,
            gutter,
            inlay_hints,
            selection: selection_rects,
            brackets,
            find_hits: find_rects,
            caret: caret_bounds,
            secondary_carets,
            caret_row: caret_display.map(row),
            probe: self.paint_probe.clone().map(|probe| {
                let highlighted = self
                    .highlighter
                    .as_ref()
                    .is_some_and(|highlighter| !highlighter.spans().is_empty());
                (probe, Painted { highlighted })
            }),
        }
    }
}

fn paint(
    bounds: Bounds<Pixels>,
    frame: Frame,
    entity: &Entity<Editor>,
    window: &mut Window,
    cx: &mut App,
) {
    #[cfg(all(feature = "scroll-work", test))]
    if frame.prepared.as_ref().is_some_and(|s| s.deliver) {
        entity.update(cx, scroll_work_tests::release);
    }
    #[cfg(feature = "scroll-work")]
    let painting = Probe::time(&frame.work, Phase::Paint);
    #[cfg(test)]
    if let Some(palettes) = &entity.read(cx).palettes {
        palettes.record(&frame);
    }
    // Window-level listeners, so a drag goes on after the pointer leaves the
    // editor. The capture phase runs wherever the pointer is.
    let editor = entity.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture {
            editor.update(cx, |editor, cx| editor.pointer_moved(event, cx));
        }
    });
    let editor = entity.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture {
            editor.update(cx, |editor, cx| editor.pointer_released(event, cx));
        }
    });
    let Frame {
        #[cfg(all(feature = "scroll-work", test))]
            prepared: mut captured,
        #[cfg(feature = "scroll-work")]
            work: _,
        layout,
        blank,
        colors,
        lines,
        gutter,
        inlay_hints,
        selection,
        brackets,
        find_hits,
        caret,
        secondary_carets,
        caret_row,
        probe,
        mut view,
    } = frame;
    let line_height = px(layout.metrics.line_height);
    // The first line may be only partly visible: keep everything inside the
    // editor's bounds.
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        window.paint_quad(fill(bounds, colors.background));
        if let Some(row) = caret_row {
            window.paint_quad(fill(row, colors.caret_row));
        }
        for rect in find_hits {
            window.paint_quad(fill(rect, rgb(0xcb9332).opacity(0.55)));
        }
        for rect in selection {
            window.paint_quad(fill(rect, colors.selection));
        }
        for mut rect in brackets.into_iter().flatten() {
            rect.origin.y += rect.size.height - px(2.);
            rect.size.height = px(2.);
            window.paint_quad(fill(rect, rgb(0x548af7)));
        }
        for (line, marker) in gutter {
            let y = px(layout.line_y(line));
            match marker {
                GutterMarker::Problem(error) => {
                    let color = if error { rgb(0xe14f55) } else { rgb(0xce941f) };
                    let rect = Bounds::new(
                        bounds.origin + point(px(3.), y + line_height * 0.3),
                        size(px(3.), line_height * 0.4),
                    );
                    window.paint_quad(fill(rect, color));
                    if let Some((_, painted)) = &mut view {
                        painted.problem_count += 1;
                        painted.last_problem = Some((line, error));
                    }
                }
                GutterMarker::Change(change) => {
                    let (color, height) = match change {
                        LineChange::Added => (0x46a758, line_height),
                        LineChange::Modified => (0x4c8ee8, line_height),
                        LineChange::Deleted => (0xe14f55, px(3.)),
                    };
                    let at = bounds.origin + point(px(0.), y);
                    let rect = Bounds::new(at, size(px(3.), height));
                    window.paint_quad(fill(rect, rgb(color)));
                }
                GutterMarker::Breakpoint => {
                    let center = y + line_height * 0.5;
                    let x = px(Layout::BREAKPOINT_LANE.start);
                    let at = bounds.origin + point(x, center - px(3.5));
                    let rect = Bounds::new(at, size(px(7.), px(7.)));
                    window.paint_quad(fill(rect, rgb(0xe14f55)).corner_radii(px(3.5)));
                }
                GutterMarker::Fold => {
                    let x = px(layout.fold_marker_span().start + 1.);
                    let at = bounds.origin + point(x, y + line_height * 0.5 - px(0.75));
                    let across = Bounds::new(at, size(px(5.), px(1.5)));
                    let above = at + point(px(1.75), px(-1.75));
                    let down = Bounds::new(above, size(px(1.5), px(5.)));
                    window.paint_quad(fill(across, colors.line_number));
                    window.paint_quad(fill(down, colors.line_number));
                }
                GutterMarker::Test => {
                    let step = px(layout.metrics.cell_width / 6.);
                    let x = px(layout.gutter_width());
                    let at = bounds.origin + point(x, y + line_height * 0.5);
                    for column in 0..5 {
                        let half_height = px((5 - column) as f32 * 0.9);
                        let rect = Bounds::new(
                            at + point(step * column as f32, -half_height),
                            size(step, half_height * 2.),
                        );
                        window.paint_quad(fill(rect, rgb(0x5ca86b)));
                    }
                }
            }
        }
        let gutter_right = layout.fold_marker_span().start;
        for (line, text, number) in lines.iter() {
            let line = *line;
            let y = px(layout.line_y(line));
            #[cfg(all(feature = "scroll-work", test))]
            let gutter = number.as_ref().map(|n| n.text.parse::<usize>().unwrap());
            if let Some(number) = number {
                let number_x = px(gutter_right) - number.width();
                report(number.paint(
                    bounds.origin + point(number_x, y),
                    line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                ));
            }
            if let Err(error) = paint_colored(
                bounds.origin + point(px(layout.text_left()), y),
                line_height,
                text,
                colors.text,
                blank,
                window,
                cx,
            ) {
                view = None;
                report(Err(error));
            }
            #[cfg(all(feature = "scroll-work", test))]
            if let Some(sample) = &mut captured {
                sample.row(line, &**text, gutter);
            }
        }
        for (position, hint) in inlay_hints {
            report(hint.paint(
                bounds.origin + position,
                line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            ));
        }
        if let Some(caret) = caret {
            window.paint_quad(fill(caret, colors.caret));
        }
        for caret in secondary_carets {
            window.paint_quad(fill(caret, colors.caret));
        }
    });
    #[cfg(feature = "scroll-work")]
    drop(painting);
    #[cfg(all(feature = "scroll-work", test))]
    if let Some(sample) = captured {
        sample.finish(bounds);
    }
    if let Some((probe, painted)) = probe {
        probe(painted);
    }
    if let Some(view) = view {
        finish_view(view, entity, window, cx);
    }
}

fn finish_view(
    (probe, mut painted): (ViewProbe, PaintedView),
    entity: &Entity<Editor>,
    window: &Window,
    cx: &App,
) {
    let editor = entity.read(cx);
    painted.focused = editor.focus_handle().is_focused(window);
    let version = editor.buffer().version();
    painted.current = version == painted.version && editor.caret() == painted.caret;
    probe(painted);
}

/// Paints `line` glyph by glyph in the color of the run each glyph starts in, as GPUI's
/// `ShapedLine::paint` does for a line with no wrapping, underline or background. Glyphs outside
/// the content mask are skipped.
fn paint_colored(
    origin: gpui_kit::Point<Pixels>,
    line_height: Pixels,
    line: &ColoredLine,
    default: Hsla,
    blank: Option<ink::Blank>,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::Result<()> {
    let layout = &line.layout;
    let baseline = point(
        px(0.),
        (line_height - layout.ascent - layout.descent) / 2. + layout.ascent,
    );
    let mask = window.content_mask().bounds;
    let text_system = cx.text_system().clone();
    let mut colors = ColorCursor::new(&line.colors, default);
    for run in &layout.runs {
        let glyph_size = text_system.bounding_box(run.font_id, layout.font_size).size;
        for (glyph, color) in ink::painted(run, blank, &mut colors) {
            let at = point(origin.x + glyph.position.x, origin.y);
            if !Bounds::new(at, glyph_size).intersects(&mask) {
                continue;
            }
            let at = at + baseline + point(px(0.), glyph.position.y);
            if glyph.is_emoji {
                window.paint_emoji(at, run.font_id, glyph.id, layout.font_size)?;
            } else {
                window.paint_glyph(at, run.font_id, glyph.id, layout.font_size, color)?;
            }
            #[cfg(all(feature = "scroll-work", test))]
            if let Some(trace) = &line.trace {
                trace.glyph(glyph.index, at, color);
            }
        }
    }
    Ok(())
}

/// Walks `(bytes, color)` runs forward: the color of the run a byte index falls in. Indices past
/// the last run get `default`; an index before the current run keeps its color.
struct ColorCursor<'a> {
    runs: std::slice::Iter<'a, (usize, Hsla)>,
    run_end: usize,
    color: Hsla,
    default: Hsla,
}

impl<'a> ColorCursor<'a> {
    fn new(runs: &'a [(usize, Hsla)], default: Hsla) -> Self {
        Self {
            runs: runs.iter(),
            run_end: 0,
            color: default,
            default,
        }
    }

    fn at(&mut self, index: usize) -> Hsla {
        while index >= self.run_end {
            match self.runs.next() {
                Some(&(len, color)) => {
                    self.run_end += len;
                    self.color = color;
                }
                None => {
                    self.run_end = usize::MAX;
                    self.color = self.default;
                }
            }
        }
        self.color
    }
}

/// Logs a failed text paint instead of dropping it.
fn report(result: gpui_kit::Result<()>) {
    if let Err(error) = result {
        eprintln!("openstorm: could not paint text: {error:#}");
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.measure(window, cx);
        let entity = cx.entity();
        let paint_entity = entity.clone();
        let appearance = storm_ui::Theme::effective(window.appearance(), cx).appearance();
        let colors = EditorColors::for_appearance(appearance);
        let go_to_prompt = self.go_to_input.as_ref().map(|input| {
            div()
                .absolute()
                .top_2()
                .right_2()
                .rounded_md()
                .border_1()
                .border_color(colors.line_number)
                .bg(colors.background)
                .text_color(colors.text)
                .px_3()
                .py_2()
                .child(if input.is_empty() {
                    "Go to Line (line:column)".into()
                } else {
                    SharedString::from(format!("Go to Line  {input}"))
                })
        });
        let find_bar = self.find_bar(colors, cx);
        let type_information = self.visible_type_information().map(|text| {
            div()
                .absolute()
                .bottom_2()
                .left_2()
                .max_w(px(560.))
                .rounded_md()
                .border_1()
                .border_color(colors.line_number)
                .bg(colors.background)
                .text_color(colors.text)
                .px_3()
                .py_2()
                .child(text.clone())
        });
        let format_status = self.format_error.as_ref().map(|error| {
            div()
                .absolute()
                .bottom_2()
                .right_2()
                .rounded_md()
                .border_1()
                .border_color(colors.line_number)
                .bg(colors.background)
                .text_color(colors.text)
                .px_3()
                .py_2()
                .child(SharedString::from(format!("Could not reformat: {error}")))
        });
        let editor = div()
            .relative()
            .flex()
            .flex_col()
            .key_context(if self.go_to_input.is_some() {
                "Editor EditorPrompt"
            } else {
                actions::KEY_CONTEXT
            })
            .track_focus(&self.focus_handle)
            .size_full()
            .on_key_down(cx.listener(Self::key_down));
        // Fresh Mac windows can leave different amounts of space for the canvas.
        // Size the actual editor before prepaint, including when the probe is off.
        #[cfg(feature = "scroll-work")]
        let editor = if self.scroll_control {
            editor.max_w(px(800.)).max_h(px(550.))
        } else {
            editor
        };
        let content = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_scroll(cx.listener(Self::scroll_wheel))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        entity.update(cx, |editor, cx| {
                            #[cfg(feature = "scroll-work")]
                            if editor.scroll_control {
                                assert_eq!(bounds.size, size(px(800.), px(550.)));
                            }
                            editor.update_bounds(bounds, cx);
                            editor.sync_brackets(false, cx);
                            editor.sync_fold(cx);
                            editor.sync_highlights(cx);
                            let layout = editor.layout();
                            editor.sync_find_viewport(
                                &layout,
                                layout.cells_in(bounds.size.width.as_f32()),
                                cx,
                            );
                            let focused = editor.focus_handle.is_focused(window);
                            editor.frame(bounds.origin, appearance, focused, window)
                        })
                    },
                    move |bounds, frame, window, cx| {
                        paint(bounds, frame, &paint_entity, window, cx)
                    },
                )
                .size_full(),
            );
        actions::listen(editor, cx)
            .children(find_bar)
            .child(content)
            .children(go_to_prompt)
            .children(type_information)
            .children(format_status)
    }
}

#[cfg(test)]
mod tests {
    mod markdown;

    use super::*;

    #[test]
    fn glyph_colors_follow_the_byte_runs() {
        let red = gpui_kit::red();
        let blue = gpui_kit::blue();
        let text = gpui_kit::black();
        let runs = [(3, red), (0, blue), (2, blue), (1, red)];
        let mut cursor = ColorCursor::new(&runs, text);
        let colors: Vec<Hsla> = [0, 1, 2, 3, 4, 5, 6, 9].map(|i| cursor.at(i)).to_vec();
        assert_eq!(colors, [red, red, red, blue, blue, red, text, text]);
        // A ligature's glyph takes the color of its first byte, and the next glyph may skip
        // a whole run.
        let mut cursor = ColorCursor::new(&runs, text);
        assert_eq!(cursor.at(0), red);
        assert_eq!(cursor.at(5), red);
        assert_eq!(ColorCursor::new(&[], text).at(0), text);
    }
    use std::sync::{Arc, Mutex};
    use std::task::{Poll, Waker};

    use crate::actions::REGISTRY;
    use gpui_kit::{Modifiers, TestAppContext, VisualTestContext};

    #[gpui_kit::test]
    fn vitest_gutter_only_targets_a_saved_declaration_row(cx: &mut TestAppContext) {
        let editor = cx.new(|cx| Editor::new(Buffer::new("// file\ntest('it', fn)"), None, cx));
        editor.update(cx, |editor, cx| {
            let source = editor.buffer().rope().clone();
            let lines = Arc::new(BTreeMap::from([(1, "it".into())]));
            editor.set_test_lines(source.clone(), lines, cx);
            let layout = editor.layout();
            let x = layout.gutter_width() + 1.;
            let y = layout.line_y(1) + 1.;
            assert!(editor.test_gutter_hit(&layout, x, y));
            assert!(!editor.test_gutter_hit(&layout, x, 0.));
            assert!(!editor.test_gutter_hit(&layout, x, layout.line_y(2)));
            assert!(!editor.test_gutter_hit(&layout, x - 2., y));
            assert!(!editor.test_gutter_hit(&layout, layout.text_left(), y));
            editor.apply_replacements(&source, vec![(0..0, "\n".into())], cx);
            assert!(!editor.test_gutter_hit(&layout, x, y));
        });
    }

    #[gpui_kit::test]
    fn type_card_and_hints_follow_the_document_snapshot(cx: &mut TestAppContext) {
        let editor = cx.new(|cx| Editor::new(Buffer::new("const item = make();\n"), None, cx));
        editor.update(cx, |editor, cx| {
            let source = editor.buffer().rope().clone();
            editor.show_type_information(source.clone(), 0, "make(): string".into(), cx);
            editor.show_inlay_hints(source.clone(), BTreeMap::from([(0, ": string".into())]), cx);
            assert_eq!(
                editor.visible_type_information().unwrap().as_ref(),
                "make(): string"
            );
            assert_eq!(editor.current_hints().unwrap()[&0].as_ref(), ": string");
            editor.select_to(1, false, cx);
            assert!(editor.visible_type_information().is_none());
            assert!(editor.current_hints().is_some());
            editor.apply_replacements(&source, vec![(6..10, "newItem".into())], cx);
            editor.select_to(0, false, cx);
            assert!(editor.visible_type_information().is_none());
            assert!(editor.current_hints().is_none());
        });
    }

    #[gpui_kit::test]
    fn selection_extends_from_the_anchor(cx: &mut TestAppContext) {
        let editor = cx.new(|cx| Editor::new(Buffer::new("one\ntwo\nthree"), None, cx));
        editor.update(cx, |editor, cx| {
            editor.select_to(5, false, cx);
            assert_eq!(editor.caret(), 5);
            assert!(editor.selection().is_empty());
            editor.select_to(1, true, cx);
            assert_eq!(editor.selection(), 1..5);
            editor.select_to(99, false, cx);
            assert_eq!(editor.caret(), 13);
            assert_eq!(
                editor.buffer().offset_to_point(editor.caret()),
                storm_buffer::Point::new(2, 5)
            );
        });
    }

    #[gpui_kit::test]
    fn scrolling_is_clamped(cx: &mut TestAppContext) {
        let text = "line\n".repeat(50);
        let editor = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
        editor.update(cx, |editor, cx| {
            editor.scroll_by(-100., cx);
            assert_eq!(editor.scroll_top(), 0.);
            editor.scroll_by(1e6, cx);
            assert_eq!(editor.scroll_top(), editor.layout().max_scroll_top());
        });
    }

    fn narrow_view(editor: &mut Editor) {
        editor.metrics.cell_width = 8.;
        editor.metrics.line_height = 20.;
        editor.bounds.size = size(px(editor.layout().column_x(40)), px(100.));
    }

    #[gpui_kit::test]
    fn edit_and_undo_across_crlf_at_the_bottom_of_100_mib(cx: &mut TestAppContext) {
        let rows = 100 * 1024;
        let text = format!("{}\r\n", "a".repeat(1022)).repeat(rows);
        let path = Some(PathBuf::from("large.ts"));
        let view = cx.new(|cx| Editor::new(Buffer::new(&text), path, cx));
        drop(text);
        view.update(cx, |editor, cx| {
            narrow_view(editor);
            let last = rows - 1;
            editor.scroll_by(last as f64 * 20., cx);
            let layout = editor.layout();
            assert_eq!(layout.visible_lines(), last..rows + 1);
            let hit = layout.hit_test(&editor.buffer(), layout.column_x(3), 5.);
            assert_eq!(hit, last * 1024 + 3);
            editor.select_to(hit, false, cx);
            editor.move_caret(Motion::LineEnd, false, cx);
            let end = last * 1024 + 1022;
            assert_eq!(editor.caret(), end);
            editor.move_caret(Motion::Right, true, cx);
            assert_eq!(editor.selection(), end..end + 2);
            editor.insert_text("!", cx);
            assert_eq!(editor.buffer().line_count(), rows);
            assert_eq!(editor.buffer().rope().char(end), '!');
            editor.edit_history(false, cx);
            assert_eq!(editor.buffer().line_count(), rows + 1);
            assert_eq!(editor.buffer().rope().slice(end..), "\r\n");
            editor.sync_highlights(cx);
            assert!(editor.highlighter.is_some());
            assert!(editor.highlight_task.is_none());
            editor.scroll_by(-1e9, cx);
            assert_eq!(editor.layout().visible_lines(), 0..5);
        });
    }

    #[gpui_kit::test]
    fn scrolled_tabs_align_paint_caret_selection_and_hits(cx: &mut TestAppContext) {
        let text = format!("a\tb{}\r\n", "x".repeat(100));
        let view = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
        view.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.scroll_horizontal(8., cx);
            let layout = editor.layout();
            assert_eq!(layout.left, 1);
            assert_eq!(editor.styled_line(0, 4).text, "   b");
            let buffer = editor.buffer();
            let line = buffer.rope().line(0);
            let chars = || line.chars_at(layout.left);
            let x = layout.column_x(3);
            assert_eq!(layout.caret_x(chars(), 1, 40), x);
            assert_eq!(layout.hit_test(&buffer, x + 3., 5.), 2);
            assert_eq!(layout.hit_test(&buffer, x + 5., 5.), 3);
            assert_eq!(
                layout.selection_span(chars(), 1, 102, &(2..3), 40),
                Some(x..layout.column_x(4))
            );
        });
    }

    #[gpui_kit::test]
    fn hidden_prefixes_set_each_rows_tab_stops(cx: &mut TestAppContext) {
        let tail = "x".repeat(100);
        let text = format!("\tX\tY{tail}\r\n界X\tY{tail}\r\ne\u{301}\tY{tail}");
        let view = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
        view.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.scroll_horizontal(16., cx);
            let buffer = editor.buffer();
            for (row, spaces) in [(0, 3), (1, 1), (2, 3)] {
                let layout = editor.layout().for_line(row);
                assert_eq!(layout.left, 2);
                let text = editor.styled_line(row, spaces + 1).text;
                assert_eq!(text, format!("{}Y", " ".repeat(spaces)));
                let line = buffer.rope().line(row);
                let chars = || line.chars_at(2);
                let start = buffer.rope().line_to_char(row) + 2;
                let x = layout.column_x(spaces);
                assert_eq!(layout.caret_x(chars(), 1, 40), x);
                assert_eq!(layout.hit_test_line(&buffer, x, row), start + 1);
                let hit = start + 1..start + 2;
                assert_eq!(
                    layout.selection_span(chars(), start, 102, &hit, 40),
                    Some(x..layout.column_x(spaces + 1))
                );
            }
        });
    }

    #[gpui_kit::test]
    fn distant_tab_jump_rejects_an_old_prefix_after_edit_and_undo(cx: &mut TestAppContext) {
        let tab = 5 * 1024 * 1024;
        let text = format!("界{}\tY{}", "x".repeat(tab - 1), "z".repeat(35));
        let view = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
        view.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.move_caret(Motion::LineEnd, false, cx);
            // The first jump needs a checkpoint. Edit before it can return.
            assert_eq!(editor.left, 0);
            editor.replace(0..1, "a", cx);
            editor.move_caret(Motion::LineEnd, false, cx);
        });
        cx.run_until_parked();
        view.update(cx, |editor, cx| {
            assert_eq!(editor.left, tab + 1);
            assert_eq!(editor.clamped_left(usize::MAX), Some(tab + 1));
            editor.edit_history(false, cx);
            editor.scroll_horizontal(1e8, cx);
        });
        cx.run_until_parked();
        view.update(cx, |editor, cx| {
            assert_eq!(editor.left, tab);
            assert_eq!(editor.clamped_left(usize::MAX), Some(tab));
            editor.move_caret(Motion::LineEnd, false, cx);
            assert_eq!(editor.left, tab);
            let layout = editor.layout();
            let buffer = editor.buffer();
            let line = buffer.rope().line(0);
            let x = layout.column_x(39);
            assert_eq!(layout.caret_x(line.chars_at(tab), 37, 40), x);
            assert_eq!(layout.hit_test(&buffer, x, 5.), editor.caret());
            drop(buffer);
            for _ in 0..3 {
                ROW_VISITS.set(0);
                editor.sync_horizontal(cx);
                assert_eq!(editor.styled_line(0, 4).text, "   Y");
                assert!(ROW_VISITS.get() <= 3);
            }

            // Both keystrokes must paint before any background work can run.
            editor.set_caret(tab + 2, cx);
            for (key, visible) in [("a", "   Ya"), ("b", "   Yab")] {
                editor.insert_text(key, cx);
                assert_eq!(editor.left, tab);
                assert_eq!(editor.styled_line(0, visible.len()).text, visible);
                let layout = editor.layout().for_line(0);
                let buffer = editor.buffer();
                let line = buffer.rope().line(0);
                let column = editor.caret() - tab;
                let x = layout.column_x(visible.len());
                assert_eq!(layout.caret_x(line.chars_at(tab), column, 40), x);
                assert_eq!(layout.hit_test(&buffer, x, 5.), editor.caret());
            }
        });
    }

    #[gpui_kit::test]
    fn typing_keeps_next_row_tabs_aligned_without_reindexing(cx: &mut TestAppContext) {
        let n = 5 * 1024 * 1024;
        let text = format!("{}\n{}\tY", "x".repeat(n + 39), "x".repeat(n));
        let view = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
        view.update(cx, |editor, cx| {
            narrow_view(editor);
            assert_eq!(editor.layout().visible_lines(), 0..2);
            editor.move_caret(Motion::LineEnd, false, cx);
            assert!(editor.horizontal.is_indexing());
        });
        cx.run_until_parked();
        view.update(cx, |editor, cx| {
            assert_eq!(editor.left, n);
            assert!(!editor.horizontal.is_indexing());
            editor.set_caret(n + 2, cx);
            // Keep both keys in one update so background work cannot repair a reset.
            for (key, visible) in [("a", "xxa"), ("b", "xxab")] {
                editor.insert_text(key, cx);
                assert!(!editor.horizontal.is_indexing());
                assert_eq!(editor.left, n);
                assert_eq!(editor.styled_line(0, visible.len()).text, visible);
                assert_eq!(editor.styled_line(1, 5).text, "    Y");
                assert_eq!(editor.caret(), n + visible.len());
                let layout = editor.layout().for_line(0);
                let buffer = editor.buffer();
                let chars = buffer.rope().line(0).chars_at(n);
                let x = layout.column_x(visible.len());
                assert_eq!(layout.caret_x(chars, visible.len(), 40), x);
                assert_eq!(layout.hit_test(&buffer, x, 5.), editor.caret());
            }
        });
    }

    fn indexed_splits(
        cx: &mut TestAppContext,
        text: &str,
        n: usize,
    ) -> (Entity<Editor>, Entity<Editor>) {
        let owner = cx.new(|cx| Editor::new(Buffer::new(text), None, cx));
        let sibling = owner.update(cx, |editor, cx| editor.split(cx));
        for view in [&owner, &sibling] {
            view.update(cx, |editor, cx| {
                narrow_view(editor);
                assert_eq!(editor.layout().visible_lines(), 0..2);
                editor.move_caret(Motion::LineEnd, false, cx);
                assert!(editor.horizontal.is_indexing());
            });
        }
        cx.run_until_parked();
        for (view, column) in [(&owner, 2), (&sibling, 10)] {
            view.update(cx, |editor, cx| {
                assert_eq!(editor.left, n);
                assert!(!editor.horizontal.is_indexing());
                editor.set_caret(n + column, cx);
            });
        }
        (owner, sibling)
    }

    fn assert_ascii_window(editor: &Editor, n: usize, column: usize, visible: &str) {
        assert_eq!(editor.left, n);
        assert!(!editor.horizontal.is_indexing());
        assert_eq!(editor.styled_line(0, visible.len()).text, visible);
        assert_eq!(editor.caret(), n + column);
        let layout = editor.layout().for_line(0);
        let buffer = editor.buffer();
        let chars = buffer.rope().line(0).chars_at(n);
        let x = layout.column_x(column);
        assert_eq!(layout.caret_x(chars, column, 40), x);
        assert_eq!(layout.hit_test(&buffer, x, 5.), editor.caret());
    }

    fn assert_split_window(editor: &Editor, n: usize, column: usize, visible: &str, tab: &str) {
        assert_ascii_window(editor, n, column, visible);
        assert_eq!(editor.styled_line(1, 5).text, tab);
    }

    #[gpui_kit::test]
    fn manual_scroll_and_resize_keep_the_hidden_caret_offscreen(cx: &mut TestAppContext) {
        let text = format!("{}\t{}\nabc", "x".repeat(1027), "x".repeat(38));
        let view = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
        view.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.move_caret(Motion::LineEnd, false, cx);
            assert!(editor.horizontal.is_indexing());
            editor.scroll_by(20., cx);
            editor.sync_horizontal(cx);
            assert!(!editor.horizontal.is_indexing());
        });
        let check = |editor: &Editor| {
            let layout = editor.layout();
            assert_eq!(layout.visible_lines(), 1..2);
            assert_eq!(editor.left, 0);
            assert_eq!(editor.styled_line(1, 40).text, "abc");
            assert_eq!(editor.caret(), 1066);
            let offset = layout.hit_test(&editor.buffer(), layout.text_left(), 5.);
            assert_eq!(offset, 1067);
            assert_eq!(editor.horizontal_launches, 1);
        };
        cx.run_until_parked();
        view.update(cx, |editor, cx| {
            check(editor);
            let mut bounds = editor.bounds;
            bounds.size.width = px(editor.layout().column_x(30));
            editor.update_bounds(bounds, cx);
            check(editor);
        });
        cx.run_until_parked();
        view.read_with(cx, |editor, _| check(editor));
    }

    #[gpui_kit::test]
    fn split_end_retries_from_the_shifted_caret(cx: &mut TestAppContext) {
        let text = format!("{}\t{}", "x".repeat(1027), "x".repeat(38));
        let owner = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
        let sibling = owner.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.split(cx)
        });
        sibling.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.move_caret(Motion::LineEnd, false, cx);
            assert_eq!(editor.caret(), 1066);
            assert_eq!(editor.horizontal_launches, 1);
            assert!(editor.horizontal.is_indexing());
        });
        owner.update(cx, |editor, cx| editor.insert_text("a", cx));
        sibling.read_with(cx, |editor, _| {
            assert_eq!(editor.caret(), 1067);
            assert_eq!(editor.left, 0);
            assert_eq!(editor.styled_line(0, 3).text, "axx");
            assert!(editor.horizontal.is_indexing());
        });
        cx.run_until_parked();
        // The shifted tab takes four cells, so only the 38 trailing x's fit.
        sibling.read_with(cx, |editor, _| {
            assert_ascii_window(editor, 1029, 38, &"x".repeat(38));
            assert_eq!(editor.styled_line(0, 40).text, "x".repeat(38));
        });
        owner.read_with(cx, |editor, _| assert_ascii_window(editor, 0, 1, "axx"));
    }

    #[gpui_kit::test]
    fn split_end_waiting_on_another_row_follows_queued_edits(cx: &mut TestAppContext) {
        let text = format!("{}\r\n{}\tY", "x".repeat(1063), "x".repeat(1026));
        let owner = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
        let sibling = owner.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.split(cx)
        });
        sibling.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.move_caret(Motion::LineEnd, false, cx);
            assert!(editor.horizontal.is_indexing());
        });
        owner.update(cx, |editor, cx| {
            editor.insert_text("a", cx);
            editor.insert_text("b", cx);
        });
        sibling.read_with(cx, |editor, _| {
            assert_eq!(editor.caret(), 1065);
            assert_eq!(editor.shared_refreshes, 1);
            assert!(editor.horizontal.is_indexing());
        });
        cx.run_until_parked();
        sibling.read_with(cx, |editor, _| {
            assert_split_window(editor, 1026, 39, &"x".repeat(39), "  Y");
        });
        owner.read_with(cx, |editor, _| assert_ascii_window(editor, 0, 2, "abx"));
    }

    #[gpui_kit::test]
    fn split_typing_near_the_start_never_reindexes_a_distant_tab(cx: &mut TestAppContext) {
        let text = format!("{}\tY", "x".repeat(5 * 1024 * 1024));
        let owner = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
        let sibling = owner.update(cx, |editor, cx| editor.split(cx));
        for (view, caret) in [(&owner, 12), (&sibling, 20)] {
            view.update(cx, |editor, cx| {
                narrow_view(editor);
                editor.scroll_horizontal(80., cx);
                editor.set_caret(caret, cx);
            });
        }
        cx.run_until_parked();
        let check = |cx: &TestAppContext, prefix: &str| {
            let visible = format!("{prefix}{}", "x".repeat(39 - prefix.len()));
            for (view, column) in [(&owner, prefix.len()), (&sibling, prefix.len() + 8)] {
                view.read_with(cx, |editor, _| {
                    assert_ascii_window(editor, 10, column, &visible);
                    assert_eq!(editor.horizontal_launches, 0);
                });
            }
        };
        check(cx, "xx");
        for (key, prefix) in [("a", "xxa"), ("b", "xxab")] {
            ROW_VISITS.set(0);
            owner.update(cx, |editor, cx| editor.insert_text(key, cx));
            check(cx, prefix);
            cx.run_until_parked();
            check(cx, prefix);
            // Four paints, short prefixes and one bounded suffix probe.
            assert!(ROW_VISITS.get() <= 256);
        }
    }

    #[gpui_kit::test]
    fn split_typing_before_a_visible_tab_reuses_the_shifted_index(cx: &mut TestAppContext) {
        let text = format!("{}\tY{}", "x".repeat(1024), "x".repeat(5 * 1024 * 1024));
        let owner = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
        let sibling = owner.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.set_caret(12, cx);
            editor.split(cx)
        });
        sibling.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.scroll_horizontal(8192., cx);
            assert!(editor.horizontal.is_indexing());
        });
        cx.run_until_parked();
        sibling.update(cx, |editor, cx| editor.set_caret(1026, cx));
        let check = |cx: &TestAppContext, typed: &str, visible: &str| {
            owner.read_with(cx, |editor, _| {
                let prefix = format!("{}{typed}x", "x".repeat(12));
                assert_ascii_window(editor, 0, 12 + typed.len(), &prefix);
                assert_eq!(editor.horizontal_launches, 0);
            });
            sibling.read_with(cx, |editor, _| {
                assert_eq!(editor.left, 1024);
                assert_eq!(editor.caret(), 1026 + typed.len());
                assert_eq!(editor.styled_line(0, 5).text, visible);
                assert_eq!(editor.horizontal_launches, 1);
                assert!(!editor.horizontal.is_indexing());
                let layout = editor.layout().for_line(0);
                let buffer = editor.buffer();
                let chars = buffer.rope().line(0).chars_at(1024);
                let x = layout.column_x(5);
                assert_eq!(layout.caret_x(chars, 2 + typed.len(), 40), x);
                assert_eq!(layout.hit_test(&buffer, x, 5.), editor.caret());
            });
        };
        check(cx, "", "    Y");
        for (key, typed, visible) in [("a", "a", "x   Y"), ("b", "ab", "xx  Y")] {
            ROW_VISITS.set(0);
            owner.update(cx, |editor, cx| editor.insert_text(key, cx));
            check(cx, typed, visible);
            cx.run_until_parked();
            check(cx, typed, visible);
            assert!(ROW_VISITS.get() <= 512);
        }
    }

    fn distant_tab_splits(cx: &mut TestAppContext, n: usize) -> (Entity<Editor>, Entity<Editor>) {
        let text = format!("{}\tY{}", "x".repeat(n + 8), "x".repeat(50));
        let owner = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
        let sibling = owner.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.set_caret(12, cx);
            editor.split(cx)
        });
        sibling.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.scroll_horizontal(n as f32 * 8., cx);
            assert!(editor.horizontal.is_indexing());
        });
        cx.run_until_parked();
        sibling.update(cx, |editor, cx| editor.set_caret(n + 10, cx));
        (owner, sibling)
    }

    #[gpui_kit::test]
    fn split_enter_and_undo_move_the_distant_tab_index(cx: &mut TestAppContext) {
        let n = 5 * 1024 * 1024;
        let text = format!("abc\n{}\tY{}", "x".repeat(n + 8), "x".repeat(50));
        let owner = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
        let sibling = owner.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.set_caret(1, cx);
            editor.split(cx)
        });
        sibling.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.scroll_horizontal(n as f32 * 8., cx);
            assert!(editor.horizontal.is_indexing());
        });
        cx.run_until_parked();
        sibling.update(cx, |editor, cx| editor.set_caret(4 + n + 10, cx));
        let cx = cx.add_empty_window();
        let check = |cx: &TestAppContext, prefix: &str, row: usize| {
            owner.read_with(cx, |editor, _| {
                let buffer = editor.buffer();
                assert_eq!(buffer.rope().slice(..prefix.len()), prefix);
                assert_eq!(editor.left, 0);
                assert_eq!(editor.caret(), row);
                assert_eq!(editor.horizontal_launches, 0);
                assert!(!editor.horizontal.is_indexing());
                let line = row - 1;
                let visible = if row == 1 { "abc" } else { "bc" };
                assert_eq!(editor.styled_line(line, 40).text, visible);
                let layout = editor.layout().for_line(line);
                let column = usize::from(row == 1);
                let x = layout.column_x(column);
                let y = layout.line_y(line) + 5.;
                let chars = buffer.rope().line(line).chars();
                assert_eq!(layout.caret_x(chars, column, 40), x);
                assert_eq!(layout.hit_test(&buffer, x, y), row);
            });
            sibling.read_with(cx, |editor, _| {
                let caret = prefix.len() + n + 10;
                assert_eq!(editor.caret(), caret);
                assert_eq!(editor.left, n);
                assert_eq!(editor.styled_line(row, 13).text, "xxxxxxxx    Y");
                assert_eq!(editor.horizontal_launches, 1);
                assert!(!editor.horizontal.is_indexing());
                let layout = editor.layout().for_line(row);
                let buffer = editor.buffer();
                let chars = buffer.rope().line(row).chars_at(n);
                let x = layout.column_x(13);
                let y = layout.line_y(row) + 5.;
                assert_eq!(layout.caret_x(chars, 10, 40), x);
                assert_eq!(layout.hit_test(&buffer, x, y), caret);
            });
            assert!(ROW_VISITS.get() <= 512);
        };
        ROW_VISITS.set(0);
        check(cx, "abc\n", 1);
        for (command, prefix, row) in [
            (Command::Newline, "a\nbc\n", 2),
            (Command::Newline, "a\n\nbc\n", 3),
            (Command::Undo, "a\nbc\n", 2),
            (Command::Undo, "abc\n", 1),
        ] {
            ROW_VISITS.set(0);
            cx.update(|window, cx| {
                owner.update(cx, |editor, cx| editor.run(command, window, cx));
            });
            check(cx, prefix, row);
            cx.run_until_parked();
            check(cx, prefix, row);
        }
    }

    #[gpui_kit::test]
    fn split_replacements_and_history_keep_the_distant_tab_index(cx: &mut TestAppContext) {
        let n = 5 * 1024 * 1024;
        let (owner, sibling) = distant_tab_splits(cx, n);
        let check = |cx: &TestAppContext, key: &str| {
            let prefix = format!("xxxxxxxxxxx{key}x");
            let (cell, tab) = if key == "界" {
                (13, "xxxxxxxx   Y")
            } else {
                (12, "xxxxxxxx    Y")
            };
            for (view, left, column, x_cell, text, launches) in [
                (&owner, 0, 12, cell, prefix.as_str(), 0),
                (&sibling, n, 10, tab.len(), tab, 1),
            ] {
                view.read_with(cx, |editor, _| {
                    assert_eq!(editor.left, left);
                    assert_eq!(editor.caret(), left + column);
                    assert_eq!(editor.horizontal_launches, launches);
                    assert!(!editor.horizontal.is_indexing());
                    let width = if left == 0 { cell + 1 } else { tab.len() };
                    assert_eq!(editor.styled_line(0, width).text, text);
                    let layout = editor.layout().for_line(0);
                    let buffer = editor.buffer();
                    let chars = buffer.rope().line(0).chars_at(left);
                    let x = layout.column_x(x_cell);
                    assert_eq!(layout.caret_x(chars, column, 40), x);
                    assert_eq!(layout.hit_test(&buffer, x, 5.), editor.caret());
                });
            }
            assert!(ROW_VISITS.get() <= 512);
        };
        ROW_VISITS.set(0);
        check(cx, "x");
        for (redo, key) in [
            (None, "a"),
            (Some(false), "x"),
            (Some(true), "a"),
            (None, "界"),
            (Some(false), "a"),
            (Some(true), "界"),
        ] {
            ROW_VISITS.set(0);
            owner.update(cx, |editor, cx| {
                if let Some(redo) = redo {
                    editor.edit_history(redo, cx);
                } else {
                    editor.select_to(11, true, cx);
                    assert_eq!(editor.selection(), 11..12);
                    editor.insert_text(key, cx);
                }
            });
            check(cx, key);
            cx.run_until_parked();
            check(cx, key);
        }
    }

    #[gpui_kit::test]
    fn split_deletes_before_a_visible_tab_keep_the_index(cx: &mut TestAppContext) {
        let n = 5 * 1024 * 1024;
        let (owner, sibling) = distant_tab_splits(cx, n);
        let check = |cx: &TestAppContext, caret, prefix: &str, column, visible: &str| {
            owner.read_with(cx, |editor, _| {
                assert_ascii_window(editor, 0, caret, prefix);
                assert_eq!(editor.horizontal_launches, 0);
            });
            sibling.read_with(cx, |editor, _| {
                assert_eq!(editor.left, n);
                assert_eq!(editor.caret(), n + column);
                assert_eq!(editor.styled_line(0, visible.len()).text, visible);
                assert_eq!(editor.horizontal_launches, 1);
                assert!(!editor.horizontal.is_indexing());
                let layout = editor.layout().for_line(0);
                let buffer = editor.buffer();
                let chars = buffer.rope().line(0).chars_at(n);
                let x = layout.column_x(visible.len());
                assert_eq!(layout.caret_x(chars, column, 40), x);
                assert_eq!(layout.hit_test(&buffer, x, 5.), editor.caret());
            });
        };
        check(cx, 12, "xxxxxxxxxxxxx", 10, "xxxxxxxx    Y");
        ROW_VISITS.set(0);
        for (i, (key, caret, prefix, column, visible)) in [
            ("backspace", 11, "xxxxxxxxxxxx", 9, "xxxxxxx Y"),
            ("backspace", 10, "xxxxxxxxxxx", 8, "xxxxxx  Y"),
            ("delete", 10, "xxxxxxxxxxx", 7, "xxxxx   Y"),
            ("delete", 10, "xxxxxxxxxxx", 6, "xxxx    Y"),
            ("a", 11, "xxxxxxxxxxax", 7, "xxxxx   Y"),
            ("backspace", 10, "xxxxxxxxxxx", 6, "xxxx    Y"),
        ]
        .into_iter()
        .enumerate()
        {
            owner.update(cx, |editor, cx| match key {
                "backspace" => editor.delete_selection_or(motion::prev_char, cx),
                "delete" => editor.delete_selection_or(motion::next_char, cx),
                _ => editor.insert_text(key, cx),
            });
            check(cx, caret, prefix, column, visible);
            cx.run_until_parked();
            check(cx, caret, prefix, column, visible);
            assert!(ROW_VISITS.get() <= (i + 1) * 512);
        }
    }

    #[gpui_kit::test]
    fn disjoint_carets_keep_the_sibling_tab_index(cx: &mut TestAppContext) {
        let n = 5 * 1024 * 1024;
        let text = format!("{}\tY{}", "x".repeat(n + 8), "x".repeat(50));
        for second in [24, n / 2] {
            let owner = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
            let sibling = owner.update(cx, |editor, cx| {
                narrow_view(editor);
                editor.set_caret(12, cx);
                let sibling = editor.split(cx);
                editor.toggle_caret(second, cx);
                sibling
            });
            sibling.update(cx, |editor, cx| {
                narrow_view(editor);
                editor.scroll_horizontal(n as f32 * 8., cx);
                assert!(editor.horizontal.is_indexing());
            });
            cx.run_until_parked();
            sibling.update(cx, |editor, cx| editor.set_caret(n + 10, cx));
            let left = second.saturating_sub(39);
            let check = |cx: &TestAppContext, shift: usize, typed: &str, tab: &str| {
                owner.read_with(cx, |editor, _| {
                    let first = 12 - shift;
                    let column = second - 2 * shift - left;
                    let mut visible = "x".repeat(39);
                    visible.replace_range(column - typed.len()..column, typed);
                    assert_eq!(editor.secondary.len(), 1);
                    assert_eq!(editor.secondary[0].range(), first..first);
                    if left == 0 {
                        visible.replace_range(first - typed.len()..first, typed);
                        let layout = editor.layout().for_line(0);
                        let x = layout.column_x(first);
                        assert_eq!(layout.hit_test(&editor.buffer(), x, 5.), first);
                    }
                    assert_ascii_window(editor, left, column, &visible);
                    assert_eq!(editor.horizontal_launches, 0);
                });
                sibling.read_with(cx, |editor, _| {
                    let column = 10 - 2 * shift;
                    assert_eq!(editor.left, n);
                    assert_eq!(editor.caret(), n + column);
                    assert_eq!(editor.styled_line(0, tab.len()).text, tab);
                    assert_eq!(editor.horizontal_launches, 1);
                    assert!(!editor.horizontal.is_indexing());
                    let layout = editor.layout().for_line(0);
                    let buffer = editor.buffer();
                    let chars = buffer.rope().line(0).chars_at(n);
                    let x = layout.column_x(tab.len());
                    assert_eq!(layout.caret_x(chars, column, 40), x);
                    assert_eq!(layout.hit_test(&buffer, x, 5.), editor.caret());
                });
            };
            check(cx, 0, "", "xxxxxxxx    Y");
            for (key, shift, typed, tab) in [
                ("", 1, "", "xxxxxx  Y"),
                ("", 2, "", "xxxx    Y"),
                ("a", 1, "a", "xxxxxx  Y"),
                ("b", 0, "ab", "xxxxxxxx    Y"),
            ] {
                ROW_VISITS.set(0);
                owner.update(cx, |editor, cx| {
                    if key.is_empty() {
                        editor.delete_selection_or(motion::prev_char, cx);
                    } else {
                        editor.type_at_cursors(key, cx);
                    }
                });
                check(cx, shift, typed, tab);
                cx.run_until_parked();
                check(cx, shift, typed, tab);
                assert!(ROW_VISITS.get() <= 1024);
            }
        }
    }

    #[gpui_kit::test]
    fn shared_typing_keeps_both_windows_before_and_after_indexing(cx: &mut TestAppContext) {
        let n = 5 * 1024 * 1024;
        let text = format!("{}\n{}\tY", "x".repeat(n + 39), "x".repeat(n));
        let (owner, sibling) = indexed_splits(cx, &text, n);
        let check = |cx: &TestAppContext, visible: &str| {
            for (view, column) in [(&owner, visible.len()), (&sibling, visible.len() + 8)] {
                view.read_with(cx, |editor, _| {
                    assert_split_window(editor, n, column, visible, "    Y");
                });
            }
        };
        // Flush each document event without running the background executor.
        for (key, visible) in [("a", "xxa"), ("b", "xxab")] {
            owner.update(cx, |editor, cx| editor.insert_text(key, cx));
            check(cx, visible);
        }
        cx.run_until_parked();
        check(cx, "xxab");
    }

    #[gpui_kit::test]
    fn grouped_split_edits_keep_crlf_row_through_undo_and_redo(cx: &mut TestAppContext) {
        let n = 1024;
        let text = format!("{}\r\n{}\tY", "x".repeat(n + 39), "x".repeat(n));
        let (owner, sibling) = indexed_splits(cx, &text, n);
        owner.update(cx, |editor, cx| {
            let source = editor.buffer().rope().clone();
            let edits = vec![(n + 2..n + 3, "a".into()), (n + 5..n + 6, "b".into())];
            assert!(editor.apply_replacements(&source, edits, cx));
        });
        for (redo, column, visible) in [
            (None, 2, "xxaxxb"),
            (Some(false), 6, "xxxxxx"),
            (Some(true), 3, "xxaxxb"),
        ] {
            if let Some(redo) = redo {
                owner.update(cx, |editor, cx| editor.edit_history(redo, cx));
            }
            for (view, caret) in [(&owner, column), (&sibling, 10)] {
                view.read_with(cx, |editor, _| {
                    assert_split_window(editor, n, caret, visible, "    Y");
                });
            }
        }
    }

    #[gpui_kit::test]
    fn queued_split_edits_refresh_the_phase_immediately(cx: &mut TestAppContext) {
        let n = 1024;
        let text = format!("{}\r\n{}\tY", "x".repeat(n + 39), "x".repeat(n));
        let (owner, sibling) = indexed_splits(cx, &text, n);
        owner.update(cx, |editor, cx| {
            editor.insert_text("a", cx);
            let row = editor.buffer().rope().line_to_char(1);
            editor.edit_buffer(row..row + 1, "界", cx);
            editor.after_change(cx);
        });
        let check = |cx: &TestAppContext, visible: &str| {
            for (view, column) in [(&owner, visible.len()), (&sibling, visible.len() + 8)] {
                view.read_with(cx, |editor, _| {
                    assert_split_window(editor, n, column, visible, "   Y");
                    assert_eq!(editor.horizontal_launches, 1);
                });
            }
        };
        check(cx, "xxa");
        owner.update(cx, |editor, cx| editor.insert_text("b", cx));
        check(cx, "xxab");
        cx.run_until_parked();
        check(cx, "xxab");
    }

    #[gpui_kit::test]
    fn queued_split_edits_retry_scroll_after_a_large_replacement(cx: &mut TestAppContext) {
        let n = 1024;
        let text = format!("{}\r\n{}\tY", "x".repeat(n + 39), "x".repeat(n));
        let (owner, sibling) = indexed_splits(cx, &text, n);
        owner.update(cx, |editor, cx| {
            editor.insert_text("a", cx);
            let row = editor.buffer().rope().line_to_char(1);
            let replacement = format!("界{}", "x".repeat(256));
            editor.edit_buffer(row..row + 257, &replacement, cx);
            editor.after_change(cx);
        });
        sibling.read_with(cx, |editor, _| assert!(editor.horizontal.is_indexing()));
        owner.update(cx, |editor, cx| editor.insert_text("b", cx));
        sibling.read_with(cx, |editor, _| assert!(editor.horizontal.is_indexing()));
        cx.run_until_parked();
        sibling.read_with(cx, |editor, _| {
            assert_split_window(editor, n, 12, "xxab", "   Y");
        });
    }

    #[gpui_kit::test]
    fn split_clamps_horizontal_scroll_after_replacement_and_reload(cx: &mut TestAppContext) {
        for reload in [false, true] {
            let text = "x".repeat(4096);
            let owner = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
            let sibling = owner.update(cx, |editor, cx| editor.split(cx));
            sibling.update(cx, |editor, cx| {
                narrow_view(editor);
                editor.move_caret(Motion::LineEnd, false, cx);
                assert!(editor.left > 0);
            });
            owner.update(cx, |editor, cx| {
                if reload {
                    assert!(editor.reload_from_disk(Buffer::new("abc"), cx));
                } else {
                    editor.replace(0..text.len(), "abc", cx);
                }
            });
            cx.run_until_parked();
            sibling.read_with(cx, |editor, _| {
                assert_eq!(editor.left, 0);
                assert_eq!(editor.styled_line(0, 40).text, "abc");
                assert_eq!(editor.caret(), 3);
                let layout = editor.layout();
                let x = layout.column_x(3);
                assert_eq!(layout.hit_test(&editor.buffer(), x, 5.), editor.caret());
            });
        }
    }

    #[gpui_kit::test]
    fn tabs_that_fit_do_not_scroll(cx: &mut TestAppContext) {
        let text = "abc\t".repeat(9);
        let view = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
        view.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.move_caret(Motion::LineEnd, false, cx);
            assert_eq!(editor.left, 0);
            assert_eq!(editor.clamped_left(usize::MAX), Some(0));
            editor.scroll_horizontal(1e8, cx);
            assert_eq!(editor.left, 0);
            assert_eq!(editor.styled_line(0, 39).text, "abc ".repeat(9));
        });
    }

    #[gpui_kit::test]
    fn end_and_max_scroll_keep_a_combining_base_with_its_mark(cx: &mut TestAppContext) {
        let text = format!("e\u{301}{}\r\n", "x".repeat(39));
        let view = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
        view.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.move_caret(Motion::LineEnd, false, cx);
            assert_eq!(editor.caret(), 41);
            assert_eq!(editor.left, 2);
            assert_eq!(editor.clamped_left(usize::MAX), Some(2));
            editor.scroll_horizontal(-1e8, cx);
            editor.scroll_horizontal(1e8, cx);
            let layout = editor.layout();
            assert_eq!(layout.left, 2);
            assert_eq!(editor.styled_line(0, 40).text, "x".repeat(39));
            let buffer = editor.buffer();
            let chars = buffer.rope().line(0).chars_at(layout.left);
            let x = layout.caret_x(chars, 39, 40);
            assert_eq!(x, layout.column_x(39));
            assert_eq!(layout.hit_test(&buffer, x, 5.), editor.caret());
        });
    }

    fn assert_bounded_walk(editor: &mut Editor, cx: &mut Context<Editor>) {
        ROW_VISITS.set(0);
        editor.sync_horizontal(cx);
        let painted = editor.styled_line(0, 40);
        let visited = ROW_VISITS.get();
        assert!((painted.text.chars().count()..=42).contains(&visited));
    }

    #[gpui_kit::test]
    fn edit_and_undo_at_the_far_edge_of_a_5_mib_line(cx: &mut TestAppContext) {
        let base = 5 * 1024 * 1024 - 4;
        let text = format!("{}e\u{301}z", "x".repeat(base));
        let path = Some(PathBuf::from("bundle.js"));
        let view = cx.new(|cx| Editor::new(Buffer::new(&text), path, cx));
        view.update(cx, |editor, cx| {
            narrow_view(editor);
            assert_bounded_walk(editor, cx);
            assert_eq!(editor.styled_line(0, 40).text, "x".repeat(40));
            editor.scroll_horizontal(1e8, cx);
            let layout = editor.layout();
            assert_eq!(layout.visible_lines(), 0..1);
            assert!((base - 40..base).contains(&layout.left));
            assert_bounded_walk(editor, cx);
            let suffix = editor.styled_line(0, 40);
            assert!(suffix.text.ends_with("e\u{301}z"));
            assert!(suffix.text.chars().count() <= 41);
            let x = layout.column_x(base - layout.left) + 6.;
            let hit = layout.hit_test(&editor.buffer(), x, 5.);
            assert_eq!(hit, base + 2);
            editor.select_to(hit, false, cx);
            editor.move_caret(Motion::Right, true, cx);
            assert_eq!(editor.selection(), base + 2..base + 3);
            editor.insert_text("!", cx);
            assert_eq!(editor.buffer().rope().slice(base..), "e\u{301}!");
            editor.edit_history(false, cx);
            assert_eq!(editor.buffer().rope().slice(base..), "e\u{301}z");
            editor.sync_highlights(cx);
            assert!(editor.highlighter.is_some());
            assert!(editor.highlight_task.is_none());
            editor.scroll_horizontal(-1e8, cx);
            assert_eq!(editor.left, 0);
            editor.move_caret(Motion::LineEnd, false, cx);
            assert_eq!(editor.caret(), base + 3);
            assert!(editor.styled_line(0, 40).text.ends_with('z'));
            editor.move_caret(Motion::LineStart, false, cx);
            assert_eq!(editor.left, 0);
        });
    }

    #[test]
    fn colors_differ_by_appearance() {
        let light = EditorColors::for_appearance(WindowAppearance::Light);
        let dark = EditorColors::for_appearance(WindowAppearance::VibrantDark);
        assert_ne!(light, dark);
        assert_eq!(
            light,
            EditorColors::for_appearance(WindowAppearance::VibrantLight)
        );
    }

    /// A window whose only content is the editor, below a 200 px strip that
    /// is outside it.
    struct Host(Entity<Editor>);

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().pt(px(200.)).child(self.0.clone())
        }
    }

    /// Opens a focused editor. Call `cx.update(crate::init)` once first: it
    /// registers the key bindings.
    pub(super) fn open<'a>(
        cx: &'a mut TestAppContext,
        text: &str,
        path: Option<PathBuf>,
    ) -> (Entity<Editor>, &'a mut VisualTestContext) {
        let text = text.to_owned();
        let (host, cx) = cx.add_window_view(move |window, cx| {
            let editor = cx.new(|cx| Editor::new(Buffer::new(&text), path, cx));
            let handle = editor.read(cx).focus_handle().clone();
            window.focus(&handle, cx);
            Host(editor)
        });
        let editor = host.read_with(cx, |host, _| host.0.clone());
        (editor, cx)
    }

    /// The text, anchor and head.
    fn state(editor: &Entity<Editor>, cx: &mut VisualTestContext) -> (String, usize, usize) {
        editor.read_with(cx, |editor, _| {
            (
                editor.buffer().rope().to_string(),
                editor.anchor,
                editor.head,
            )
        })
    }

    fn select(editor: &Entity<Editor>, anchor: usize, head: usize, cx: &mut VisualTestContext) {
        editor.update(cx, |editor, _| {
            editor.anchor = anchor;
            editor.head = head;
        });
    }

    pub(super) fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("openstorm-editor-{}-{name}", std::process::id()))
    }

    struct Case {
        /// Keys to press. The last one is the binding under test; the
        /// earlier ones set it up.
        keys: &'static str,
        from: (usize, usize),
        want_text: &'static str,
        want: (usize, usize),
    }

    const TEXT: &str = "one two\nthree four\nfive";

    const fn case(
        keys: &'static str,
        from: (usize, usize),
        want_text: &'static str,
        want: (usize, usize),
    ) -> Case {
        Case {
            keys,
            from,
            want_text,
            want,
        }
    }

    /// One case per binding in `REGISTRY`, except Cmd+S (see the save tests).
    /// `TEXT` has lines at 0..7, 8..18 and 19..23.
    const CASES: &[Case] = &[
        case("left", (3, 3), TEXT, (2, 2)),
        case("right", (3, 3), TEXT, (4, 4)),
        case("up", (10, 10), TEXT, (2, 2)),
        case("down", (2, 2), TEXT, (10, 10)),
        case("alt-left", (7, 7), TEXT, (4, 4)),
        case("alt-right", (0, 0), TEXT, (3, 3)),
        case("cmd-left", (12, 12), TEXT, (8, 8)),
        case("cmd-right", (9, 9), TEXT, (18, 18)),
        case("cmd-up", (12, 12), TEXT, (0, 0)),
        case("cmd-down", (12, 12), TEXT, (23, 23)),
        case("shift-left", (3, 3), TEXT, (3, 2)),
        case("shift-right", (3, 3), TEXT, (3, 4)),
        case("shift-up", (10, 10), TEXT, (10, 2)),
        case("shift-down", (2, 2), TEXT, (2, 10)),
        case("shift-alt-left", (7, 7), TEXT, (7, 4)),
        case("shift-alt-right", (0, 0), TEXT, (0, 3)),
        case("shift-cmd-left", (12, 12), TEXT, (12, 8)),
        case("shift-cmd-right", (9, 9), TEXT, (9, 18)),
        case("shift-cmd-home", (12, 12), TEXT, (12, 0)),
        case("shift-cmd-end", (12, 12), TEXT, (12, 23)),
        case(
            "shift-cmd-up",
            (12, 12),
            "three four\none two\nfive",
            (4, 4),
        ),
        case(
            "shift-cmd-down",
            (12, 12),
            "one two\nfive\nthree four",
            (17, 17),
        ),
        case("alt-up", (2, 2), TEXT, (0, 3)),
        case("alt-up alt-down", (2, 2), TEXT, (2, 2)),
        case("cmd-l 9 enter", (2, 2), TEXT, (19, 19)),
        case("cmd-l 9 escape", (2, 2), TEXT, (2, 2)),
        case("shift-tab", (1, 1), TEXT, (1, 1)),
        case("backspace", (3, 3), "on two\nthree four\nfive", (2, 2)),
        case("delete", (3, 3), "onetwo\nthree four\nfive", (3, 3)),
        case("cmd-backspace", (10, 10), "one two\nfive", (10, 10)),
        case(
            "cmd-d",
            (10, 10),
            "one two\nthree four\nthree four\nfive",
            (21, 21),
        ),
        case("enter", (3, 3), "one\n two\nthree four\nfive", (4, 4)),
        case("tab", (3, 3), "one\t two\nthree four\nfive", (4, 4)),
        case("x cmd-z", (3, 3), TEXT, (3, 3)),
        case(
            "x cmd-z shift-cmd-z",
            (3, 3),
            "onex two\nthree four\nfive",
            (4, 4),
        ),
    ];

    #[test]
    fn every_binding_has_a_dispatch_case() {
        let tested: Vec<&str> = CASES
            .iter()
            .flat_map(|case| case.keys.split(' '))
            .chain([
                "cmd-s",
                "cmd-/",
                "cmd-f",
                "cmd-r",
                "cmd-g",
                "shift-cmd-g",
                "alt-cmd-l",
                "ctrl-m",
                "cmd--",
                "cmd-+",
                "alt-shift-g",
                "alt-z",
            ])
            .collect();
        for entry in REGISTRY {
            assert!(
                tested.contains(&entry.keystroke),
                "{} ({}) has no dispatch case",
                entry.id,
                entry.keystroke
            );
        }
    }

    #[gpui_kit::test]
    fn every_binding_dispatches(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for case in CASES {
            let (editor, cx) = open(cx, TEXT, None);
            select(&editor, case.from.0, case.from.1, cx);
            cx.simulate_keystrokes(case.keys);
            assert_eq!(
                state(&editor, cx),
                (case.want_text.to_owned(), case.want.0, case.want.1),
                "after {}",
                case.keys
            );
        }
    }

    #[gpui_kit::test]
    fn soft_wrap_binding_preserves_the_document(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open(cx, TEXT, None);
        cx.simulate_keystrokes("alt-z");
        assert!(editor.read_with(cx, |editor, _| editor.wrap.enabled));
        assert_eq!(state(&editor, cx), (TEXT.to_owned(), 0, 0));
        cx.simulate_keystrokes("alt-z");
        assert!(!editor.read_with(cx, |editor, _| editor.wrap.enabled));
    }

    #[gpui_kit::test]
    fn reflow_reveals_enter_and_undo_unless_scrolled(cx: &mut TestAppContext) {
        let text = "x".repeat(1_000);
        let editor = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
        editor.update(cx, |editor, cx| {
            editor.metrics.cell_width = 8.;
            editor.metrics.line_height = 20.;
            editor.bounds.size = size(px(editor.layout().column_x(10)), px(100.));
            editor.wrap.enabled = true;
            editor.sync_wrap(cx);
        });
        cx.run_until_parked();
        for scroll in [false, true] {
            editor.update(cx, |editor, cx| {
                editor.select_to(1_000, false, cx);
                assert!(editor.layout().visible_lines().contains(&99));
                let change = edit::newline(&editor.buffer(), 1_000, 1_000, "  ");
                editor.apply_edit(change, cx);
                if scroll {
                    editor.scroll_by(-100., cx);
                }
            });
            cx.run_until_parked();
            editor.update(cx, |editor, cx| {
                assert_eq!(editor.caret(), 1_001);
                let layout = editor.layout();
                assert_eq!(layout.line_count, 101);
                if scroll {
                    assert_eq!(layout.visible_lines(), 0..5);
                } else {
                    assert!(layout.visible_lines().contains(&100));
                }
                editor.edit_history(false, cx);
            });
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.buffer().rope().to_string(), text);
                assert_eq!(editor.caret(), 1_000);
                assert!(editor.layout().visible_lines().contains(&99));
            });
        }
    }

    #[gpui_kit::test]
    fn long_rows_keep_marks_without_empty_continuations(cx: &mut TestAppContext) {
        let marks = "\u{301}\u{323}".repeat(8);
        let text = format!("abce{marks}{}", "x".repeat(16_384));
        let next = 4 + marks.chars().count();
        let editor = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
        editor.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.bounds.size.width = px(editor.layout().column_x(4));
            assert_eq!(editor.layout().line_count, 1);
            editor.set_soft_wrap(true, cx);
        });
        cx.run_until_parked();
        editor.update(cx, |editor, cx| {
            let layout = editor.layout();
            let buffer = editor.buffer();
            let first = editor.visual_row(&buffer, 0);
            assert_eq!(first.columns, 0..next);
            assert_eq!(editor.visual_row(&buffer, 1).columns, next..next + 4);
            let styled = editor.styled_row(&buffer, &first, 0, 4);
            assert_eq!(styled.text, format!("abce{marks}"));
            for column in 3..next {
                let point = Point::new(0, column);
                assert_eq!(editor.display_row(&buffer, point), Some(0));
            }
            drop(buffer);
            let x = layout.column_x(3) + 0.75 * layout.metrics.cell_width;
            assert_eq!(editor.hit_test_row(&layout, x, 10.).0, 3);
            editor.move_caret(Motion::Down, true, cx);
            assert_eq!(editor.selection(), 0..next);
            editor.move_caret(Motion::Up, false, cx);
            assert_eq!(editor.caret(), 0);
            editor.select_to(3, false, cx);
            editor.insert_text("!", cx);
        });
        cx.run_until_parked();
        editor.update(cx, |editor, cx| {
            assert_eq!(editor.visual_row(&editor.buffer(), 0).columns, 0..4);
            editor.edit_history(false, cx);
        });
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.buffer().rope().to_string(), text);
            assert_eq!(editor.visual_row(&editor.buffer(), 0).columns, 0..next);
        });
    }

    #[gpui_kit::test]
    fn closing_a_wrapped_split_keeps_edits_through_reflow_and_save(cx: &mut TestAppContext) {
        let text = "x".repeat(4096);
        let path = temp_path("pending-wrapped-split.txt");
        std::fs::write(&path, &text).unwrap();
        let owner = cx.new(|cx| Editor::new(Buffer::new(&text), Some(path.clone()), cx));
        let child = owner.update(cx, Editor::split);
        let sibling = owner.update(cx, Editor::split);
        child.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.bounds.size.width = px(editor.layout().column_x(20));
            editor.set_soft_wrap(true, cx);
        });
        cx.run_until_parked();
        child.update(cx, |editor, cx| {
            let mut bounds = editor.bounds;
            bounds.size.width = px(editor.layout().column_x(10));
            editor.update_bounds(bounds, cx);
            editor.move_caret(Motion::Down, true, cx);
            editor.type_text("b", cx);
            // Request a second map without ever painting this view again.
            editor.move_caret(Motion::Down, true, cx);
            editor.type_text("c", cx);
            assert!(!editor.buffer().is_modified());
        });
        for view in [&owner, &sibling] {
            view.update(cx, |editor, cx| {
                assert!(!editor.reload_from_disk(Buffer::new("important"), cx));
            });
        }
        owner.update(cx, |editor, cx| {
            assert!(editor.has_unsaved_changes(cx));
            editor.save(cx);
            assert!(editor.is_saving());
        });
        drop(child);
        cx.run_until_parked();
        let expected = format!("bc{}", &text[20..]);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        owner.update(cx, |editor, cx| {
            assert_eq!(editor.buffer().rope().to_string(), expected);
            assert!(editor.pending_splits.is_empty());
            assert!(!editor.has_unsaved_changes(cx));
            assert!(editor.reload_from_disk(Buffer::new("important"), cx));
        });
        cx.run_until_parked();
        sibling.read_with(cx, |editor, _| {
            assert_eq!(editor.buffer().rope().to_string(), "important");
        });
        std::fs::remove_file(path).unwrap();
    }

    #[gpui_kit::test]
    fn full_wrapped_eof_keeps_both_kinds_of_caret_inside_the_mask(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (_, cx) = open(cx, "", None);
        for len in [39, 40] {
            let text = "x".repeat(len);
            let view = cx.update(|_, cx| cx.new(|cx| Editor::new(Buffer::new(&text), None, cx)));
            view.update(cx, |editor, cx| {
                narrow_view(editor);
                editor.bounds.size.width = px(editor.layout().column_x(20));
                editor.set_soft_wrap(true, cx);
            });
            cx.run_until_parked();
            for primary in [true, false] {
                view.update(cx, |editor, cx| {
                    let (start, end) = if primary { (0, len) } else { (len, 0) };
                    editor.select_to(start, false, cx);
                    editor.toggle_caret(end, cx);
                });
                cx.update(|window, cx| {
                    let editor = view.read(cx);
                    let layout = editor.layout();
                    assert_eq!(layout.line_count, 2);
                    let origin = point(px(0.), px(0.));
                    let frame = editor.frame(origin, WindowAppearance::Light, true, window);
                    assert_eq!(frame.secondary_carets.len(), 1);
                    let caret = if primary {
                        frame.caret.unwrap()
                    } else {
                        frame.secondary_carets[0]
                    };
                    let expected = if len == 40 {
                        editor.bounds.size.width - px(CARET_WIDTH)
                    } else {
                        px(layout.column_x(19))
                    };
                    assert_eq!(caret.origin.x, expected);
                    assert_eq!(caret.origin.y, px(20.));
                    assert!(caret.origin.x + caret.size.width <= editor.bounds.size.width);
                });
            }
        }
    }

    #[gpui_kit::test]
    fn pending_wrap_moves_before_replacement_and_undo(cx: &mut TestAppContext) {
        let text = format!("{}\tY", "x".repeat(4096));
        let mut edited = text.clone();
        edited.insert(1020, 'a');
        let mut replaced = edited.clone();
        replaced.replace_range(1021..1041, "b");
        for immediate in [false, true] {
            let view = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
            view.update(cx, |editor, cx| {
                narrow_view(editor);
                editor.bounds.size.width = px(editor.layout().column_x(20));
                editor.set_soft_wrap(true, cx);
            });
            cx.run_until_parked();
            view.update(cx, |editor, cx| {
                editor.select_to(1020, false, cx);
                editor.type_text("a", cx);
                assert!(!editor.layout_ready());
                editor.move_caret(Motion::Down, true, cx);
                if immediate {
                    editor.type_text("b", cx);
                    // The next motion also needs fresh geometry after replacing.
                    editor.editor_command(Command::Move(Motion::Up, true), cx);
                }
            });
            cx.run_until_parked();
            view.update(cx, |editor, cx| {
                assert!(editor.layout_ready());
                if immediate {
                    assert_eq!(editor.selection(), 1002..1022);
                } else {
                    assert_eq!(editor.selection(), 1021..1041);
                    editor.type_text("b", cx);
                }
                assert_eq!(editor.buffer().rope().to_string(), replaced);
                editor.editor_command(Command::Undo, cx);
            });
            cx.run_until_parked();
            view.read_with(cx, |editor, _| {
                assert!(editor.layout_ready());
                assert_eq!(editor.buffer().rope().to_string(), edited);
                assert_eq!(editor.caret(), 1041);
            });
        }
    }

    #[gpui_kit::test]
    fn queued_wrap_motion_survives_resize_cancellation_and_toggle(cx: &mut TestAppContext) {
        let text = "x".repeat(4096);
        for revert in [false, true] {
            let view = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
            view.update(cx, |editor, cx| {
                narrow_view(editor);
                editor.bounds.size.width = px(editor.layout().column_x(20));
                editor.set_soft_wrap(true, cx);
            });
            cx.run_until_parked();
            view.update(cx, |editor, cx| {
                let original = editor.bounds;
                let mut narrow = original;
                narrow.size.width = px(editor.layout().column_x(10));
                editor.update_bounds(narrow, cx);
                editor.move_caret(Motion::Down, true, cx);
                editor.set_soft_wrap(false, cx);
                editor.type_text("b", cx);
                if revert {
                    editor.update_bounds(original, cx);
                }
            });
            cx.run_until_parked();
            view.read_with(cx, |editor, _| {
                assert!(!editor.soft_wrap());
                assert_eq!(editor.caret(), 1);
                let removed = if revert { 20 } else { 10 };
                let expected = format!("b{}", &text[removed..]);
                assert_eq!(editor.buffer().rope().to_string(), expected);
            });
        }
    }

    #[gpui_kit::test]
    fn resizing_wrapped_pane_keeps_visible_caret_unless_scrolled(cx: &mut TestAppContext) {
        let text = "x".repeat(4096);
        for scroll in [false, true] {
            let view = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
            view.update(cx, |editor, cx| {
                narrow_view(editor);
                editor.bounds.size.width = px(editor.layout().column_x(20));
                editor.set_soft_wrap(true, cx);
            });
            cx.run_until_parked();
            view.update(cx, |editor, cx| {
                editor.select_to(1080, false, cx);
                assert_eq!(editor.layout().visible_lines(), 50..55);
                let mut bounds = editor.bounds;
                bounds.size.width = px(editor.layout().column_x(10));
                editor.update_bounds(bounds, cx);
                assert!(!editor.layout_ready());
                if scroll {
                    editor.scroll_by(-20., cx);
                }
            });
            cx.run_until_parked();
            view.read_with(cx, |editor, _| {
                assert!(editor.layout_ready());
                assert_eq!(editor.caret(), 1080);
                let visible = editor.layout().visible_lines();
                assert_eq!(visible, if scroll { 98..103 } else { 104..109 });
                assert_eq!(visible.contains(&108), !scroll);
            });
        }
    }

    #[gpui_kit::test]
    fn resize_reflows_once_and_cancels_stale_jobs(cx: &mut TestAppContext) {
        let text = format!("{}\tY", "x".repeat(65_536));
        let view = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
        view.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.move_caret(Motion::LineEnd, false, cx);
            assert!(editor.horizontal.is_indexing());
            editor.set_soft_wrap(true, cx);
            assert!(!editor.horizontal.is_indexing());
            editor.scroll_by(-100., cx);
        });
        cx.run_until_parked();
        view.update(cx, |editor, cx| {
            assert!(editor.layout_ready());
            assert_eq!(editor.horizontal_column(), 0);
            assert_eq!(editor.layout().visible_lines(), 0..5);
            let mut bounds = editor.bounds;
            bounds.size.width = px(editor.layout().column_x(20));
            editor.update_bounds(bounds, cx);
            assert!(!editor.layout_ready());
            editor.scroll_by(100., cx);
        });
        cx.run_until_parked();
        view.update(cx, |editor, cx| {
            assert_eq!(editor.layout().visible_lines(), 10..15);
            for _ in 0..3 {
                editor.update_bounds(editor.bounds, cx);
                assert!(editor.layout_ready());
            }
            let mut bounds = editor.bounds;
            bounds.size.width = px(editor.layout().column_x(12));
            editor.update_bounds(bounds, cx);
            assert!(!editor.layout_ready());
            editor.select_to(0, false, cx);
            editor.set_soft_wrap(false, cx);
            assert!(editor.layout_ready());
        });
        cx.run_until_parked();
        view.update(cx, |editor, cx| {
            assert!(!editor.soft_wrap());
            assert_eq!(editor.layout().line_count, 1);
            editor.update_bounds(editor.bounds, cx);
            assert_eq!(editor.horizontal_launches, 1);
            assert!(editor.layout_ready());
        });
    }

    #[gpui_kit::test]
    fn splitting_a_wrapped_view_keeps_its_source_and_fraction(cx: &mut TestAppContext) {
        let text = "x".repeat(4096);
        let owner = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
        owner.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.bounds.size.width = px(editor.layout().column_x(20));
            editor.set_soft_wrap(true, cx);
        });
        cx.run_until_parked();
        owner.update(cx, |editor, cx| {
            editor.select_to(1020, false, cx);
            editor.scroll_by(1007.5 - editor.scroll_top(), cx);
        });
        for width in [20, 10, 4] {
            let child = owner.update(cx, |editor, cx| editor.split(cx));
            child.update(cx, |editor, cx| {
                narrow_view(editor);
                let mut bounds = editor.bounds;
                bounds.size.width = px(editor.layout().column_x(width));
                editor.update_bounds(bounds, cx);
            });
            cx.run_until_parked();
            child.read_with(cx, |editor, _| {
                assert!(editor.layout_ready());
                assert_eq!(editor.caret(), 1020);
                let layout = editor.layout();
                let buffer = editor.buffer();
                let row = editor.display_row(&buffer, Point::new(0, 1020)).unwrap();
                assert_eq!(row, 1020 / width);
                assert!(layout.visible_lines().contains(&row));
                let top = editor.visual_row(&buffer, layout.line_at_y(0.));
                if width == 4 {
                    // The caret no longer fits. Scroll just enough to show it.
                    assert_eq!(top.columns.start, 1004);
                } else {
                    assert_eq!(top.columns.start, 1000);
                    assert_eq!(editor.scroll_top() % 20., 7.5);
                }
            });
        }
    }

    #[gpui_kit::test]
    fn wrapped_receiver_keeps_source_and_pixels_across_shared_edits(cx: &mut TestAppContext) {
        let text = "x".repeat(4096);
        let owner = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
        let receiver = owner.update(cx, |editor, cx| editor.split(cx));
        receiver.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.bounds.size.width = px(editor.layout().column_x(20));
            editor.set_soft_wrap(true, cx);
        });
        cx.run_until_parked();
        receiver.update(cx, |editor, cx| editor.scroll_by(1007.5, cx));
        let check = |cx: &mut TestAppContext, column: usize| {
            cx.run_until_parked();
            receiver.read_with(cx, |editor, _| {
                assert!(editor.layout_ready());
                let top = editor.layout().line_at_y(0.);
                let row = editor.visual_row(&editor.buffer(), top);
                assert_eq!(row.columns.start, column);
                assert_eq!(editor.scroll_top() % 20., 7.5);
            });
        };
        check(cx, 1000);
        owner.update(cx, |editor, cx| editor.replace(4096..4096, "!", cx));
        check(cx, 1000);
        owner.update(cx, |editor, cx| editor.edit_history(false, cx));
        check(cx, 1000);
        owner.update(cx, |editor, cx| {
            editor.replace(0..0, "0123456789", cx);
            editor.replace(0..0, "0123456789", cx);
        });
        check(cx, 1020);
        owner.update(cx, |editor, cx| editor.replace(4116..4116, "!", cx));
        receiver.update(cx, |editor, cx| editor.scroll_by(-40., cx));
        check(cx, 980);
    }

    #[gpui_kit::test]
    fn wrapped_split_edits_preserve_the_other_horizontal_window(cx: &mut TestAppContext) {
        let n = 65_536;
        let text = format!("abc\n{}\tY{}", "x".repeat(n + 8), "x".repeat(50));
        let owner = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
        let sibling = owner.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.set_caret(1, cx);
            editor.split(cx)
        });
        sibling.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.scroll_horizontal(n as f32 * 8., cx);
        });
        owner.update(cx, |editor, cx| editor.set_soft_wrap(true, cx));
        cx.run_until_parked();
        for row in [2, 1] {
            owner.update(cx, |editor, cx| {
                if row == 2 {
                    editor.insert_text("\n", cx);
                } else {
                    editor.edit_history(false, cx);
                }
            });
            cx.run_until_parked();
            sibling.read_with(cx, |editor, _| {
                assert!(!editor.soft_wrap());
                assert_eq!(editor.horizontal_column(), n);
                assert_eq!(editor.styled_line(row, 13).text, "xxxxxxxx    Y");
            });
            owner.read_with(cx, |editor, _| {
                assert!(editor.soft_wrap() && editor.layout_ready());
                assert_eq!(editor.horizontal_column(), 0);
                assert!(editor.layout().line_count > 1000);
            });
        }
    }

    #[gpui_kit::test]
    fn wrapped_find_highlights_both_sides_of_a_break(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open(cx, &"x".repeat(4096), None);
        cx.simulate_keystrokes("alt-z");
        cx.run_until_parked();
        let boundary = editor.update(cx, |editor, cx| {
            let boundary = editor.visual_row(&editor.buffer(), 0).columns.end;
            editor.replace(boundary - 1..boundary + 1, "ab", cx);
            boundary
        });
        cx.simulate_keystrokes("cmd-f a b");
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            let hit = boundary - 1..boundary + 1;
            assert_eq!(editor.find_hits(0), &[(0, hit.clone())]);
            assert_eq!(editor.find_hits(1), &[(1, hit)]);
        });
    }

    #[gpui_kit::test]
    fn wrapped_find_reveals_the_match_after_unfolding(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let padding = "x".repeat(65_536);
        let text = format!("function f() {{\n  run(); // {padding}needle\n}}\n");
        let body = text.find("run").unwrap();
        let hit = text.find("needle").unwrap();
        let (editor, cx) = open_ts(cx, &text);
        run_highlights(&editor, cx);
        select(&editor, body, body, cx);
        cx.simulate_keystrokes("alt-z cmd--");
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            assert!(editor.layout_ready());
            assert_eq!(editor.folds.display_line(1), None);
        });
        cx.simulate_keystrokes("cmd-f n e e d l e");
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            assert!(editor.layout_ready());
            assert_eq!(editor.selection(), hit..hit + 6);
            let buffer = editor.buffer();
            let point = buffer.offset_to_point(editor.caret());
            let row = editor.display_row(&buffer, point).unwrap();
            assert!(editor.layout().visible_lines().contains(&row));
            assert!(editor.scroll_top() > 0.);
        });

        // A scroll between navigation and paint must cancel the deferred reveal.
        cx.simulate_keystrokes("escape");
        select(&editor, body, body, cx);
        cx.simulate_keystrokes("cmd--");
        cx.run_until_parked();
        editor.update(cx, |editor, cx| {
            assert_eq!(editor.folds.display_line(1), None);
            editor.select_to(hit, false, cx);
            editor.select_to(hit + 6, true, cx);
            editor.scroll_by(-100., cx);
        });
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            assert!(editor.layout_ready());
            assert_eq!(editor.selection(), hit..hit + 6);
            assert_eq!(editor.scroll_top(), 0.);
        });
    }

    #[gpui_kit::test]
    fn wrapped_folds_keep_the_next_visible_source_line(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let text = format!("// {}\nfunction f() {{\n  run();\n}}\n", "x".repeat(4096));
        let (editor, cx) = open_ts(cx, &text);
        run_highlights(&editor, cx);
        let start = text.find("run").unwrap();
        select(&editor, start, start, cx);
        cx.simulate_keystrokes("alt-z");
        cx.run_until_parked();
        cx.simulate_keystrokes("cmd--");
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            let buffer = editor.buffer();
            let header = editor.display_row(&buffer, Point::new(1, 0)).unwrap();
            assert!(header > 1);
            assert_eq!(editor.display_row(&buffer, Point::new(2, 0)), None);
            assert_eq!(editor.visual_row(&buffer, header + 1).line, 3);
            assert!(editor.layout().visible_lines().contains(&header));
        });
    }

    #[gpui_kit::test]
    fn wrap_changes_reset_vertical_goals_for_every_caret(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for (before, after) in [(false, true), (true, false), (true, true)] {
            // Cell three lands just past the tab, at cell four and character one.
            // Keep wrap on in the last case to isolate a width change.
            let (a, b) = if before { ("abc", "xyz") } else { ("a", "b") };
            let text = format!("{a}\n\tX\n012345\n{b}\n\tX\n012345");
            let (view, cx) = open(cx, &text, None);
            view.update(cx, |editor, cx| {
                editor.wrap.test_width = Some(20);
                editor.set_soft_wrap(before, cx);
            });
            cx.run_until_parked();
            let (origin, layout) = view.read_with(cx, |editor, _| {
                assert!(editor.layout_ready());
                (editor.bounds.origin, editor.layout())
            });
            let x = px(layout.column_x(a.len()));
            for row in [0, 3] {
                let at = origin + point(x, px(layout.line_y(row) + 2.));
                let modifiers = Modifiers {
                    alt: row == 3,
                    shift: row == 3,
                    ..Modifiers::none()
                };
                cx.simulate_mouse_move(at, None, modifiers);
                cx.simulate_click(at, modifiers);
            }
            cx.simulate_keystrokes("down");
            let check = |editor: &Editor, row, column| {
                let buffer = editor.buffer();
                assert_eq!(editor.secondary.len(), 1);
                let other = buffer.offset_to_point(editor.secondary[0].head);
                assert_eq!(other, Point::new(row, column));
                let primary = buffer.offset_to_point(editor.head);
                assert_eq!(primary, Point::new(row + 3, column));
            };
            view.update(cx, |editor, cx| {
                check(editor, 1, 1);
                editor.wrap.test_width = Some(10);
                if before == after {
                    editor.sync_wrap(cx);
                } else {
                    editor.set_soft_wrap(after, cx);
                }
                editor.move_caret(Motion::Down, false, cx);
                if after {
                    assert!(!editor.layout_ready());
                    assert_eq!(editor.input.len(), 1);
                    check(editor, 1, 1);
                }
            });
            cx.run_until_parked();
            view.read_with(cx, |editor, _| {
                assert!(editor.layout_ready());
                assert!(editor.input.is_empty());
                check(editor, 2, if after { 4 } else { 1 });
            });
            cx.simulate_input("!");
            let line = if after { "0123!45" } else { "0!12345" };
            let edited = format!("{a}\n\tX\n{line}\n{b}\n\tX\n{line}");
            assert_eq!(state(&view, cx).0, edited);
            cx.simulate_keystrokes("cmd-z");
            assert_eq!(state(&view, cx).0, text);
        }
    }

    #[gpui_kit::test]
    fn wrapped_click_and_down_keep_accents_with_their_base(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for suffix in ["", "\n0123456789abcdef"] {
            let text = format!("1234\nabce\u{301}x{suffix}");
            let (view, cx) = open(cx, &text, None);
            view.update(cx, |editor, cx| {
                editor.wrap.test_width = Some(10);
                editor.set_soft_wrap(true, cx);
            });
            cx.run_until_parked();
            let at = view.read_with(cx, |editor, _| {
                assert!(editor.layout_ready());
                let layout = editor.layout();
                assert_eq!(layout.line_count, if suffix.is_empty() { 2 } else { 4 });
                editor.bounds.origin + point(px(layout.column_x(4)), px(layout.line_y(1) + 2.))
            });
            cx.simulate_mouse_move(at, None, Modifiers::none());
            cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
            let clicked = view.read_with(cx, |editor, _| editor.caret());
            assert_eq!(clicked, 10);
            select(&view, 4, 4, cx);
            cx.simulate_keystrokes("down");
            assert_eq!(state(&view, cx), (text.clone(), clicked, clicked));
            cx.simulate_input("!");
            let expected = format!("1234\nabce\u{301}!x{suffix}");
            assert_eq!(state(&view, cx), (expected, clicked + 1, clicked + 1));
            cx.simulate_keystrokes("cmd-z");
            assert_eq!(state(&view, cx), (text, clicked, clicked));
        }
        for marks in ["\u{301}", "\u{301}\u{323}"] {
            let text = format!("1234\nabce{marks}x");
            let editor = cx.new(|cx| Editor::new(Buffer::new(&text), None, cx));
            editor.update(cx, |editor, cx| {
                editor.metrics.cell_width = 8.;
                editor.metrics.line_height = 20.;
                editor.bounds.size = size(px(editor.layout().column_x(4)), px(100.));
                editor.wrap.enabled = true;
                editor.sync_wrap(cx);
            });
            cx.run_until_parked();
            editor.update(cx, |editor, cx| {
                let layout = editor.layout();
                assert_eq!(layout.line_count, 3);
                let x = layout.text_left() + 3.75 * layout.metrics.cell_width;
                assert_eq!(editor.hit_test_row(&layout, x, 30.).0, 8);
                editor.select_to(4, false, cx);
                editor.move_caret(Motion::Down, false, cx);
                assert_eq!(editor.caret(), 8);
                editor.insert_text("!", cx);
                let expected = format!("1234\nabc!e{marks}x");
                assert_eq!(editor.buffer().rope().to_string(), expected);
            });
        }
    }

    #[gpui_kit::test]
    fn wrapped_hit_testing_and_vertical_selection_share_an_undoable_range(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let text = format!("{}\r\nnext", "a".repeat(4096));
        let (editor, cx) = open(cx, &text, None);
        cx.simulate_keystrokes("alt-z");
        cx.run_until_parked();
        let boundary = editor.read_with(cx, |editor, _| {
            let layout = editor.layout();
            let first = editor.visual_row(&editor.buffer(), 0);
            assert!(!first.last);
            let x = layout.text_left() + 2.1 * layout.metrics.cell_width;
            let y = layout.line_y(1) + layout.metrics.line_height * 0.5;
            assert_eq!(
                editor.hit_test_row(&layout, x, y),
                (first.columns.end + 2, 0, false)
            );
            first.columns.end
        });
        select(&editor, 2, 2, cx);
        cx.simulate_keystrokes("shift-down");
        assert_eq!(state(&editor, cx), (text.clone(), 2, boundary + 2));
        cx.simulate_input("X");
        assert_eq!(
            state(&editor, cx),
            (format!("aaX{}", &text[boundary + 2..]), 3, 3)
        );
        cx.simulate_keystrokes("cmd-z");
        assert_eq!(state(&editor, cx).0, text);
    }

    #[gpui_kit::test]
    fn line_comment_binding_dispatches_with_the_language_comment_style(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open_ts(cx, "a();\n// b();");
        select(&editor, 0, 12, cx);
        cx.simulate_keystrokes("cmd-/");
        assert_eq!(state(&editor, cx).0, "// a();\n// // b();");
        cx.simulate_keystrokes("cmd-/");
        assert_eq!(state(&editor, cx).0, "a();\n// b();");
    }

    #[gpui_kit::test]
    fn indentation_and_pairing_dispatch_through_the_editor(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open_ts(cx, "a\nb\nc");
        select(&editor, 0, 4, cx);
        cx.simulate_keystrokes("tab");
        assert_eq!(state(&editor, cx).0, "\ta\n\tb\nc");
        cx.simulate_keystrokes("shift-tab");
        assert_eq!(state(&editor, cx).0, "a\nb\nc");

        let (editor, cx) = open_ts(&mut cx.cx, "");
        cx.simulate_input("(");
        assert_eq!(state(&editor, cx), ("()".into(), 1, 1));
        cx.simulate_keystrokes("enter");
        assert_eq!(state(&editor, cx), ("(\n\t\n)".into(), 3, 3));
        cx.simulate_keystrokes("cmd-z");
        cx.simulate_input(")");
        assert_eq!(state(&editor, cx), ("()".into(), 2, 2));
    }

    #[gpui_kit::test]
    fn typing_replaces_the_selection(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open(cx, "abc", None);
        select(&editor, 1, 2, cx);
        cx.simulate_keystrokes("x shift-y space");
        assert_eq!(state(&editor, cx), ("axY c".to_owned(), 4, 4));
        // Shortcuts are not text.
        cx.simulate_keystrokes("cmd-x ctrl-x");
        assert_eq!(state(&editor, cx), ("axY c".to_owned(), 4, 4));
    }

    #[gpui_kit::test]
    fn enter_uses_the_line_ending_of_the_file(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open(cx, "a\r\nb", None);
        select(&editor, 1, 1, cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(state(&editor, cx), ("a\r\n\r\nb".to_owned(), 3, 3));
        // Backspace removes the whole CRLF pair.
        cx.simulate_keystrokes("backspace");
        assert_eq!(state(&editor, cx), ("a\r\nb".to_owned(), 1, 1));
    }

    #[gpui_kit::test]
    fn left_and_right_collapse_a_selection(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open(cx, TEXT, None);
        select(&editor, 5, 2, cx);
        cx.simulate_keystrokes("left");
        assert_eq!(state(&editor, cx), (TEXT.to_owned(), 2, 2));
        select(&editor, 5, 2, cx);
        cx.simulate_keystrokes("right");
        assert_eq!(state(&editor, cx), (TEXT.to_owned(), 5, 5));
    }

    #[gpui_kit::test]
    fn up_and_down_keep_the_goal_column(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open(cx, "abcdef\nab\nabcdef", None);
        select(&editor, 5, 5, cx);
        cx.simulate_keystrokes("down");
        assert_eq!(state(&editor, cx).2, 9);
        cx.simulate_keystrokes("down");
        assert_eq!(state(&editor, cx).2, 15);
        cx.simulate_keystrokes("up");
        assert_eq!(state(&editor, cx).2, 9);
        // Any other key forgets the goal.
        cx.simulate_keystrokes("left up");
        assert_eq!(state(&editor, cx).2, 1);
    }

    #[gpui_kit::test]
    fn cmd_s_writes_the_file(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let path = temp_path("save.ts");
        std::fs::write(&path, "x").unwrap();
        let (editor, cx) = open(cx, "x", Some(path.clone()));
        cx.simulate_keystrokes("a cmd-s");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "ax");
        let (modified, saving) = editor.read_with(cx, |editor, _| {
            (editor.buffer().is_modified(), editor.is_saving())
        });
        assert!(!modified && !saving);
        std::fs::remove_file(&path).unwrap();
    }

    #[gpui_kit::test]
    fn cmd_s_without_a_path_or_changes_writes_nothing(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, window) = open(cx, "x", None);
        window.simulate_keystrokes("a cmd-s");
        assert!(!editor.read_with(window, |editor, _| editor.is_saving()));
        assert!(editor.read_with(window, |editor, _| editor.buffer().is_modified()));
        let path = temp_path("clean.ts");
        let (editor, window) = open(cx, "x", Some(path.clone()));
        window.simulate_keystrokes("cmd-s");
        assert!(!editor.read_with(window, |editor, _| editor.is_saving()));
        assert!(!path.exists());
    }

    /// A save that finishes when the test opens its gate.
    #[derive(Default)]
    struct Gate {
        open: bool,
        waker: Option<Waker>,
    }

    type Gates = Arc<Mutex<Vec<Arc<Mutex<Gate>>>>>;

    /// A saver that records the version it is given and waits for a gate.
    fn gated_saver(versions: Arc<Mutex<Vec<u64>>>, gates: Gates) -> Saver {
        Rc::new(move |snapshot: Snapshot, _: PathBuf| -> SaveFuture {
            versions.lock().unwrap().push(snapshot.version());
            let gate = Arc::new(Mutex::new(Gate::default()));
            gates.lock().unwrap().push(gate.clone());
            Box::pin(std::future::poll_fn(move |task| {
                let mut gate = gate.lock().unwrap();
                if gate.open {
                    Poll::Ready(Ok::<(), io::Error>(()))
                } else {
                    gate.waker = Some(task.waker().clone());
                    Poll::Pending
                }
            }))
        })
    }

    fn open_gate(gates: &Gates, index: usize) {
        let gate = gates.lock().unwrap()[index].clone();
        let mut gate = gate.lock().unwrap();
        gate.open = true;
        if let Some(waker) = gate.waker.take() {
            waker.wake();
        }
    }

    #[gpui_kit::test]
    fn saves_of_one_buffer_never_overlap(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let versions = Arc::new(Mutex::new(Vec::new()));
        let gates = Gates::default();
        let (editor, cx) = open(cx, "", Some(temp_path("ordered.ts")));
        editor.update(cx, |editor, _| {
            editor.saver = gated_saver(versions.clone(), gates.clone());
        });

        cx.simulate_keystrokes("a cmd-s");
        assert_eq!(*versions.lock().unwrap(), [1]);
        assert!(editor.read_with(cx, |editor, _| editor.is_saving()));

        // Two more edits and two more Cmd+S while the first save is writing:
        // none of them starts a second write.
        cx.simulate_keystrokes("b cmd-s c cmd-s");
        assert_eq!(*versions.lock().unwrap(), [1]);

        // The first save ends. It marks only its own version, and the queued
        // save starts at once with the text as it is now.
        open_gate(&gates, 0);
        cx.run_until_parked();
        assert_eq!(*versions.lock().unwrap(), [1, 3]);
        assert!(editor.read_with(cx, |editor, _| editor.buffer().is_modified()));
        assert!(editor.read_with(cx, |editor, _| editor.is_saving()));

        // The second save ends last, so the saved version moves forward only.
        open_gate(&gates, 1);
        cx.run_until_parked();
        assert_eq!(*versions.lock().unwrap(), [1, 3]);
        let (modified, saving) = editor.read_with(cx, |editor, _| {
            (editor.buffer().is_modified(), editor.is_saving())
        });
        assert!(!modified && !saving);
    }

    #[gpui_kit::test]
    fn a_failed_save_leaves_the_buffer_modified_and_cmd_s_retries(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open(cx, "", Some(temp_path("failing.ts")));
        let calls = Rc::new(std::cell::Cell::new(0));
        let counter = calls.clone();
        editor.update(cx, |editor, _| {
            editor.saver = Rc::new(move |_: Snapshot, _: PathBuf| -> SaveFuture {
                counter.set(counter.get() + 1);
                let result: io::Result<()> = if counter.get() == 1 {
                    Err(io::Error::new(io::ErrorKind::PermissionDenied, "nope"))
                } else {
                    Ok(())
                };
                Box::pin(async move { result })
            });
        });

        cx.simulate_keystrokes("a cmd-s");
        let (modified, error) = editor.read_with(cx, |editor, _| {
            (
                editor.buffer().is_modified(),
                editor.save_error().map(str::to_owned),
            )
        });
        assert!(modified);
        assert_eq!(error.as_deref(), Some("nope"));

        cx.simulate_keystrokes("cmd-s");
        assert_eq!(calls.get(), 2);
        let (modified, error) = editor.read_with(cx, |editor, _| {
            (editor.buffer().is_modified(), editor.save_error().is_some())
        });
        assert!(!modified && !error);
    }

    fn open_ts<'a>(
        cx: &'a mut TestAppContext,
        text: &str,
    ) -> (Entity<Editor>, &'a mut VisualTestContext) {
        open(cx, text, Some(PathBuf::from("main.ts")))
    }

    /// Starts the reparse the buffer needs, as a frame does, and lets it finish.
    fn run_highlights(editor: &Entity<Editor>, cx: &mut VisualTestContext) {
        editor.update(cx, |editor, cx| editor.sync_highlights(cx));
        cx.run_until_parked();
    }

    /// The color kind of the first `needle` on `line`, as the paint step sees it.
    fn kind_in(
        editor: &Entity<Editor>,
        cx: &mut VisualTestContext,
        line: usize,
        needle: &str,
    ) -> Option<TokenKind> {
        editor.read_with(cx, |editor, _| {
            let styled = editor.styled_line(line, 200);
            let at = styled.text.find(needle).expect("the text is on the line");
            styled.kind_at(at)
        })
    }

    fn dropped_results(editor: &Entity<Editor>, cx: &mut VisualTestContext) -> usize {
        editor.read_with(cx, |editor, _| {
            editor.highlighter.as_ref().map_or(0, Highlighter::dropped)
        })
    }

    #[gpui_kit::test]
    fn d14_focus_after_prepaint(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open(cx, "export", None);
        let painted = Rc::new(std::cell::Cell::new(None));
        let seen = painted.clone();
        editor.update(cx, |editor, _| {
            editor.set_view_probe(Rc::new(move |frame| seen.set(Some(frame))));
        });
        cx.update(|window, cx| {
            let target = editor.read(cx);
            let origin = point(px(0.), px(0.));
            let focused = target.focus_handle().is_focused(window);
            let frame = target.frame(origin, WindowAppearance::Light, focused, window);
            let view = frame.view.unwrap();
            assert!(view.1.caret_visible);
            finish_view(view.clone(), &editor, window, cx);
            let initial = painted.take().unwrap();
            assert!(initial.focused && initial.current);
            editor.update(cx, |editor, cx| editor.set_caret(1, cx));
            finish_view(view.clone(), &editor, window, cx);
            assert!(!painted.take().unwrap().current);
            editor.update(cx, |editor, cx| {
                editor.insert_text("x", cx);
                editor.set_caret(0, cx);
            });
            finish_view(view.clone(), &editor, window, cx);
            let stale = painted.take().unwrap();
            assert!(stale.focused && !stale.current);
            window.blur(cx);
            finish_view(view, &editor, window, cx);
            let blurred = painted.take().unwrap();
            assert!(blurred.caret_visible);
            assert!(!blurred.focused);
        });
    }

    #[gpui_kit::test]
    fn view_probe_excludes_a_caret_beyond_the_right_edge(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open(cx, &"a".repeat(4096), None);
        let painted = Rc::new(std::cell::Cell::new(PaintedView::default()));
        let seen = painted.clone();
        editor.update(cx, |editor, cx| {
            editor.set_view_probe(Rc::new(move |frame| seen.set(frame)));
            // Simulate an edit whose horizontal reveal has not happened yet.
            editor.head = 4096;
            editor.anchor = editor.head;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(painted.get().caret, 4096);
        assert!(!painted.get().caret_visible);
    }

    #[gpui_kit::test]
    fn view_probe_follows_dense_reflow_and_a_painted_scroll(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let text = "abcdefghij\tABCDEFGHIJ\n".repeat(600);
        let (editor, cx) = open(cx, &text, None);
        let painted = Rc::new(std::cell::Cell::new(PaintedView::default()));
        let seen = painted.clone();
        editor.update(cx, |editor, cx| {
            editor.set_view_probe(Rc::new(move |frame| seen.set(frame)));
            editor.wrap.test_width = Some(10);
            editor.set_soft_wrap(true, cx);
        });
        cx.run_until_parked();
        let first = painted.get();
        assert!(first.ready && first.wrap && first.has_breaks);
        assert_eq!(first.bytes, text.len());
        cx.simulate_input("x");
        cx.run_until_parked();
        let typed = painted.get();
        assert!(typed.ready && typed.caret_visible);
        assert_eq!(typed.before_caret, Some('x'));
        assert_eq!(typed.version, first.version + 1);
        assert_eq!(typed.bytes, first.bytes + 1);
        editor.update(cx, |editor, cx| {
            let height = f64::from(editor.layout().metrics.line_height);
            editor.scroll_by(8. * height, cx);
        });
        cx.run_until_parked();
        let scrolled = painted.get();
        assert!(scrolled.ready && scrolled.has_breaks);
        assert_eq!((scrolled.row, scrolled.left), (8, 0));
        assert_eq!(scrolled.version, typed.version);
    }

    #[gpui_kit::test]
    fn the_paint_probe_sees_every_frame_and_the_first_colors(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open_ts(cx, "const a = 'x';\n");
        let painted = Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = painted.clone();
        editor.update(cx, |editor, cx| {
            editor.set_paint_probe(Some(Rc::new(move |frame| seen.borrow_mut().push(frame))));
            cx.notify();
        });
        cx.run_until_parked();
        assert!(
            painted
                .borrow()
                .last()
                .is_some_and(|frame| frame.highlighted),
            "the parse that the first frame started ends with a colored frame"
        );
        let frames = painted.borrow().len();
        cx.simulate_input("x");
        cx.run_until_parked();
        assert!(
            painted.borrow().len() > frames,
            "a keystroke paints a frame"
        );

        editor.update(cx, |editor, cx| {
            editor.set_paint_probe(None);
            cx.notify();
        });
        cx.run_until_parked();
        let frames = painted.borrow().len();
        cx.simulate_input("y");
        cx.run_until_parked();
        assert_eq!(
            painted.borrow().len(),
            frames,
            "a cleared probe is not called"
        );
    }

    #[gpui_kit::test]
    fn styled_rows_keep_byte_offsets_after_unicode_and_crlf(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open_ts(cx, "// skip\r\nconst a = '🦀';\r\nlet b = 2;\n");
        run_highlights(&editor, cx);
        editor.read_with(cx, |editor, _| {
            let buffer = editor.buffer();
            let mut rows = editor.styled_rows(buffer.rope(), 1..3, 200);
            let (_, first) = rows.next().unwrap();
            assert_eq!(first.text, "const a = '🦀';");
            let (_, second) = rows.next().unwrap();
            assert_eq!(second.text, "let b = 2;");
            assert_eq!(second.kind_at(0), Some(TokenKind::Keyword));
        });
    }

    #[gpui_kit::test]
    fn scrolling_across_chunks_keeps_the_clipped_and_final_rows(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let prefix = "// comment\r\n".repeat(500);
        let text = format!("{prefix}{}\r\nend\n", "x".repeat(32 * 1024));
        let (editor, cx) = open_ts(cx, &text);
        editor.read_with(cx, |editor, _| {
            let buffer = editor.buffer();
            let rows = |range| {
                editor
                    .styled_rows(buffer.rope(), range, 5)
                    .map(|(_, styled)| styled.text)
                    .collect::<Vec<_>>()
            };
            assert_eq!(rows(400..500), vec!["// co"; 100]);
            assert_eq!(rows(499..503), ["// co", "xxxxx", "end", ""]);
            assert_eq!(rows(501..503), ["end", ""]);
        });
    }

    #[gpui_kit::test]
    fn breakpoint_clicks_stay_clear_of_full_width_numbers(cx: &mut TestAppContext) {
        use std::cell::Cell;

        let toggles = Rc::new(Cell::new(0));
        let runs = Rc::new(Cell::new(0));
        cx.update(|cx| {
            crate::init(cx);
            let count = toggles.clone();
            cx.on_action::<actions::ToggleBreakpoint>(move |_, _| count.set(count.get() + 1));
            let count = runs.clone();
            cx.on_action::<actions::RunCurrentTest>(move |_, _| count.set(count.get() + 1));
        });
        let (editor, cx) = open_ts(cx, &"// x\n".repeat(500));
        for size in [8., FONT_SIZE] {
            editor.update(cx, |editor, cx| {
                // Reproduce JetBrains Mono advances even on the headless text system.
                editor.font.size = size;
                editor.measured = true;
                editor.metrics.cell_width = size * 0.6;
                editor.metrics.line_height = size * LINE_SPACING;
                editor.scroll_top = 245. * f64::from(editor.metrics.line_height);
                let source = editor.buffer().rope().clone();
                let tests = Arc::new(BTreeMap::from([(249, "test".into())]));
                editor.set_test_lines(source, tests, cx);
                cx.notify();
            });
            cx.run_until_parked();
            let (origin, layout) = editor.read_with(cx, |e, _| (e.bounds.origin, e.layout()));
            let fold = layout.fold_marker_span();
            let cell = layout.metrics.cell_width;
            let first_digit = fold.start - 3. * cell;
            assert!(first_digit >= Layout::BREAKPOINT_LANE.end);
            assert!(fold.start + 6. <= layout.gutter_width());
            let y = layout.line_y(249) + layout.metrics.line_height / 2.;
            let mut click = |x| {
                let at = origin + point(px(x), px(y));
                cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
                cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
                cx.run_until_parked();
            };
            toggles.set(0);
            runs.set(0);
            click(first_digit + cell / 2.);
            click(fold.start + 2.);
            assert_eq!((toggles.get(), runs.get()), (0, 0));
            click(layout.gutter_width() + 1.);
            assert_eq!((toggles.get(), runs.get()), (0, 1));
            click(9.5);
            assert_eq!((toggles.get(), runs.get()), (1, 1));
            editor.read_with(cx, |e, _| {
                assert_eq!(e.buffer().offset_to_point(e.caret()).line, 249);
            });
        }
    }

    #[gpui_kit::test]
    fn only_visible_one_based_breakpoints_paint_gutter_markers(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open_ts(cx, &"// x\n".repeat(500));
        let markers = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, _| {
                let red = gpui_kit::solid_background(rgb(0xe14f55));
                // GPUI masks a round fill into a center and four strips, all
                // sharing the original bounds. Count each painted position once.
                let mut bounds = Vec::new();
                for quad in window.painted_quads() {
                    if quad.background == red && !bounds.contains(&quad.bounds) {
                        bounds.push(quad.bounds);
                    }
                }
                bounds
            })
        };
        assert!(markers(cx).is_empty());
        editor.update(cx, |editor, cx| {
            editor.set_breakpoints(Some(Arc::new(BTreeSet::from([401]))), cx);
        });
        assert!(markers(cx).is_empty());
        editor.update(cx, |editor, cx| {
            editor.set_breakpoints(Some(Arc::new(BTreeSet::from([1, 401]))), cx);
        });
        let first = markers(cx);
        assert_eq!(first.len(), 1);
        editor.update(cx, |editor, cx| {
            editor.set_breakpoints(Some(Arc::new(BTreeSet::from([1, 2, 401]))), cx);
        });
        let both = markers(cx);
        assert_eq!(both.len(), 2);
        assert!(both.contains(&first[0]));
        assert!(both.iter().any(|rect| rect.origin.y > first[0].origin.y));
        editor.update(cx, |editor, cx| editor.set_breakpoints(None, cx));
        assert!(markers(cx).is_empty());
    }

    #[gpui_kit::test]
    fn only_visible_saved_tests_paint_gutter_markers(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let text = format!("// {}\r\n{}", "a".repeat(4096), "// x\n".repeat(500));
        let (editor, cx) = open_ts(cx, &text);
        let count = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, _| {
                let green = gpui_kit::solid_background(rgb(0x5ca86b));
                window
                    .painted_quads()
                    .iter()
                    .filter(|quad| quad.background == green)
                    .count()
            })
        };
        assert_eq!(count(cx), 0);
        editor.update(cx, |editor, cx| {
            let source = editor.buffer().rope().clone();
            let lines = BTreeMap::from([(0, "first".into()), (400, "last".into())]);
            editor.set_test_lines(source, Arc::new(lines), cx);
        });
        assert_eq!(count(cx), 5);
        cx.simulate_keystrokes("alt-z");
        assert_eq!(count(cx), 5);
        editor.read_with(cx, |editor, _| {
            let layout = editor.layout();
            let x = layout.gutter_width() + 1.;
            assert!(!editor.visual_row(&editor.buffer(), 0).last);
            assert!(editor.test_gutter_hit(&layout, x, layout.line_y(0) + 1.));
            assert!(!editor.test_gutter_hit(&layout, x, layout.line_y(1) + 1.));
        });
        cx.simulate_input("x");
        assert_eq!(count(cx), 0);
    }

    #[gpui_kit::test]
    fn vitest_gutter_uses_the_source_line_after_a_wrap(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let text = format!("// {}\r\ntest('it', fn)", "a".repeat(4096));
        let (editor, cx) = open_ts(cx, &text);
        editor.update(cx, |editor, cx| {
            let source = editor.buffer().rope().clone();
            let lines = Arc::new(BTreeMap::from([(1, "it".into())]));
            editor.set_test_lines(source, lines, cx);
        });
        cx.simulate_keystrokes("alt-z");
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            let layout = editor.layout();
            let x = layout.gutter_width() + 1.;
            let buffer = editor.buffer();
            let row = editor.display_row(&buffer, Point::new(1, 0)).unwrap();
            assert!(row > 1);
            assert!(!editor.test_gutter_hit(&layout, x, layout.line_y(1) + 1.));
            assert!(editor.test_gutter_hit(&layout, x, layout.line_y(row) + 1.));
        });
    }

    struct ExpectedRun {
        text: &'static str,
        bytes: Range<usize>,
        kind: TokenKind,
        light: u32,
        dark: u32,
    }

    fn assert_syntax_run(
        editor: &Entity<Editor>,
        cx: &mut VisualTestContext,
        row: usize,
        expected: &ExpectedRun,
    ) {
        cx.update(|window, cx| {
            let editor = editor.read(cx);
            let line = editor.styled_line(row, 200);
            assert_eq!(line.text, expected.text);
            assert_eq!(line.kind_at(expected.bytes.start), Some(expected.kind));
            for (appearance, hex) in [
                (WindowAppearance::Light, expected.light),
                (WindowAppearance::Dark, expected.dark),
            ] {
                let frame = editor.frame(editor.bounds.origin, appearance, true, window);
                let (_, line, _) = frame.lines.iter().find(|(n, _, _)| *n == row).unwrap();
                let mut start = 0;
                let mut runs = line.colors.iter().map(|&(len, color)| {
                    let bytes = start..start + len;
                    start += len;
                    (bytes, color)
                });
                assert!(runs.any(|run| run == (expected.bytes.clone(), rgb(hex).into())));
            }
        });
    }

    #[gpui_kit::test]
    async fn syntax_editor_paint(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for (path, original, comment, edited) in [
            (
                "index.Htm",
                ExpectedRun {
                    text: "<br/>",
                    bytes: 1..3,
                    kind: TokenKind::Tag,
                    light: 0x116329,
                    dark: 0xe06c75,
                },
                "<!--old-->",
                ExpectedRun {
                    text: "<img/>",
                    bytes: 1..4,
                    kind: TokenKind::Tag,
                    light: 0x116329,
                    dark: 0xe06c75,
                },
            ),
            (
                "main.ScSs",
                ExpectedRun {
                    text: ".box {}",
                    bytes: 1..4,
                    kind: TokenKind::Property,
                    light: 0x0550ae,
                    dark: 0x82aaff,
                },
                "/*old*/",
                ExpectedRun {
                    text: "@include box;",
                    bytes: 0..8,
                    kind: TokenKind::Keyword,
                    light: 0x8250df,
                    dark: 0xc678dd,
                },
            ),
        ] {
            let text = format!("{}\n", original.text).repeat(600);
            let (editor, window) = open(cx, &text, Some(path.into()));
            run_highlights(&editor, window);
            assert_syntax_run(&editor, window, 0, &original);

            // Hold a successful result until the next edit, so cancellation
            // cannot mask a missing version check.
            let work = editor.update(window, |editor, cx| {
                editor.replace(0..original.text.len(), comment, cx);
                let rope = editor.buffer().rope().clone();
                let highlighter = editor.highlighter.as_mut().unwrap();
                let job = highlighter.request(&rope, 0..1).unwrap();
                cx.background_executor().spawn(async move { job.run() })
            });
            let output = work.await;
            let before = dropped_results(&editor, window);
            editor.update(window, |editor, cx| {
                editor.replace(0..comment.len(), edited.text, cx);
                let spans = editor.highlighter.as_ref().unwrap().spans().to_vec();
                editor.finish_highlight(output, cx);
                let highlighter = editor.highlighter.as_ref().unwrap();
                assert_eq!(highlighter.dropped(), before + 1);
                assert_eq!(highlighter.cancelled(), 0);
                assert_eq!(highlighter.spans(), spans);
            });
            run_highlights(&editor, window);
            assert_syntax_run(&editor, window, 0, &edited);
            window.simulate_keystrokes("cmd-z");
            run_highlights(&editor, window);
            let old = ExpectedRun {
                text: comment,
                bytes: 0..comment.len(),
                kind: TokenKind::Comment,
                light: 0x6a737d,
                dark: 0x8b93a1,
            };
            assert_syntax_run(&editor, window, 0, &old);
            window.simulate_keystrokes("shift-cmd-z");
            run_highlights(&editor, window);
            assert_syntax_run(&editor, window, 0, &edited);

            let token = &original.text[original.bytes.clone()];
            assert_eq!(kind_in(&editor, window, 400, token), None);
            editor.update(window, |editor, cx| {
                editor.scroll_by(400. * f64::from(editor.metrics.line_height), cx);
            });
            run_highlights(&editor, window);
            assert_syntax_run(&editor, window, 400, &original);
        }
    }

    #[gpui_kit::test]
    fn visible_lines_get_keyword_and_string_colors(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open_ts(cx, "const a = 'x';\nlet b = \"y\";\n");
        run_highlights(&editor, cx);
        assert_eq!(kind_in(&editor, cx, 0, "const"), Some(TokenKind::Keyword));
        assert_eq!(kind_in(&editor, cx, 0, "'x'"), Some(TokenKind::String));
        assert_eq!(kind_in(&editor, cx, 1, "let"), Some(TokenKind::Keyword));
        assert_eq!(kind_in(&editor, cx, 1, "\"y\""), Some(TokenKind::String));
    }

    #[gpui_kit::test]
    fn matching_brace_uses_the_current_syntax_and_unicode_offsets(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let text = "const café = { item: '}' };";
        let start = text.chars().position(|ch| ch == '{').unwrap();
        let end = text[..text.rfind('}').unwrap()].chars().count();
        let literal = text.chars().position(|ch| ch == '}').unwrap();
        let (editor, cx) = open_ts(cx, text);
        run_highlights(&editor, cx);
        select(&editor, start, start, cx);
        cx.simulate_keystrokes("ctrl-m");
        cx.run_until_parked();
        assert_eq!(state(&editor, cx), (text.to_owned(), end, end));
        assert_eq!(
            editor.read_with(cx, |editor, _| editor.bracket_offsets()),
            Some([end, start])
        );
        select(&editor, literal, literal, cx);
        cx.simulate_keystrokes("ctrl-m");
        cx.run_until_parked();
        assert_eq!(state(&editor, cx), (text.to_owned(), literal, literal));
        assert_eq!(
            editor.read_with(cx, |editor, _| editor.bracket_offsets()),
            None
        );
    }

    #[gpui_kit::test]
    fn folding_hides_only_scope_contents_and_keeps_source_coordinates(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let text = "const pre = 0;\nfunction café() {\n  if (pre) {\n    run();\n  }\n}\n";
        let (editor, cx) = open_ts(cx, text);
        run_highlights(&editor, cx);
        let start = text[..text.find("run").unwrap()].chars().count();
        select(&editor, start, start, cx);
        cx.simulate_keystrokes("cmd--");
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.folds.display_line(3), None);
            assert_eq!(editor.folds.source_line(3), 4);
            assert_eq!(editor.layout().line_count, 6);
            assert_eq!(editor.buffer().offset_to_point(editor.caret()).line, 2);
            assert_eq!(editor.buffer().rope().to_string(), text);
        });
        cx.simulate_keystrokes("down");
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.buffer().offset_to_point(editor.caret()).line, 4);
        });
        cx.simulate_keystrokes("cmd-+");
        assert_eq!(
            editor.read_with(cx, |editor, _| editor.folds.display_line(3)),
            Some(3)
        );
    }

    #[gpui_kit::test]
    fn folding_drops_a_hidden_secondary_before_typing(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let text = "function f() {\n  run();\n}\n";
        let (editor, cx) = open_ts(cx, text);
        run_highlights(&editor, cx);
        let body = text.find("run").unwrap();
        let header = text.find('{').unwrap() + 1;
        select(&editor, body, body, cx);
        editor.update(cx, |editor, cx| editor.toggle_caret(header, cx));
        editor.read_with(cx, |editor, _| assert_eq!(editor.secondary[0].head, body));
        cx.simulate_keystrokes("cmd--");
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.folds.display_line(1), None);
            assert_eq!(editor.caret(), header);
            assert!(editor.secondary.is_empty());
        });
        cx.simulate_keystrokes("x");
        assert_eq!(state(&editor, cx).0, "function f() {x\n  run();\n}\n");
        cx.simulate_keystrokes("cmd-z");
        assert_eq!(state(&editor, cx).0, text);
    }

    #[gpui_kit::test]
    fn folding_preserves_visible_backward_selections(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let text = "abc();\nfunction f() {\n  run();\n}\n";
        let (editor, cx) = open_ts(cx, text);
        run_highlights(&editor, cx);
        let body = text.find("run").unwrap();
        let header = text.find('{').unwrap() + 1;
        select(&editor, 3, 0, cx);
        editor.update(cx, |editor, cx| editor.toggle_caret(header, cx));
        select(&editor, header, header - 1, cx);
        editor.update(cx, |editor, cx| editor.toggle_caret(body, cx));
        cx.simulate_keystrokes("cmd--");
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.folds.display_line(2), None);
            assert_eq!((editor.anchor, editor.head), (header, header - 1));
            assert_eq!(editor.secondary.len(), 1);
            let other = editor.secondary[0];
            assert_eq!((other.anchor, other.head), (3, 0));
        });
    }

    #[gpui_kit::test]
    fn a_large_fold_keeps_visible_text_below_it_highlighted(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let body = "  // A line hidden inside a large fold.\n".repeat(10_000);
        let text = format!("function f() {{\n{body}}}\nconst after = 1;\n");
        let (editor, cx) = open_ts(cx, &text);
        run_highlights(&editor, cx);
        assert_eq!(kind_in(&editor, cx, 10_002, "const"), None);
        select(&editor, 17, 17, cx);
        cx.simulate_keystrokes("cmd--");
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.folds.source_line(2), 10_002);
        });
        editor.update(cx, |editor, cx| {
            let source = editor.buffer().rope().clone();
            let changes = BTreeMap::from([(1, LineChange::Added), (10_002, LineChange::Modified)]);
            let tests = BTreeMap::from([(1, "hidden".into()), (10_002, "visible".into())]);
            let problems = BTreeMap::from([(1, false), (10_002, false)]);
            editor.set_problem_lines(source.clone(), Arc::new(problems), cx);
            editor.set_breakpoints(Some(Arc::new(BTreeSet::from([2, 10_003]))), cx);
            editor.set_changed_lines(source.clone(), Arc::new(changes), cx);
            editor.set_test_lines(source, Arc::new(tests), cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let editor = editor.read(cx);
            let y = editor.bounds.origin.y + px(editor.layout().line_y(2));
            let y = window.pixel_snap(y).scale(window.scale_factor());
            let quads = window.painted_quads();
            let markers = |color| {
                let bg = gpui_kit::solid_background(rgb(color));
                quads.iter().filter(move |quad| quad.background == bg)
            };
            assert_eq!(markers(0x46a758).count(), 0);
            assert_eq!(markers(0x4c8ee8).count(), 1);
            assert_eq!(markers(0x4c8ee8).next().unwrap().bounds.origin.y, y);
            assert_eq!(markers(0x5ca86b).count(), 5);
            assert_eq!(markers(0xce941f).count(), 1);
            let layout = editor.layout();
            let center = px(layout.line_y(2)) + px(layout.metrics.line_height) * 0.5;
            let top = editor.bounds.origin.y + (center - px(3.5));
            let top = window.pixel_snap(top).scale(window.scale_factor());
            let mut dots = markers(0xe14f55).peekable();
            assert!(dots.peek().is_some());
            assert!(dots.all(|quad| quad.bounds.origin.y == top));
        });
        assert_eq!(
            kind_in(&editor, cx, 10_002, "const"),
            Some(TokenKind::Keyword)
        );
    }

    #[gpui_kit::test]
    fn add_carets_to_selected_lines_edits_unicode_as_one_undo_step(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let text = "alpha🙂\r\nbêta\r\nlast";
        let (editor, cx) = open(cx, text, None);
        select(&editor, 0, 14, cx);
        cx.simulate_keystrokes("alt-shift-g");
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.caret(), 12);
            assert_eq!(editor.secondary.len(), 1);
            assert_eq!(editor.secondary[0].head, 6);
        });
        cx.simulate_input("λ");
        let changed = "alpha🙂λ\r\nbêtaλ\r\nlast";
        assert_eq!(state(&editor, cx).0, changed);
        cx.simulate_keystrokes("cmd-z");
        assert_eq!(state(&editor, cx).0, text);
        cx.simulate_keystrokes("shift-cmd-z");
        assert_eq!(state(&editor, cx).0, changed);
    }

    #[gpui_kit::test]
    fn queued_split_edits_shift_carets_folds_and_cached_syntax_in_order(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let text = "a\r\nfunction f() {\r\n  run();\r\n}\r\n";
        let (owner, cx) = open_ts(cx, text);
        let view = owner.update(cx, |editor, cx| editor.split(cx));
        // Keep this split off screen so a paint cannot repair incorrect cached spans.
        view.update(cx, |editor, _| {
            editor.bounds.size.height = px(300.);
        });
        run_highlights(&view, cx);
        let body = text.find("run").unwrap();
        select(&view, body, body, cx);
        view.update(cx, |editor, cx| editor.fold_scope(cx));
        cx.run_until_parked();
        view.read_with(cx, |editor, _| assert!(editor.folds.begins_after(1)));
        select(&view, 1, 1, cx);
        owner.update(cx, |editor, cx| {
            editor.replace(0..0, "//é\r\n", cx);
            // Delete only "a", keeping the CRLF before the fold header. Applying
            // this first would destroy the fold and cut into the cached keyword.
            editor.replace(5..6, "", cx);
            editor.select_to(0, false, cx);
        });
        cx.run_until_parked();
        let changed = "//é\r\n\r\nfunction f() {\r\n  run();\r\n}\r\n";
        assert_eq!(state(&owner, cx), (changed.into(), 0, 0));
        assert_eq!(state(&view, cx), (changed.into(), 5, 5));
        view.read_with(cx, |editor, _| {
            assert!(editor.folds.begins_after(2));
            assert_eq!(editor.folds.display_line(3), None);
            assert_eq!(editor.highlighter.as_ref().unwrap().version(), 2);
            assert_eq!(editor.shared_refreshes, 1);
        });
        assert_eq!(kind_in(&view, cx, 2, "function"), Some(TokenKind::Keyword));
        run_highlights(&view, cx);
        assert_eq!(kind_in(&view, cx, 2, "function"), Some(TokenKind::Keyword));
    }

    #[gpui_kit::test]
    fn split_replacements_refresh_once_through_crlf_undo_and_redo(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let original = "x\r\nx\r\nlet n = 1;\r\n";
        let changed = "'é';\r\nx\r\n'🙂'\r\nlet n = 1;\r\n";
        let (view, cx) = open_ts(cx, original);
        let writer = view.update(cx, |editor, cx| editor.split(cx));
        run_highlights(&view, cx);
        cx.simulate_keystrokes("cmd-f x");
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |e, _| e.find_visible().count()), 2);
        select(&view, original.len(), original.len(), cx);
        writer.update(cx, |editor, cx| {
            let source = editor.buffer().rope().clone();
            let edits = vec![(0..1, "'é';\r\nx".into()), (3..4, "'🙂'".into())];
            assert!(editor.apply_replacements(&source, edits, cx));
        });
        for (group, text, line, hits) in [
            // The first replacement adds a line and removes one Find hit.
            (1, changed, 3, 1),
            (2, original, 2, 2),
            (3, changed, 3, 1),
        ] {
            if group > 1 {
                writer.update(cx, |editor, cx| editor.edit_history(group == 3, cx));
            }
            run_highlights(&view, cx);
            let end = text.chars().count();
            assert_eq!(state(&view, cx), (text.into(), end, end));
            assert_ne!(writer.read_with(cx, |editor, _| editor.caret()), end);
            view.read_with(cx, |editor, _| {
                assert_eq!(editor.shared_refreshes, group);
                let version = editor.highlighter.as_ref().unwrap().version();
                assert_eq!(version, 2 * group as u64);
                assert_eq!(editor.layout().line_count, line + 2);
                assert_eq!(editor.find_visible().count(), hits);
            });
            assert_eq!(kind_in(&view, cx, line, "let"), Some(TokenKind::Keyword));
        }
    }

    #[gpui_kit::test]
    fn split_reload_clamps_before_a_queued_insert(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (view, cx) = open_ts(cx, "function f() {\r\n  run();\r\n}\r\n");
        let writer = view.update(cx, |editor, cx| editor.split(cx));
        run_highlights(&view, cx);
        select(&view, 18, 18, cx);
        cx.simulate_keystrokes("cmd--");
        cx.run_until_parked();
        view.update(cx, |editor, cx| {
            assert!(editor.folds.has_folds());
            editor.toggle_caret(3, cx);
            assert_eq!(editor.secondary.len(), 1);
            editor.scroll_top = 1000.;
        });
        writer.update(cx, |editor, cx| {
            assert!(editor.reload_from_disk(Buffer::new("x"), cx));
            editor.replace(1..1, " = 'é';", cx);
        });
        run_highlights(&view, cx);
        assert_eq!(state(&view, cx), ("x = 'é';".into(), 1, 1));
        view.read_with(cx, |editor, _| {
            assert_eq!(editor.shared_refreshes, 1);
            assert!(editor.secondary.is_empty());
            assert!(!editor.folds.has_folds());
            assert_eq!(editor.scroll_top(), 0.);
            assert_eq!(editor.highlighter.as_ref().unwrap().version(), 2);
        });
        assert_eq!(kind_in(&view, cx, 0, "'é'"), Some(TokenKind::String));
    }

    #[gpui_kit::test]
    fn large_split_groups_queue_only_copyable_deltas(cx: &mut TestAppContext) {
        // Check the actual emitter and payload types. Neither can own a Rope,
        // snapshot, Rc or collection of intermediate versions.
        fn copy_only<T: Copy>(_: &T) {}
        let count = 4096;
        let view = cx.new(|cx| Editor::new(Buffer::new(&"a".repeat(count)), None, cx));
        let writer = view.update(cx, |editor, cx| {
            editor.select_to(count, false, cx);
            editor.split(cx)
        });
        let delivered = Rc::new(std::cell::Cell::new(0));
        let seen = delivered.clone();
        let _subscription = view.update(cx, |editor, cx| {
            let changes = editor.document_changes.as_ref().unwrap();
            copy_only(changes.read(cx));
            cx.subscribe(changes, move |_, _, event, _| {
                copy_only(event);
                let next = seen.get() + 1;
                assert_eq!(event.revision, next);
                seen.set(next);
            })
        });
        writer.update(cx, |editor, cx| {
            let source = editor.buffer().rope().clone();
            let edits = (0..count).map(|i| (i..i + 1, "bb".into())).collect();
            assert!(editor.apply_replacements(&source, edits, cx));
        });
        for group in 1..=3 {
            if group > 1 {
                writer.update(cx, |editor, cx| editor.edit_history(group == 3, cx));
            }
            cx.run_until_parked();
            assert_eq!(delivered.get(), (count * group) as u64);
            view.read_with(cx, |editor, _| {
                let end = if group == 2 { count } else { 2 * count };
                assert_eq!(editor.buffer().len_chars(), end);
                assert_eq!(editor.caret(), end);
                assert_eq!(editor.shared_refreshes, group);
            });
        }
    }

    #[gpui_kit::test]
    fn deleting_in_a_split_merges_carets_before_typing(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open(cx, "ab", None);
        let other = editor.update(cx, |editor, cx| editor.split(cx));
        editor.update(cx, |editor, cx| editor.toggle_caret(1, cx));
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.caret(), 1);
            assert_eq!(editor.secondary[0].head, 0);
        });
        other.update(cx, |other, cx| other.replace(0..1, "", cx));
        cx.run_until_parked();
        assert_eq!(state(&editor, cx), ("b".into(), 0, 0));
        editor.read_with(cx, |editor, _| assert!(editor.secondary.is_empty()));
        cx.simulate_input("x");
        assert_eq!(state(&editor, cx).0, "xb");
        cx.simulate_keystrokes("cmd-z");
        assert_eq!(state(&editor, cx).0, "b");
    }

    #[gpui_kit::test]
    fn split_edit_keeps_the_backward_primary_selection(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open(cx, "abcdef", None);
        let other = editor.update(cx, |editor, cx| editor.split(cx));
        editor.update(cx, |editor, cx| editor.toggle_caret(4, cx));
        select(&editor, 4, 2, cx);
        other.update(cx, |other, cx| other.replace(0..2, "", cx));
        cx.run_until_parked();
        assert_eq!(state(&editor, cx), ("cdef".into(), 2, 0));
        editor.read_with(cx, |editor, _| assert!(editor.secondary.is_empty()));
    }

    #[gpui_kit::test]
    fn overlapping_cursor_selections_merge_before_editing(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open(cx, "abcdef", None);
        select(&editor, 0, 2, cx);
        editor.update(cx, |editor, cx| editor.toggle_caret(3, cx));
        cx.simulate_keystrokes("right shift-cmd-right");
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.selection(), 2..6);
            assert!(editor.secondary.is_empty());
        });
        cx.simulate_keystrokes("x");
        assert_eq!(state(&editor, cx).0, "abx");
        cx.simulate_keystrokes("cmd-z");
        assert_eq!(state(&editor, cx).0, "abcdef");
    }

    #[gpui_kit::test]
    fn colors_follow_the_text_after_an_edit(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open_ts(cx, "let a = 1;\n");
        run_highlights(&editor, cx);
        assert_eq!(kind_in(&editor, cx, 0, "1"), Some(TokenKind::Number));

        editor.update(cx, |editor, cx| editor.replace(8..9, "'s'", cx));
        run_highlights(&editor, cx);
        assert_eq!(state(&editor, cx).0, "let a = 's';\n");
        assert_eq!(kind_in(&editor, cx, 0, "'s'"), Some(TokenKind::String));
        assert_eq!(kind_in(&editor, cx, 0, "let"), Some(TokenKind::Keyword));
    }

    #[gpui_kit::test]
    fn a_parse_for_an_old_version_is_dropped(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open_ts(cx, "let a = 1;\n");
        run_highlights(&editor, cx);
        let before = dropped_results(&editor, cx);

        // A reparse starts for the first edit, and a second edit comes in while it runs: nothing
        // on the executors moves until the update ends.
        editor.update(cx, |editor, cx| {
            editor.replace(8..9, "2", cx);
            editor.sync_highlights(cx);
            editor.replace(8..9, "'t'", cx);
            assert!(
                editor
                    .highlighter
                    .as_ref()
                    .is_some_and(Highlighter::is_running)
            );
        });
        cx.run_until_parked();

        assert_eq!(dropped_results(&editor, cx), before + 1);
        let running = editor.read_with(cx, |editor, _| {
            editor
                .highlighter
                .as_ref()
                .is_some_and(Highlighter::is_running)
        });
        assert!(!running, "the follow-up reparse for the latest text ended");
        assert_eq!(state(&editor, cx).0, "let a = 't';\n");
        assert_eq!(kind_in(&editor, cx, 0, "'t'"), Some(TokenKind::String));
    }

    #[gpui_kit::test]
    fn unsplit_history_emits_once_per_successful_group(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (view, cx) = open(cx, "ab", None);
        view.update(cx, |editor, cx| {
            let source = editor.buffer().rope().clone();
            let edits = vec![(0..1, "x".into()), (1..2, "y".into())];
            assert!(editor.apply_replacements(&source, edits, cx));
            editor.enable_text_changes();
        });
        let count = Rc::new(Cell::new(0));
        let seen = count.clone();
        let _subscription = cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &TextChanged, _| {
                assert!(matches!(event, TextChanged::Edit));
                seen.set(seen.get() + 1);
            })
        });
        for (key, text, expected) in [
            ("cmd-z", "ab", 1),
            ("cmd-z", "ab", 1),
            ("shift-cmd-z", "xy", 2),
            ("shift-cmd-z", "xy", 2),
        ] {
            cx.simulate_keystrokes(key);
            assert_eq!(state(&view, cx).0, text);
            assert_eq!(count.get(), expected);
        }
    }

    #[gpui_kit::test]
    fn undo_and_redo_recolor_the_text(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open_ts(cx, "let a = 1;\n");
        run_highlights(&editor, cx);
        assert_eq!(kind_in(&editor, cx, 0, "let"), Some(TokenKind::Keyword));

        // `xlet` is one identifier.
        cx.simulate_keystrokes("x");
        run_highlights(&editor, cx);
        assert_ne!(kind_in(&editor, cx, 0, "let"), Some(TokenKind::Keyword));

        cx.simulate_keystrokes("cmd-z");
        run_highlights(&editor, cx);
        assert_eq!(state(&editor, cx).0, "let a = 1;\n");
        assert_eq!(kind_in(&editor, cx, 0, "let"), Some(TokenKind::Keyword));

        cx.simulate_keystrokes("shift-cmd-z");
        run_highlights(&editor, cx);
        assert_eq!(state(&editor, cx).0, "xlet a = 1;\n");
        assert_ne!(kind_in(&editor, cx, 0, "let"), Some(TokenKind::Keyword));
    }

    #[gpui_kit::test]
    fn undo_and_redo_paint_colors_through_a_grouped_edit(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let original = "const a = 'x';\r\nconst b = 'é';\r\n";
        let (editor, cx) = open_ts(cx, original);
        run_highlights(&editor, cx);
        let spans = |editor: &Entity<Editor>, cx: &mut VisualTestContext| {
            editor.read_with(cx, |editor, _| {
                editor.highlighter.as_ref().unwrap().spans().to_vec()
            })
        };
        let original_spans = spans(&editor, cx);
        assert!(!original_spans.is_empty());

        let painted = Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = painted.clone();
        editor.update(cx, |editor, cx| {
            editor.set_paint_probe(Some(Rc::new(move |frame| seen.borrow_mut().push(frame))));
            editor.buffer.borrow_mut().start_group();
            editor.edit_buffer(0..0, "let earlier = '🙂';\r\n", cx);
            editor.edit_buffer(4..11, "renamed", cx);
            editor.buffer.borrow_mut().end_group();
            cx.notify();
        });
        run_highlights(&editor, cx);
        let changed_spans = spans(&editor, cx);
        let changed = state(&editor, cx).0;
        assert_ne!(changed_spans, original_spans);

        for (keys, text, expected) in [
            ("cmd-z", original, &original_spans),
            ("shift-cmd-z", changed.as_str(), &changed_spans),
        ] {
            painted.borrow_mut().clear();
            cx.simulate_keystrokes(keys);
            run_highlights(&editor, cx);
            assert_eq!(state(&editor, cx).0, text);
            assert_eq!(&spans(&editor, cx), expected);
            let frames = painted.borrow();
            assert!(!frames.is_empty());
            assert!(frames.iter().all(|frame| frame.highlighted));
        }
    }

    #[gpui_kit::test]
    fn ten_line_scroll_prepares_only_exposed_typescript_rows(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let text: String = (0..500).map(|n| format!("const v{n} = {n};\r\n")).collect();
        let (editor, cx) = open_ts(cx, &text);
        cx.run_until_parked();
        assert_eq!(kind_in(&editor, cx, 0, "const"), Some(TokenKind::Keyword));

        for step in [10, 10, -10] {
            let before = editor.update(cx, |editor, cx| {
                let old = editor.viewport.borrow().as_ref().unwrap().lines.clone();
                assert!(old.len() > 10);
                editor.rows_styled.set(0);
                editor.scroll_by(f64::from(step) * f64::from(editor.metrics.line_height), cx);
                old
            });
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                let viewport = editor.viewport.borrow();
                let viewport = viewport.as_ref().unwrap();
                assert_eq!(viewport.visible, editor.layout().visible_lines());
                assert_eq!(viewport.lines.len(), viewport.visible.len());
                assert_eq!(editor.rows_styled.get(), 10);
                let mut reused = 0;
                for (line, row, number) in viewport.lines.iter() {
                    assert_eq!(row.text, format!("const v{line} = {line};"));
                    let number = number.as_ref().unwrap();
                    assert_eq!(number.text.as_str(), (line + 1).to_string());
                    if let Some((_, old, Some(gutter))) = before.iter().find(|r| r.0 == *line) {
                        assert!(Rc::ptr_eq(row, old));
                        assert!(Rc::ptr_eq(number, gutter));
                        reused += 1;
                    }
                }
                assert_eq!(reused, before.len() - 10);
            });
        }
    }

    fn compare_fresh_frame(editor: &Editor, window: &mut Window, appearance: WindowAppearance) {
        let origin = editor.bounds.origin;
        let cached = editor.frame(origin, appearance, true, window);
        editor.viewport.take();
        let fresh = editor.frame(origin, appearance, true, window);
        assert_eq!(cached.lines.len(), fresh.lines.len());
        for (a, b) in cached.lines.iter().zip(fresh.lines.iter()) {
            assert_eq!(a.0, b.0);
            assert_eq!(a.1.text, b.1.text);
            assert_eq!(a.1.colors, b.1.colors);
            assert_eq!(a.1.layout.width, b.1.layout.width);
            assert_eq!(a.1.layout.font_size, b.1.layout.font_size);
            assert_eq!(a.2.as_ref().unwrap().text, b.2.as_ref().unwrap().text);
        }
    }

    #[gpui_kit::test]
    async fn oversized_typescript_viewport(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let mut text = "let x;\n".repeat(500);
        text.push_str(&" ".repeat(8 * 1024 * 1024 - 1 - text.len()));
        let (editor, cx) = open_ts(cx, &text);
        run_highlights(&editor, cx);
        assert_eq!(kind_in(&editor, cx, 0, "let"), Some(TokenKind::Keyword));

        let assert_colored = |cx: &mut VisualTestContext| {
            editor.read_with(cx, |editor, _| {
                let viewport = editor.viewport.borrow();
                let viewport = viewport.as_ref().unwrap();
                let theme = syntax_theme(viewport.style.appearance);
                let row = &viewport.lines[0].1;
                assert_eq!(row.text, "let x;");
                assert_eq!(row.colors[0], (3, token_color(&theme, TokenKind::Keyword)));
            });
        };
        assert_colored(cx);

        // Hold the successful reparse at exactly 8 MiB until the next edit paints.
        let work = editor.update(cx, |editor, cx| {
            editor.replace(13..13, " ", cx);
            let rope = editor.buffer().rope().clone();
            assert_eq!(rope.len_bytes(), 8 * 1024 * 1024);
            let highlighter = editor.highlighter.as_mut().unwrap();
            let job = highlighter.request(&rope, 0..2).unwrap();
            cx.background_executor().spawn(async move { job.run() })
        });
        let output = work.await;
        assert_colored(cx);
        editor.update(cx, |editor, cx| editor.replace(14..14, " ", cx));
        let assert_plain = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let appearance = storm_ui::Theme::effective(window.appearance(), cx).appearance();
                let editor = editor.read(cx);
                assert_eq!(editor.buffer().rope().len_bytes(), 8 * 1024 * 1024 + 1);
                let colors = EditorColors::for_appearance(appearance);
                let viewport = editor.viewport.borrow();
                let row = &viewport.as_ref().unwrap().lines[0].1;
                assert_eq!(row.text, "let x;");
                assert_eq!(row.colors, [(6, colors.text)]);
                drop(viewport);
                compare_fresh_frame(editor, window, appearance);
            });
        };
        assert_plain(cx);
        editor.update(cx, |editor, cx| {
            let highlighter = editor.highlighter.as_ref().unwrap();
            assert!(highlighter.is_running());
            let before = highlighter.dropped();
            editor.finish_highlight(output, cx);
            let highlighter = editor.highlighter.as_ref().unwrap();
            assert_eq!(highlighter.dropped(), before + 1);
            assert!(!highlighter.is_running());
            assert_eq!(highlighter.cancelled(), 0);
            assert!(highlighter.spans().is_empty());
        });
        assert_plain(cx);
        editor.update(cx, |_, cx| cx.notify());
        assert_plain(cx);

        editor.update(cx, |editor, cx| editor.replace(13..15, "", cx));
        run_highlights(&editor, cx);
        assert_colored(cx);
        assert_eq!(kind_in(&editor, cx, 0, "let"), Some(TokenKind::Keyword));
    }

    #[gpui_kit::test]
    fn prepared_rows_follow_edits_highlight_delivery_and_style(cx: &mut TestAppContext) {
        cx.update(crate::init);
        // Both plain buffers start at version zero, without a syntax revision.
        let (plain, window) = open(cx, "old text", None);
        window.update(|window, cx| {
            plain.update(cx, |editor, cx| {
                let light = WindowAppearance::Light;
                compare_fresh_frame(editor, window, light);
                assert!(editor.reload_from_disk(Buffer::new("new text"), cx));
                compare_fresh_frame(editor, window, light);
                let viewport = editor.viewport.borrow();
                assert_eq!(viewport.as_ref().unwrap().lines[0].1.text, "new text");
            });
        });

        let text = "const value = 'abcdef';\n".repeat(500);
        let (editor, cx) = open_ts(cx, &text);
        cx.run_until_parked();
        let pending = cx.update(|window, cx| {
            let appearance = storm_ui::Theme::effective(window.appearance(), cx).appearance();
            editor.update(cx, |editor, cx| {
                editor.insert_text("// ", cx);
                editor.sync_highlights(cx);
                compare_fresh_frame(editor, window, appearance);
                let viewport = editor.viewport.borrow();
                let row = &viewport.as_ref().unwrap().lines[0].1;
                assert_eq!(row.text, "// const value = 'abcdef';");
                row.colors.clone()
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let appearance = storm_ui::Theme::effective(window.appearance(), cx).appearance();
            editor.update(cx, |editor, cx| {
                compare_fresh_frame(editor, window, appearance);
                let rows = editor.viewport.borrow().as_ref().unwrap().lines.clone();
                assert_ne!(rows[0].1.colors, pending);
                compare_fresh_frame(editor, window, WindowAppearance::Dark);
                compare_fresh_frame(editor, window, WindowAppearance::Light);
                editor.font.size += 2.;
                compare_fresh_frame(editor, window, WindowAppearance::Light);
                editor.bounds.size.width = px(editor.layout().column_x(8));
                compare_fresh_frame(editor, window, WindowAppearance::Light);
                for step in [400., -400.] {
                    let before = editor.layout().visible_lines();
                    editor.scroll_by(step * f64::from(editor.metrics.line_height), cx);
                    editor.sync_highlights(cx);
                    let after = editor.layout().visible_lines();
                    assert!(before.end <= after.start || after.end <= before.start);
                    compare_fresh_frame(editor, window, WindowAppearance::Light);
                    let viewport = editor.viewport.borrow();
                    assert_eq!(viewport.as_ref().unwrap().visible, after);
                }
            });
        });
    }

    #[gpui_kit::test]
    fn viewport_reuse_boundaries(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, first) = open_ts(cx, "function f() {\n\trun();\n}\n");
        run_highlights(&editor, first);
        let light = WindowAppearance::Light;
        first.update(|window, cx| {
            editor.update(cx, |editor, cx| {
                let origin = editor.bounds.origin;
                let before = editor.frame(origin, light, true, window);
                assert!(before.gutter.is_empty());
                editor.set_breakpoints(Some(Arc::new(BTreeSet::from([2]))), cx);
                let marked = editor.frame(origin, light, true, window);
                assert!(matches!(
                    marked.gutter.as_slice(),
                    [(1, GutterMarker::Breakpoint)]
                ));
                assert!(Rc::ptr_eq(&before.lines[1].1, &marked.lines[1].1));
                editor.set_breakpoints(None, cx);
                let cleared = editor.frame(origin, light, true, window);
                assert!(cleared.gutter.is_empty());
                assert!(Rc::ptr_eq(&marked.lines[1].1, &cleared.lines[1].1));
            });
        });
        // Use the same appearance and dimensions in a different window.
        let other = cx.add_empty_window();
        other.update(|window, cx| {
            editor.update(cx, |editor, _| {
                let origin = editor.bounds.origin;
                let (original, appearance) = {
                    let viewport = editor.viewport.borrow();
                    let previous = viewport.as_ref().unwrap();
                    (previous.lines.clone(), previous.style.appearance)
                };
                let draw = |editor: &Editor, window: &mut Window| {
                    editor.frame(origin, appearance, true, window).lines
                };
                let fresh = draw(editor, window);
                assert!(!Rc::ptr_eq(&original[0].1, &fresh[0].1));
                let reject = |editor: &Editor, window: &mut Window| {
                    let old = editor.viewport.borrow().as_ref().unwrap().lines.clone();
                    let new = draw(editor, window);
                    assert!(!Rc::ptr_eq(&old[1].1, &new[1].1));
                    assert!(editor.viewport.borrow().is_none());
                };
                editor.left = 1;
                reject(editor, window);
                editor.left = 0;
                draw(editor, window);
                editor.horizontal.origins = Arc::new(BTreeMap::from([(1, 2)]));
                reject(editor, window);
                editor.horizontal.origins = Arc::default();
                draw(editor, window);
                editor.wrap.enabled = true;
                reject(editor, window);
                editor.wrap.enabled = false;
            });
        });
        // Exercise an actual folded source range in the mounted editor.
        editor.update(other, |editor, cx| {
            editor.select_to(16, false, cx);
            editor.fold_scope(cx);
        });
        other.run_until_parked();
        other.update(|window, cx| {
            let editor = editor.read(cx);
            assert_eq!(editor.folds.display_line(1), None);
            let folded = editor.frame(editor.bounds.origin, light, true, window);
            assert_eq!(folded.lines[1].1.text, "}");
            assert!(editor.viewport.borrow().is_none());
        });
    }

    #[gpui_kit::test]
    fn scrolling_to_new_lines_colors_them(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let text: String = (0..500).map(|n| format!("const v{n} = {n};\n")).collect();
        let (editor, cx) = open_ts(cx, &text);
        run_highlights(&editor, cx);
        assert_eq!(kind_in(&editor, cx, 0, "const"), Some(TokenKind::Keyword));
        assert_eq!(kind_in(&editor, cx, 400, "const"), None);

        editor.update(cx, |editor, cx| editor.scroll_by(400. * 15.6, cx));
        run_highlights(&editor, cx);
        assert_eq!(kind_in(&editor, cx, 400, "const"), Some(TokenKind::Keyword));
    }

    #[gpui_kit::test]
    fn buffers_without_a_known_language_stay_plain(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (text, window) = open(cx, "const a = 1;", Some(PathBuf::from("notes.txt")));
        run_highlights(&text, window);
        text.read_with(window, |editor, _| {
            assert!(editor.highlighter.is_none());
            assert_eq!(editor.styled_line(0, 200).runs, vec![(12, None)]);
        });
        let (unsaved, window) = open(cx, "const a = 1;", None);
        run_highlights(&unsaved, window);
        unsaved.read_with(window, |editor, _| {
            assert!(editor.highlighter.is_none());
        });
    }

    #[test]
    fn token_colors_come_from_the_syntax_theme() {
        let light: Hsla = rgb(0x8250df).into();
        let dark: Hsla = rgb(0xc678dd).into();
        let keyword = |appearance| token_color(&syntax_theme(appearance), TokenKind::Keyword);
        assert_eq!(keyword(WindowAppearance::Light), light);
        assert_eq!(keyword(WindowAppearance::VibrantLight), light);
        assert_eq!(keyword(WindowAppearance::Dark), dark);
        assert_eq!(keyword(WindowAppearance::VibrantDark), dark);
    }

    #[test]
    fn autoscroll_speeds_up_with_the_distance() {
        assert_eq!(autoscroll_delta(0., 100., 20.), 0.);
        assert_eq!(autoscroll_delta(100., 100., 20.), 0.);
        assert_eq!(autoscroll_delta(-4., 100., 20.), -5.);
        assert_eq!(autoscroll_delta(-100., 100., 20.), -25.);
        assert_eq!(autoscroll_delta(104., 100., 20.), 5.);
        assert_eq!(autoscroll_delta(1000., 100., 20.), 80.);
    }

    fn drag_event(position: gpui_kit::Point<Pixels>) -> MouseMoveEvent {
        MouseMoveEvent {
            pressed_button: Some(MouseButton::Left),
            position,
            ..Default::default()
        }
    }

    fn release_event(position: gpui_kit::Point<Pixels>) -> MouseUpEvent {
        MouseUpEvent {
            button: MouseButton::Left,
            position,
            ..Default::default()
        }
    }

    fn wrap_twenty(editor: &mut Editor, cx: &mut Context<Editor>) {
        narrow_view(editor);
        editor.bounds.size.width = px(editor.layout().column_x(20));
        editor.set_soft_wrap(true, cx);
    }

    fn resize_to_ten(editor: &mut Editor, cx: &mut Context<Editor>) {
        assert!(editor.layout_ready());
        let mut bounds = editor.bounds;
        bounds.size.width = px(editor.layout().column_x(10));
        editor.update_bounds(bounds, cx);
        assert!(!editor.layout_ready());
    }

    #[gpui_kit::test]
    fn delayed_drag_and_typing_match_immediate_input(cx: &mut TestAppContext) {
        let text = "x".repeat(4096);
        let cx = cx.add_empty_window();
        let path = temp_path("drag-ordered.txt");
        for (delayed, wrap) in [(false, false), (true, false), (false, true), (true, true)] {
            for type_first in [false, true] {
                std::fs::write(&path, &text).unwrap();
                let buffer = Buffer::new(&text);
                let file = Some(path.clone());
                let view = cx.update(|_, cx| cx.new(|cx| Editor::new(buffer, file, cx)));
                if wrap {
                    view.update(cx, wrap_twenty);
                    cx.run_until_parked();
                    view.update(cx, resize_to_ten);
                    if !delayed {
                        cx.run_until_parked();
                    }
                }
                cx.update(|window, cx| {
                    view.update(cx, |editor, cx| {
                        if !wrap {
                            narrow_view(editor);
                        }
                        if wrap {
                            assert_eq!(editor.layout_ready(), !delayed);
                        } else if delayed {
                            editor.delay_next_row(10);
                        } else {
                            editor.test_row_step = Some(10);
                        }
                        let layout = editor.layout();
                        let at = |col| point(px(layout.column_x(col)), px(5.));
                        editor.move_caret(Motion::Down, type_first, cx);
                        if type_first {
                            editor.type_text("b", cx);
                        }
                        let press = MouseDownEvent {
                            button: MouseButton::Left,
                            position: at(2),
                            ..Default::default()
                        };
                        editor.mouse_down(&press, window, cx);
                        for n in 0..4096 {
                            editor.pointer_moved(&drag_event(at(3 + n % 4)), cx);
                        }
                        // The release is the only event at cell seven.
                        editor.pointer_released(&release_event(at(7)), cx);
                        if !type_first {
                            editor.type_text("b", cx);
                        }
                        if delayed {
                            assert_eq!(editor.caret(), 0);
                            assert_eq!(editor.input.len(), 4);
                            assert!(!editor.buffer().is_modified());
                        } else {
                            assert!(editor.input.is_empty());
                            assert!(editor.buffer().is_modified());
                        }
                        editor.save(cx);
                    });
                });
                cx.run_until_parked();
                view.update(cx, |editor, cx| {
                    let expected = if type_first {
                        assert_eq!(editor.selection(), 2..7);
                        assert_eq!(editor.caret(), 7);
                        format!("b{}", &text[10..])
                    } else {
                        assert_eq!(editor.selection(), 3..3);
                        format!("xxb{}", &text[7..])
                    };
                    assert_eq!(editor.buffer().rope().to_string(), expected);
                    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
                    editor.editor_command(Command::Undo, cx);
                    assert_eq!(editor.buffer().rope().to_string(), text);
                    assert_eq!(editor.caret(), if type_first { 10 } else { 7 });
                    editor.editor_command(Command::Redo, cx);
                    assert_eq!(editor.buffer().rope().to_string(), expected);
                });
            }
        }
        std::fs::remove_file(path).unwrap();
    }

    #[gpui_kit::test]
    fn gutter_actions_keep_the_painted_source_through_resize(cx: &mut TestAppContext) {
        use gpui_kit::PlatformInput;

        cx.update(|cx| {
            crate::init(cx);
            cx.on_action::<actions::RunCurrentTest>(|_, _| panic!("unexpected test action"));
            cx.on_action::<actions::ToggleBreakpoint>(|_, _| panic!("unexpected breakpoint"));
        });
        let text = "test('first', () => {});\ntest('second', () => {\n  run();\n});\n";
        let second = text.find("test('second'").unwrap();
        let body = text.find("run").unwrap();
        let (view, cx) = open_ts(cx, text);
        run_highlights(&view, cx);
        select(&view, body, body, cx);
        cx.simulate_keystrokes("cmd--");
        cx.run_until_parked();
        let events = Rc::new(RefCell::new(Vec::new()));
        cx.update(|_, cx| {
            let runs = events.clone();
            cx.subscribe(&view, move |_, event: &TestRunRequested, _| {
                let label = format!("test {} {}", event.line, event.name);
                runs.borrow_mut().push(label);
            })
            .detach();
            let toggles = events.clone();
            cx.subscribe(&view, move |_, event: &BreakpointRequested, _| {
                toggles.borrow_mut().push(format!("breakpoint {}", event.0));
            })
            .detach();
            view.update(cx, |editor, cx| {
                assert!(editor.folds.begins_after(1));
                let source = editor.buffer().rope().clone();
                let names = BTreeMap::from([(0, "first".into()), (1, "second".into())]);
                editor.set_test_lines(source, Arc::new(names), cx);
                editor.wrap.test_width = Some(40);
                editor.set_soft_wrap(true, cx);
            });
        });
        cx.run_until_parked();
        let (origin, layout) = view.read_with(cx, |editor, _| {
            assert!(editor.layout_ready());
            assert_eq!(editor.visual_row(&editor.buffer(), 1).line, 1);
            (editor.bounds.origin, editor.layout())
        });
        let at = |x, row| origin + point(px(x), px(layout.line_y(row) + 2.));
        let run = layout.gutter_width() + 1.;
        let fold = layout.fold_marker_span().start + 1.;
        cx.simulate_mouse_move(at(run, 1), None, Modifiers::none());
        cx.update(|window, cx| {
            view.update(cx, |editor, cx| {
                editor.wrap.test_width = Some(20);
                editor.sync_wrap(cx);
                assert!(!editor.layout_ready());
            });
            for position in [at(run, 0), at(run, 1), at(8., 1), at(fold, 1)] {
                let click = MouseDownEvent {
                    button: MouseButton::Left,
                    position,
                    click_count: 1,
                    ..Default::default()
                };
                window.dispatch_event(PlatformInput::MouseDown(click), cx);
                window.dispatch_event(PlatformInput::MouseUp(release_event(position)), cx);
            }
            assert!(events.borrow().is_empty());
            assert!(!view.read(cx).input.is_empty());
        });
        cx.run_until_parked();
        let expected = ["test 0 first", "test 1 second", "breakpoint 2"];
        assert_eq!(*events.borrow(), expected);
        view.read_with(cx, |editor, _| {
            assert!(editor.input.is_empty());
            assert!(editor.layout_ready());
            assert_eq!(editor.selection(), second..second);
            assert_eq!(editor.folds.display_line(2), Some(2));
            let continuation = editor.visual_row(&editor.buffer(), 1);
            assert_eq!(continuation.line, 0);
            assert_eq!(continuation.columns.start, 20);
        });
        for x in [run, 8., fold] {
            let position = at(x, 1);
            cx.simulate_mouse_move(position, None, Modifiers::none());
            cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::none());
            assert_eq!(state(&view, cx), (text.to_owned(), 20, 20));
        }
        assert_eq!(*events.borrow(), expected);
    }

    #[gpui_kit::test]
    fn queued_test_click_rejects_an_earlier_edit(cx: &mut TestAppContext) {
        stale_gutter_click(cx, false);
        stale_gutter_click(cx, true);
    }

    fn stale_gutter_click(cx: &mut TestAppContext, wrap: bool) {
        let cx = cx.add_empty_window();
        let view = cx.update(|window, cx| {
            let text = "0123456789\ntest('it', fn)";
            let view = cx.new(|cx| Editor::new(Buffer::new(text), None, cx));
            cx.subscribe(&view, |_, _: &TestRunRequested, _| {
                panic!("a stale test marker was launched");
            })
            .detach();
            view.update(cx, |editor, cx| {
                narrow_view(editor);
                let source = editor.buffer().rope().clone();
                let lines = Arc::new(BTreeMap::from([(1, "it".into())]));
                editor.set_test_lines(source, lines, cx);
                if wrap {
                    editor.set_soft_wrap(true, cx);
                } else {
                    editor.delay_next_row(10);
                }
                editor.move_caret(Motion::Down, true, cx);
                editor.type_text("b", cx);
                let click = MouseDownEvent {
                    button: MouseButton::Left,
                    position: point(px(editor.layout().gutter_width() + 1.), px(25.)),
                    ..Default::default()
                };
                editor.mouse_down(&click, window, cx);
                assert!(matches!(
                    editor.input.back(),
                    Some(Input::Gutter(GutterAction::RunTest, ..))
                ));
            });
            view
        });
        cx.run_until_parked();
        view.read_with(cx, |editor, _| {
            assert!(editor.input.is_empty());
            assert!(editor.buffer().is_modified());
            assert!(editor.test_at_caret().is_none());
        });
    }

    #[gpui_kit::test]
    fn queued_gutter_click_uses_the_edited_line_before_later_text(cx: &mut TestAppContext) {
        let cx = cx.add_empty_window();
        let view = cx.update(|window, cx| {
            let path = Some(PathBuf::from("a.ts"));
            let view = cx.new(|cx| Editor::new(Buffer::new("0123456789\nsecond"), path, cx));
            view.update(cx, |editor, cx| {
                narrow_view(editor);
                editor.delay_next_row(10);
                editor.move_caret(Motion::Down, true, cx);
                editor.type_text("b", cx);
                let click = MouseDownEvent {
                    button: MouseButton::Left,
                    position: point(px(8.), px(25.)),
                    ..Default::default()
                };
                editor.mouse_down(&click, window, cx);
                assert!(matches!(
                    editor.input.back(),
                    Some(Input::Gutter(GutterAction::Breakpoint, ..))
                ));
                editor.type_text("c", cx);
            });
            view
        });
        cx.run_until_parked();
        view.read_with(cx, |editor, _| {
            assert_eq!(editor.buffer().rope().to_string(), "b\ncsecond");
            assert!(editor.input.is_empty());
        });
    }

    #[gpui_kit::test]
    fn queued_autoscroll_stops_on_release_or_lost_button(cx: &mut TestAppContext) {
        let executor = cx.executor();
        let text = "0123456789\n".repeat(100);
        let long = "x".repeat(4096);
        for (release, wrap) in [(false, false), (true, false), (false, true), (true, true)] {
            let source = if wrap { &long } else { &text };
            let view = cx.new(|cx| Editor::new(Buffer::new(source), None, cx));
            if wrap {
                view.update(cx, wrap_twenty);
                cx.run_until_parked();
                view.update(cx, resize_to_ten);
            }
            view.update(cx, |editor, cx| {
                if !wrap {
                    narrow_view(editor);
                    editor.delay_next_row(10);
                }
                editor.move_caret(Motion::Down, false, cx);
                let x = px(editor.layout().column_x(2));
                editor.selecting = true;
                editor.pointer_click(point(x, px(5.)), false, false, cx);
                let below = point(x, px(180.));
                editor.pointer_moved(&drag_event(below), cx);
                assert!(editor.autoscroll.is_some());
                assert!(editor.autoscroll_tick(cx));
                assert_eq!(editor.scroll_top(), 0.);
                if release {
                    editor.pointer_released(&release_event(below), cx);
                } else {
                    editor.pointer_moved(&MouseMoveEvent::default(), cx);
                }
                assert!(editor.autoscroll.is_none());
                assert!(!editor.autoscroll_tick(cx));
            });
            cx.run_until_parked();
            executor.advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
            view.read_with(cx, |editor, _| {
                assert_eq!(editor.scroll_top(), 20.);
                let end = if wrap { 102 } else { 112 };
                assert_eq!(editor.selection(), 2..end);
                assert!(!editor.selecting);
                assert!(editor.input.is_empty());
            });
        }
    }

    #[gpui_kit::test]
    fn queued_drag_cannot_cross_an_edit_or_another_press(cx: &mut TestAppContext) {
        let view = cx.new(|cx| Editor::new(Buffer::new("0123456789abcdefghij"), None, cx));
        view.update(cx, |editor, cx| {
            narrow_view(editor);
            let layout = editor.layout();
            let at = |col| point(px(layout.column_x(col)), px(5.));
            editor.delay_next_row(10);
            editor.move_caret(Motion::Down, false, cx);
            editor.pointer_click(at(2), false, false, cx);
            editor.extend_to_pointer(at(5), cx);
            editor.type_text("a", cx);
            editor.extend_to_pointer(at(7), cx);
            editor.pointer_click(at(4), false, false, cx);
            editor.extend_to_pointer(at(6), cx);
            editor.type_text("b", cx);
            editor.pointer_click(at(1), true, true, cx);
            assert!(editor.secondary.is_empty());
        });
        cx.run_until_parked();
        view.read_with(cx, |editor, _| {
            assert_eq!(editor.buffer().rope().to_string(), "01a5b89abcdefghij");
            assert_eq!(editor.caret(), 1);
            assert_eq!(editor.secondary.len(), 1);
            assert_eq!(editor.secondary[0].head, 5);
        });
    }

    #[gpui_kit::test]
    fn go_to_line_keeps_prompt_keys_local_during_split_input(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let source = "abc\ndefghijklmnop";
        let path = temp_path("prompt-split.txt");
        for delayed in [false, true] {
            for (keys, selection, wanted) in [
                ("2 escape", 0..3, "z\ndefghijklmnop"),
                ("2 backspace 1 enter", 0..0, "zabc\ndefghijklmnop"),
                ("2 enter", 4..4, "abc\nzdefghijklmnop"),
            ] {
                std::fs::write(&path, source).unwrap();
                let (view, cx) = open(cx, source, Some(path.clone()));
                let other = view.update(cx, Editor::split);
                select(&view, 0, 3, cx);
                cx.simulate_keystrokes("cmd-l");
                other.update(cx, |editor, cx| {
                    if delayed {
                        editor.delay_next_row(4);
                    } else {
                        editor.test_row_step = Some(4);
                    }
                    editor.move_caret(Motion::Down, false, cx);
                });
                cx.simulate_keystrokes(keys);
                view.read_with(cx, |editor, _| {
                    assert!(editor.go_to_input.is_none());
                    assert_eq!(editor.selection(), selection);
                    assert_eq!(editor.buffer().rope().to_string(), source);
                    assert!(!editor.buffer().is_modified());
                    assert!(!editor.buffer().can_undo());
                });
                cx.simulate_keystrokes("z cmd-s");
                assert_eq!(std::fs::read_to_string(&path).unwrap(), wanted);
                cx.simulate_keystrokes("cmd-z");
                assert_eq!(state(&view, cx).0, source);
            }
        }
        std::fs::remove_file(path).unwrap();
    }

    #[gpui_kit::test]
    fn pending_replacement_precedes_typing_in_another_view(cx: &mut TestAppContext) {
        let original = "0123456789abcdefghij";
        let path = temp_path("ordered-split.txt");
        for split_first in [false, true] {
            for (delayed, wrap) in [(false, false), (true, false), (false, true), (true, true)] {
                for switch_back in [false, true] {
                    std::fs::write(&path, original).unwrap();
                    let buffer = Buffer::new(original);
                    let owner = cx.new(|cx| Editor::new(buffer, Some(path.clone()), cx));
                    let split = owner.update(cx, Editor::split);
                    let (a, b) = if split_first {
                        (&split, &owner)
                    } else {
                        (&owner, &split)
                    };
                    b.update(cx, |editor, cx| editor.select_to(5, false, cx));
                    if wrap {
                        a.update(cx, wrap_twenty);
                        cx.run_until_parked();
                        a.update(cx, resize_to_ten);
                        if !delayed {
                            cx.run_until_parked();
                        }
                    }
                    a.update(cx, |editor, cx| {
                        if !wrap {
                            narrow_view(editor);
                        }
                        if wrap {
                            assert_eq!(editor.layout_ready(), !delayed);
                        } else if delayed {
                            editor.delay_next_row(10);
                        } else {
                            editor.test_row_step = Some(10);
                        }
                        editor.move_caret(Motion::Down, true, cx);
                        editor.type_text("b", cx);
                    });
                    b.update(cx, |editor, cx| editor.type_text("c", cx));
                    if switch_back {
                        a.update(cx, |editor, cx| editor.type_text("d", cx));
                    }
                    owner.update(cx, |editor, cx| {
                        assert_eq!(editor.buffer().is_modified(), !delayed);
                        assert!(editor.has_unsaved_changes(cx));
                        editor.save(cx);
                    });
                    cx.run_until_parked();
                    let check = |cx: &TestAppContext, text: &str, first, second| {
                        for (view, offset) in [(a, first), (b, second)] {
                            view.read_with(cx, |editor, _| {
                                assert_eq!(editor.buffer().rope().to_string(), text);
                                assert_eq!(editor.selection(), offset..offset);
                                assert!(editor.input.is_empty());
                            });
                        }
                    };
                    let saved = std::fs::read_to_string(&path).unwrap();
                    if switch_back {
                        assert_eq!(saved, "bdcabcdefghij");
                        check(cx, &saved, 2, 3);
                        a.update(cx, |editor, cx| editor.editor_command(Command::Undo, cx));
                    } else {
                        assert_eq!(saved, "bcabcdefghij");
                    }
                    check(cx, "bcabcdefghij", 1, 2);
                    b.update(cx, |editor, cx| editor.editor_command(Command::Undo, cx));
                    check(cx, "babcdefghij", 1, 1);
                    a.update(cx, |editor, cx| editor.editor_command(Command::Undo, cx));
                    check(cx, original, 10, 10);
                }
            }
        }
        std::fs::remove_file(path).unwrap();
    }

    #[gpui_kit::test]
    fn prepared_edits_and_undo_cannot_overtake_split_input(cx: &mut TestAppContext) {
        let owner = cx.new(|cx| Editor::new(Buffer::new("0123456789"), None, cx));
        let (source, version) = owner.update(cx, |editor, cx| {
            editor.replace(10..10, "end", cx);
            editor.select_to(0, false, cx);
            let buffer = editor.buffer();
            assert!(buffer.can_undo_version(buffer.version()));
            (buffer.rope().clone(), buffer.version())
        });
        let split = owner.update(cx, Editor::split);
        split.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.delay_next_row(10);
            editor.move_caret(Motion::Down, true, cx);
            editor.type_text("b", cx);
        });
        owner.update(cx, |editor, cx| {
            assert!(!editor.can_apply_edits());
            assert!(!editor.apply_replacements(&source, vec![(0..1, "z".into())], cx));
            assert!(!editor.undo_replacements(version, cx));
            assert_eq!(editor.buffer().version(), version);
        });
        cx.run_until_parked();
        owner.update(cx, |editor, cx| {
            assert!(editor.can_apply_edits());
            assert_eq!(editor.buffer().rope().to_string(), "bend");
            let current = editor.buffer().rope().clone();
            assert!(editor.apply_replacements(&current, vec![(0..1, "s".into())], cx));
            assert_eq!(editor.buffer().rope().to_string(), "send");
        });
    }

    #[gpui_kit::test]
    fn closing_a_split_keeps_queued_edits_through_reflow_and_save(cx: &mut TestAppContext) {
        let text = "x".repeat(4096);
        let path = temp_path("pending-split.txt");
        std::fs::write(&path, &text).unwrap();
        let owner = cx.new(|cx| Editor::new(Buffer::new(&text), Some(path.clone()), cx));
        let child = owner.update(cx, Editor::split);
        let sibling = owner.update(cx, Editor::split);
        child.update(cx, |editor, cx| {
            narrow_view(editor);
            editor.delay_next_row(10);
            editor.move_caret(Motion::Down, true, cx);
            editor.type_text("b", cx);
            // Request a second layout without ever painting this view again.
            editor.delay_next_row(10);
            editor.move_caret(Motion::Down, true, cx);
            editor.type_text("c", cx);
            assert!(!editor.buffer().is_modified());
        });
        for view in [&owner, &sibling] {
            view.update(cx, |editor, cx| {
                assert!(!editor.reload_from_disk(Buffer::new("important"), cx));
            });
        }
        owner.update(cx, |editor, cx| {
            assert!(editor.has_unsaved_changes(cx));
            editor.save(cx);
            assert!(editor.is_saving());
        });
        drop(child);
        cx.run_until_parked();
        let expected = format!("bc{}", &text[20..]);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        owner.update(cx, |editor, cx| {
            assert_eq!(editor.buffer().rope().to_string(), expected);
            assert!(editor.pending_splits.is_empty());
            assert!(!editor.has_unsaved_changes(cx));
            assert!(editor.reload_from_disk(Buffer::new("important"), cx));
        });
        cx.run_until_parked();
        sibling.read_with(cx, |editor, _| {
            assert_eq!(editor.buffer().rope().to_string(), "important");
        });
        std::fs::remove_file(path).unwrap();
    }

    #[gpui_kit::test]
    fn a_drag_goes_on_after_the_pointer_leaves_the_editor(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let executor = cx.executor();
        let text: String = (0..100).map(|n| format!("line {n}\n")).collect();
        let (editor, cx) = open(cx, &text, None);
        editor.update(cx, |editor, cx| editor.scroll_by(500., cx));
        cx.run_until_parked();
        let (origin, height, layout) = editor.read_with(cx, |editor, _| {
            (
                editor.bounds.origin,
                editor.bounds.size.height,
                editor.layout(),
            )
        });
        assert!(height > px(0.), "the editor was not laid out");
        let line_height = layout.metrics.line_height;
        let at = |line: usize, column: usize| {
            point(
                origin.x + px(layout.column_x(column) + 1.),
                origin.y + px(layout.line_y(line) + line_height / 2.),
            )
        };
        let offset = |editor: &Entity<Editor>, cx: &mut VisualTestContext, line, column| {
            editor.read_with(cx, |editor, _| {
                editor.buffer().point_to_offset(Point::new(line, column))
            })
        };
        let first = layout.visible_lines().start + 3;
        let left = Modifiers::none();

        cx.simulate_mouse_down(at(first, 2), MouseButton::Left, left);
        let anchor = offset(&editor, cx, first, 2);
        assert_eq!(state(&editor, cx).1, anchor);

        cx.simulate_mouse_move(at(first + 2, 3), MouseButton::Left, left);
        assert_eq!(state(&editor, cx).2, offset(&editor, cx, first + 2, 3));

        // 150 px above the editor, left of its text.
        let above = point(origin.x + px(5.), origin.y - px(150.));
        cx.simulate_mouse_move(above, MouseButton::Left, left);
        let line = layout.line_at_y(-150.);
        assert!(line < first);
        assert_eq!(state(&editor, cx).1, anchor);
        assert_eq!(state(&editor, cx).2, offset(&editor, cx, line, 0));
        assert!(editor.read_with(cx, |editor, _| editor.autoscroll.is_some()));

        // The timer scrolls up and the selection follows.
        let top = editor.read_with(cx, |editor, _| editor.scroll_top());
        assert!(editor.update(cx, |editor, cx| editor.autoscroll_tick(cx)));
        let (scrolled, head) =
            editor.read_with(cx, |editor, _| (editor.scroll_top(), editor.caret()));
        assert!(scrolled < top);
        assert!(head < offset(&editor, cx, line, 0));

        // Below the editor, the selection runs to the pointer's line.
        let below = point(origin.x + px(5.), origin.y + height + px(50.));
        cx.simulate_mouse_move(below, MouseButton::Left, left);
        let layout = editor.read_with(cx, |editor, _| editor.layout());
        let line = layout.line_at_y(height.as_f32() + 50.);
        assert!(line > first);
        assert_eq!(state(&editor, cx).2, offset(&editor, cx, line, 0));

        // Re-entering stops and dropping back outside restarts the timer.
        cx.simulate_mouse_move(
            point(origin.x + px(5.), origin.y + px(50.)),
            MouseButton::Left,
            left,
        );
        assert!(editor.read_with(cx, |editor, _| editor.autoscroll.is_none()));
        cx.simulate_mouse_move(below, MouseButton::Left, left);
        assert!(editor.read_with(cx, |editor, _| editor.autoscroll.is_some()));

        // Letting go outside the editor cancels the timer immediately.
        let paints = Rc::new(std::cell::Cell::new(0));
        let seen = paints.clone();
        editor.update(cx, |editor, _| {
            editor.set_paint_probe(Some(Rc::new(move |_| seen.set(seen.get() + 1))));
        });
        cx.simulate_mouse_up(below, MouseButton::Left, left);
        assert!(editor.read_with(cx, |editor, _| editor.autoscroll.is_none()));
        cx.run_until_parked();
        let painted_before = paints.get();
        executor.advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(paints.get(), painted_before);
        let head = state(&editor, cx).2;
        cx.simulate_mouse_move(above, MouseButton::Left, left);
        assert_eq!(state(&editor, cx).2, head);
        assert!(!editor.update(cx, |editor, cx| editor.autoscroll_tick(cx)));
    }
}
