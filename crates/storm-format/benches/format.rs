use std::hint::black_box;
use std::sync::atomic::AtomicBool;
use std::time::Instant;
use storm_format::{FormatOptions, Language, format};

fn main() {
    let source = "const example={width:42,values:[1,2,3]};\n".repeat(5_000);
    let options = FormatOptions::default();
    let cancelled = AtomicBool::new(false);
    let mut samples = [0.0_f64; 7];
    for sample in &mut samples {
        let start = Instant::now();
        let edits = format(
            black_box(&source),
            Language::TypeScript,
            &options,
            &cancelled,
        )
        .expect("the benchmark source is valid TypeScript");
        assert!(!black_box(edits).is_empty());
        *sample = start.elapsed().as_secs_f64() * 1_000.0;
    }
    samples.sort_by(f64::total_cmp);
    println!(
        "{{\"bench\":\"format_5000_lines\",\"median_ms\":{}}}",
        samples[3]
    );
}
