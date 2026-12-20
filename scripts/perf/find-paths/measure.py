"""One private snapshot. Only the archived harness times Find."""
from hashlib import sha256
from itertools import product
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from archives import HERE, OUT, PLAN, decode, digest, failure, fresh, read, require, save
from sources import Invalid
sys.path.insert(0, str(HERE.parent/"find-reads"))
from pairs import body, FIELDS, OPS

PATHS = dict(X="perf-main/openstorm", Y="target/release/openstorm")
HIT = "find_in_files_first_ms"
PICKER = ["search_everywhere_p50_ms", "search_everywhere_p99_ms"]
LOGS = ("find_worker", "find_stages", "find_io")
FILES = 50_000
FIXTURE = "search-fixture-v1"


def prepare(cache):
    cache.mkdir()
    for i in range(FILES):
        file = cache/FIXTURE/f"packages/pkg{i%40}/src/feature{i%250}/Component{i}.tsx"
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_bytes(body(i))
    (cache/(FIXTURE+".ready")).write_bytes(str(FILES).encode())


def snapshot(cache):
    content, identity = sha256(), sha256()
    def entry(path):
        s = path.lstat()
        require(not path.is_symlink(), "linked fixture")
        identity.update(str((s.st_dev, s.st_ino, s.st_mtime_ns, s.st_ctime_ns, s.st_size)).encode())
        return s
    entry(cache)
    ready = cache/(FIXTURE+".ready")
    entry(ready)
    require(read(ready, 16) == str(FILES).encode(), "fixture marker")
    root = cache/FIXTURE
    found = set()
    for directory, dirs, names in os.walk(root):
        dirs.sort()
        folder = Path(directory)
        entry(folder)
        require(not any((folder/d).is_symlink() for d in dirs), "linked directory")
        for name in sorted(names):
            file = folder/name
            i = int(re.fullmatch(r"Component([0-9]+)\.tsx", name)[1])
            rel = f"packages/pkg{i%40}/src/feature{i%250}/Component{i}.tsx"
            data = body(i)
            s = entry(file)
            require(i < FILES and i not in found and file == root/rel and file.is_file()
                    and s.st_nlink == 1 and s.st_size == len(data) and file.read_bytes() == data,
                    "changed fixture")
            content.update(rel.encode() + b"\0" + data)
            found.add(i)
    require(len(found) == FILES, "missing fixture files")
    return dict(content=content.hexdigest(), identity=identity.hexdigest())


def samples(raw):
    report = decode(raw)
    values = report["samples"]
    require(report["host"] == "macos-aarch64" and report["paired_launches"] is False
            and set(values) == set(report["metrics"]) == {HIT, *PICKER}, "wrong search report")
    for key, row in values.items():
        require(type(row) is list and len(row) == 1 and type(row[0]) in (int, float)
                and 0 <= row[0] < 180_000 and type(report["metrics"][key]) in (int, float)
                and report["metrics"][key] == row[0], "invalid sample")
    require(values[PICKER[0]] <= values[PICKER[1]], "inverted picker percentiles")
    return values


def records(raw, result):
    for line in raw.splitlines():
        if b"find_" not in line:
            continue
        key, *fields = line.decode("ascii").split(" ")
        require(key in LOGS and key not in result and len(line) < 2048, "duplicate or unknown Find record")
        row = {}
        for field in fields:
            name, number = field.split("=")
            require(name not in row and re.fullmatch("[0-9]{1,12}", number), "invalid Find field")
            row[name] = int(number)
        require(set(row) == set(FIELDS[key].split()), "wrong Find fields")
        result[key] = row
    require(tuple(result) == LOGS, "missing or reordered Find records")


class BackgroundWork(Invalid):
    pass


