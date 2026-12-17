"""Actions-only instrumentation and comparison of the two pinned checkouts."""
from collections import Counter
import json
from pathlib import Path
import sys


def inject(path, anchor, statement):
    text = path.read_text()
    if text.count(anchor) != 1:
        raise ValueError(f"ambiguous instrumentation site in {path}")
    path.write_text(text.replace(anchor, statement + "\n        " + anchor))


def prepare(root):
    crates = root / "crates"
    syntax = crates / "storm-syntax/src"
    inject(syntax / "highlight.rs", "let query = Query::new(&language.grammar(), &query_source(language))",
           'eprintln!("T115 compile {}", language.name());')
    inject(syntax / "tree.rs", "let parsed = match cancel {",
           'eprintln!("T115 parse {} {}", self.language.name(), self.tree.is_none());')
    session = (crates / "storm-perf/src/session.rs").read_text()
    start = session.index("pub fn source(lines: usize) -> String {")
    end = session.index("\n}", start) + 2
    with (crates / "storm-editor/src/highlight.rs").open("a") as out:
        out.write("\n" + session[start:end] + "\n")
        out.write(Path(".github/t115_ordinal.rs").read_text())


def read(side, stride):
    path = Path(f"evidence/{side}-{stride}.log")
    events = [line.split("T115 ", 1)[1].split() for line in path.read_text().splitlines()
              if "T115 " in line]
    path.with_suffix(".json").write_text(json.dumps(events, indent=1))
    by_kind = Counter(e[0] for e in events)
    decisions = Counter(e[-1] for e in events if e[0] == "request")
    langs = ["typescript", "tsx", "javascript", "json", "css", "html", "scss"]
    counts = {kind: {lang: sum(e[:2] == [kind, lang] for e in events) for lang in langs}
              for kind in ("parse", "compile")}
    summary = dict(events=by_kind, requests=decisions, languages=counts)
    path.with_suffix(".summary.json").write_text(json.dumps(summary, indent=2))
    print(side, stride, json.dumps(summary))
    assert events[-1] == ["done", str(stride)]
    assert [e[1:] for e in events if e[0] == "view"] == [
        [str(i), str(i * 10), str(min(i * 10 + 36, 10001))] for i in range(1001)]
    assert [e for e in events if e[0] == "parse"] == [["parse", "typescript", "true"]]
    assert [e for e in events if e[0] == "compile"] == [["compile", "typescript"]]
    assert by_kind["window"] == decisions["launch"] == by_kind["accept"] > 1
    assert by_kind["request"] == 1001 + by_kind["accept"]
    assert (decisions["running"] > 0) == (stride == 9)
    assert all(int(e[1]) % stride == 0 or int(e[1]) == 1000 for e in events if e[0] == "accept")
    return events


if sys.argv[1] == "prepare":
    prepare(Path(sys.argv[2]))
else:
    for stride in (1, 9):
        main = read("main", stride)
        patch = read("patch", stride)
        assert main == patch, f"ordinal traces differ for stride {stride}"
