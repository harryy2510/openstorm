"""Exact anchors in the two disposable worktrees. Never patch the gate."""
from pathlib import Path
import shutil
import sys

root = Path(sys.argv[1])
crates = root / "crates"
clock = crates / "visit-clock"
(clock / "src").mkdir(parents=True)
(clock / "Cargo.toml").write_text("""[package]
name = "visit-clock"
version = "0.0.1"
edition = "2024"
publish = false
[dependencies]
libc = "=0.2.191"
""")
shutil.copyfile(Path(__file__).with_name("t115_visit_clock.rs"), clock / "src/lib.rs")


def insert(path, anchor, text, *, after=False):
    data = path.read_text()
    if data.count(anchor) != 1:
        raise ValueError(f"{path}: ambiguous {anchor!r}")
    path.write_text(data.replace(anchor, anchor + text if after else text + anchor))


search = crates / "storm-search"
insert(search / "Cargo.toml", "[dependencies]\n", 'visit-clock = { path = "../visit-clock" }\n', after=True)
insert(root / "Cargo.lock", ' "nucleo-matcher",\n "storm-workspace",\n', ' "visit-clock",\n', after=True)
with (root / "Cargo.lock").open("a") as out:
    out.write("""
[[package]]
name = "visit-clock"
version = "0.0.1"
dependencies = [
 "libc",
]
""")

engine = search / "src/find.rs"
insert(engine, "        path.clear();\n        path.push(root);", """
        if let Some(s) = probe.stages.as_deref() {
            if s.visited % 128 == 0 { visit_boundary(s); }
        }
""")
# Preserve callback and cancellation ordering. The last interval includes
# callback return and the cancellation check, beyond the first-hit timestamp.
insert(engine, "    Ok(summary)\n}", """
    if let Some(s) = probe.stages.as_deref() { visit_boundary(s); }
""")
with engine.open("a") as out:
    out.write("""
thread_local! {
    static BLOCKS: std::cell::RefCell<Option<(Instant, Vec<[u128; 15]>)>> =
        const { std::cell::RefCell::new(None) };
}

pub fn prepare_blocks(enabled: bool) {
    BLOCKS.with_borrow_mut(|state| {
        assert!(state.is_none());
        if enabled {
            let rows = Vec::with_capacity(21);
            *state = Some((Instant::now(), rows));
        }
    });
}

fn visit_boundary(s: &FindStages) {
    BLOCKS.with_borrow_mut(|state| {
        let Some((epoch, rows)) = state else { return };
        assert!(rows.len() < 21);
        let before = epoch.elapsed().as_nanos();
        let [tid, user, system] = visit_clock::read();
        let after = epoch.elapsed().as_nanos();
        rows.push([s.visited as u128, before, after, tid.into(), user.into(), system.into(),
                   s.bytes_read.into(), s.open.count as u128, s.initial_read.count as u128,
                   s.eof_check.count as u128, s.metadata.as_nanos(), s.open.total.as_nanos(),
                   s.initial_read.total.as_nanos(), s.eof_check.total.as_nanos(),
                   s.slice_match.as_nanos()]);
    });
}

pub fn take_blocks() -> Vec<[u128; 15]> {
    BLOCKS.with_borrow_mut(|state| state.take().map(|(_, rows)| rows).unwrap_or_default())
}
""")
with engine.with_name("lib.rs").open("a") as out:
    out.write("\npub use find::{prepare_blocks, take_blocks};\n")

app = crates / "storm-app/src/perf/search.rs"
insert(app, "                let (result, record) = worker::measure", """
                let mode = std::env::var("T115_BLOCKS").unwrap();
                assert!(matches!(mode.as_str(), "on" | "off"));
                storm_search::prepare_blocks(mode == "on");
""")
insert(app, "                let time = sample.first_hit_us;", """
                assert!(sample.summary.cancelled && !sample.summary.truncated);
                assert_eq!(sample.summary.total_results, 1);
                log(format!("t115_blocks {mode} {} {:?}", std::process::id(), storm_search::take_blocks()));
                // Snapshot is immutable. No mask, no skips. Emit ordered paths
                // after the worker stops, outside both timing brackets.
                let paths: Vec<_> = files.iter().take(sample.stages.visited.min(2501))
                    .map(|entry| entry.as_str()).collect();
                log(format!("t115_order {paths:?}"));
""")
insert(app, "struct FindSample {\n", "    path: PathBuf,\n", after=True)
insert(app, "    let mut first = None;\n", "    let mut path = None;\n", after=True)
insert(app, "        |_| {\n            if !delay", "", after=False)
app.write_text(app.read_text().replace("        |_| {\n            if !delay", "        |hit| {\n            if !delay"))
insert(app, "            cancel.cancel();", "\n            assert!(path.replace(hit.path).is_none());", after=True)
insert(app, "    Ok(FindSample {\n", "        path: path.unwrap(),\n", after=True)
insert(app, "            first_hit_us,\n            summary,\n            stages,\n        } = self;", "            path,\n")
insert(app, '        } = self;\n', '        log(format!("t115_path {}", path.display()));\n', after=True)
