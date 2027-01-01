//! Syntax highlighting for the editor, without any GPUI types.
//!
//! The state machine here keeps one `storm-syntax` tree per buffer. The editor reports every
//! edit with [`Highlighter::record_edit`] and asks [`Highlighter::request`] for a [`Job`]. A job
//! owns the tree, the pending edits and a cheap clone of the rope, so it can run on a background
//! executor ([`Job::run`]). Its [`JobOutput`] goes back through [`Highlighter::finish`], which
//! keeps the spans only if no edit came in since the job started. Only one job runs at a time:
//! edits that arrive meanwhile queue up and the next job applies them all in one reparse.
//!
//! Columns in the editor are chars and cells, while `storm-syntax` spans are bytes. The paint
//! path converts with [`style_line`], which walks the same chars as `layout::clip_line`.

use std::mem;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use storm_buffer::{Rope, RopeSlice};
use storm_syntax::{
    HighlightSpan, Language, Point, SyntaxError, SyntaxStructure, SyntaxTree, TextEdit, TextSource,
    TokenKind,
};

use crate::layout::{MAX_ZERO_WIDTH_RUN, advance};

/// Buffers over this size are not highlighted: a parse of them would hold a core for seconds
/// and the tree takes several times the text in memory.
pub const MAX_HIGHLIGHT_BYTES: usize = 8 * 1024 * 1024;
/// Edits kept while a parse runs. Past this the tree is parsed again from scratch.
const MAX_PENDING_EDITS: usize = 1024;
/// Lines asked for above and below the visible ones, so a short scroll needs no new job.
const MIN_MARGIN_LINES: usize = 20;
/// Most bytes of text one job highlights, so a minified single-line file costs no more than
/// any other.
const MAX_WINDOW_BYTES: usize = 256 * 1024;

/// The rope as parser input, read chunk by chunk without copying.
pub struct RopeText(pub Rope);

impl TextSource for RopeText {
    fn chunk(&self, byte: usize) -> &[u8] {
        if byte >= self.0.len_bytes() {
            return &[];
        }
        // `chunk_at_byte` is the chunk that contains `byte` (ropey 1.6.1 rope.rs 850).
        let (chunk, chunk_start, _, _) = self.0.chunk_at_byte(byte);
        &chunk.as_bytes()[byte - chunk_start..]
    }
}

/// The tree edit for replacing the chars `range` of `rope` with `text`. Call it before the
/// rope changes. It costs a few lookups in the rope, not a scan.
///
/// Rows count the line breaks of the rope. A file with lone CR line breaks (old Mac files) has
/// rows that differ from the parser's, which only counts `\n`.
pub fn text_edit(rope: &Rope, range: Range<usize>, text: &str) -> TextEdit {
    let start_byte = rope.char_to_byte(range.start);
    let old_end_byte = rope.char_to_byte(range.end);
    TextEdit::new(
        start_byte,
        old_end_byte,
        point_at(rope, range.start, start_byte),
        point_at(rope, range.end, old_end_byte),
        text,
    )
}

/// Reads the same edit positions from a history slice, without walking or copying
/// the restored text. As for `text_edit`, lone CR lines use rope row coordinates.
pub fn history_text_edit(rope: &Rope, range: Range<usize>, inserted: RopeSlice<'_>) -> TextEdit {
    let start_byte = rope.char_to_byte(range.start);
    let old_end_byte = rope.char_to_byte(range.end);
    let start = point_at(rope, range.start, start_byte);
    let old_end = point_at(rope, range.end, old_end_byte);
    let new_lines = inserted.len_lines() - 1;
    let new_end = if new_lines == 0 {
        Point::new(start.row, start.column + inserted.len_bytes())
    } else {
        Point::new(
            start.row + new_lines,
            inserted.len_bytes() - inserted.line_to_byte(new_lines),
        )
    };
    TextEdit {
        start_byte,
        old_end_byte,
        new_end_byte: start_byte + inserted.len_bytes(),
        start,
        old_end,
        new_end,
    }
}

fn point_at(rope: &Rope, char_index: usize, byte: usize) -> Point {
    let row = rope.char_to_line(char_index);
    Point::new(row, byte - rope.line_to_byte(row))
}

/// Where `byte` goes when `edit` is applied. A byte inside the replaced text goes to `inside`.
fn shift(byte: usize, edit: &TextEdit, inside: usize) -> usize {
    if byte <= edit.start_byte {
        byte
    } else if byte >= edit.old_end_byte {
        byte - edit.old_end_byte + edit.new_end_byte
    } else {
        inside
    }
}

/// Moves spans to where `edit` leaves their text, so the colors stay on the right words while
/// the reparse runs. A span that covers the edit grows or shrinks with it; spans inside the
/// replaced text are dropped.
fn shift_spans(spans: &mut Vec<HighlightSpan>, edit: &TextEdit) {
    spans.retain_mut(|span| {
        let start = shift(span.range.start, edit, edit.new_end_byte);
        let end = shift(span.range.end, edit, edit.start_byte);
        span.range = start..end;
        start < end
    });
}

fn shift_window(window: Range<usize>, edit: &TextEdit) -> Range<usize> {
    let start = shift(window.start, edit, edit.new_end_byte);
    let end = shift(window.end, edit, edit.start_byte);
    if start < end { start..end } else { 0..0 }
}

/// Measure complete rows by index, without visiting their text.
fn visible_bytes(rope: &Rope, visible: &Range<usize>) -> Range<usize> {
    let first = visible.start.min(rope.len_lines());
    let last = visible.end.clamp(first, rope.len_lines());
    rope.line_to_byte(first)..rope.line_to_byte(last)
}

/// Spend only the spare bytes on margins. Round inward to whole lines so a
/// query never starts or ends inside a giant row, UTF-8 scalar or CRLF.
fn with_margin(
    rope: &Rope,
    visible: &Range<usize>,
    need: Range<usize>,
    spare: usize,
) -> Range<usize> {
    let first = visible.start.min(rope.len_lines());
    let last = visible.end.clamp(first, rope.len_lines());
    let margin = (last - first).max(MIN_MARGIN_LINES);
    let mut start = rope.line_to_byte(first.saturating_sub(margin));
    let mut end = rope.line_to_byte((last + margin).min(rope.len_lines()));
    if end - start > need.len() + spare {
        let above = (need.start - start).min(spare / 2);
        let ceiling = need.end + (spare - above);
        if end > ceiling {
            end = rope.line_to_byte(rope.byte_to_line(ceiling));
        }
        let floor = need.start.saturating_sub(spare - (end - need.end));
        if start < floor {
            start = rope.line_to_byte(rope.byte_to_line(floor - 1) + 1);
        }
    }
    start..end
}

enum Windows {
    One(Range<usize>),
    Disjoint(Vec<Range<usize>>),
}

impl Windows {
    fn ranges(&self) -> &[Range<usize>] {
        match self {
            Self::One(range) => std::slice::from_ref(range),
            Self::Disjoint(ranges) => ranges,
        }
    }

    fn covers(&self, wanted: &Range<usize>) -> bool {
        self.ranges()
            .iter()
            .any(|range| range.start <= wanted.start && wanted.end <= range.end)
    }

    fn overlaps(&self, wanted: &Range<usize>) -> bool {
        self.ranges()
            .iter()
            .any(|range| range.start.max(wanted.start) < range.end.min(wanted.end))
    }

