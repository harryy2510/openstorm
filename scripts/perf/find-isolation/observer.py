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


def check_layout(source, shared):
    # Counts alone cannot bind a cost to the operation or the retry loop.
    flat = " ".join(source.split())

    def site(block):
        if flat.count(block) != 1:
            raise ValueError(("unexpected visit layout", block))

    if "storm_open_clock::" in source:
        raise ValueError("observer already present")
    site("probe.time( || fs::metadata(&path), |s, cost| { s.visited += 1; s.metadata += cost; }, );")
    site("self.time(open, |s, cost| { s.open.record(s.visited, cost); s.open_read += cost; })?;")
    opener = "open" if shared else "fs::File::open"
    site(f"probe.search( || {opener}(&path), len,")
    site("fs::metadata(&path)")
    site(f"{opener}(&path)")
    if flat.count("s.open_read += cost;") != (2 if shared else 3):
        raise ValueError("unexpected aggregate cost")
    if shared:
        site("fn read_small( &mut self, file: &mut impl Read, buffer: &mut [u8], "
             "sink: &mut Collector<'_>, operation: impl Fn(&mut FindStages) -> &mut IoCost, ) "
             "-> io::Result<usize> { loop { let result = self.time( || file.read(buffer), |s, cost| { "
             "let visit = s.visited; operation(s).record(visit, cost); "
             "s.open_read += cost; }, ); match result {")
        site("let initial = &mut small[..=len as usize]; "
             "n = self.read_small(&mut file, initial, sink, |s| &mut s.initial_read)?;")
        site("let spare = &mut small[n..=n]; "
             "n += self.read_small(&mut file, spare, sink, |s| &mut s.eof_check)?;")
        return

    retry = "n = loop {" in flat or "let extra = loop {" in flat
    for target, span, field in (("n", "..=len as usize", "initial_read"),
                                ("let extra", "n..=n", "eof_check")):
        timed = (f"self.time( || file.read(&mut small[{span}]), |s, cost| {{ "
                 f"s.{field}.record(s.visited, cost); s.open_read += cost; }}, )")
        if retry:
            site(target + " = loop { let result = " + timed + "; match result {")
        else:
            site(target + " = " + timed + "?;")


def instrument(source):
    # T146 A reads inline. T133 shares one loop, so carry the operation
    # from the call site and record the outer cost inside each attempt.
    inline = {
        "|| fs::File::open(&path),": "|| storm_open_clock::open(&path, || fs::File::open(&path)),",
        "file.read(&mut small[..=len as usize])": "storm_open_clock::read(1, &mut file, &mut small[..=len as usize])",
        "file.read(&mut small[n..=n])": "storm_open_clock::read(2, &mut file, &mut small[n..=n])",
    }
    shared = {
        "|| open(&path),": "|| storm_open_clock::open(&path, || open(&path)),",
        "operation: impl Fn(&mut FindStages) -> &mut IoCost,":
            "op: i128, operation: impl Fn(&mut FindStages) -> &mut IoCost,",
        "|| file.read(buffer),": "|| storm_open_clock::read(op, file, buffer),",
        "operation(s).record(visit, cost);":
            "operation(s).record(visit, cost); storm_open_clock::outer(visit, cost);",
    }
    for op, (buf, field) in enumerate((("initial", "initial_read"), ("spare", "eof_check")), 1):
        call = f"self.read_small(&mut file, {buf}, sink, |s| &mut s.{field})"
        shared[call] = call.replace("sink, ", f"sink, {op}, ")
    common = {
        "|| fs::metadata(&path),":
            "|| storm_open_clock::metadata(&path, |m: &fs::Metadata| m.len() as usize, || fs::metadata(&path)),",
        "record(stages, diagnostic_now() - start);":
            "record(stages, diagnostic_now().checked_duration_since(start).unwrap());",
    }
    for field in ("metadata", *OPS):
        anchor = "s.metadata += cost;" if field == "metadata" else f"s.{field}.record(s.visited, cost);"
        sites = common if field in ("metadata", "open") else inline
        sites[anchor] = anchor + " storm_open_clock::outer(s.visited, cost);"

    helpers = source.count("fn read_small(")
    if helpers > 1:
        raise ValueError("duplicate read_small helper")
    check_layout(source, helpers)
    selected, excluded = (shared, inline) if helpers else (inline, shared)
    replacements = common | selected
    for anchor in (*replacements, *excluded):
        if source.count(anchor) != int(anchor in replacements):
            raise ValueError(("find.rs", anchor, source.count(anchor)))
    for anchor, replacement in replacements.items():
        source = source.replace(anchor, replacement)
    return source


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
    engine = search / "src/find.rs"
    instrumented = instrument(engine.read_text())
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
    engine.write_text(instrumented)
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
