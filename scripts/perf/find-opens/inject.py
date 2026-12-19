"""Anchor the probe in the existing worker. Never replace the traversal."""
from pathlib import Path
import shutil
import sys

root = Path(sys.argv[1])
legacy = sys.argv[2] == "historic-A"
crates = root / "crates"
clock = crates / "storm-open-clock"
(clock / "src").mkdir(parents=True)
(clock / "Cargo.toml").write_text("""[package]
name = "storm-open-clock"
version = "0.0.1"
edition = "2024"
publish = false
[dependencies]
libc = "=0.2.191"
""")
shutil.copyfile(Path(__file__).with_name("clock.rs"), clock / "src/lib.rs")


def replace(file, anchor, new):
    text = file.read_text()
    if text.count(anchor) != 1:
        raise ValueError(f"unexpected {file.name} source at {anchor!r}")
    file.write_text(text.replace(anchor, new))


search = crates / "storm-search"
replace(search / "Cargo.toml", "[dependencies]\n",
        '[dependencies]\nstorm-open-clock = { path = "../storm-open-clock" }\n')
lock = root / "Cargo.lock"
replace(lock, ' "nucleo-matcher",\n "storm-workspace",',
        ' "nucleo-matcher",\n "storm-open-clock",\n "storm-workspace",')
with lock.open("a") as out:
    out.write("""
[[package]]
name = "storm-open-clock"
version = "0.0.1"
dependencies = [
 "libc",
]
""")

with (search / "src/lib.rs").open("a") as lib:
    lib.write("\npub use storm_open_clock as paired;\n")
engine = search / "src/find.rs"
replace(engine, "|| fs::File::open(&path),",
        "|| storm_open_clock::observe(&path, || fs::File::open(&path)),")
if not legacy:
    replace(engine, "s.open.record(s.visited, cost);",
            "s.open.record(s.visited, cost); storm_open_clock::outer(s.visited, cost);")

app = crates / "storm-app/src/perf/search.rs"
replace(app, "        |_| {\n            if !delay", "        |hit| {\n            if !delay")
replace(app, "            cancel.cancel();",
        "            cancel.cancel();\n            storm_search::paired::hit(&hit.path, hit.hits.len());")
measure = "worker::measure(|| first_text_hit(&root, &files, delay))"
before = """
        let mode = std::env::var("PAIRED_OPENS").unwrap();
        assert!(matches!(mode.as_str(), "on" | "off"));
        storm_search::paired::prepare(mode == "on");
"""
after = """
        storm_search::paired::finish();
        // Recover the serial unmasked snapshot prefix after both clocks.
        let ids: Vec<_> = files.iter().take(2501)
            .map(|entry| storm_search::paired::id(entry.relative_path())).collect();
        eprintln!("paired_ids {ids:?}");
"""
common = """
        eprintln!("paired_summary cancelled={} truncated={} results={} open_read_ns={}",
            summary.cancelled as u8, summary.truncated as u8,
            summary.total_results, stages.open_read.as_nanos());
"""
if legacy:
    replace(app, f"let time = {measure}?;", before + f"let result = {measure};" + after + """
        let time = result?;
        let guard = FIND_STAGES.lock().unwrap();
        let (summary, stages) = guard.as_ref().unwrap();
""" + common)
else:
    line = f"let (result, record) = {measure};"
    replace(app, line, before + line + after)
    replace(app, "let sample = result?;\n                let time = sample.first_hit_us;", """
        let sample = result?;
        let (summary, stages) = (&sample.summary, &sample.stages);
""" + common + """
        eprintln!("paired_totals open_ns={} initial_read_ns={} eof_check_ns={}",
            stages.open.total.as_nanos(), stages.initial_read.total.as_nanos(),
            stages.eof_check.total.as_nanos());
        let time = sample.first_hit_us;""")
