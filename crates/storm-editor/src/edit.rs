//! The IntelliJ editing subset as plain functions over a [`Buffer`]: line comments, moving and
//! indenting lines, Enter with indent, auto-closing pairs, growing the selection and go to
//! line. Each one returns a [`Change`] (one replacement and the selection to leave behind), so
//! the editor applies it as a single edit and a single undo step, and tests need no window.
//!
//! Offsets and columns count chars. Every function touches only the lines it edits (or walks a
//! bounded number of chars), so the cost does not grow with the size of the file.

use std::ops::Range;

use storm_buffer::{Buffer, Point};
use storm_syntax::CommentStyle;

use crate::layout::TAB_WIDTH;

/// Most chars a word is searched for on each side of the caret.
const MAX_WORD_CHARS: usize = 10_000;
/// Lines read to find the indent unit of a file.
const INDENT_PROBE_LINES: usize = 200;

/// One replacement of `range` with `text`, and the selection after it. `anchor` and `head` are
/// offsets in the text as it is after the change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub range: Range<usize>,
    pub text: String,
    pub anchor: usize,
    pub head: usize,
}

fn line_text(buffer: &Buffer, line: usize) -> String {
    buffer
        .rope()
        .line(line)
        .chars()
        .take(buffer.line_len(line))
        .collect()
}

/// The byte index of char column `column` in `text`, or its length.
fn byte_at(text: &str, column: usize) -> usize {
    text.char_indices()
        .nth(column)
        .map_or(text.len(), |(index, _)| index)
}

fn leading_space(text: &str) -> usize {
    text.chars().take_while(|ch| ch.is_whitespace()).count()
}

/// The first and last line the selection `lo..hi` touches. A selection that ends at column 0 of
/// a later line does not touch that line.
fn touched(buffer: &Buffer, lo: usize, hi: usize) -> (usize, usize) {
    let first = buffer.offset_to_point(lo).line;
    let end = buffer.offset_to_point(hi);
    let last = if hi > lo && end.column == 0 && end.line > first {
        end.line - 1
    } else {
        end.line
    };
    (first, last)
}

/// A run of whole lines: their text without line breaks, and the break that follows each one
/// (empty after the last), so a rewrite keeps the file's own line endings.
struct Block {
    first: usize,
    start: usize,
    contents: Vec<String>,
    slots: Vec<String>,
}

impl Block {
    fn read(buffer: &Buffer, first: usize, last: usize) -> Self {
        let rope = buffer.rope();
        let mut contents = Vec::with_capacity(last - first + 1);
        let mut slots = Vec::with_capacity(last - first + 1);
        for line in first..=last {
            contents.push(line_text(buffer, line));
            if line < last {
                let content_end = rope.line_to_char(line) + buffer.line_len(line);
                slots.push(
                    rope.slice(content_end..rope.line_to_char(line + 1))
                        .to_string(),
                );
            } else {
                slots.push(String::new());
            }
        }
        Self {
            first,
            start: rope.line_to_char(first),
            contents,
            slots,
        }
    }

    fn len(&self) -> usize {
        self.contents
            .iter()
            .chain(&self.slots)
            .map(|text| text.chars().count())
            .sum()
    }

    /// The offset after the last line's text.
    fn end(&self) -> usize {
        self.start + self.len()
    }

    fn join(contents: &[String], slots: &[String]) -> String {
        let mut text = String::new();
        for (content, slot) in contents.iter().zip(slots) {
            text.push_str(content);
            text.push_str(slot);
        }
        text
    }

    /// The offset of the start of each line when the lines hold `contents`.
    fn starts(&self, contents: &[String]) -> Vec<usize> {
        let mut at = self.start;
        let mut starts = Vec::with_capacity(contents.len());
        for (content, slot) in contents.iter().zip(&self.slots) {
            starts.push(at);
            at += content.chars().count() + slot.chars().count();
        }
        starts
    }
}

/// What a rewrite did to one line, to move columns with it: `removed` chars at `col` became
/// `added` chars.
#[derive(Clone, Copy)]
struct LineChange {
    col: usize,
    removed: usize,
    added: usize,
}

impl LineChange {
    const NONE: Self = Self {
        col: 0,
        removed: 0,
        added: 0,
    };

    /// Where the column `col` of the old line is in the new one. With `push`, a column at the
    /// edit moves past what was added, so a caret stays on its char.
    fn map(self, col: usize, push: bool) -> usize {
        if col < self.col {
            col
        } else if col == self.col {
            if push { col + self.added } else { col }
        } else if col >= self.col + self.removed {
            col - self.removed + self.added
        } else {
            self.col + self.added
        }
    }
}

