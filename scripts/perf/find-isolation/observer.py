"""Mount only in a disposable copy of T146 A. No build identity in the app."""
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "find-paths"))
from measure import OPS, require
from build import edit


def once(text, anchor, replacement):
    require(text.count(anchor) == 1, "ambiguous visit helper")
    return text.replace(anchor, replacement)


def observer(test=False):
    # Share T137's exact record/read functions and controlled CPU/wall clocks.
    source = (HERE.parent / "find-reads/visit.rs").read_text()
    core, tests = source.split("#[cfg(test)]\nthread_local!")
    core = once(core, "3 * 2501", "4 * 2501")
    core = once(core, "if cfg!(historic) { 14 } else { 13 }", "13")
    core = once(core, "pub fn observe<T>(path: &Path, work:",
                "pub fn metadata<T>(path: &Path, length: impl FnOnce(&T) -> usize, work:")
    core = once(core, "record(b, 0, 0, work, |_| 0)", "record(b, 3, 0, work, length)")
    # Reject reversals even between two operations, without an extra clock read.
    core = once(core, "file: usize,", "file: usize,\n    previous: Option<Instant>,")
    core = once(core, "e1, -1, -1]", "e1, -1, b.previous.replace(stop).map_or(0, |t| elapsed(t, start))]")
    core += (HERE / "sidecar.rs").read_text()
    platform = (HERE.parent / "find-opens/clock.rs").read_text()
    _, functions = platform.split("pub fn prepare(")
    functions, _ = functions.split("pub fn observe<T>")
    if test:
        clocks, _ = tests.split("#[cfg(test)]\nfn id(")
        _, ids = functions.split("pub fn id(")
        return (core + "\nthread_local!" + clocks + "pub fn id(" + ids
                + (HERE / "visit_tests.rs").read_text())
    return core + "\npub fn prepare(" + functions


def patch(root):
    root = Path(root).resolve()
    require(not root.is_relative_to(HERE.parents[2]), "expected disposable tree")
    for name in ("Cargo.lock", "crates/storm-search/Cargo.toml",
                 "crates/storm-search/src/lib.rs", "crates/storm-search/src/find.rs",
                 "crates/storm-app/src/perf/search.rs"):
        path = root / name
        require(path.resolve() == path and path.stat().st_nlink == 1, "linked visit patch site")
    crates = root / "crates"
    search = crates / "storm-search"
    clock = crates / "storm-open-clock"
    require(not clock.exists() and not clock.is_symlink(), "expected a new visit crate")
    (clock / "src").mkdir(parents=True)
    (clock / "src/lib.rs").write_text(observer())
    (clock / "Cargo.toml").write_text("""[package]
name = "storm-open-clock"
version = "0.0.1"
edition = "2024"
publish = false
[dependencies]
libc = "=0.2.191"
""")
    edit(search / "Cargo.toml", "[dependencies]\n",
         '[dependencies]\nstorm-open-clock = { path = "../storm-open-clock" }\n')
    edit(root / "Cargo.lock", ' "nucleo-matcher",\n "storm-workspace",',
         ' "nucleo-matcher",\n "storm-open-clock",\n "storm-workspace",')
    with (root / "Cargo.lock").open("a") as out:
        out.write('\n[[package]]\nname = "storm-open-clock"\nversion = "0.0.1"\ndependencies = [\n "libc",\n]\n')
    edit(search / "src/lib.rs", "mod find;", "mod find;\npub use storm_open_clock as isolated;")
    engine = search / "src/find.rs"
    edit(engine, "|| fs::metadata(&path),",
         "|| storm_open_clock::metadata(&path, |m: &fs::Metadata| m.len() as usize, || fs::metadata(&path)),")
    edit(engine, "|| fs::File::open(&path),",
         "|| storm_open_clock::open(&path, || fs::File::open(&path)),")
    for op, span in enumerate(("..=len as usize", "n..=n"), 1):
        edit(engine, f"file.read(&mut small[{span}])",
             f"storm_open_clock::read({op}, &mut file, &mut small[{span}])")
    for anchor in ["s.metadata += cost;", *(f"s.{op}.record(s.visited, cost);" for op in OPS)]:
        edit(engine, anchor, anchor + " storm_open_clock::outer(s.visited, cost);")
    edit(engine, "record(stages, diagnostic_now() - start);",
         "record(stages, diagnostic_now().checked_duration_since(start).unwrap());")
    app = crates / "storm-app/src/perf/search.rs"
    bracket = "let (result, record) = worker::measure(|| first_text_hit(&root, &files, delay));"
    edit(app, bracket, """use storm_search::isolated;
                let ticket: u64 = std::env::var("ISOLATED_TICKET").unwrap().parse().unwrap();
                let mode = std::env::var("ISOLATED_MODE").unwrap();
                assert!(matches!(mode.as_str(), "off" | "on"));
                let dest = PathBuf::from(std::env::var_os("ISOLATED_SIDECAR").unwrap());
                assert!(dest.is_absolute() && ticket > 0);
                isolated::prepare(mode == "on");
                """ + bracket)
    edit(app, "log(record);", "log(record.clone());")
    edit(app, "sample.log(&mut log);", (HERE / "finish.rs").read_text())
    edit(app, "let mut first = None;", "let mut first = None; let mut callback = None;")
    edit(app, "        |_| {\n            if !delay", "        |hit| {\n            if !delay")
    edit(app, "            cancel.cancel();", """            cancel.cancel();
            storm_search::isolated::hit(&hit.path, hit.hits.len());
            let h = &hit.hits[0];
            assert_eq!((h.line, h.column, h.highlight.clone()), (1, 14, 13..24));
            callback = Some(Instant::now());""")
    edit(app, "let sample = first.ok_or_else", """let returned = Instant::now();
    if let Some(at) = callback {
        storm_search::isolated::returned(returned.checked_duration_since(at).unwrap());
    }
    let sample = first.ok_or_else""")
