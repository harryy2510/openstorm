//! Caret motion and line edits as plain functions over a [`Buffer`], so the
//! keymap can be tested without a window. Offsets and columns count chars.
//! Every walk stops at the first boundary, so cost follows the distance
//! moved and not the size of the file.

use std::ops::Range;

use storm_buffer::{Buffer, Point};

/// Where a caret motion goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    Up,
    Down,
    WordLeft,
    WordRight,
    LineStart,
    LineEnd,
    FileStart,
    FileEnd,
}

/// The offset one char before `offset`. A CRLF pair counts as one char.
pub fn prev_char(buffer: &Buffer, offset: usize) -> usize {
    let rope = buffer.rope();
    if offset >= 2 && rope.char(offset - 1) == '\n' && rope.char(offset - 2) == '\r' {
        offset - 2
    } else {
        offset.saturating_sub(1)
    }
}

/// The offset one char after `offset`. A CRLF pair counts as one char.
pub fn next_char(buffer: &Buffer, offset: usize) -> usize {
    let rope = buffer.rope();
    let len = buffer.len_chars();
    if offset >= len {
        return len;
    }
    if rope.char(offset) == '\r' && rope.get_char(offset + 1) == Some('\n') {
        offset + 2
    } else {
        offset + 1
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    Word,
    Other,
}

fn class(ch: char) -> Class {
    if ch.is_whitespace() {
        Class::Space
    } else if ch.is_alphanumeric() || ch == '_' {
        Class::Word
    } else {
        Class::Other
    }
}

/// The start of the word before `offset`: spaces are skipped, then one run
/// of word chars or of punctuation.
pub fn word_left(buffer: &Buffer, offset: usize) -> usize {
    let mut chars = buffer.rope().chars_at(offset);
    chars.reverse();
    let mut position = offset;
    let mut run = None;
    for ch in chars {
        let class = class(ch);
        match run {
            None if class == Class::Space => {}
            None => run = Some(class),
            Some(run) if run != class => break,
            Some(_) => {}
        }
        position -= 1;
    }
    position
}

/// The end of the word after `offset`: spaces are skipped, then one run of
/// word chars or of punctuation.
pub fn word_right(buffer: &Buffer, offset: usize) -> usize {
    let mut position = offset;
    let mut run = None;
    for ch in buffer.rope().chars_at(offset) {
        let class = class(ch);
        match run {
            None if class == Class::Space => {}
            None => run = Some(class),
            Some(run) if run != class => break,
            Some(_) => {}
        }
        position += 1;
    }
    position
}

pub fn line_start(buffer: &Buffer, offset: usize) -> usize {
    buffer
        .rope()
        .line_to_char(buffer.offset_to_point(offset).line)
}

pub fn line_end(buffer: &Buffer, offset: usize) -> usize {
    let line = buffer.offset_to_point(offset).line;
    buffer.rope().line_to_char(line) + buffer.line_len(line)
}

/// The offset on the line above or below `offset` at char column `goal`,
/// clamped to that line. On the first line, up goes to the start of the
/// text; on the last line, down goes to its end.
pub fn vertical(buffer: &Buffer, offset: usize, goal: usize, down: bool) -> usize {
    let line = buffer.offset_to_point(offset).line;
    if down {
        if line + 1 >= buffer.line_count() {
            return buffer.len_chars();
        }
        buffer.point_to_offset(Point::new(line + 1, goal))
    } else {
        if line == 0 {
            return 0;
        }
        buffer.point_to_offset(Point::new(line - 1, goal))
    }
}

/// Where `motion` takes a caret at `offset`. `goal` is the char column that
/// up and down aim for.
pub fn target(buffer: &Buffer, offset: usize, goal: usize, motion: Motion) -> usize {
    match motion {
        Motion::Left => prev_char(buffer, offset),
        Motion::Right => next_char(buffer, offset),
        Motion::Up => vertical(buffer, offset, goal, false),
        Motion::Down => vertical(buffer, offset, goal, true),
        Motion::WordLeft => word_left(buffer, offset),
        Motion::WordRight => word_right(buffer, offset),
        Motion::LineStart => line_start(buffer, offset),
        Motion::LineEnd => line_end(buffer, offset),
        Motion::FileStart => 0,
        Motion::FileEnd => buffer.len_chars(),
    }
}

/// An insertion that duplicates text, and the selection to leave behind.
#[derive(Debug, PartialEq, Eq)]
pub struct Duplicate {
    pub at: usize,
    pub text: String,
    pub anchor: usize,
    pub head: usize,
}

/// Duplicates the selection after itself and selects the copy, or with no
/// selection duplicates the caret's line below it and puts the caret on the
/// copy at the same column.
pub fn duplicate(buffer: &Buffer, selection: &Range<usize>, head: usize) -> Duplicate {
    let rope = buffer.rope();
    if !selection.is_empty() {
        let text = rope.slice(selection.clone()).to_string();
        let len = selection.len();
        return Duplicate {
            at: selection.end,
            text,
            anchor: selection.end,
            head: selection.end + len,
        };
    }
    let line = buffer.offset_to_point(head).line;
    let start = rope.line_to_char(line);
    let last = line + 1 >= buffer.line_count();
    let end = if last {
        buffer.len_chars()
    } else {
        rope.line_to_char(line + 1)
    };
    let body = rope.slice(start..end).to_string();
    let (text, copy_start) = if last {
        // The last line has no break after it: put one before the copy.
        let ending = buffer.line_ending().as_str();
        (format!("{ending}{body}"), end + ending.chars().count())
    } else {
        (body, end)
    };
    let caret = copy_start + (head - start);
    Duplicate {
        at: end,
        text,
        anchor: caret,
        head: caret,
    }
}

/// The range that removes every line the selection touches, with its line
/// breaks, and the line the caret lands on. A selection that ends at the
/// start of a line does not touch that line. When the range reaches the end
/// of the text, the break before it goes too, so no empty line is left.
pub fn delete_lines(buffer: &Buffer, selection: &Range<usize>) -> (Range<usize>, usize) {
    let rope = buffer.rope();
    let first = buffer.offset_to_point(selection.start).line;
    let mut last = buffer.offset_to_point(selection.end).line;
    if last > first && selection.end == rope.line_to_char(last) {
        last -= 1;
    }
    let mut start = rope.line_to_char(first);
    let end = if last + 1 < buffer.line_count() {
        rope.line_to_char(last + 1)
    } else {
        if first > 0 {
            start = prev_char(buffer, start);
        }
        buffer.len_chars()
    };
    (start..end, first)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer(text: &str) -> Buffer {
        Buffer::new(text)
    }

    #[test]
    fn crlf_is_one_step() {
        let buffer = buffer("a\r\nb");
        assert_eq!(next_char(&buffer, 1), 3);
        assert_eq!(prev_char(&buffer, 3), 1);
        assert_eq!(next_char(&buffer, 0), 1);
        assert_eq!(prev_char(&buffer, 0), 0);
        assert_eq!(next_char(&buffer, 4), 4);
    }

    #[test]
    fn words_skip_spaces_then_one_run() {
        let buffer = buffer("foo_bar  baz.qux");
        assert_eq!(word_right(&buffer, 0), 7);
        assert_eq!(word_right(&buffer, 7), 12);
        assert_eq!(word_right(&buffer, 12), 13);
        assert_eq!(word_right(&buffer, 13), 16);
        assert_eq!(word_right(&buffer, 16), 16);
        assert_eq!(word_left(&buffer, 16), 13);
        assert_eq!(word_left(&buffer, 13), 12);
        assert_eq!(word_left(&buffer, 12), 9);
        assert_eq!(word_left(&buffer, 9), 0);
        assert_eq!(word_left(&buffer, 0), 0);
    }

    #[test]
    fn line_ends_and_vertical_moves() {
        let buffer = buffer("abc\n\nlonger line");
        assert_eq!(line_start(&buffer, 2), 0);
        assert_eq!(line_end(&buffer, 2), 3);
        assert_eq!(line_start(&buffer, 4), 4);
        assert_eq!(line_end(&buffer, 4), 4);
        assert_eq!(line_end(&buffer, 8), 16);
        // Down from column 2 through the empty line keeps aiming at column 2.
        assert_eq!(vertical(&buffer, 2, 2, true), 4);
        assert_eq!(vertical(&buffer, 4, 2, true), 7);
        assert_eq!(vertical(&buffer, 7, 2, false), 4);
        assert_eq!(vertical(&buffer, 4, 2, false), 2);
        assert_eq!(vertical(&buffer, 2, 2, false), 0);
        assert_eq!(vertical(&buffer, 8, 3, true), 16);
    }

    #[test]
    fn duplicates_a_line_or_a_selection() {
        let buffer = buffer("ab\ncd");
        let copy = duplicate(&buffer, &(1..1), 1);
        assert_eq!(
            copy,
            Duplicate {
                at: 3,
                text: "ab\n".into(),
                anchor: 4,
                head: 4
            }
        );
        // The last line has no break: one is added before the copy.
        let copy = duplicate(&buffer, &(4..4), 4);
        assert_eq!(
            copy,
            Duplicate {
                at: 5,
                text: "\ncd".into(),
                anchor: 7,
                head: 7
            }
        );
        let copy = duplicate(&buffer, &(1..4), 4);
        assert_eq!(
            copy,
            Duplicate {
                at: 4,
                text: "b\nc".into(),
                anchor: 4,
                head: 7
            }
        );
    }

    #[test]
    fn deletes_whole_lines() {
        let three = buffer("one\ntwo\nthree");
        assert_eq!(delete_lines(&three, &(5..5)), (4..8, 1));
        assert_eq!(delete_lines(&three, &(0..0)), (0..4, 0));
        // The last line takes the break before it.
        assert_eq!(delete_lines(&three, &(10..10)), (7..13, 2));
        // A selection that ends at a line start leaves that line alone.
        assert_eq!(delete_lines(&three, &(1..8)), (0..8, 0));
        assert_eq!(delete_lines(&three, &(1..9)), (0..13, 0));
        let single = buffer("only");
        assert_eq!(delete_lines(&single, &(2..2)), (0..4, 0));
        let empty_last = buffer("a\n");
        assert_eq!(delete_lines(&empty_last, &(2..2)), (1..2, 1));
    }
}