/// Rewrites the lines `first..=last` with `f`, which gets each line's index and text and
/// returns its new text, or `None` to keep it. `None` as a result means nothing changed.
fn rewrite(
    buffer: &Buffer,
    anchor: usize,
    head: usize,
    (first, last): (usize, usize),
    mut f: impl FnMut(usize, &str) -> Option<(String, LineChange)>,
) -> Option<Change> {
    let block = Block::read(buffer, first, last);
    let mut contents = Vec::with_capacity(block.contents.len());
    let mut changes = Vec::with_capacity(block.contents.len());
    for (index, content) in block.contents.iter().enumerate() {
        match f(index, content) {
            Some((text, change)) => {
                contents.push(text);
                changes.push(change);
            }
            None => {
                contents.push(content.clone());
                changes.push(LineChange::NONE);
            }
        }
    }
    let old_text = Block::join(&block.contents, &block.slots);
    let text = Block::join(&contents, &block.slots);
    if text == old_text {
        return None;
    }
    let starts = block.starts(&contents);
    let old_len = block.len();
    let new_len = text.chars().count();
    let push = anchor == head;
    let map = |offset: usize| {
        if offset < block.start {
            return offset;
        }
        if offset > block.end() {
            return offset - old_len + new_len;
        }
        let point = buffer.offset_to_point(offset);
        let index = (point.line - block.first).min(contents.len() - 1);
        let column = changes[index].map(point.column, push);
        starts[index] + column.min(contents[index].chars().count())
    };
    Some(Change {
        range: block.start..block.end(),
        text,
        anchor: map(anchor),
        head: map(head),
    })
}

fn is_commented(line: &str, style: CommentStyle) -> bool {
    let text = line.trim();
    match style {
        CommentStyle::Line(token) => text.starts_with(token),
        CommentStyle::Block(open, close) => {
            text.len() >= open.len() + close.len()
                && text.starts_with(open)
                && text.ends_with(close)
        }
    }
}

fn comment_line(line: &str, indent: usize, style: CommentStyle) -> (String, LineChange) {
    let at = byte_at(line, indent);
    let mut text = String::with_capacity(line.len() + 8);
    text.push_str(&line[..at]);
    let (token, added) = match style {
        CommentStyle::Line(token) | CommentStyle::Block(token, _) => (token, token.len() + 1),
    };
    text.push_str(token);
    text.push(' ');
    text.push_str(&line[at..]);
    if let CommentStyle::Block(_, close) = style {
        text.push(' ');
        text.push_str(close);
    }
    (
        text,
        LineChange {
            col: indent,
            removed: 0,
            added,
        },
    )
}

fn uncomment_line(line: &str, style: CommentStyle) -> (String, LineChange) {
    let indent = leading_space(line);
    let at = byte_at(line, indent);
    let rest = &line[at..];
    match style {
        CommentStyle::Line(token) => {
            let after = &rest[token.len()..];
            let space = usize::from(after.starts_with(' '));
            (
                format!("{}{}", &line[..at], &after[space..]),
                LineChange {
                    col: indent,
                    removed: token.len() + space,
                    added: 0,
                },
            )
        }
        CommentStyle::Block(open, close) => {
            let body = rest.trim_end();
            let trailing = &rest[body.len()..];
            let inner = &body[open.len()..body.len() - close.len()];
            let lead = usize::from(inner.starts_with(' '));
            let inner = &inner[lead..];
            let inner = inner.strip_suffix(' ').unwrap_or(inner);
            (
                format!("{}{}{}", &line[..at], inner, trailing),
                LineChange {
                    col: indent,
                    removed: open.len() + lead,
                    added: 0,
                },
            )
        }
    }
}

/// Cmd+/: comments the lines the selection touches, or uncomments them when every line that
/// has text is already commented. A block with some lines commented gets all of its lines
/// commented, so toggling twice gives back the text. Blank lines are left alone.
pub fn toggle_comment(
    buffer: &Buffer,
    anchor: usize,
    head: usize,
    style: CommentStyle,
) -> Option<Change> {
    let (first, last) = touched(buffer, anchor.min(head), anchor.max(head));
    let lines: Vec<String> = (first..=last).map(|line| line_text(buffer, line)).collect();
    let texts = || lines.iter().filter(|line| !line.trim().is_empty());
    let commenting = texts().any(|line| !is_commented(line, style));
    let indent = texts().map(|line| leading_space(line)).min()?;
    rewrite(buffer, anchor, head, (first, last), |_, line| {
        if line.trim().is_empty() {
            return None;
        }
        Some(if commenting {
            comment_line(line, indent, style)
        } else {
            uncomment_line(line, style)
        })
    })
}

