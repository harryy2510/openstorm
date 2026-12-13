//! Time from one keystroke to new highlight spans in a 5,000-line TypeScript file, as the editor
//! runs it: the main-thread part (the edit record and the job request), and the whole path
//! including the reparse and the spans of the visible lines, which the editor runs on a
//! background executor. Run with `cargo bench -p storm-editor`. Prints one JSON line so the perf
//! harness can record it.

use std::time::Instant;

use storm_buffer::{Buffer, Point};
use storm_editor::highlight::{Highlighter, text_edit};
use storm_syntax::{Language, TokenKind};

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
    let mut buffer = Buffer::new(&sample(LINES));
    let bytes = buffer.rope().len_bytes();
    let mut highlighter = Highlighter::new(Language::TypeScript);

    // The keystroke goes into the identifier on the middle line, which is a `const` line.
    let line = LINES / 2 - LINES / 2 % 4;
    let visible = line..line + VISIBLE_LINES;
    let at = buffer.point_to_offset(Point::new(line, "export const value".len()));

    let start = Instant::now();
    let job = highlighter
        .request(buffer.rope(), visible.clone())
        .expect("a new highlighter needs a job");
    assert!(highlighter.finish(job.run()));
    let first_job_ms = micros(start) / 1000.0;
    assert!(
        highlighter
            .spans()
            .iter()
            .any(|span| span.kind == TokenKind::Keyword)
    );

    // Alternate typing a char and deleting it, so the text returns to its start every two
    // keystrokes and every sample is one keystroke.
    let mut main_us = Vec::with_capacity(KEYSTROKES);
    let mut total_us = Vec::with_capacity(KEYSTROKES);
    for i in 0..KEYSTROKES {
        let (range, text) = if i % 2 == 0 {
            (at..at, "x")
        } else {
            (at..at + 1, "")
        };
        let start = Instant::now();
        highlighter.record_edit(text_edit(buffer.rope(), range.clone(), text));
        let recorded = micros(start);
        buffer.edit(range, text);

        let requested = Instant::now();
        let job = highlighter
            .request(buffer.rope(), visible.clone())
            .expect("an edit needs a job");
        main_us.push(recorded + micros(requested));

        let output = job.run();
        assert!(
            highlighter.finish(output),
            "the result is for the latest text"
        );
        total_us.push(micros(start));
    }
    assert_eq!(buffer.rope().len_bytes(), bytes + 1);
    assert_eq!(highlighter.dropped(), 0);
    let spans = highlighter.spans().len();
    assert!(spans > VISIBLE_LINES);

    let max_total = total_us.iter().copied().fold(0.0, f64::max);
    println!(
        "{{\"bench\":\"editor_highlight\",\"lines\":{LINES},\"bytes\":{bytes},\"first_job_ms\":{first_job_ms:.1},\"median_main_thread_us\":{:.0},\"median_edit_to_spans_us\":{:.0},\"max_edit_to_spans_us\":{max_total:.0},\"spans\":{spans}}}",
        median(&mut main_us),
        median(&mut total_us),
    );
}
