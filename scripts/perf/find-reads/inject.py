"""Extend T128's pinned worker and app alterations in disposable trees only."""
from pathlib import Path
import subprocess
import sys

here = Path(__file__).resolve().parent
sys.path.insert(0, str(here.parent / "scroll-syntax"))
from build import edit

root, side = Path(sys.argv[1]), sys.argv[2]
legacy = side == "H"
subprocess.run([sys.executable, "-I", here.parent / "find-opens/inject.py", root,
                "historic-A" if legacy else "historic-B"], check=True)
crates = root / "crates"
clock = crates / "storm-open-clock/src/lib.rs"
base = clock.read_text()
platform = base[base.index("pub fn prepare"):base.index("pub fn observe")]
emit = base[base.index("pub fn finish"):base.index("#[test]")]
probe = (here / "visit.rs").read_text().split("#[cfg(test)]", 1)[0]
clock.write_text(probe.replace("cfg!(historic)", str(legacy).lower()) +
                 "\nuse std::io::Write;\n" + platform + emit)
engine = crates / "storm-search/src/find.rs"
for op, span in enumerate(("..=len as usize", "n..=n"), 1):
    edit(engine, f"file.read(&mut small[{span}])",
         f"storm_open_clock::read({op}, &mut file, &mut small[{span}])")
if legacy:
    edit(engine, "|s, cost| s.open_read += cost,",
         "|s, cost| { s.open_read += cost; storm_open_clock::outer(s.visited, cost); },")
else:
    for op in ("initial_read", "eof_check"):
        anchor = f"s.{op}.record(s.visited, cost);"
        edit(engine, anchor, anchor + " storm_open_clock::outer(s.visited, cost);")

app = crates / "storm-app/src/perf/search.rs"
edit(app, 'let mode = std::env::var("PAIRED_OPENS").unwrap();', '''
        let key = std::env::var("PAIRED_OPENS").unwrap();
        let (mode, ticket) = key.split_once(':').unwrap();
        let mode = mode.to_owned();
        let ticket: u64 = ticket.parse().unwrap();
''')
edit(app, "storm_search::paired::finish();", f'''
        storm_search::paired::finish();
        eprintln!("paired_launch ticket={{ticket}} side={ord(side)}");
''')
edit(app, "storm_search::paired::hit(&hit.path, hit.hits.len());", '''
            storm_search::paired::hit(&hit.path, hit.hits.len());
            let h = &hit.hits[0];
            assert_eq!((h.line, h.column, h.highlight.clone()), (1, 14, 13..24));
            callback = Some(Instant::now());
''')
edit(app, "let mut first = None;", "let mut first = None; let mut callback = None;")
edit(app, "let sample = first.ok_or_else", '''
    let returned = Instant::now();
    let tail = returned.checked_duration_since(callback.unwrap()).unwrap();
    CALLBACK_NS.with(|v| v.set(tail.as_nanos()));
    let sample = first.ok_or_else''')
edit(app, "storm_search::paired::finish();", '''
        storm_search::paired::finish();
        CALLBACK_NS.with(|v| eprintln!("paired_return callback_ns={}", v.get()));
''')
with app.open("a") as out:
    out.write("\nthread_local! { static CALLBACK_NS: std::cell::Cell<u128> = std::cell::Cell::new(0); }\n")
