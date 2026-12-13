use proptest::prelude::*;
use storm_buffer::{Buffer, Point};

#[derive(Clone, Debug)]
enum Op {
    Edit {
        start: usize,
        len: usize,
        text: String,
    },
    StartGroup,
    EndGroup,
}

fn text() -> impl Strategy<Value = String> {
    proptest::collection::vec(
        prop_oneof!["a", "Z", " ", "\n", "\r\n", "\r", "\u{e9}", "\u{1f600}"],
        0..12,
    )
    .prop_map(|parts| parts.concat())
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        6 => (any::<usize>(), 0..6usize, text())
            .prop_map(|(start, len, text)| Op::Edit { start, len, text }),
        1 => Just(Op::StartGroup),
        1 => Just(Op::EndGroup),
    ]
}

fn char_range(model: &str, start: usize, len: usize) -> (usize, usize) {
    let count = model.chars().count();
    let start = if count == 0 { 0 } else { start % (count + 1) };
    (start, (start + len).min(count))
}

fn byte_index(model: &str, chars: usize) -> usize {
    model
        .char_indices()
        .nth(chars)
        .map_or(model.len(), |(index, _)| index)
}

proptest! {
    #[test]
    fn edits_match_a_string_and_undo_redo_round_trip(
        initial in text(),
        ops in proptest::collection::vec(op(), 0..40),
    ) {
        let mut buffer = Buffer::new(&initial);
        let mut model = initial.clone();
        let mut history = vec![initial];
        let mut group_depth = 0usize;
        let mut group_has_edit = false;
        for op in &ops {
            match op {
                Op::Edit { start, len, text } => {
                    let (start, end) = char_range(&model, *start, *len);
                    let range = buffer.edit(start..end, text);
                    prop_assert_eq!(range, start..start + text.chars().count());
                    let (from, to) = (byte_index(&model, start), byte_index(&model, end));
                    model.replace_range(from..to, text);
                    if from != to || !text.is_empty() {
                        if group_depth == 0 || !group_has_edit {
                            history.push(model.clone());
                        } else {
                            *history.last_mut().unwrap() = model.clone();
                        }
                        group_has_edit = true;
                    }
                }
                Op::StartGroup => {
                    buffer.start_group();
                    if group_depth == 0 {
                        group_has_edit = false;
                    }
                    group_depth += 1;
                }
                Op::EndGroup => {
                    buffer.end_group();
                    group_depth = group_depth.saturating_sub(1);
                }
            }
            prop_assert_eq!(buffer.rope().to_string(), model.clone());
        }

        for expected in history.iter().rev().skip(1) {
            prop_assert!(buffer.undo().is_some());
            prop_assert_eq!(buffer.rope().to_string(), expected.as_str());
        }
        prop_assert_eq!(buffer.undo(), None);
        prop_assert!(!buffer.is_modified());
        for expected in history.iter().skip(1) {
            prop_assert!(buffer.redo().is_some());
            prop_assert_eq!(buffer.rope().to_string(), expected.as_str());
        }
        prop_assert_eq!(buffer.redo(), None);
    }

    #[test]
    fn points_and_offsets_round_trip(content in text()) {
        let buffer = Buffer::new(&content);
        let chars: Vec<char> = content.chars().collect();
        for offset in 0..=chars.len() {
            let inside_crlf = offset > 0
                && chars[offset - 1] == '\r'
                && chars.get(offset) == Some(&'\n');
            if inside_crlf {
                continue;
            }
            let point = buffer.offset_to_point(offset);
            prop_assert!(point.column <= buffer.line_len(point.line));
            prop_assert_eq!(buffer.point_to_offset(point), offset);
        }
        for line in 0..buffer.line_count() {
            for column in 0..=buffer.line_len(line) + 2 {
                let offset = buffer.point_to_offset(Point::new(line, column));
                let expected = Point::new(line, column.min(buffer.line_len(line)));
                prop_assert_eq!(buffer.offset_to_point(offset), expected);
            }
        }
    }

    #[test]
    fn bytes_survive_a_load_and_write(content in text(), bom in any::<bool>()) {
        let bytes = if bom { format!("\u{feff}{content}") } else { content };
        let buffer = Buffer::from_bytes(bytes.as_bytes()).unwrap();
        let mut written = Vec::new();
        buffer.write_to(&mut written).unwrap();
        prop_assert_eq!(written, bytes.as_bytes());
        let streamed = Buffer::from_reader(bytes.as_bytes()).unwrap();
        prop_assert_eq!(streamed.rope().to_string(), buffer.rope().to_string());
    }
}
