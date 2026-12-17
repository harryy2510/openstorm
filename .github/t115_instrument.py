"""Inject in runner-only worktrees. Both modes use the same staged traversal."""
from pathlib import Path
import sys

crates = Path(sys.argv[1]) / "crates"
engine = crates / "storm-search/src/find.rs"
app = crates / "storm-app/src/perf/search.rs"


def change(source, before, after):
    if source.count(before) != 1:
        raise ValueError(f"ambiguous insertion point {before!r}")
    return source.replace(before, after)


# Reproduce the aggregate interval of 9c95d8c (parent of T113 16af30a).
# Keep actual attempt counts, without reading clocks at each operation.
src = engine.read_text()
src = change(src, "impl Probe<'_> {", """pub static T115_AGGREGATE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

impl Probe<'_> {""")
start = src.index("        let mut file = self.time(open,")
end = src.index("        let bytes = &small[..n];", start)
split = src[start:end]
src = src[:start] + """        let (file, n) = if self.stages.is_some() && T115_AGGREGATE.get() == Some(&true) {
            let mut n = 0;
            let mut reads = 0;
            let mut checks = 0;
            let opened = self.time(
                || {
                    let mut file = open()?;
                    if len <= SMALL_FILE_BYTES as u64 {
                        reads += 1;
                        n = file.read(&mut small[..=len as usize])?;
                        if n != 0 && n as u64 == len {
                            checks += 1;
                            n += file.read(&mut small[n..=n])?;
                        }
                    }
                    Ok::<_, io::Error>(file)
                },
                |s, cost| s.open_read += cost,
            );
            let s = self.stages.as_mut().unwrap();
            s.open.count += 1;
            s.initial_read.count += reads;
            s.eof_check.count += checks;
            s.bytes_read += n as u64;
            (opened?, n)
        } else {
""" + split + """            (file, n)
        };
""" + src[end:]
engine.write_text(src)
lib = engine.with_name("lib.rs")
lib.write_text(lib.read_text() + "\npub use find::T115_AGGREGATE;\n")

src = app.read_text()
src = change(src, "let (result, record) = worker::measure", """let mode = std::env::var("T115_CLOCKS").unwrap_or_else(|_| "split".to_owned());
                assert!(matches!(mode.as_str(), "aggregate" | "split"));
                if std::env::var_os("T115_CLOCKS").is_some() {
                    storm_search::T115_AGGREGATE.set(mode == "aggregate").unwrap();
                }
                let (result, record) = worker::measure""")
src = change(src, "struct FindSample {", """struct FindSample {
    path: PathBuf,""")
src = change(src, "let mut first = None;", "let mut first = None;\n    let mut path = None;")
src = change(src, "        |_| {\n            if !delay", "        |hit| {\n            if !delay")
src = change(src, "cancel.cancel();", """cancel.cancel();
            assert!(path.replace(hit.path).is_none());""")
src = change(src, "Ok(FindSample {", """Ok(FindSample {
        path: path.unwrap(),""")
src = change(src, "let Self {\n            first_hit_us,", """let Self {
            path,
            first_hit_us,""")
src = change(src, "        } = self;\n        log(format!(", """        } = self;
        if let Some(&aggregate) = storm_search::T115_AGGREGATE.get() {
            assert!(summary.cancelled && !summary.truncated && summary.total_results == 1);
            let mode = if aggregate { "aggregate" } else { "split" };
            log(format!("t115_path {mode} {} {}", std::process::id(), path.display()));
        }
        log(format!(""")
src = change(src, 'let mut line = format!("find_io first_hit_us={first_hit_us}");', '''if storm_search::T115_AGGREGATE.get() == Some(&true) {
            log(format!("aggregate_io first_hit_us={first_hit_us} open_count={} initial_read_count={} eof_check_count={}",
                stages.open.count, stages.initial_read.count, stages.eof_check.count));
            return;
        }
        let mut line = format!("find_io first_hit_us={first_hit_us}");''')
app.write_text(src)