    fn edit(&mut self, edit: &TextEdit) {
        match self {
            Self::One(range) => *range = shift_window(range.clone(), edit),
            Self::Disjoint(ranges) => {
                for range in ranges {
                    *range = shift_window(range.clone(), edit);
                }
            }
        }
    }
}

/// One parse and highlight pass. It owns everything it reads, so it can run on any thread.
pub struct Job {
    language: Language,
    tree: Option<SyntaxTree>,
    edits: Vec<TextEdit>,
    full: bool,
    text: RopeText,
    version: u64,
    window: Windows,
    /// Set by the highlighter when the text changes or it is dropped.
    cancel: Arc<AtomicBool>,
}

/// What a [`Job`] found, to hand to [`Highlighter::finish`].
pub struct JobOutput {
    tree: Option<SyntaxTree>,
    version: u64,
    window: Windows,
    result: Result<Vec<HighlightSpan>, SyntaxError>,
}

impl Job {
    #[cfg(test)]
    pub(super) fn incremental_edit(&self) -> bool {
        let parsed = self.tree.as_ref().is_some_and(SyntaxTree::has_tree);
        parsed && !self.full && !self.edits.is_empty()
    }

    /// Applies the edits, reparses and reads the spans of the window. This is the slow part:
    /// run it off the UI thread.
    pub fn run(self) -> JobOutput {
        let Job {
            language,
            tree,
            edits,
            full,
            text,
            version,
            window,
            cancel,
        } = self;
        // A full parse starts from a new tree, so that it can be cancelled like a reparse.
        let tree = if full { None } else { tree };
        let mut tree = match tree {
            Some(tree) => tree,
            None => match SyntaxTree::new(language) {
                Ok(tree) => tree,
                Err(error) => {
                    return JobOutput {
                        tree: None,
                        version,
                        window,
                        result: Err(error),
                    };
                }
            },
        };
        let parsed = if !tree.has_tree() {
            tree.reparse_cancellable(&text, &cancel).map(|_| ())
        } else if edits.is_empty() {
            Ok(())
        } else {
            for edit in &edits {
                tree.edit(edit);
            }
            tree.reparse_cancellable(&text, &cancel).map(|_| ())
        };
        let result = parsed.and_then(|()| match &window {
            Windows::One(range) => Ok(tree.highlights(&text, range.clone())),
            Windows::Disjoint(ranges) => {
                let mut spans = Vec::new();
                for range in ranges {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(SyntaxError::Cancelled);
                    }
                    spans.extend(tree.highlights(&text, range.clone()));
                }
                Ok(spans)
            }
        });
        JobOutput {
            tree: Some(tree),
            version,
            window,
            result,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Delivery {
    Accepted,
    Retained,
    Stale,
    Disabled,
}

/// The highlight state of one buffer.
pub struct Highlighter {
    language: Language,
    /// `None` until the first job has built it, and while a job holds it.
    tree: Option<SyntaxTree>,
    dispose: Box<dyn Fn(SyntaxTree) + Send + Sync>,
    running: bool,
    /// Set after an error, so a broken grammar is not retried on every frame.
    disabled: bool,
    /// Counts every change of the text. A job result is kept only for the current one.
    version: u64,
    /// Edits since the last job started.
    pending: Vec<TextEdit>,
    /// The next job parses from scratch.
    full: bool,
    /// Sorted, non-overlapping spans, kept in step with edits until the next result.
    spans: Vec<HighlightSpan>,
    /// The bytes `spans` is complete for.
    covered: Windows,
    /// Edits shift old spans for paint, but only a successful query makes them current.
    spans_current: bool,
    /// Results thrown away because the text changed while they were computed.
    dropped: usize,
    /// Parses stopped early through the cancel flag (they count in `dropped` too).
    cancelled: usize,
    /// The flag of the job that is out. Each job gets its own, so a stale cancel never stops
    /// the next job.
    cancel: Arc<AtomicBool>,
}

impl Drop for Highlighter {
    /// Closing the buffer stops the parse that is still running for it.
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Highlighter {
    #[cfg(all(feature = "scroll-work", test))]
    pub(super) fn scroll_coverage(&self) -> &[Range<usize>] {
        self.covered.ranges()
    }

    pub fn new(language: Language) -> Self {
        Self {
            language,
            tree: None,
            dispose: Box::new(drop),
            running: false,
            disabled: false,
            version: 0,
            pending: Vec::new(),
            full: true,
            spans: Vec::new(),
            covered: Windows::One(0..0),
            spans_current: false,
            dropped: 0,
            cancelled: 0,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    /// A highlighter for the language of `path`, or `None` for an unknown extension.
    pub fn for_path(path: &Path) -> Option<Self> {
        Language::from_path(path).map(Self::new)
    }

    /// The editor hands rejected trees to its worker pool. Standalone callers drop inline.
    pub(super) fn set_disposer(&mut self, dispose: impl Fn(SyntaxTree) + Send + Sync + 'static) {
        self.dispose = Box::new(dispose);
    }

    pub fn language(&self) -> Language {
        self.language
    }

    /// The current parsed revision, when it is available for a structural query.
    pub fn structure(&self) -> Option<SyntaxStructure> {
        if self.full || self.running || self.disabled || !self.pending.is_empty() {
            return None;
        }
        self.tree.as_ref()?.structure()
    }

    /// How many times the text has changed.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// How many job results were thrown away because they were for an older version.
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// How many parses were stopped early because the text changed under them.
    pub fn cancelled(&self) -> usize {
        self.cancelled
    }

    /// Whether a job is out and has not been finished.
    pub fn is_running(&self) -> bool {
        self.running
    }

    /// Every span held, in byte order.
    pub fn spans(&self) -> &[HighlightSpan] {
        &self.spans
    }

    /// The spans that touch the bytes `bytes`. A binary search, so it costs the length of the
    /// answer and not the number of spans held.
    pub fn spans_for(&self, bytes: Range<usize>) -> &[HighlightSpan] {
        let from = self
            .spans
            .partition_point(|span| span.range.end <= bytes.start);
        let to = self
            .spans
            .partition_point(|span| span.range.start < bytes.end);
        &self.spans[from..to.max(from)]
    }

    /// Notes one change of the text, in order. Call it with [`text_edit`] before the rope
    /// changes. The spans held move with the edit at once, and the edit is queued for the
    /// next reparse.
    pub fn record_edit(&mut self, edit: TextEdit) {
        self.version += 1;
        // The job that is out is stale now: stop it.
        self.cancel.store(true, Ordering::Relaxed);
        self.spans_current = false;
        shift_spans(&mut self.spans, &edit);
        self.covered.edit(&edit);
        if self.full {
            // The tree is going to be built again, so the edit is not needed.
            return;
        }
        if self.pending.len() >= MAX_PENDING_EDITS {
            self.invalidate();
            return;
        }
        self.pending.push(edit);
    }

    /// Notes a change that has no edit list. The next job parses from scratch.
    pub fn reset(&mut self) {
        self.version += 1;
        self.cancel.store(true, Ordering::Relaxed);
        self.invalidate();
    }

    fn invalidate(&mut self) {
        self.pending.clear();
        self.full = true;
        self.spans_current = false;
        self.spans.clear();
        self.covered = Windows::One(0..0);
    }

    /// The job to run now, if the text has changed or the `visible` lines are outside the spans
    /// held. `None` while a job is out: its edits and any newer ones go in the next job.
    pub fn request(&mut self, rope: &Rope, visible: Range<usize>) -> Option<Job> {
        self.request_regions(rope, &[visible])
    }

    /// Like `request`, with visible ranges on either side of folded lines.
    pub fn request_regions(&mut self, rope: &Rope, visible: &[Range<usize>]) -> Option<Job> {
        // Paint may cache shifted spans while the previous job is still out.
        if rope.len_bytes() > MAX_HIGHLIGHT_BYTES {
            self.invalidate();
            // The tree is several times the text: do not keep it for a buffer that is not
            // highlighted.
            if let Some(tree) = self.tree.take() {
                (self.dispose)(tree);
            }
            return None;
        }
        if self.running || self.disabled {
            return None;
        }
        let current = !self.full && self.pending.is_empty();
        let window = match visible {
            [] => return None,
            [range] => {
                let need = visible_bytes(rope, range);
                let spare = MAX_WINDOW_BYTES.checked_sub(need.len())?;
                if current && self.covered.covers(&need) {
                    return None;
                }
                Windows::One(with_margin(rope, range, need, spare))
            }
            ranges => {
                // Check the whole viewport before allocating windows or taking
                // the tree and queued edits. Folds can leave uneven regions.
                let mut spare = MAX_WINDOW_BYTES;
                let mut covered = current;
                for range in ranges {
                    let need = visible_bytes(rope, range);
                    spare = spare.checked_sub(need.len())?;
                    covered = covered && self.covered.covers(&need);
                }
                if covered {
                    return None;
                }
                let share = spare / ranges.len();
                let mut windows: Vec<_> = ranges
                    .iter()
                    .map(|range| with_margin(rope, range, visible_bytes(rope, range), share))
                    .collect();
                windows.sort_unstable_by_key(|range| range.start);
                let mut merged: Vec<Range<usize>> = Vec::new();
                for range in windows {
                    if let Some(last) = merged.last_mut().filter(|last| range.start <= last.end) {
                        last.end = last.end.max(range.end);
                    } else {
                        merged.push(range);
                    }
                }
                Windows::Disjoint(merged)
            }
        };
        self.running = true;
        self.cancel = Arc::new(AtomicBool::new(false));
        Some(Job {
            language: self.language,
            tree: self.tree.take(),
            edits: mem::take(&mut self.pending),
            full: mem::take(&mut self.full),
            text: RopeText(rope.clone()),
            version: self.version,
            window,
            cancel: Arc::clone(&self.cancel),
        })
    }

    /// Keep complete coverage, or partial coverage when the incoming windows
    /// miss every visible source region. In both cases recover the tree.
    pub(super) fn finish_visible(
        &mut self,
        output: JobOutput,
        rope: &Rope,
        visible: &[Range<usize>],
    ) -> Delivery {
        if !self.spans_current || rope.len_bytes() > MAX_HIGHLIGHT_BYTES || visible.is_empty() {
            return self.apply(output, false);
        }
        let mut complete = true;
        let mut partial = false;
        let mut incoming = false;
        for range in visible {
            let bytes = visible_bytes(rope, range);
            complete = complete && self.covered.covers(&bytes);
            partial = partial || self.covered.overlaps(&bytes);
            incoming = incoming || output.window.overlaps(&bytes);
            if !complete && incoming {
                break;
            }
        }
        self.apply(output, complete || (partial && !incoming))
    }

    /// Keep a stale tree for incremental edits unless the edit history was invalidated.
    /// Returns whether the spans held changed.
    pub fn finish(&mut self, output: JobOutput) -> bool {
        matches!(
            self.apply(output, false),
            Delivery::Accepted | Delivery::Disabled
        )
    }

    fn apply(&mut self, output: JobOutput, retain: bool) -> Delivery {
        self.running = false;
        // Crossing the buffer limit discards edits, even if the buffer shrinks again
        // before delivery. Only the next full parse can supply a usable tree.
        if !self.full {
            self.tree = output.tree;
        } else if let Some(tree) = output.tree {
            (self.dispose)(tree);
        }
        match output.result {
            Ok(spans) if !self.full && output.version == self.version => {
                if retain {
                    return Delivery::Retained;
                }
                self.spans_current = true;
                self.spans = spans;
                self.covered = output.window;
                Delivery::Accepted
            }
            Ok(_) => {
                self.dropped += 1;
                Delivery::Stale
            }
            Err(SyntaxError::Cancelled) => {
                self.dropped += 1;
                self.cancelled += 1;
                Delivery::Stale
            }
            Err(error) => {
                eprintln!("openstorm: highlighting stopped: {error}");
                self.disabled = true;
                self.invalidate();
                Delivery::Disabled
            }
        }
    }
}

/// One line ready to shape: its text with tabs expanded, and its colors as runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StyledLine {
    pub text: String,
    /// `(bytes of text, kind)` in order. The lengths add up to `text.len()`. Neighbors differ
    /// in kind. `None` is plain text.
    pub runs: Vec<(usize, Option<TokenKind>)>,
}

impl StyledLine {
    /// The kind of the text at byte `byte` of `text`.
    pub fn kind_at(&self, byte: usize) -> Option<TokenKind> {
        let mut end = 0;
        for &(len, kind) in &self.runs {
            end += len;
            if byte < end {
                return kind;
            }
        }
        None
    }
}

/// Clips a line to `max_cells` display cells the way `layout::clip_line` does (tabs become
/// spaces, a wide char at the limit stays whole) and colors it from `spans`.
///
/// `line_start` is the byte offset of the line in the buffer, and `spans` hold byte ranges of
/// the buffer. The walk stops at the clip, so the cost follows the visible width, not the
/// length of the line or the number of spans.
pub fn style_line(
    chars: impl Iterator<Item = char>,
    line_start: usize,
    spans: &[HighlightSpan],
    max_cells: usize,
) -> StyledLine {
    style_line_from(chars, line_start, spans, max_cells, 0)
}

pub(crate) fn style_line_from(
    chars: impl Iterator<Item = char>,
    line_start: usize,
    spans: &[HighlightSpan],
    max_cells: usize,
    origin: usize,
) -> StyledLine {
    if spans.is_empty() {
        let text = crate::layout::clip_line_from(chars, max_cells, origin);
        let runs = if text.is_empty() {
            Vec::new()
        } else {
            vec![(text.len(), None)]
        };
        return StyledLine { text, runs };
    }
    let mut text = String::new();
    let mut runs: Vec<(usize, Option<TokenKind>)> = Vec::new();
    let mut display = 0;
    let mut zero_run = 0;
    let mut byte = line_start;
    let mut at = 0;
    for ch in chars {
        let next = advance(origin + display, ch) - origin;
        if next == display {
            zero_run += 1;
            if zero_run > MAX_ZERO_WIDTH_RUN {
                break;
            }
        } else {
            zero_run = 0;
            if display >= max_cells {
                break;
            }
        }
        while at < spans.len() && spans[at].range.end <= byte {
            at += 1;
        }
        let kind = spans
            .get(at)
            .filter(|span| span.range.start <= byte)
            .map(|span| span.kind);
        let before = text.len();
        if ch == '\t' {
            text.extend(std::iter::repeat_n(' ', next - display));
        } else {
            text.push(ch);
        }
        let added = text.len() - before;
        match runs.last_mut() {
            Some((len, last)) if *last == kind => *len += added,
            _ => runs.push((added, kind)),
        }
        display = next;
        byte += ch.len_utf8();
    }
    StyledLine { text, runs }
}

#[cfg(test)]
mod tests {
    mod markdown;

    use super::*;
    use crate::layout::clip_line;
    use gpui_kit::TestAppContext;

    fn span(range: Range<usize>, kind: TokenKind) -> HighlightSpan {
        HighlightSpan { range, kind }
    }

    /// Runs the job a request gives, as the editor does on its executor.
    fn settle(highlighter: &mut Highlighter, rope: &Rope, visible: Range<usize>) -> bool {
        match highlighter.request(rope, visible) {
            Some(job) => highlighter.finish(job.run()),
            None => false,
        }
    }

    fn line_at(highlighter: &Highlighter, rope: &Rope, line: usize) -> StyledLine {
        let start = rope.line_to_byte(line);
        let bytes = start..start + rope.line(line).len_bytes();
        style_line(
            rope.line(line).chars().filter(|&ch| ch != '\n'),
            start,
            highlighter.spans_for(bytes),
            200,
        )
    }

    /// The kind at the first byte of `needle` in the line.
    fn kind_of(line: &StyledLine, needle: &str) -> Option<TokenKind> {
        let at = line
            .text
            .find(needle)
            .unwrap_or_else(|| panic!("{needle:?} not in {:?}", line.text));
        line.kind_at(at)
    }

    #[test]
    fn rope_text_reads_every_byte_across_chunks() {
        let text: String = (0..4000).map(|n| format!("l\u{e9}{n}\n")).collect();
        let source = RopeText(Rope::from_str(&text));
        let mut read = Vec::new();
        let mut at = 0;
        loop {
            let chunk = source.chunk(at);
            if chunk.is_empty() {
                break;
            }
            read.extend_from_slice(chunk);
            at += chunk.len();
        }
        assert_eq!(read, text.as_bytes());
        assert!(source.chunk(text.len() + 10).is_empty());
    }

    #[test]
    fn text_edit_converts_chars_to_bytes_and_rows() {
        // Chars: a b \n e-acute z \n q. Bytes: e-acute takes two.
        let rope = Rope::from_str("ab\n\u{e9}z\nq");
        let edit = text_edit(&rope, 3..5, "w\nv");
        assert_eq!(
            edit,
            TextEdit::new(3, 6, Point::new(1, 0), Point::new(1, 3), "w\nv")
        );
        assert_eq!(edit.new_end, Point::new(2, 1));
        let edit = text_edit(&rope, 7..7, "");
        assert_eq!(edit.start_byte, 8);
        assert_eq!(edit.start, Point::new(2, 1));
    }

    #[test]
    fn spans_follow_an_insertion_and_a_deletion() {
        let mut spans = vec![
            span(0..3, TokenKind::Keyword),
            span(4..5, TokenKind::Variable),
            span(8..12, TokenKind::String),
        ];
        // Typing one char inside the string grows it, and the spans before stay.
        let rope = Rope::from_str("let a = 'xyz';");
        shift_spans(&mut spans, &text_edit(&rope, 10..10, "q"));
        assert_eq!(
            spans,
            vec![
                span(0..3, TokenKind::Keyword),
                span(4..5, TokenKind::Variable),
                span(8..13, TokenKind::String),
            ]
        );
        // Typing at the end of the keyword leaves it, and moves what follows.
        shift_spans(&mut spans, &text_edit(&rope, 3..3, "// "));
        assert_eq!(spans[0], span(0..3, TokenKind::Keyword));
        assert_eq!(spans[1], span(7..8, TokenKind::Variable));
        assert_eq!(spans[2], span(11..16, TokenKind::String));
        // Deleting the variable removes its span.
        let rope = Rope::from_str("let// a = 'xyzq';");
        shift_spans(&mut spans, &text_edit(&rope, 7..8, ""));
        assert_eq!(
            spans.iter().map(|span| span.kind).collect::<Vec<_>>(),
            [TokenKind::Keyword, TokenKind::String]
        );
        assert_eq!(spans[1].range, 10..15);
    }

    #[test]
    fn a_window_shrinks_when_its_edge_is_deleted() {
        let rope = Rope::from_str("0123456789");
        let edit = text_edit(&rope, 8..10, "");
        assert_eq!(shift_window(2..9, &edit), 2..8);
        assert_eq!(shift_window(8..10, &edit), 0..0);
        let edit = text_edit(&rope, 0..0, "abc");
        assert_eq!(shift_window(2..9, &edit), 5..12);
    }

    #[test]
    fn wanted_adds_a_margin_and_caps_the_length() {
        let wanted = |rope: &Rope, visible: Range<usize>| {
            let need = visible_bytes(rope, &visible);
            let spare = MAX_WINDOW_BYTES - need.len();
            let window = with_margin(rope, &visible, need.clone(), spare);
            (need, window)
        };
        let text = "0123456789\n".repeat(1000);
        let rope = Rope::from_str(&text);
        let (need, window) = wanted(&rope, 100..110);
        assert_eq!(need, 1100..1210);
        // The margin is 20 lines (the minimum) on each side.
        assert_eq!(window, 880..1430);
        let (need, window) = wanted(&rope, 0..0);
        assert_eq!(need, 0..0);
        assert_eq!(window, 0..220);
        // Lines past the end are clamped.
        let (need, window) = wanted(&rope, 990..2000);
        assert_eq!(need.end, text.len());
        assert_eq!(window.end, text.len());

        // A row at the cap fits exactly. One byte more defers the job.
        let mut long = Rope::from_str(&"x".repeat(MAX_WINDOW_BYTES));
        let (need, window) = wanted(&long, 0..1);
        assert_eq!(need, 0..MAX_WINDOW_BYTES);
        assert_eq!(window, 0..MAX_WINDOW_BYTES);
        long.insert(0, "x");
        let mut highlighter = Highlighter::new(Language::JavaScript);
        assert!(highlighter.request(&long, 0..1).is_none());
    }

    #[test]
    fn a_first_job_colors_keywords_and_strings() {
        let rope = Rope::from_str("const a = 'x';\nlet b = 1;\n");
        let mut highlighter = Highlighter::new(Language::TypeScript);
        assert!(settle(&mut highlighter, &rope, 0..3));
        let line = line_at(&highlighter, &rope, 0);
        assert_eq!(kind_of(&line, "const"), Some(TokenKind::Keyword));
        assert_eq!(kind_of(&line, "'x'"), Some(TokenKind::String));
        let line = line_at(&highlighter, &rope, 1);
        assert_eq!(kind_of(&line, "let"), Some(TokenKind::Keyword));
        assert_eq!(kind_of(&line, "1"), Some(TokenKind::Number));
        // Nothing changed, so there is nothing to do.
        assert!(highlighter.request(&rope, 0..3).is_none());
    }

    #[test]
    fn colors_follow_the_text_after_an_edit() {
        let mut rope = Rope::from_str("let a = 1;\n");
        let mut highlighter = Highlighter::new(Language::TypeScript);
        settle(&mut highlighter, &rope, 0..2);
        assert_eq!(
            kind_of(&line_at(&highlighter, &rope, 0), "1"),
            Some(TokenKind::Number)
        );

        highlighter.record_edit(text_edit(&rope, 8..9, "'s'"));
        rope.remove(8..9);
        rope.insert(8, "'s'");
        // Until the reparse is back, the old color is moved along with the text.
        assert_eq!(
            kind_of(&line_at(&highlighter, &rope, 0), "'s'"),
            Some(TokenKind::Number)
        );
        assert!(settle(&mut highlighter, &rope, 0..2));
        let line = line_at(&highlighter, &rope, 0);
        assert_eq!(line.text, "let a = 's';");
        assert_eq!(kind_of(&line, "'s'"), Some(TokenKind::String));
        assert_eq!(kind_of(&line, "let"), Some(TokenKind::Keyword));
    }

    #[test]
    fn a_result_for_an_old_version_is_dropped() {
        let mut rope = Rope::from_str("let a = 1;\n");
        let mut highlighter = Highlighter::new(Language::TypeScript);
        let job = highlighter.request(&rope, 0..2).expect("a first job");
        assert!(highlighter.is_running());
        assert!(
            highlighter.request(&rope, 0..2).is_none(),
            "one job at a time"
        );

        // The text changes while the job runs.
        highlighter.record_edit(text_edit(&rope, 0..3, "const"));
        rope.remove(0..3);
        rope.insert(0, "const");

        assert!(!highlighter.finish(job.run()));
        assert_eq!(highlighter.dropped(), 1);
        assert!(
            highlighter.spans().is_empty(),
            "the old spans were not kept"
        );

        // The tree came back, so the queued edit is applied to it and not to a new one.
        let job = highlighter.request(&rope, 0..2).expect("a follow-up job");
        assert_eq!(job.edits.len(), 1);
        assert!(!job.full);
        assert!(highlighter.finish(job.run()));
        assert_eq!(highlighter.dropped(), 1);
        let line = line_at(&highlighter, &rope, 0);
        assert_eq!(line.text, "const a = 1;");
        assert_eq!(kind_of(&line, "const"), Some(TokenKind::Keyword));
    }

    #[test]
    fn edits_during_a_parse_share_one_follow_up_job() {
        let mut rope = Rope::from_str("let a = 1;\n");
        let mut highlighter = Highlighter::new(Language::TypeScript);
        let job = highlighter.request(&rope, 0..2).unwrap();
        for _ in 0..5 {
            highlighter.record_edit(text_edit(&rope, 0..0, "x"));
            rope.insert(0, "x");
        }
        assert_eq!(highlighter.version(), 5);
        highlighter.finish(job.run());
        let job = highlighter.request(&rope, 0..2).unwrap();
        assert_eq!(job.edits.len(), 5, "all five edits in one reparse");
        assert_eq!(job.version, 5);
        assert!(highlighter.finish(job.run()));
        assert!(highlighter.request(&rope, 0..2).is_none());
        assert_eq!(highlighter.dropped(), 1);
    }

    #[test]
    fn too_many_pending_edits_fall_back_to_a_full_parse() {
        let mut rope = Rope::from_str("let a = 1;\n");
        let mut highlighter = Highlighter::new(Language::TypeScript);
        settle(&mut highlighter, &rope, 0..2);
        let job = highlighter.request(&rope, 0..2);
        assert!(job.is_none());
        for _ in 0..=MAX_PENDING_EDITS {
            highlighter.record_edit(text_edit(&rope, 0..0, "x"));
            rope.insert(0, "x");
        }
        assert!(highlighter.pending.is_empty());
        assert!(highlighter.full);
        assert!(settle(&mut highlighter, &rope, 0..2));
        assert_eq!(highlighter.version(), 1025);
        assert!(!highlighter.spans().is_empty());
    }

    #[test]
    fn scrolling_to_lines_outside_the_spans_asks_for_a_new_window() {
        let text: String = (0..500).map(|n| format!("const v{n} = {n};\n")).collect();
        let rope = Rope::from_str(&text);
        let mut highlighter = Highlighter::new(Language::TypeScript);
        settle(&mut highlighter, &rope, 0..30);
        assert!(highlighter.request(&rope, 10..40).is_none());
        let line = line_at(&highlighter, &rope, 400);
        assert_eq!(kind_of(&line, "const"), None, "line 400 has no spans yet");

        let job = highlighter.request(&rope, 400..430).expect("a new window");
        assert!(job.edits.is_empty(), "scrolling does not reparse");
        highlighter.finish(job.run());
        let line = line_at(&highlighter, &rope, 400);
        assert_eq!(kind_of(&line, "const"), Some(TokenKind::Keyword));
        assert!(highlighter.request(&rope, 400..430).is_none());
    }

    #[test]
    fn a_reset_parses_again_from_scratch() {
        let mut rope = Rope::from_str("let a = 1;\n");
        let mut highlighter = Highlighter::new(Language::TypeScript);
        settle(&mut highlighter, &rope, 0..2);
        rope.insert(0, "// ");
        highlighter.reset();
        assert!(highlighter.spans().is_empty());
        let job = highlighter.request(&rope, 0..2).unwrap();
        assert!(job.full);
        highlighter.finish(job.run());
        assert_eq!(
            kind_of(&line_at(&highlighter, &rope, 0), "let"),
            Some(TokenKind::Comment)
        );
    }

    #[test]
    fn a_buffer_over_the_limit_is_not_parsed() {
        let rope = Rope::from_str(&"a;\n".repeat(MAX_HIGHLIGHT_BYTES / 3 + 10));
        let mut highlighter = Highlighter::new(Language::JavaScript);
        assert!(highlighter.request(&rope, 0..10).is_none());
        assert!(!highlighter.is_running());
    }

    #[test]
    fn syntax_window_limits() {
        const CAP: usize = 256 * 1024;
        const ROW: usize = 5 * 1024 * 1024;
        for (path, line, prefix, suffix, kind) in [
            ("a.html", "<br/>", "<!--", "-->", TokenKind::Tag),
            ("a.scss", ".br {}", "/*", "*/", TokenKind::Property),
        ] {
            let new = || Highlighter::for_path(Path::new(path)).unwrap();
            let padding = " ".repeat(CAP / 2 - line.len() - 2);
            let wide = format!("{line}{padding}\r\n");
            let mut folded = Rope::from_str(&format!("{wide}hidden\r\n{wide}"));
            let mut highlighter = new();
            let visible = [0..1, 2..3];
            let job = highlighter.request_regions(&folded, &visible).unwrap();
            assert_eq!(job.window.ranges(), &[0..CAP / 2, CAP / 2 + 8..CAP + 8]);
            folded.insert(0, "x");
            assert!(new().request_regions(&folded, &visible).is_none());

            let body = "x".repeat(ROW - prefix.len() - suffix.len() - 2);
            let text = format!("{line}\r\n{prefix}{body}{suffix}\r\n{line}");
            let mut rope = Rope::from_str(&text);
            let mut highlighter = new();
            assert!(highlighter.request(&rope, 1..2).is_none());
            assert!(settle(&mut highlighter, &rope, 0..1));
            assert_eq!(line_at(&highlighter, &rope, 0).kind_at(1), Some(kind));
            let edit = text_edit(&rope, 1..3, "img");
            highlighter.record_edit(edit);
            rope.remove(1..3);
            rope.insert(1, "img");
            assert!(highlighter.request(&rope, 1..2).is_none());
            assert!(!highlighter.is_running());
            let job = highlighter.request(&rope, 0..1).unwrap();
            assert!(!job.full);
            assert!(job.tree.as_ref().is_some_and(SyntaxTree::has_tree));
            assert_eq!(job.edits, [edit]);
            assert!(highlighter.finish(job.run()));
            assert!(highlighter.spans().contains(&span(1..4, kind)));
            assert_eq!(kind_of(&line_at(&highlighter, &rope, 0), "img"), Some(kind));

            let tail = " ".repeat(8 * 1024 * 1024 + 1 - rope.len_bytes());
            let end = rope.len_chars();
            highlighter.record_edit(text_edit(&rope, end..end, &tail));
            rope.insert(end, &tail);
            assert!(highlighter.request(&rope, 0..1).is_none());
            assert!(highlighter.tree.is_none());
            assert!(highlighter.spans().is_empty());
            assert_eq!(line_at(&highlighter, &rope, 0).kind_at(1), None);
        }
    }

    #[test]
    fn oversized_viewport_preserves_the_tree_window_and_pending_edits() {
        let middle = "x".repeat(5 * 1024 * 1024 - 8);
        let text = format!("let a = 1;\r\n//{middle}🦀\r\nlet b = 2;");
        let mut rope = Rope::from_str(&text);
        let mut highlighter = Highlighter::new(Language::JavaScript);
        let top = 0..rope.line_to_byte(1);
        let bottom = rope.line_to_byte(2)..rope.len_bytes();
        assert_eq!(bottom.start - top.end, 5 * 1024 * 1024);
        assert!(highlighter.request(&rope, 1..2).is_none());
        assert!(highlighter.request(&rope, 0..3).is_none());
        assert!(!highlighter.is_running());

        assert!(settle(&mut highlighter, &rope, 0..1));
        for row in [0, 2, 0, 2, 0] {
            let visible = row..row + 1;
            let expected = if row == 0 { &top } else { &bottom };
            if let Some(job) = highlighter.request(&rope, visible.clone()) {
                assert!(!job.full);
                assert!(job.edits.is_empty());
                assert!(highlighter.finish(job.run()));
            }
            let spans = highlighter.spans().to_vec();
            assert!(!spans.is_empty());
            assert!(highlighter.request(&rope, 1..2).is_none());
            assert!(highlighter.tree.as_ref().is_some_and(SyntaxTree::has_tree));
            assert_eq!(highlighter.covered.ranges(), std::slice::from_ref(expected));
            assert_eq!(highlighter.spans(), spans);
            assert!(highlighter.request(&rope, visible).is_none());
        }

        let prefix = "// é\r\n";
        let first = text_edit(&rope, 0..0, prefix);
        highlighter.record_edit(first);
        rope.insert(0, prefix);
        assert!(highlighter.request(&rope, 2..3).is_none());
        let at = rope.line_to_char(1) + 8;
        let second = text_edit(&rope, at..at + 1, "'界'");
        highlighter.record_edit(second);
        rope.remove(at..at + 1);
        rope.insert(at, "'界'");
        assert_eq!(second.start_byte, prefix.len() + 8);
        assert_eq!(second.start, Point::new(1, 8));
        assert_eq!(second.new_end, Point::new(1, 13));
        let shifted = highlighter.spans().to_vec();
        assert!(!shifted.is_empty());
        for _ in 0..3 {
            assert!(highlighter.request_regions(&rope, &[0..1, 2..3]).is_none());
            assert_eq!(highlighter.spans(), shifted);
            assert!(highlighter.request(&rope, 2..3).is_none());
            assert_eq!(highlighter.pending, [first, second]);
            assert!(!highlighter.is_running());
        }
        let job = highlighter.request(&rope, 1..2).unwrap();
        assert!(!job.full);
        assert!(job.tree.as_ref().is_some_and(SyntaxTree::has_tree));
        assert_eq!(job.edits, [first, second]);
        assert!(highlighter.finish(job.run()));
        let line = line_at(&highlighter, &rope, 1);
        assert_eq!(kind_of(&line, "'界'"), Some(TokenKind::String));
        assert!(highlighter.request(&rope, 1..2).is_none());
    }

    #[test]
    fn margins_round_inward_across_utf8_and_crlf() {
        let rope = Rope::from_str("é🦀\r\nx\r\né🦀\r\n");
        let center = 8..11;
        for spare in 0..8 {
            let above = with_margin(&rope, &(2..3), 11..19, spare);
            let below = with_margin(&rope, &(0..1), 0..8, spare);
            assert_eq!(above.start, if spare < 3 { 11 } else { 8 });
            assert_eq!(below.end, if spare < 3 { 8 } else { 11 });
            let window = with_margin(&rope, &(1..2), center.clone(), spare);
            assert_eq!(window, center);
        }
    }

    #[test]
    fn folded_windows_share_one_budget_even_with_uneven_rows() {
        let wide = "x".repeat(MAX_WINDOW_BYTES - 6);
        let mut rope = Rope::from_str(&format!("{wide}\r\nhidden\r\né\r\n"));
        let mut highlighter = Highlighter::new(Language::JavaScript);
        let visible = [0..1, 2..3];
        let job = highlighter.request_regions(&rope, &visible).unwrap();
        let windows = job.window.ranges();
        let first = 0..rope.line_to_byte(1);
        let last = rope.line_to_byte(2)..rope.len_bytes();
        assert_eq!(windows, &[first, last]);
        let total: usize = windows.iter().map(|range| range.len()).sum();
        assert_eq!(total, MAX_WINDOW_BYTES);

        rope.insert(0, "x");
        let mut fresh = Highlighter::new(Language::JavaScript);
        assert!(fresh.request_regions(&rope, &visible).is_none());
        assert!(!fresh.is_running());
    }

    #[test]
    fn a_buffer_growing_past_the_limit_drops_its_tree() {
        let mut rope = Rope::from_str("let a = 1;\n");
        let mut highlighter = Highlighter::new(Language::TypeScript);
        settle(&mut highlighter, &rope, 0..2);
        assert!(highlighter.tree.is_some(), "the first job leaves a tree");

        rope.insert(0, &"a;\n".repeat(MAX_HIGHLIGHT_BYTES / 3 + 10));
        assert!(highlighter.request(&rope, 0..10).is_none());

        assert!(highlighter.tree.is_none());
        assert!(highlighter.spans().is_empty());
    }

    #[gpui_kit::test]
    fn oversized_pending_job(cx: &mut TestAppContext) {
        for cancel in [false, true] {
            check_oversized_delivery(cx, cancel, false);
        }
    }

    #[gpui_kit::test]
    fn typescript_shrinking_before_delivery_requires_a_fresh_tree(cx: &mut TestAppContext) {
        for cancel in [false, true] {
            check_oversized_delivery(cx, cancel, true);
        }
    }

    fn check_oversized_delivery(cx: &mut TestAppContext, cancel: bool, shrink_first: bool) {
        let initial = "const value = 1;\n";
        let mut rope = Rope::from_str(initial);
        let (sent, disposed) = std::sync::mpsc::channel();
        let worker = cx.background_executor.clone();
        let mut highlighter = crate::editor::editor_highlighter(
            Path::new("example.ts"),
            &cx.background_executor,
            move |tree| {
                assert!(!worker.is_main_thread());
                assert!(tree.has_tree());
                drop(tree);
                sent.send(()).unwrap();
            },
        )
        .unwrap();
        assert!(settle(&mut highlighter, &rope, 0..1));

        // Force enough new syntax to reach the parser's cancellation callback.
        let mut tail = big_source();
        tail.push_str(&" ".repeat(MAX_HIGHLIGHT_BYTES - initial.len() - tail.len()));
        let end = rope.len_chars();
        let edit = text_edit(&rope, end..end, &tail);
        highlighter.record_edit(edit);
        rope.insert(end, &tail);
        assert_eq!(rope.len_bytes(), 8 * 1024 * 1024);
        let job = highlighter.request(&rope, 0..1).unwrap();
        assert!(!job.full);
        assert!(job.tree.as_ref().is_some_and(SyntaxTree::has_tree));
        assert_eq!(job.edits, [edit]);
        let line = line_at(&highlighter, &rope, 0);
        assert_eq!(line.kind_at(0), Some(TokenKind::Keyword));

        let grow = |highlighter: &mut Highlighter, rope: &mut Rope| {
            highlighter.record_edit(text_edit(rope, 0..0, " "));
            rope.insert(0, " ");
            assert_eq!(rope.len_bytes(), MAX_HIGHLIGHT_BYTES + 1);
            assert_eq!(highlighter.pending.len(), 1);
            assert!(highlighter.request(rope, 0..1).is_none());
            assert!(highlighter.is_running());
            assert_evicted(highlighter, rope);
        };
        let output = if cancel {
            grow(&mut highlighter, &mut rope);
            let output = job.run();
            assert_eq!(output.result, Err(SyntaxError::Cancelled));
            output
        } else {
            let output = job.run();
            assert!(!output.result.as_ref().unwrap().is_empty());
            grow(&mut highlighter, &mut rope);
            output
        };
        assert!(output.tree.as_ref().is_some_and(SyntaxTree::has_tree));

        let shrink = |highlighter: &mut Highlighter, rope: &mut Rope| {
            let tail = rope.line_to_char(1)..rope.len_chars();
            highlighter.record_edit(text_edit(rope, tail.clone(), ""));
            rope.remove(tail);
        };
        if shrink_first {
            shrink(&mut highlighter, &mut rope);
            assert!(highlighter.request(&rope, 0..1).is_none());
            assert_evicted(&highlighter, &rope);
        }
        assert!(cx.background_executor.is_main_thread());
        assert!(!highlighter.finish(output));
        assert!(disposed.try_recv().is_err());
        assert!(!highlighter.is_running());
        assert_eq!(highlighter.dropped(), 1);
        assert_eq!(highlighter.cancelled(), usize::from(cancel));
        assert_evicted(&highlighter, &rope);
        if !shrink_first {
            assert!(highlighter.request(&rope, 0..1).is_none());
            shrink(&mut highlighter, &mut rope);
        }
        let next = highlighter.request(&rope, 0..1).unwrap();
        assert!(next.full && next.tree.is_none() && next.edits.is_empty());
        cx.run_until_parked();
        assert_eq!(disposed.try_iter().count(), 1);
        assert!(highlighter.finish(next.run()));
        let mut fresh = Highlighter::new(Language::TypeScript);
        assert!(settle(&mut fresh, &rope, 0..1));
        assert_eq!(highlighter.spans(), fresh.spans());
        let line = line_at(&highlighter, &rope, 0);
        assert_eq!(line.kind_at(1), Some(TokenKind::Keyword));
    }

    fn assert_evicted(highlighter: &Highlighter, rope: &Rope) {
        assert!(highlighter.full);
        assert!(highlighter.tree.is_none());
        assert!(highlighter.pending.is_empty());
        assert!(highlighter.spans().is_empty());
        assert_eq!(highlighter.covered.ranges(), std::slice::from_ref(&(0..0)));
        assert_eq!(line_at(highlighter, rope, 0).kind_at(1), None);
    }

    /// 5,000 lines: a parse that is long enough to see the cancel flag.
    fn big_source() -> String {
        (0..5000).map(|n| format!("const v{n} = {n};\n")).collect()
    }

    #[test]
    fn a_stale_job_is_cancelled_and_the_next_one_still_runs() {
        let mut rope = Rope::from_str(&big_source());
        let mut highlighter = Highlighter::new(Language::TypeScript);
        settle(&mut highlighter, &rope, 0..30);
        assert_eq!(highlighter.cancelled(), 0);

        // One edit starts a job, a second edit makes it stale before it runs.
        highlighter.record_edit(text_edit(&rope, 0..0, "x"));
        rope.insert(0, "x");
        let job = highlighter.request(&rope, 0..30).expect("a reparse");
        highlighter.record_edit(text_edit(&rope, 0..0, "y"));
        rope.insert(0, "y");
        let output = job.run();

        // An incremental reparse may be done before it looks at the flag. Either way the
        // result is stale, the tree comes back and it has a parse.
        let stopped = output.result == Err(SyntaxError::Cancelled);
        assert!(output.tree.as_ref().is_some_and(SyntaxTree::has_tree));
        assert!(!highlighter.finish(output));
        assert_eq!(highlighter.cancelled(), usize::from(stopped));
        assert_eq!(highlighter.dropped(), 1);
        assert!(!highlighter.is_running());

        // The old tree is kept, so the follow-up is still a reparse of the queued edit.
        let job = highlighter.request(&rope, 0..30).expect("a follow-up job");
        assert!(!job.full);
        assert_eq!(job.edits.len(), 1);
        assert!(highlighter.finish(job.run()));
        assert_eq!(highlighter.cancelled(), usize::from(stopped));
        let line = line_at(&highlighter, &rope, 1);
        assert_eq!(kind_of(&line, "const"), Some(TokenKind::Keyword));
        assert_eq!(line_at(&highlighter, &rope, 0).text, "yxconst v0 = 0;");
    }

    #[test]
    fn a_cancelled_first_parse_is_started_again() {
        let mut rope = Rope::from_str(&big_source());
        let mut highlighter = Highlighter::new(Language::TypeScript);
        let job = highlighter.request(&rope, 0..30).expect("a first job");
        highlighter.record_edit(text_edit(&rope, 0..0, "x"));
        rope.insert(0, "x");

        let output = job.run();
        assert_eq!(output.result, Err(SyntaxError::Cancelled));
        assert!(!highlighter.finish(output));

        let job = highlighter.request(&rope, 0..30).expect("a follow-up job");
        assert!(highlighter.finish(job.run()));
        let line = line_at(&highlighter, &rope, 1);
        assert_eq!(kind_of(&line, "const"), Some(TokenKind::Keyword));
    }

    #[test]
    fn closing_the_buffer_cancels_the_running_job() {
        let rope = Rope::from_str(&big_source());
        let mut highlighter = Highlighter::new(Language::TypeScript);
        let job = highlighter.request(&rope, 0..30).expect("a first job");

        drop(highlighter);

        assert_eq!(job.run().result, Err(SyntaxError::Cancelled));
    }

    #[test]
    fn a_job_without_a_stale_edit_is_not_cancelled() {
        let rope = Rope::from_str(&big_source());
        let mut highlighter = Highlighter::new(Language::TypeScript);
        // A cancel from before this job must not stop it.
        highlighter.reset();
        let job = highlighter.request(&rope, 0..30).expect("a job");
        assert!(highlighter.finish(job.run()));
        assert_eq!(highlighter.cancelled(), 0);
    }

    #[test]
    fn the_language_comes_from_the_path() {
        assert!(Highlighter::for_path(Path::new("a/b.tsx")).is_some());
        assert!(Highlighter::for_path(Path::new("a/b.rs")).is_none());
        assert!(Highlighter::for_path(Path::new("README")).is_none());
    }

    #[test]
    fn spans_for_finds_only_the_spans_that_touch_the_range() {
        let mut highlighter = Highlighter::new(Language::Json);
        highlighter.spans = vec![
            span(0..2, TokenKind::Keyword),
            span(5..8, TokenKind::String),
            span(8..9, TokenKind::Number),
            span(20..30, TokenKind::Comment),
        ];
        assert!(highlighter.spans_for(2..5).is_empty());
        assert_eq!(highlighter.spans_for(1..6).len(), 2);
        assert_eq!(highlighter.spans_for(8..20).len(), 1);
        assert_eq!(highlighter.spans_for(0..100).len(), 4);
        assert!(highlighter.spans_for(40..50).is_empty());
    }

    #[test]
    fn style_line_maps_bytes_to_cells_for_tabs_and_wide_chars() {
        // Bytes 100.. : tab (1), CJK char (3), x (1).
        let spans = [
            span(101..104, TokenKind::Keyword),
            span(104..105, TokenKind::String),
        ];
        let line = style_line("\t\u{4e2d}x".chars(), 100, &spans, 40);
        assert_eq!(line.text, "    \u{4e2d}x");
        assert_eq!(
            line.runs,
            vec![
                (4, None),
                (3, Some(TokenKind::Keyword)),
                (1, Some(TokenKind::String)),
            ]
        );
        assert_eq!(line.kind_at(4), Some(TokenKind::Keyword));
        assert_eq!(line.kind_at(7), Some(TokenKind::String));
        assert_eq!(line.kind_at(8), None);
    }

    #[test]
    fn scrolled_highlight_runs_use_the_same_tab_stops_as_plain_text() {
        let spans = [span(2..3, TokenKind::Keyword)];
        let line = style_line_from("\tb".chars(), 1, &spans, 4, 1);
        assert_eq!(line.text, "   b");
        assert_eq!(line.runs, vec![(3, None), (1, Some(TokenKind::Keyword))]);
    }

    #[test]
    fn style_line_clips_like_clip_line() {
        let lines = [
            "",
            "plain",
            "\tfoo\u{4e2d}x\u{301}bar",
            "a\u{4e2d}\u{4e2d}\u{4e2d}b",
            "\u{301}\u{301}x",
            "\t\t\tdeep",
        ];
        for line in lines {
            let spans = [span(0..3, TokenKind::Keyword)];
            for max_cells in 0..14 {
                let styled = style_line(line.chars(), 0, &spans, max_cells);
                let plain = style_line(line.chars(), 1234, &[], max_cells);
                assert_eq!(plain.text, styled.text);
                if plain.text.is_empty() {
                    assert!(plain.runs.is_empty());
                } else {
                    assert_eq!(plain.runs, vec![(plain.text.len(), None)]);
                }
                assert_eq!(
                    styled.text,
                    clip_line(line.chars(), max_cells),
                    "{line:?} at {max_cells}"
                );
                let total: usize = styled.runs.iter().map(|&(len, _)| len).sum();
                assert_eq!(total, styled.text.len());
                assert!(styled.runs.windows(2).all(|pair| pair[0].1 != pair[1].1));
            }
        }
    }

    #[test]
    fn highlight_return_guards_partial_and_cancelled_windows() {
        let mut rope = Rope::from_str(&big_source());
        let mut h = Highlighter::new(Language::TypeScript);
        assert!(settle(&mut h, &rope, 0..10));
        let output = h.request(&rope, 3000..3010).unwrap().run();
        // Only the first region of the new folded view is covered.
        let visible = [0..5, 800..805];
        let first = line_at(&h, &rope, 0);
        assert_eq!(kind_of(&first, "const"), Some(TokenKind::Keyword));
        let coverage = h.covered.ranges().to_vec();
        assert_eq!(
            h.finish_visible(output, &rope, &visible),
            Delivery::Retained
        );
        assert_eq!(line_at(&h, &rope, 0), first);
        assert_eq!(h.covered.ranges(), coverage);
        assert_eq!(line_at(&h, &rope, 3000).kind_at(0), None);
        let job = h.request_regions(&rope, &visible).unwrap();
        assert!(h.request_regions(&rope, &visible).is_none());
        let output = job.run();
        assert_eq!(
            h.finish_visible(output, &rope, &visible),
            Delivery::Accepted
        );
        for row in [0, 800] {
            let line = line_at(&h, &rope, row);
            assert_eq!(kind_of(&line, "const"), Some(TokenKind::Keyword));
        }

        assert!(h.request_regions(&rope, &visible).is_none());

        // A scroll-only job checks cancellation before each disjoint query.
        let job = h.request_regions(&rope, &[1000..1010, 2000..2010]).unwrap();
        h.record_edit(text_edit(&rope, 0..0, "x"));
        rope.insert(0, "x");
        let output = job.run();
        assert_eq!(output.result, Err(SyntaxError::Cancelled));
        assert_eq!(h.finish_visible(output, &rope, &visible), Delivery::Stale);
        assert_eq!((h.dropped(), h.cancelled()), (1, 1));
        let job = h.request_regions(&rope, &visible).unwrap();
        assert!(job.incremental_edit());
        let output = job.run();
        assert_eq!(
            h.finish_visible(output, &rope, &visible),
            Delivery::Accepted
        );
        assert_ne!(line_at(&h, &rope, 0).kind_at(1), Some(TokenKind::Keyword));
        assert!(h.request_regions(&rope, &visible).is_none());
    }

    #[test]
    fn highlight_return_eviction_precedes_partial_coverage() {
        let mut rope = Rope::from_str(&big_source());
        let mut h = Highlighter::new(Language::TypeScript);
        assert!(settle(&mut h, &rope, 0..10));
        let output = h.request(&rope, 3000..3010).unwrap().run();
        let visible = [0..5, 800..805];
        let tail = " ".repeat(MAX_HIGHLIGHT_BYTES - rope.len_bytes() + 1);
        let end = rope.len_chars();
        h.record_edit(text_edit(&rope, end..end, &tail));
        rope.insert(end, &tail);
        assert!(h.request_regions(&rope, &visible).is_none());
        assert_evicted(&h, &rope);
        assert_eq!(h.finish_visible(output, &rope, &visible), Delivery::Stale);
        assert_evicted(&h, &rope);
    }

    #[test]
    fn highlight_return_accepts_useful_overlap() {
        let rope = Rope::from_str(&big_source());
        let mut h = Highlighter::new(Language::TypeScript);
        assert!(settle(&mut h, &rope, 0..10));
        let visible = [0..5, 800..805];
        // The 20-line margin starts exactly at the exclusive end of the second region.
        let output = h.request(&rope, 825..830).unwrap().run();
        assert_eq!(
            h.finish_visible(output, &rope, &visible),
            Delivery::Retained
        );
        let output = h.request(&rope, 824..829).unwrap().run();
        assert_eq!(
            h.finish_visible(output, &rope, &visible),
            Delivery::Accepted
        );
        assert_eq!(line_at(&h, &rope, 804).kind_at(0), Some(TokenKind::Keyword));
        let boundary = rope.line_to_byte(805);
        assert!(!h.covered.overlaps(&(boundary..boundary)));
    }

    #[test]
    fn style_line_on_a_huge_line_walks_only_the_visible_cells() {
        let line = "ab ".repeat(100_000);
        let spans: Vec<HighlightSpan> = (0..100_000)
            .map(|n| span(n * 3..n * 3 + 2, TokenKind::Variable))
            .collect();
        let styled = style_line(line.chars(), 0, &spans, 100);
        assert_eq!(styled.text.len(), 100);
        assert_eq!(styled.runs[0], (2, Some(TokenKind::Variable)));
        assert_eq!(styled.runs[1], (1, None));
    }
}