def costs(values, logs):
    worker, stage, io = (logs[k] for k in LOGS)
    hit = stage["first_hit_us"]
    require(0 < hit == io["first_hit_us"] and hit/1000 == values[HIT][0]
            and stage["visited"] == stage["searched"] == 2501 and stage["bytes_read"] == 114494
            and stage["skipped"] == stage["streams"] == stage["mixed_stream_us"] == 0, "unequal Find work")
    split = {}
    for op in OPS:
        total = split[op+"_total_us"] = io[op+"_total_us"]
        maximum = io[op+"_max_us"]
        require(io[op+"_count"] == 2501 and 1 <= io[op+"_first_max_visit"] <= 2501
                and maximum <= total < (maximum+1)*2501, "invalid operation counts or maximum")
    require(0 <= stage["open_read_us"] - sum(split.values()) <= 2
            and stage["metadata_us"] + stage["open_read_us"] + stage["slice_match_us"]
            <= worker["elapsed_us"] and hit <= worker["elapsed_us"], "inconsistent stage times")
    counters = ("git_jobs", "git_overlap_us", "index_jobs", "index_overlap_us")
    if any(worker[key] != 0 for key in counters):
        raise BackgroundWork(" ".join(f"{key}={worker[key]}" for key in counters))
    return {**split, **{k: stage[k] for k in ("first_hit_us", "metadata_us", "open_read_us", "slice_match_us")},
            **{k: worker[k] for k in ("elapsed_us", "thread_cpu_us", "process_cpu_us")}}


def command(i):
    return ["driver", "run", "--app", PATHS[PLAN[i]["location"]], "--search-only", "--runs", "1",
            "--search-cache", "cache", "--work", f"slot-{i}", "--out", f"slot-{i}/report.json"]


def check_args(i, argv):
    require(len(argv) == 13 and argv[:3] == ["driver", "run", "--app"]
            and argv[3] == PATHS[PLAN[i]["paths"][PLAN[i]["position"]-1]]
            and argv[4:] == ["--search-only", "--runs", "1", "--search-cache", "cache",
                              "--work", f"slot-{i}", "--out", f"slot-{i}/report.json"], "wrong launch")


def binaries(root, app, hashes, side):
    result = dict(app=digest(read(app, 128 << 20)), driver=digest(read(root/"driver", 128 << 20)))
    require(result == dict(app=hashes[side], driver=hashes["driver"]), "binary drift")
    return result


