"""Fixed blocks in the original staged Find worker. Keep every observed cost."""
import hashlib
import json
import os
from pathlib import Path
import subprocess

out = Path("evidence")
temp = Path(os.environ["RUNNER_TEMP"])
cache = temp / "project"
project = cache / "search-fixture-v1"
assert not cache.exists()
harness = temp / "storm-perf"
source = {"base": os.environ["BASE"], "patch": os.environ["PATCHED"]}
binary = {side: hashlib.sha256((temp / side / "openstorm").read_bytes()).hexdigest()
          for side in source}
a, b = ("base", "on"), ("patch", "on")
# Two balanced cycles including same-binary controls and the incremental
# cost of turning endpoint reads on in the same instrumented executable.
cycle = [(a, b), (a, a), (b, ("patch", "off")), (("base", "off"), a),
         (b, a), (b, b), (("patch", "off"), b), (a, ("base", "off"))]
plan = cycle + [(right, left) for left, right in reversed(cycle)]
(out / "order.json").write_text(json.dumps(plan, indent=2))

# Rust Path ordering compares components. Match every admitted entry in
# traversal order against the generator, including the last partial block.
paths = sorted(Path(f"packages/pkg{i % 40}/src/feature{i % 250}/Component{i}.tsx")
               for i in range(50000))[:2501]
expected = list(map(str, paths))
assert paths[-1].name == "Component10250.tsx"
(out / "ordered_paths.json").write_text(json.dumps(expected))
fields = ("visited before_ns after_ns tid user_ns system_ns bytes_read open_count "
          "initial_read_count eof_check_count metadata_ns open_ns initial_read_ns "
          "eof_check_ns slice_match_ns").split()
(out / "columns.json").write_text(json.dumps(fields))
identity = None
pids = set()


def one(lines, tag):
    value, = [line[len(tag)+1:] for line in lines if line.startswith(tag + " ")]
    return value


def record(lines, tag):
    items = one(lines, tag).split()
    values = {k: int(v) for k, v in (x.split("=") for x in items)}
    assert len(items) == len(values) and min(values.values()) >= 0
    return values


def blocks(raw, stages, io):
    visits = [*range(0, 2501, 128), 2501]
    assert len(raw) == len(visits) == 21
    rows = []
    for point, ordinal in zip(raw, visits):
        assert len(point) == len(fields) and all(type(v) is int and v >= 0 for v in point)
        row = dict(zip(fields, point))
        assert row["visited"] == ordinal and row["tid"] > 0
        assert row["before_ns"] <= row["after_ns"]
        for op in ("open", "initial_read", "eof_check"):
            assert row[op + "_count"] == ordinal
        if not rows:
            assert not any(point[6:])
        else:
            assert row["tid"] == rows[0]["tid"]
            assert rows[-1]["after_ns"] <= row["before_ns"]
            assert all(row[k] >= rows[-1][k] for k in fields[4:])
        rows.append(row)
    last = rows[-1]
    assert last["bytes_read"] == stages["bytes_read"]
    for op in ("metadata", "slice_match"):
        assert last[op + "_ns"] // 1000 == stages[op + "_us"]
    for op in ("open", "initial_read", "eof_check"):
        assert last[op + "_ns"] // 1000 == io[op + "_total_us"]
    result = []
    for left, right in zip(rows, rows[1:]):
        # Endpoint brackets bound elapsed time. The residual also contains
        # observer effects and clock error. Never label it as IO wait.
        delta = {k: right[k] - left[k] for k in fields[4:]}
        result.append(dict(first=left["visited"]+1, last=right["visited"],
                           elapsed_min_ns=right["before_ns"]-left["after_ns"],
                           elapsed_max_ns=right["after_ns"]-left["before_ns"], **delta))
    assert result[-1]["first"] == 2433 and result[-1]["last"] == 2501
    return result


def collect(slot, side, mode):
    lines = (slot / "pr/find-in-files-0.log").read_text().splitlines()
    actual, pid, raw = one(lines, "t115_blocks").split(" ", 2)
    assert actual == mode and int(pid) > 0 and pid not in pids
    pids.add(pid)
    assert json.loads(one(lines, "t115_order")) == expected
    assert Path(one(lines, "t115_path")).resolve() == (project / paths[-1]).resolve()
    stages = record(lines, "find_stages")
    worker = record(lines, "find_worker")
    io = record(lines, "find_io")
    report = json.loads((slot / "report.json").read_text())
    hit, = report["samples"]["find_in_files_first_ms"]
    assert stages["first_hit_us"] == io["first_hit_us"] > 0
    assert hit == io["first_hit_us"] / 1000
    assert stages["visited"] == stages["searched"] == 2501
    assert stages["skipped"] == stages["streams"] == 0 and stages["bytes_read"] == 114494
    total = 0
    for op in ("open", "initial_read", "eof_check"):
        assert io[op + "_count"] == 2501
        assert 1 <= io[op + "_first_max_visit"] <= 2501
        assert io[op + "_max_us"] <= io[op + "_total_us"]
        total += io[op + "_total_us"]
    assert 0 <= stages["open_read_us"] - total <= 2
    for key in ("elapsed_us", "thread_cpu_us", "process_cpu_us", "index_jobs",
                "git_jobs", "index_overlap_us", "git_overlap_us"):
        assert worker[key] >= 0
    endpoints = json.loads(raw)
    if mode == "off":
        assert endpoints == []
    return dict(side=side, revision=source[side], binary=binary[side], mode=mode,
                pid=int(pid), slot=str(slot), hit_ms=hit, stages=stages, worker=worker,
                io=io, endpoints=endpoints,
                blocks=blocks(endpoints, stages, io) if mode == "on" else [])


for pair, order in enumerate(plan):
    results = []
    for pos, (side, mode) in enumerate(order):
        slot = out / f"slot-{2*pair+pos:02}"
        slot.mkdir()
        with (slot / "harness.log").open("w") as log:
            subprocess.run([harness, "run", "--app", temp / side / "openstorm",
                            "--app-env", f"T115_BLOCKS={mode}", "--search-only",
                            "--runs", "1", "--search-cache", cache, "--work", slot,
                            "--out", slot / "report.json"], check=True,
                           stdout=log, stderr=subprocess.STDOUT, timeout=180)
        fingerprint = []
        for f in (project, project.with_suffix(".ready"),
                  project / "packages/pkg39/src/feature249/Component49999.tsx"):
            st = f.stat()
            fingerprint.append([st.st_dev, st.st_ino, st.st_mtime_ns, st.st_size])
        if identity is None:
            identity = fingerprint
            (out / "fixture.json").write_text(json.dumps(identity))
        assert identity == fingerprint
        row = dict(pair=pair, position=pos, **collect(slot, side, mode))
        results.append(row)
        with (out / "samples.jsonl").open("a") as log:
            print(json.dumps(row), file=log)
    if order[0][1] != order[1][1]:
        assert results[0]["binary"] == results[1]["binary"]
        with (out / "observer.jsonl").open("a") as log:
            print(json.dumps([dict(pair=pair, side=r["side"], mode=r["mode"],
                                   hit_ms=r["hit_ms"], worker=r["worker"])
                              for r in results]), file=log)