/// The text one indent level adds: a tab, or the number of spaces the file already indents by.
/// The first lines of the file decide; a file with no indented line gets a tab.
pub fn indent_unit(buffer: &Buffer) -> String {
    let mut widths = [0usize; 9];
    for line in 0..buffer.line_count().min(INDENT_PROBE_LINES) {
        let mut chars = buffer.rope().line(line).chars();
        match chars.next() {
            Some('\t') => return "\t".to_owned(),
            Some(' ') => {
                let width = 1 + chars.take_while(|&ch| ch == ' ').take(16).count();
                if buffer.line_len(line) > width && width <= 8 {
                    widths[width] += 1;
                }
            }
            _ => {}
        }
    }
    match (2..=8).find(|&width| widths[width] > 0) {
        Some(width) => " ".repeat(width),
        None => "\t".to_owned(),
    }
}

/// Tab on a selection of several lines: adds one `unit` to every line with text.
pub fn indent_lines(buffer: &Buffer, anchor: usize, head: usize, unit: &str) -> Option<Change> {
    let lines = touched(buffer, anchor.min(head), anchor.max(head));
    let added = unit.chars().count();
    rewrite(buffer, anchor, head, lines, |_, line| {
        (!line.trim().is_empty()).then(|| {
            (
                format!("{unit}{line}"),
                LineChange {
                    col: 0,
                    removed: 0,
                    added,
                },
            )
        })
    })
}

/// Shift+Tab: takes one `unit` off the start of every line the selection touches (a tab, or up
/// to as many spaces as the unit is wide).
pub fn outdent_lines(buffer: &Buffer, anchor: usize, head: usize, unit: &str) -> Option<Change> {
    let lines = touched(buffer, anchor.min(head), anchor.max(head));
    let width = if unit == "\t" {
        TAB_WIDTH
    } else {
        unit.chars().count().max(1)
    };
    rewrite(buffer, anchor, head, lines, |_, line| {
        let removed = if line.starts_with('\t') {
            1
        } else {
            line.chars().take(width).take_while(|&ch| ch == ' ').count()
        };
        (removed > 0).then(|| {
            (
                line[removed..].to_owned(),
                LineChange {
                    col: 0,
                    removed,
                    added: 0,
                },
            )
        })
    })
}

/// Shift+Cmd+Up and Down: swaps the lines the selection touches with the line above or below.
/// `None` at the first line going up and at the last going down. The line breaks stay where
/// they are, so a file without a final break still has none. The selection moves with its
/// lines; one that ended at column 0 of the next line now ends at the end of the last moved
/// line.
pub fn move_lines(buffer: &Buffer, anchor: usize, head: usize, down: bool) -> Option<Change> {
    let (first, last) = touched(buffer, anchor.min(head), anchor.max(head));
    if down && last + 1 >= buffer.line_count() || !down && first == 0 {
        return None;
    }
    let (from, to) = if down {
        (first, last + 1)
    } else {
        (first - 1, last)
    };
    let block = Block::read(buffer, from, to);
    let count = block.contents.len();
    let mut contents = block.contents.clone();
    if down {
        contents.rotate_right(1);
    } else {
        contents.rotate_left(1);
    }
    let starts = block.starts(&contents);
    let after_selection =
        (last + 1 < buffer.line_count()).then(|| buffer.rope().line_to_char(last + 1));
    let map = |offset: usize| {
        if Some(offset) == after_selection && offset == anchor.max(head) {
            let new_last = if down { count - 1 } else { count - 2 };
            return starts[new_last] + contents[new_last].chars().count();
        }
        if offset < block.start || offset > block.end() {
            return offset;
        }
        let point = buffer.offset_to_point(offset);
        let old = (point.line - from).min(count - 1);
        let new = if down { old + 1 } else { old.saturating_sub(1) };
        starts[new] + point.column.min(contents[new].chars().count())
    };
    Some(Change {
        range: block.start..block.end(),
        text: Block::join(&contents, &block.slots),
        anchor: map(anchor),
        head: map(head),
    })
}

fn char_at(buffer: &Buffer, offset: usize) -> Option<char> {
    buffer.rope().get_char(offset)
}

fn closing(open: char) -> Option<char> {
    match open {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        _ => None,
    }
}

