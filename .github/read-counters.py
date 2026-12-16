"""Process bytes and page-ins are coincident with a bracket, never worker attribution."""
import json
from pathlib import Path


def one(lines, key):
    row, = [line.split()[1:] for line in lines if line.startswith(key + " ")]
    return row


def fields(lines, key):
    return {k: int(v) for k, v in (word.split("=") for word in one(lines, key))}


def point(s):
    ns, cpu, disk, pages, tid, qos, status = map(int, s.split(","))
    if status or not tid or not ns or not cpu:
        raise ValueError(f"unavailable counter {s}")
    return ns, cpu, disk, pages, tid, qos


def delta(a, b):
    d = [y - x for x, y in zip(a[:4], b[:4])]
    if min(d) < 0 or a[4] != b[4]:
        raise ValueError("counter reset or worker changed")
    return d


for role, report in (("pr", "perf-report.json"), ("main", "perf-main.json")):
    hits = json.loads(Path(report).read_text())["samples"]["find_in_files_first_ms"]
    if len(hits) != 3:
        raise ValueError("round count")
    for r, hit in enumerate(hits):
        lines = Path(f"target/perf/{role}/find-in-files-{r}.log").read_text().splitlines()
        stages = fields(lines, "find_stages")
        worker = fields(lines, "find_worker")
        if (stages["first_hit_us"] / 1000 != hit or stages["visited"] != 2501
                or stages["searched"] != 2501 or stages["skipped"] or stages["streams"]
                or stages["mixed_stream_us"] or stages["bytes_read"] != 114494):
            raise ValueError("work mismatch")
        count, n, start, end = one(lines, "io_worker")
        start, end = point(start), point(end)
        rows = [line.split()[1:] for line in lines if line.startswith("io_sample ")]
        expected = [(i, s) for i in range(1, 2502, 16) for s in (1, 2, 3)]
        if (int(count) != 2501 or int(n) != len(expected)
                or [(int(i), int(s)) for i, s, *_ in rows] != expected):
            raise ValueError("missing operation")
        qos = {start[5], end[5]}
        totals = {}
        last = start
        for ordinal, stage, a, b, c in rows:
            a, b, c = map(point, (a, b, c))
            delta(last, a)
            last = c
            qos.update([a[5], b[5], c[5]])
            pair = [delta(a, b), delta(b, c)]
            if (int(ordinal) // 16) % 2:
                pair.reverse()
            for label, values in zip(("empty", "work"), pair):
                key = ["", "metadata", "open", "read"][int(stage)] + "_" + label
                totals[key] = [x + y for x, y in zip(totals.get(key, [0]*4), values)]
        delta(last, end)
        print(json.dumps(dict(role=role, round=r, qos=sorted(qos), stages=stages,
                              worker=worker, units=["ns", "thread_ns", "process_disk_bytes",
                                                    "process_pageins"],
                              bracket=delta(start, end), sampled=totals)))

# Only touch contents after the last timed session.
import hashlib
root = Path("target/search-fixture/search-fixture-v1")
digest = hashlib.sha256()
files = 0
for path in sorted(root.rglob("*")):
    if path.is_symlink():
        raise ValueError("unexpected link")
    if path.is_dir():
        continue
    digest.update(path.relative_to(root).as_posix().encode() + b"\0")
    digest.update(hashlib.sha256(path.read_bytes()).digest())
    files += 1
if files != 50000 or digest.hexdigest() != "ff173abbd818aa84cc731ab866d6f15b3de6408ca6c4c98039aa2cc28b01a122":
    raise ValueError("fixture differs from the archived controls")
print(json.dumps(dict(files=files, sha256=digest.hexdigest())))
