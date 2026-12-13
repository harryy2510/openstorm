//! Find-all over a 10,000-line TypeScript buffer. The measured work is run on the editor's
//! background executor in the application.

use std::fmt::Write as _;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use storm_editor::find::Query;

const LINES: usize = 10_000;

fn main() {
    let mut text = String::new();
    for number in 0..LINES {
        writeln!(text, "export const value{number} = buildValue({number});").unwrap();
    }
    let cancel = AtomicBool::new(false);
    let query = Query {
        text: r"\bvalue[0-9]+\b".into(),
        regex: true,
        ..Query::default()
    };
    let mut samples = [0.; 21];
    for sample in &mut samples {
        let start = Instant::now();
        let pattern = query.compile().unwrap().unwrap();
        let matches = pattern.index(&text, &cancel).unwrap();
        assert_eq!(matches.len(), LINES);
        *sample = start.elapsed().as_secs_f64() * 1_000.0;
    }
    samples.sort_by(f64::total_cmp);
    println!(
        "{{\"bench\":\"editor_find_all\",\"lines\":{LINES},\"median_ms\":{:.2}}}",
        samples[samples.len() / 2],
    );
}