/// Enter: breaks the line and keeps its indent. After `{`, `(` or `[` the new line is one level
/// deeper, and when the matching closer follows the caret it moves to a line of its own, with
/// the caret on the empty line between.
pub fn newline(buffer: &Buffer, anchor: usize, head: usize, unit: &str) -> Change {
    let (lo, hi) = (anchor.min(head), anchor.max(head));
    let point = buffer.offset_to_point(lo);
    let line = buffer.rope().line(point.line);
    let indent: String = line
        .chars()
        .take(point.column)
        .take_while(|&ch| ch == ' ' || ch == '\t')
        .collect();
    let ending = buffer.line_ending().as_str();
    let open = line
        .chars_at(point.column)
        .reversed()
        .take(point.column)
        .find(|&ch| ch != ' ' && ch != '\t')
        .and_then(closing);
    let mut text = format!("{ending}{indent}");
    let mut caret = text.chars().count();
    if let Some(close) = open {
        text.push_str(unit);
        caret = text.chars().count();
        if char_at(buffer, hi) == Some(close) {
            text.push_str(ending);
            text.push_str(&indent);
        }
    }
    Change {
        range: lo..hi,
        text,
        anchor: lo + caret,
        head: lo + caret,
    }
}

fn is_word(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '$'
}

fn is_boundary(ch: Option<char>) -> bool {
    ch.is_none_or(|ch| ch.is_whitespace() || matches!(ch, ')' | ']' | '}' | ',' | ';' | ':' | '.'))
}

/// Typed text. `(`, `[`, `{` and quotes add their closer when the next char is a boundary (a
/// quote also needs a non-word char before it, so `don't` stays one char), wrap a selection
/// when there is one, and a closer typed in front of the same closer steps over it. Anything
/// else replaces the selection.
pub fn typed(buffer: &Buffer, anchor: usize, head: usize, text: &str) -> Change {
    let (lo, hi) = (anchor.min(head), anchor.max(head));
    let plain = || {
        let end = lo + text.chars().count();
        Change {
            range: lo..hi,
            text: text.to_owned(),
            anchor: end,
            head: end,
        }
    };
    let mut chars = text.chars();
    let (Some(ch), None) = (chars.next(), chars.next()) else {
        return plain();
    };
    let quote = matches!(ch, '"' | '\'' | '`');
    let close = if quote { Some(ch) } else { closing(ch) };
    let next = char_at(buffer, hi);
    if lo == hi && (quote || matches!(ch, ')' | ']' | '}')) && next == Some(ch) {
        return Change {
            range: lo..lo,
            text: String::new(),
            anchor: lo + 1,
            head: lo + 1,
        };
    }
    let Some(close) = close else {
        return plain();
    };
    if lo != hi {
        let selected = buffer.rope().slice(lo..hi).to_string();
        let len = hi - lo;
        let (start, end) = (lo + 1, lo + 1 + len);
        let (anchor, head) = if anchor <= head {
            (start, end)
        } else {
            (end, start)
        };
        return Change {
            range: lo..hi,
            text: format!("{ch}{selected}{close}"),
            anchor,
            head,
        };
    }
    let before = lo.checked_sub(1).and_then(|offset| char_at(buffer, offset));
    let word_before = before.is_some_and(|prev| is_word(prev) || prev == '\\' || prev == ch);
    if is_boundary(next) && !(quote && word_before) {
        return Change {
            range: lo..lo,
            text: format!("{ch}{close}"),
            anchor: lo + 1,
            head: lo + 1,
        };
    }
    plain()
}

/// The identifier chars around `offset`, if the caret touches a word.
pub fn word_at(buffer: &Buffer, offset: usize) -> Option<Range<usize>> {
    let rope = buffer.rope();
    let before = rope.chars_at(offset).reversed().take(MAX_WORD_CHARS);
    let after = rope.chars_at(offset).take(MAX_WORD_CHARS);
    let start = offset - before.take_while(|&ch| is_word(ch)).count();
    let end = offset + after.take_while(|&ch| is_word(ch)).count();
    (start < end).then_some(start..end)
}

/// The next bigger selection around `selection`: the word, then the lines it touches, then the
/// whole file. Each step must grow, so a selection that already is a word goes on to the line.
pub fn next_selection(buffer: &Buffer, selection: &Range<usize>) -> Option<Range<usize>> {
    let rope = buffer.rope();
    let lines = {
        let (first, last) = touched(buffer, selection.start, selection.end);
        let start = rope.line_to_char(first);
        start..rope.line_to_char(last) + buffer.line_len(last)
    };
    let candidates = [
        word_at(buffer, selection.start),
        Some(lines),
        Some(0..buffer.len_chars()),
    ];
    candidates.into_iter().flatten().find(|candidate| {
        candidate.start <= selection.start
            && selection.end <= candidate.end
            && candidate != selection
    })
}

