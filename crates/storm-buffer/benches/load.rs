//! Load time of a 100 MB file. Run with `cargo bench -p storm-buffer`.
//! Prints one JSON line per run so the perf harness can record it.

use std::time::Instant;

use storm_buffer::Buffer;

const SIZE: usize = 100 * 1024 * 1024;
const RUNS: usize = 5;

fn main() {
    let dir = std::env::temp_dir().join(format!("storm-buffer-bench-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("large.ts");

    let line = "export const value = { name: \"caf\u{e9}\", count: 42 }; // comment\n";
    let content = line.repeat(SIZE / line.len());
    std::fs::write(&path, &content).unwrap();

    let mut times = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        let start = Instant::now();
        let buffer = Buffer::load(&path).unwrap();
        times.push(start.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(buffer.rope().len_bytes(), content.len());
    }
    std::fs::remove_dir_all(&dir).unwrap();

    times.sort_by(f64::total_cmp);
    let median = times[RUNS / 2];
    let mb = content.len() as f64 / (1024.0 * 1024.0);
    println!(
        "{{\"bench\":\"buffer_load\",\"bytes\":{},\"min_ms\":{:.1},\"median_ms\":{:.1},\"mb_per_s\":{:.0}}}",
        content.len(),
        times[0],
        median,
        mb / (median / 1000.0)
    );
}