def launch(root, i, sources, fixture, run=subprocess.run):
    work = root/f"slot-{i}"
    plan = PLAN[i]
    side = plan["app"]
    app = root/PATHS[plan["location"]]
    slot = dict(index=i, **plan, logs={})
    work.mkdir()
    try:
        (work/"tmp").mkdir()
        app.parent.mkdir(parents=True, exist_ok=True)
        app.unlink(missing_ok=True)
        shutil.copyfile(root/side, app)
        app.chmod(0o500)
        argv = command(i)
        check_args(i, argv)
        actual = [str(root/x) if n in (0, 3, 8, 10, 12) else x for n, x in enumerate(argv)]
        slot["before"] = binaries(root, app, sources["hashes"], side)
        slot["fixture"] = snapshot(root/"cache")
        require(slot["fixture"] == fixture, "snapshot drift before launch")
        for key in "AB":
            fresh(sources["inputs"][key]["expires"])
        try:
            process = run(actual, cwd=work, env=dict(PATH="/usr/bin:/bin:/usr/sbin:/sbin",
                          HOME=str(work), TMPDIR=str(work/"tmp")), timeout=180,
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            observed = [a.removeprefix(str(root)+"/") for a in process.args]
            check_args(i, observed)
            require(process.args == [str(root/x) if n in (0, 3, 8, 10, 12) else x
                                     for n, x in enumerate(observed)], "relative launch path")
            slot.update(argv=observed, exit=process.returncode)
        finally:
            try:
                slot["after"] = binaries(root, app, sources["hashes"], side)
                require(snapshot(root/"cache") == fixture, "snapshot drift after launch")
            finally:
                try:
                    raw = read(work/"report.json")
                    slot["report_hash"] = digest(raw)
                    slot["samples"] = samples(raw)
                finally:
                    raw = read(work/"pr/find-in-files-0.log", 65536)
                    slot["log_hash"] = digest(raw)
                    records(raw, slot["logs"])
        require(slot["exit"] == 0, "driver failed")
        slot["costs"] = costs(slot["samples"], slot["logs"])
        return slot
    finally:
        save(OUT/f"slot-{i}.json", slot)


def reconcile(root, slots, hashes, fixture):
    require(len(slots) == len(PLAN) == 32, "incomplete schedule")
    seen = set()
    for i, (row, plan) in enumerate(zip(slots, PLAN)):
        check_args(i, row["argv"])
        require(row["index"] == i and row["exit"] == 0 and row["fixture"] == fixture
                and all(row[k] == v for k, v in plan.items())
                and row["before"] == row["after"] == dict(app=hashes[plan["app"]], driver=hashes["driver"]),
                "wrong slot binding")
        for key, name in (("report_hash", "report.json"), ("log_hash", "pr/find-in-files-0.log")):
            value = digest(read(root/f"slot-{i}"/name))
            require(value == row[key] and value not in seen, "changed or reused evidence")
            seen.add(value)
        require(row == decode(read((OUT/f"slot-{i}.json").resolve()))
                and row["costs"] == costs(row["samples"], row["logs"]), "changed slot journal")
    return contrasts([row["costs"] for row in slots])


def contrasts(rows):
    require(len(rows) == 32 and rows[0] and all(row.keys() == rows[0].keys() for row in rows),
            "missing costs")
    output = {}
    axes = ("B-A", "Y-X", "2-1")
    for metric in rows[0]:
        blocks = []
        for block in (1, 2):
            cells = {"".join(k): [] for k in product("AB", "XY", "12")}
            controls = {}
            for p, row in zip(PLAN, rows):
                if p["block"] != block:
                    continue
                value = row[metric]
                require(type(value) is int and value >= 0, "invalid cost")
                cells[p["app"]+p["location"]+str(p["position"])].append(value)
                if p["apps"] in ("AA", "BB"):
                    controls.setdefault(p["apps"]+p["paths"], []).append(value)
            require(all(len(c) == 2 for c in cells.values()), "incomplete cell")
            spread = max(abs(a-b) for a, b in cells.values())
            means = {k: sum(c)/2 for k, c in cells.items()}
            deltas = {}
            for n, axis in enumerate(axes):
                hi, lo = axis[0], axis[-1]
                deltas[axis] = {k[:n]+"*"+k[n+1:]: means[k[:n]+hi+k[n+1:]]-v
                                for k, v in means.items() if k[n] == lo}
            blocks.append(dict(means=means, spread=spread, controls=controls, deltas=deltas))
        signs = {}
        for axis in axes:
            signs[axis] = next((s for s in (1, -1) if all(s*d > b["spread"] for b in blocks
                                for d in b["deltas"][axis].values())), 0)
        output[metric] = dict(blocks=blocks, signs=signs)
    return output


def handoff(report):
    probes = {"B-A": "T137-style matched metadata, open and read wall and worker CPU probes with off controls",
              "Y-X": "isolate executable staging", "2-1": "isolate prior launch work"}
    actions = {}
    for axis, step in probes.items():
        affected = [k for k, v in report.items() if v["signs"][axis]]
        actions[axis] = dict(metrics=affected, next_step=step if affected else "unresolved variation")
    return actions


def collect(root, run=subprocess.run):
    sources = decode(read((OUT/"sources.json").resolve()))
    prepare(root/"cache")
    fixture = snapshot(root/"cache")
    save(OUT/"fixture.json", fixture)
    slots = []
    for i in range(len(PLAN)):
        try:
            slots.append(launch(root, i, sources, fixture, run))
        except BackgroundWork as error:
            reason = f"slot-{i} rejected for nonzero Find background counters: {error}"
            save(OUT/"failure.json", dict(stage="measurement", reason=reason, outcome="inconclusive"))
            raise SystemExit(reason) from None
    report = reconcile(root, slots, sources["hashes"], fixture)
    save(OUT/"contrasts.json", report)
    save(OUT/"dm.json", handoff(report))


if __name__ == "__main__":
    try:
        collect(Path(sys.argv[1]).resolve())
    except Exception as error:
        failure("measurement", error)