/// Reads "12" or "12:5" as a 1-based line and column (column 1 when left out).
pub fn parse_line_column(input: &str) -> Option<(usize, usize)> {
    let (line, column) = input.split_once(':').unwrap_or((input, ""));
    let line = line.trim().parse().ok()?;
    let column = match column.trim() {
        "" => 1,
        column => column.parse().ok()?,
    };
    Some((line, column))
}

/// The offset of a 1-based line and column. A line past the end is the last line, and a column
/// past the end of its line is the end of the line.
pub fn go_to(buffer: &Buffer, line: usize, column: usize) -> usize {
    let line = line.clamp(1, buffer.line_count()) - 1;
    buffer.point_to_offset(Point::new(line, column.max(1) - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLASHES: CommentStyle = CommentStyle::Line("//");

    /// Applies a change to the text of `buffer` and returns the text and the selection.
    fn apply(buffer: &mut Buffer, change: Change) -> (String, usize, usize) {
        buffer.edit(change.range, &change.text);
        (buffer.rope().to_string(), change.anchor, change.head)
    }

    fn run(
        text: &str,
        anchor: usize,
        head: usize,
        f: impl Fn(&Buffer, usize, usize) -> Option<Change>,
    ) -> Option<(String, usize, usize)> {
        let mut buffer = Buffer::new(text);
        let change = f(&buffer, anchor, head)?;
        Some(apply(&mut buffer, change))
    }

    fn toggle(text: &str, anchor: usize, head: usize) -> Option<(String, usize, usize)> {
        run(text, anchor, head, |buffer, anchor, head| {
            toggle_comment(buffer, anchor, head, SLASHES)
        })
    }

    #[test]
    fn comment_toggle_on_a_mixed_block_comments_every_line_and_round_trips() {
        let text = "a();\n  // b();\n  c();\n\n  d();";
        let (commented, anchor, head) = toggle(text, 0, text.chars().count()).unwrap();
        // The common indent is 0, the blank line stays blank, and the line that was
        // already commented gets a second comment so that toggling back restores it.
        assert_eq!(commented, "// a();\n//   // b();\n//   c();\n\n//   d();");
        assert_eq!(anchor, 0);
        assert_eq!(head, commented.chars().count());

        let (restored, ..) = toggle(&commented, 0, head).unwrap();
        assert_eq!(restored, text);
    }

    #[test]
    fn comment_toggle_uncomments_when_every_line_is_commented() {
        let text = "  // a\n\n  //b\n  // c";
        let (result, ..) = toggle(text, 0, text.chars().count()).unwrap();
        assert_eq!(result, "  a\n\n  b\n  c");
    }

    #[test]
    fn comment_toggle_inserts_at_the_common_indent_and_keeps_the_caret_on_its_char() {
        let text = "    a;\n      b;";
        // Caret on the `b` of line 1: 7 chars of line 0 and its break, then 6 of indent.
        let caret = 7 + 6;
        let (result, anchor, head) = toggle(text, 0, caret).unwrap();
        assert_eq!(result, "    // a;\n    //   b;");
        assert_eq!((anchor, head), (0, caret + 6));
        // A selection ending in the second line's indent only shifts with the first line.
        let (_, anchor, _) = toggle(text, 8, 0).unwrap();
        assert_eq!(anchor, 8 + 3);
        // Without a selection the caret stays on `b` and only its line is changed.
        let (result, anchor, head) = toggle(text, caret, caret).unwrap();
        assert_eq!(result, "    a;\n      // b;");
        assert_eq!((anchor, head), (caret + 3, caret + 3));
    }

    #[test]
    fn comment_toggle_skips_the_line_a_selection_ends_on_at_column_zero() {
        let (result, ..) = toggle("a\nb\nc", 0, 4).unwrap();
        assert_eq!(result, "// a\n// b\nc");
    }

    #[test]
    fn comment_toggle_on_blank_lines_does_nothing() {
        assert_eq!(toggle("\n  \n", 0, 4), None);
    }

    #[test]
    fn comment_toggle_keeps_crlf_line_breaks() {
        let (result, ..) = toggle("a\r\nb\r\nc", 0, 7).unwrap();
        assert_eq!(result, "// a\r\n// b\r\n// c");
    }

    #[test]
    fn block_comments_wrap_each_line_and_unwrap_it_again() {
        let style = CommentStyle::Block("/*", "*/");
        let text = "a { b: c }\n  d { e: f }";
        let mut buffer = Buffer::new(text);
        let change = toggle_comment(&buffer, 0, text.chars().count(), style).unwrap();
        let (wrapped, _, head) = apply(&mut buffer, change);
        assert_eq!(wrapped, "/* a { b: c } */\n/*   d { e: f } */");
        let change = toggle_comment(&buffer, 0, head, style).unwrap();
        let (restored, ..) = apply(&mut buffer, change);
        assert_eq!(restored, text);
    }

    #[test]
    fn languages_have_a_comment_style_but_json() {
        assert_eq!(
            storm_syntax::Language::TypeScript.comment_style(),
            Some(SLASHES)
        );
        assert_eq!(storm_syntax::Language::Tsx.comment_style(), Some(SLASHES));
        assert_eq!(
            storm_syntax::Language::JavaScript.comment_style(),
            Some(SLASHES)
        );
        assert_eq!(
            storm_syntax::Language::Css.comment_style(),
            Some(CommentStyle::Block("/*", "*/"))
        );
        assert_eq!(storm_syntax::Language::Json.comment_style(), None);
    }

    fn mv(text: &str, anchor: usize, head: usize, down: bool) -> Option<(String, usize, usize)> {
        run(text, anchor, head, |buffer, anchor, head| {
            move_lines(buffer, anchor, head, down)
        })
    }

    #[test]
    fn move_line_swaps_with_its_neighbor_and_the_caret_follows() {
        assert_eq!(
            mv("one\ntwo\nthree", 5, 5, false),
            Some(("two\none\nthree".into(), 1, 1))
        );
        assert_eq!(
            mv("one\ntwo\nthree", 5, 5, true),
            Some(("one\nthree\ntwo".into(), 11, 11))
        );
    }

    #[test]
    fn move_line_does_nothing_at_the_first_line_up_and_the_last_line_down() {
        assert_eq!(mv("one\ntwo", 1, 1, false), None);
        assert_eq!(mv("one\ntwo", 5, 5, true), None);
        assert_eq!(mv("only", 2, 2, true), None);
        // A selection that touches the first line cannot move up either.
        assert_eq!(mv("one\ntwo\nthree", 2, 6, false), None);
    }

    #[test]
    fn move_line_keeps_the_missing_final_break_and_crlf() {
        // The last line has no break: it stays without one.
        assert_eq!(mv("a\nb", 0, 0, true), Some(("b\na".into(), 2, 2)));
        assert_eq!(
            mv("a\r\nb\r\nc", 3, 3, false),
            Some(("b\r\na\r\nc".into(), 0, 0))
        );
    }

    #[test]
    fn move_line_moves_every_selected_line() {
        // Lines 1 and 2 selected, moving down past line 3.
        let result = mv("a\nb\nc\nd", 2, 5, true).unwrap();
        assert_eq!(result.0, "a\nd\nb\nc");
        assert_eq!((result.1, result.2), (4, 7));
        // A selection that ends at column 0 of the next line moves the lines before it.
        let result = mv("a\nb\nc\nd", 0, 4, true).unwrap();
        assert_eq!(result.0, "c\na\nb\nd");
        assert_eq!(result.1, 2);
        assert_eq!(result.2, 5);
    }

    fn indent(
        text: &str,
        anchor: usize,
        head: usize,
        unit: &str,
    ) -> Option<(String, usize, usize)> {
        run(text, anchor, head, |buffer, anchor, head| {
            indent_lines(buffer, anchor, head, unit)
        })
    }

    fn outdent(
        text: &str,
        anchor: usize,
        head: usize,
        unit: &str,
    ) -> Option<(String, usize, usize)> {
        run(text, anchor, head, |buffer, anchor, head| {
            outdent_lines(buffer, anchor, head, unit)
        })
    }

    #[test]
    fn indent_of_a_selection_ending_at_column_zero_leaves_the_last_line_alone() {
        // From the start of line 0 to column 0 of line 2.
        let (result, anchor, head) = indent("a\nb\nc", 0, 4, "\t").unwrap();
        assert_eq!(result, "\ta\n\tb\nc");
        assert_eq!(anchor, 0);
        assert_eq!(head, 6);
    }

    #[test]
    fn indent_skips_blank_lines_and_moves_the_selection_with_the_text() {
        let (result, anchor, head) = indent("ab\n\ncd", 1, 6, "  ").unwrap();
        assert_eq!(result, "  ab\n\n  cd");
        assert_eq!(anchor, 3);
        assert_eq!(head, 10);
    }

    #[test]
    fn outdent_takes_one_level_off_every_touched_line() {
        let (result, ..) = outdent("\t\ta\n  b\nc", 0, 9, "\t").unwrap();
        assert_eq!(result, "\ta\nb\nc");
        // With a unit of four spaces, six spaces lose four and two lose two.
        let (result, ..) = outdent("      a\n  b", 0, 11, "    ").unwrap();
        assert_eq!(result, "  a\nb");
        assert_eq!(outdent("a\nb", 0, 3, "\t"), None);
    }

    #[test]
    fn the_indent_unit_follows_the_file() {
        assert_eq!(indent_unit(&Buffer::new("a\nb")), "\t");
        assert_eq!(indent_unit(&Buffer::new("a {\n\tb\n}")), "\t");
        assert_eq!(indent_unit(&Buffer::new("a {\n  b\n}")), "  ");
        // The one-space lines of a doc comment do not count.
        let text = "/**\n * doc\n */\nfn {\n    b\n}";
        assert_eq!(indent_unit(&Buffer::new(text)), "    ");
    }

    fn enter(text: &str, at: usize) -> (String, usize) {
        let mut buffer = Buffer::new(text);
        let change = newline(&buffer, at, at, "  ");
        let (text, _, head) = apply(&mut buffer, change);
        (text, head)
    }

    #[test]
    fn enter_keeps_the_indent_of_the_line() {
        assert_eq!(enter("  foo();", 8), ("  foo();\n  ".into(), 11));
        // In the middle of the indent only the part before the caret is kept.
        assert_eq!(enter("    x", 2), ("  \n  ".to_owned() + "  x", 5));
        assert_eq!(enter("foo", 3), ("foo\n".into(), 4));
    }

    #[test]
    fn enter_after_an_opener_adds_a_level() {
        assert_eq!(enter("if (a) {", 8), ("if (a) {\n  ".into(), 11));
        assert_eq!(enter("  f(", 4), ("  f(\n    ".into(), 9));
        assert_eq!(enter("x = [ ", 6), ("x = [ \n  ".into(), 9));
    }

    #[test]
    fn enter_between_a_pair_puts_the_closer_on_its_own_line() {
        assert_eq!(enter("  {}", 3), ("  {\n    \n  }".into(), 8));
        assert_eq!(enter("f()", 2), ("f(\n  \n)".into(), 5));
        // A closer that does not match the opener stays where it is.
        assert_eq!(enter("{)", 1), ("{\n  )".into(), 4));
    }

    #[test]
    fn enter_uses_the_line_ending_of_the_file() {
        let mut buffer = Buffer::new("{}\r\nx");
        let change = newline(&buffer, 1, 1, "\t");
        let (text, _, head) = apply(&mut buffer, change);
        assert_eq!(text, "{\r\n\t\r\n}\r\nx");
        assert_eq!(head, 4);
    }

    fn type_text(
        text: &str,
        anchor: usize,
        head: usize,
        typed_text: &str,
    ) -> (String, usize, usize) {
        let mut buffer = Buffer::new(text);
        let change = typed(&buffer, anchor, head, typed_text);
        apply(&mut buffer, change)
    }

    #[test]
    fn typing_an_opener_adds_its_closer() {
        assert_eq!(type_text("", 0, 0, "("), ("()".into(), 1, 1));
        assert_eq!(type_text("a ", 2, 2, "["), ("a []".into(), 3, 3));
        assert_eq!(type_text("f(", 2, 2, "{"), ("f({}".into(), 3, 3));
        assert_eq!(type_text("x = ", 4, 4, "`"), ("x = ``".into(), 5, 5));
        assert_eq!(type_text("f()", 2, 2, "\""), ("f(\"\")".into(), 3, 3));
    }

    #[test]
    fn typing_an_opener_before_a_word_adds_nothing() {
        assert_eq!(type_text("abc", 0, 0, "("), ("(abc".into(), 1, 1));
        assert_eq!(type_text("don", 3, 3, "'"), ("don'".into(), 4, 4));
        assert_eq!(type_text("\"\"", 2, 2, "\""), ("\"\"\"".into(), 3, 3));
    }

    #[test]
    fn typing_a_closer_steps_over_the_same_closer() {
        assert_eq!(type_text("f()", 2, 2, ")"), ("f()".into(), 3, 3));
        assert_eq!(type_text("[]", 1, 1, "]"), ("[]".into(), 2, 2));
        assert_eq!(type_text("\"a\"", 2, 2, "\""), ("\"a\"".into(), 3, 3));
        // A closer with no closer after it is typed.
        assert_eq!(type_text("f(", 2, 2, ")"), ("f()".into(), 3, 3));
    }

    #[test]
    fn auto_close_skips_the_closer_inside_a_string() {
        // The caret is before the `)` that is inside the string.
        let text = "log(\"(x)\")";
        let (result, anchor, head) = type_text(text, 7, 7, ")");
        assert_eq!(result, text);
        assert_eq!((anchor, head), (8, 8));
        // And the closing quote of that string is stepped over too.
        let (result, anchor, _) = type_text(text, 8, 8, "\"");
        assert_eq!(result, text);
        assert_eq!(anchor, 9);
    }

    #[test]
    fn typing_an_opener_over_a_selection_wraps_it() {
        assert_eq!(type_text("a bc d", 2, 4, "("), ("a (bc) d".into(), 3, 5));
        // The direction of the selection is kept.
        assert_eq!(type_text("a bc d", 4, 2, "'"), ("a 'bc' d".into(), 5, 3));
        // Other text replaces the selection.
        assert_eq!(type_text("a bc d", 2, 4, "x"), ("a x d".into(), 3, 3));
        assert_eq!(type_text("ab", 1, 1, "xy"), ("axyb".into(), 3, 3));
    }

    #[test]
    fn selection_grows_from_word_to_line_to_file() {
        let buffer = Buffer::new("foo bar\n  baz_qux(1)\nlast");
        // Caret inside `baz_qux`.
        let word = next_selection(&buffer, &(12..12)).unwrap();
        assert_eq!(word, 10..17);
        let line = next_selection(&buffer, &word).unwrap();
        assert_eq!(line, 8..20);
        let file = next_selection(&buffer, &line).unwrap();
        assert_eq!(file, 0..buffer.len_chars());
        assert_eq!(next_selection(&buffer, &file), None);
    }

    #[test]
    fn selection_growth_on_a_caret_off_a_word_goes_to_the_line() {
        let buffer = Buffer::new("a  b\nc");
        assert_eq!(next_selection(&buffer, &(2..2)), Some(0..4));
        // A selection over several lines grows to whole lines, then the file.
        let buffer = Buffer::new("ab\ncd\nef");
        assert_eq!(next_selection(&buffer, &(1..4)), Some(0..5));
        assert_eq!(next_selection(&buffer, &(0..5)), Some(0..8));
    }

    #[test]
    fn a_word_search_is_bounded_on_a_huge_identifier() {
        let buffer = Buffer::new(&"a".repeat(1_000_000));
        let word = word_at(&buffer, 500_000).unwrap();
        assert_eq!(word.len(), 2 * MAX_WORD_CHARS);
    }

    #[test]
    fn line_and_column_are_parsed_one_based() {
        assert_eq!(parse_line_column("12"), Some((12, 1)));
        assert_eq!(parse_line_column("12:5"), Some((12, 5)));
        assert_eq!(parse_line_column(" 3 : 7 "), Some((3, 7)));
        assert_eq!(parse_line_column("4:"), Some((4, 1)));
        assert_eq!(parse_line_column(""), None);
        assert_eq!(parse_line_column(":5"), None);
        assert_eq!(parse_line_column("a"), None);
    }

    #[test]
    fn moving_up_keeps_a_selection_ending_at_column_zero_on_its_moved_lines() {
        let result = run("a\nbb\nccc\nd", 2, 9, |buffer, anchor, head| {
            move_lines(buffer, anchor, head, false)
        })
        .unwrap();
        assert_eq!(result, ("bb\nccc\na\nd".into(), 0, 6));
    }

    #[test]
    fn go_to_a_line_past_the_end_lands_on_the_last_line() {
        let buffer = Buffer::new("one\ntwo\nthree");
        assert_eq!(go_to(&buffer, 1, 1), 0);
        assert_eq!(go_to(&buffer, 2, 3), 6);
        assert_eq!(go_to(&buffer, 3, 99), 13);
        assert_eq!(go_to(&buffer, 99, 1), 8);
        assert_eq!(go_to(&buffer, 99, 3), 10);
        assert_eq!(go_to(&buffer, 0, 0), 0);
        // Text that ends in a break has an empty last line.
        let buffer = Buffer::new("a\n");
        assert_eq!(go_to(&buffer, 50, 4), 2);
    }
}
