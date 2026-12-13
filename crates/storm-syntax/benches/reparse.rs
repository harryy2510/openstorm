//! Reparse time after one keystroke in a 5,000-line TypeScript file, and the time to read the
//! highlight spans of 60 visible lines afterwards. Run with `cargo bench -p storm-syntax`.
//! Prints one JSON line so the perf harness can record it.

use std::time::Instant;

use storm_syntax::{Language, Point, SyntaxTree, TextEdit};

const LINES: usize = 5_000;
const VISIBLE_LINES: usize = 60;
const KEYSTROKES: usize = 51;

fn sample(lines: usize) -> String {
    let mut text = String::new();
    for i in 0..lines {
        if i % 4 == 3 {
            text.push_str(&format!(
                "export function f{i}(a: number, b: string): Promise<void> {{ return g(a + {i}, `x${{b}}`); }}\n"
            ));
        } else {
            text.push_str(&format!(
                "export const value{i}: number = {i}; // comment {i}\n"
            ));
        }
    }
    text
}

fn micros(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1_000_000.0
}

fn median(samples: &mut [f64]) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

fn main() {
    let mut text = sample(LINES);
    let bytes = text.len();
    let mut tree = SyntaxTree::new(Language::TypeScript).unwrap();

    let start = Instant::now();
    tree.parse(text.as_str()).unwrap();
    let full_parse_ms = micros(start) / 1000.0;
    assert!(!tree.has_errors());

    // The keystroke goes into the identifier on the middle line, which is a `const` line.
    let line = LINES / 2 - LINES / 2 % 4;
    let line_start: usize = text.split_inclusive('\n').take(line).map(str::len).sum();
    let at = line_start + "export const value".len();
    let point = Point::new(line, "export const value".len());
    let after = Point::new(line, "export const value".len() + 1);

    // Alternate typing a char and deleting it, so the text returns to its start every two
    // keystrokes and every sample is one keystroke.
    let mut reparse_us = Vec::with_capacity(KEYSTROKES);
    for i in 0..KEYSTROKES {
        let typing = i % 2 == 0;
        let edit = if typing {
            TextEdit::new(at, at, point, point, "x")
        } else {
            TextEdit::new(at, at + 1, point, after, "")
        };
        if typing {
            text.insert(at, 'x');
        } else {
            text.remove(at);
        }
        let start = Instant::now();
        tree.edit(&edit);
        let changed = tree.reparse(&text).unwrap();
        reparse_us.push(micros(start));
        assert!(!changed.is_empty());
    }
    assert_eq!(
        text.len(),
        bytes + 1,
        "an odd count ends after a typed char"
    );

    let window_start = line_start;
    let window_end = window_start
        + text[window_start..]
            .split_inclusive('\n')
            .take(VISIBLE_LINES)
            .map(str::len)
            .sum::<usize>();
    let mut highlight_us = Vec::with_capacity(KEYSTROKES);
    let mut spans = 0;
    for _ in 0..KEYSTROKES {
        let start = Instant::now();
        let result = tree.highlights(&text, window_start..window_end);
        highlight_us.push(micros(start));
        spans = result.len();
    }
    assert!(spans > VISIBLE_LINES);

    let max_reparse = reparse_us.iter().copied().fold(0.0, f64::max);
    println!(
        "{{\"bench\":\"syntax_reparse\",\"lines\":{LINES},\"bytes\":{bytes},\"full_parse_ms\":{full_parse_ms:.1},\"median_reparse_us\":{:.0},\"max_reparse_us\":{max_reparse:.0},\"median_highlight_60_lines_us\":{:.0},\"spans\":{spans}}}",
        median(&mut reparse_us),
        median(&mut highlight_us),
    );
}
