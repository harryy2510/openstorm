"""Feed archive order, including unmeasured gap requests, without synthesizing events."""
from collections import Counter, defaultdict
from hashlib import sha256
from itertools import zip_longest
import json
import os
from pathlib import Path
import sys
from zipfile import ZipFile

ROOT = Path(os.environ["CROSS_ROOT"])
ORDER = ["AB", "AA", "BB", "BA"]
TAGS = [f"{i}-{j}-{side}" for i, pair in enumerate(ORDER) for j, side in enumerate(pair)]


def events(tag, data):
    edges = data["edges"]
    assert data["enabled"] and not data["overflow"] and edges[-1][0] == "cut"
    assert len(data["steps"]) == 1000 and data["clamp"] == [10000, 10001]
    assert edges[0][0] == "request" and edges[0][4][:2] in ([0, 37], [0, 38])
    by_job = defaultdict(list)
    phases = Counter()
    delivering = None
    frame = False
    paints = dispatches = resyncs = 0
    views = []
    with (ROOT / f"{tag}.events").open("w") as out:
        for index, (kind, job, wall, cpu, fields) in enumerate(edges):
            if job:
                by_job[job].append(kind)
            if kind == "dispatch":
                assert not frame and delivering is None
                dispatches += 1
            if kind == "moved":
                frame = bool(fields[0])
                assert frame == (dispatches <= 1000)
                views = []
            if kind == "accept":
                assert not frame and delivering is None and fields[0] == 1
                delivering = job
                resyncs = 0
            if kind == "returned":
                assert delivering == job and resyncs == 1
                delivering = None
            phase = "startup" if not dispatches else "gap"
            if kind == "request":
                if delivering is not None:
                    phase = "resync"
                    resyncs += 1
                elif frame:
                    phase = f"paint-{paints}"
                    views.append(fields[:2])
                phases[phase.split("-")[0]] += 1
            if kind == "painted":
                step = data["steps"][paints]
                assert frame and step["index"] == paints and step["after"] in views
                paints += 1
                frame = False
            print(kind, phase, job, *fields, file=out)
    assert paints == 1000 and dispatches == 1001 and delivering is None
    assert phases["resync"] == len(by_job) and list(by_job) == list(range(1, len(by_job)+1))
    for job in by_job.values():
        assert job == ["enqueue", "worker", "completed", "deliver", "accept", "returned"]
    return dict(first=edges[0][4], requests=phases, jobs=len(by_job), edges=len(edges))


def prepare():
    with ZipFile(sys.argv[2]) as z:
        source = z.read("source.txt")
        assert source.decode().splitlines()[:5] == [
            "5be3eed6ec41c2a76ea8bfad29193365a3510d33", "49975847442", "1",
            os.environ["A"], os.environ["B"]]
        (ROOT / "recording.txt").write_bytes(source)
        text = z.read("10000.ts")
        assert sha256(text).hexdigest() == "e9f014b345a4dacb3e78e005bd71706d5002bcee586e6393fc39275d8f621448"
        (ROOT / "10000.ts").write_bytes(text)
        assert json.loads(z.read("order.json")) == ORDER
        summary = {tag: events(tag, json.loads(z.read(tag + ".json"))) for tag in TAGS}
    assert sum(x["jobs"] for x in summary.values()) == 805
    (ROOT / "inputs.json").write_text(json.dumps(summary, indent=2))
    (ROOT / "tags").write_text("".join(t + "\n" for t in TAGS))


def compare(tag, expected):
    counts = Counter()
    differences = Counter()
    first = {}
    with (ROOT / f"{tag}.A.out").open() as a, (ROOT / f"{tag}.B.out").open() as b:
        for left, right in zip_longest(a, b):
            assert left and right
            key = left.split(" ", 1)[0]
            counts[key] += 1
            if left != right:
                differences[key] += 1
                first.setdefault(key, [left.strip(), right.strip()])
    assert counts["coverage"] == counts["launch"] == sum(expected["requests"].values())
    assert counts["spans"] == counts["query"] == counts["delivered"] == expected["jobs"]
    assert counts["shape"] == counts["styles"] > 0 and counts["done"] == counts["font"] == 1
    return dict(records=counts, unequal=differences, first=first)


if sys.argv[1] == "prepare":
    prepare()
else:
    inputs = json.loads((ROOT / "inputs.json").read_text())
    report = {}
    for tag in TAGS:
        try:
            report[tag] = compare(tag, inputs[tag])
        except (AssertionError, FileNotFoundError) as error:
            report[tag] = dict(incomplete=repr(error))
    (ROOT / "comparison.json").write_text(json.dumps(report, indent=2))
    for tag, result in report.items():
        print(tag, result.get("records"), result.get("unequal"), result.get("incomplete"))
    assert not (ROOT / "incomplete").exists() and all("records" in r for r in report.values())
