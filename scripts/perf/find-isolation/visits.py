"""Mount only in a disposable copy of T146 A. No build identity in the app."""
import json
from pathlib import Path
import re
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "find-paths"))
from measure import costs, records, HIT, LOGS, OPS, body, read, require
from pairs import IDS
from build import edit

OPERATIONS = ("metadata", *OPS)
LIMIT = 4 << 20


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
    if test:
        clocks, _ = tests.split("#[test]\nfn read_visit_clocks()")
        return core + "\nthread_local!" + clocks + (HERE / "visit_tests.rs").read_text()
    platform = (HERE.parent / "find-opens/clock.rs").read_text()
    _, functions = platform.split("pub fn prepare(")
    functions, _ = functions.split("pub fn observe<T>")
    return core + "\npub fn prepare(" + functions


def patch(root):
    root = Path(root)
    require(root.resolve() != HERE.parents[2], "expected disposable tree")
    crates = root / "crates"
    search = crates / "storm-search"
    clock = crates / "storm-open-clock"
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


def numbers(row, size):
    require(type(row) is list and len(row) == size and
            all(type(n) is int and 0 <= n < 2**64 for n in row), "invalid visit fields")
    return row


def check_wall(rows, hit):
    # Relative to the first inner start, every inner start must leave room
    # for all preceding outer calls. Choose the latest possible origin.
    origin = wall = total = 0
    for row in rows:
        elapsed, outer, gap = row[6], row[13], row[14]
        wall += gap
        origin = min(origin, wall - total)
        total += outer
        wall += elapsed

    # Finish each call as early as its inner stop and the preceding call
    # allow. Starting the sequence earlier cannot shorten this span.
    end = origin
    wall = 0
    for row in rows:
        elapsed, outer, gap = row[6], row[13], row[14]
        wall += gap
        require(end <= wall, "overlapping outer operations")
        wall += elapsed
        end = max(wall, end + outer)
    require(end - origin < (hit + 1) * 1000, "outer span outside first hit")


def decode(path, ticket, mode, logs):
    """logs is T146's parsed three-record dictionary. Return only normalized visits."""
    raw = read(Path(path), LIMIT)
    require(len(raw) <= LIMIT and raw.endswith(b"\n"), "truncated sidecar")
    lines = raw.split(b"\n")
    require(len(lines) == 7 and b"\r" not in raw, "unexpected sidecar records")
    for name, line in zip(LOGS, lines[3:6]):
        require(len(line) < 2048 and re.fullmatch(name.encode() + rb"( [a-z_]+=[0-9]{1,12})+", line),
                "unexpected sidecar text")
    bound = {}
    records(b"\n".join(lines[3:6]), bound)
    require(bound == logs, "wrong worker log")
    hit = bound["find_stages"]["first_hit_us"]
    costs({HIT: [hit / 1000]}, bound)
    header, ids, rows = map(json.loads, lines[:3])
    (key, enabled, pid, tid, resolution, quantum, overflow, first, hits, cancelled,
     truncated, results, us, tail, metadata, opening, initial, eof, aggregate) = numbers(header, 19)
    require(mode in ("on", "off") and type(ticket) is int and key == ticket > 0
            and enabled == int(mode == "on") and pid > 0 and (tid > 0) == bool(enabled),
            "unbound launch")
    require(resolution > 0 and quantum == 1000 and not overflow, "invalid clock or overflow")
    require(numbers(ids, 2501) == IDS and first == IDS[-1] == 10250 and us == hit
            and hits == results == cancelled == 1 and not truncated, "changed traversal")
    require(hit * 1000 + tail < (bound["find_worker"]["elapsed_us"] + 1) * 1000,
            "callback outside worker")
    stage, io = bound["find_stages"], bound["find_io"]
    require(metadata + aggregate < (hit + 1) * 1000
            and metadata // 1000 == stage["metadata_us"] and opening + initial + eof == aggregate
            and aggregate // 1000 == stage["open_read_us"], "changed stage totals")
    require(type(rows) is list and len(rows) == enabled * 10004, "wrong visit count")
    visits = []
    user = system = 0
    for i, file in enumerate(ids if enabled else ()):
        n = len(body(file))
        visit = {}
        for j, op in enumerate(OPERATIONS):
            r = numbers(rows[4*i+j], 15)
            require(r[:6] == [i+1, file, (3, 0, 1, 2)[j], (0, 0, n+1, 1)[j], (n, 0, n, 0)[j], 0],
                    "changed operation")
            elapsed, u0, s0, e0, u1, s1, e1, outer, gap = r[6:]
            require(e0 == e1 == 0 and user <= u0 <= u1 and system <= s0 <= s1 and elapsed <= outer
                    and (i or j or gap == 0), "invalid nested clocks")
            require(not any(t % quantum for t in (u0, s0, u1, s1)), "off CPU quantum")
            # Both CPU samples lie inside the outer call. Each truncated
            # counter can overstate its delta by less than one microsecond.
            require((u1 - u0) + (s1 - s0) < outer + 2 * quantum,
                    "operation CPU exceeds outer duration")
            user, system = u1, s1
            for key, value in zip(("elapsed", "user", "system"), (elapsed, u1-u0, s1-s0)):
                visit[f"{op}_{key}_ns"] = value
        visits.append(visit)
    if enabled:
        check_wall(rows, hit)
        check_cpu_spans(rows, quantum)
        # Each component can overstate its delta by less than one quantum.
        # The enclosing worker duration is truncated to whole microseconds.
        span = (user - rows[0][7]) + (system - rows[0][8])
        require(span < (bound["find_worker"]["thread_cpu_us"] + 1) * 1000 + 2 * quantum,
                "visit CPU exceeds worker")
    for j, (op, total) in enumerate(zip(OPERATIONS, (metadata, opening, initial, eof))):
        if j:
            require(total // 1000 == io[op+"_total_us"], "rounded operation total")
        if enabled:
            outer = [r[13] for r in rows[j::4]]
            require(sum(outer) == total, "raw operation total")
            if j:
                peak = max(outer)
                require(peak // 1000 == io[op+"_max_us"] and
                        outer.index(peak)+1 == io[op+"_first_max_visit"], "wrong first maximum")
    return dict(pid=pid, ids=ids, callback_return_ns=tail, visits=visits)


def check_cpu_spans(rows, quantum):
    # CPU start precedes inner start, CPU stop follows inner stop. Both
    # fit in one outer call. Include both samples so gaps count too.
    wall = 0
    minimum = end = None
    for row in rows:
        elapsed, u0, s0, _, u1, s1, _, outer, gap = row[6:]
        start = wall + gap
        wall = start + elapsed
        first, last = u0 + s0, u1 + s1
        # The smallest prior CPU minus earliest wall time gives the
        # strongest bound at either sample. Allow truncation once per span.
        if minimum is None:
            end = wall
        else:
            require(first - start < minimum + 2 * quantum, "impossible CPU start")
            # The outer call must also fit after its predecessor and
            # contain the earliest feasible CPU stop (integer ns).
            end = max(end + outer, wall, last - minimum - 2 * quantum + 1)
            require(end <= start + outer, "impossible CPU span")
        # This call cannot start before end - outer. Its CPU stop
        # cannot precede the inner stop, even if the outer call runs on.
        offset = min(first - (end - outer), last - wall)
        minimum = offset if minimum is None else min(minimum, offset)
