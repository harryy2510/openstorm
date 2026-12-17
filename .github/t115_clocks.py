"""One real search-only harness invocation per slot. Never subtract timings."""
import json
import os
from pathlib import Path
import subprocess

out = Path("evidence")
temp = Path(os.environ["RUNNER_TEMP"])
cache = temp / "project"
project = cache / "search-fixture-v1"
assert not cache.exists()
harness = temp / "base/target/release/storm-perf"
source = {"base": os.environ["BASE"], "patch": os.environ["PATCHED"]}
arms = [(side, mode) for side in source for mode in ("aggregate", "split")]
ba, bs, pa, ps = arms
# Within revision change clocks, within mode change revision, then identical controls.
pairs = [(ba, bs), (pa, ps), (ba, pa), (bs, ps)]
plan = []
for r in range(3):
    block = pairs[r:] + pairs[:r]
    for first, second in block:
        plan.append([first, second])
    for arm in arms[r:] + arms[:r]:
        plan.append([arm, arm])
    for first, second in reversed(block):
        plan.append([second, first])
(out / "order.json").write_text(json.dumps(plan, indent=2))

# FileIndex sorts Path components. Derive the first matching path using the
# fixture generator's identifier and directory rules without opening any files.
expected = min(Path(f"packages/pkg{i % 40}/src/feature{i % 250}/Component{i}.tsx")
               for i in range(250, 50000, 500))
identity = None
rows = []
pids = set()


def record(lines, tag):
    line, = [line for line in lines if line.startswith(tag + " ")]
    fields = line.split()[1:]
    values = {k: int(v) for k, v in (x.split("=") for x in fields)}
    assert len(fields) == len(values) and min(values.values()) >= 0
    return values


def collect(slot, side, mode):
    lines = (slot / "pr/find-in-files-0.log").read_text().splitlines()
    path_line, = [line for line in lines if line.startswith("t115_path ")]
    _, actual, pid, path = path_line.split(" ", 3)
    assert actual == mode and int(pid) > 0 and pid not in pids
    pids.add(pid)
    assert Path(path).resolve() == (project / expected).resolve(), (path, expected)
    stages = record(lines, "find_stages")
    worker = record(lines, "find_worker")
    tag, other = ("find_io", "aggregate_io") if mode == "split" else ("aggregate_io", "find_io")
    io = record(lines, tag)
    assert not any(line.startswith(other + " ") for line in lines)
    report = json.loads((slot / "report.json").read_text())
    hit, = report["samples"]["find_in_files_first_ms"]
    assert stages["first_hit_us"] == io["first_hit_us"] > 0
    assert hit == io["first_hit_us"] / 1000
    assert stages["visited"] == stages["searched"] == 2501
    assert stages["skipped"] == stages["streams"] == 0 and stages["bytes_read"] == 114494
    assert stages["open_read_us"] <= hit * 1000 + 1
    total = 0
    for op in ("open", "initial_read", "eof_check"):
        assert io[op + "_count"] == 2501
        if mode == "split":
            assert 1 <= io[op + "_first_max_visit"] <= 2501
            assert io[op + "_max_us"] <= io[op + "_total_us"]
            total += io[op + "_total_us"]
    if mode == "split":
        assert 0 <= stages["open_read_us"] - total <= 2
    for key in ("elapsed_us", "thread_cpu_us", "process_cpu_us", "index_jobs",
                "git_jobs", "index_overlap_us", "git_overlap_us"):
        assert worker[key] >= 0
    return dict(side=side, revision=source[side], mode=mode, path=path, pid=int(pid),
                slot=str(slot), hit_ms=hit, stages=stages, worker=worker, io=io)


for pair, order in enumerate(plan):
    for pos, (side, mode) in enumerate(order):
        slot = out / f"slot-{len(rows):02}"
        slot.mkdir()
        app = temp / side / "target/release/openstorm"
        with (slot / "harness.log").open("w") as log:
            subprocess.run([harness, "run", "--app", app, "--app-env", f"T115_CLOCKS={mode}",
                            "--search-only", "--runs", "1", "--search-cache", cache,
                            "--work", slot, "--out", slot / "report.json"],
                           check=True, stdout=log, stderr=subprocess.STDOUT)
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
        print(json.dumps(row), flush=True)
        rows.append(row)
        with (out / "samples.jsonl").open("a") as log:
            print(json.dumps(row), file=log)
assert len(rows) == 72
