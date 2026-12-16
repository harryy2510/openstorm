"""One stock main workload per tree. Never inspect project bytes before all runs end."""
import hashlib
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import time

ORDER = ("R1", "G1", "G2", "R2")
OUT = Path("target/evidence")
CACHE = Path("target/search-fixture")
WORK = Path("target/perf")
REPORT = Path("perf-report.json")
TREE = "search-fixture-v1"
MARKER = TREE + ".ready"
LAST = TREE + "/packages/pkg39/src/feature249/Component49999.tsx"
REVISION = os.environ["REVISION"]
SOURCE = os.environ["SOURCE_RUN"]


def save(path, data):
    path.write_text(json.dumps(data, indent=2) + "\n")


def identity():
    result = {}
    for name in (TREE, MARKER, LAST):
        entry = (CACHE / name).lstat()
        expected = stat.S_ISDIR if name == TREE else stat.S_ISREG
        if not expected(entry.st_mode):
            raise ValueError(f"wrong type for {name}")
        result[name] = [entry.st_dev, entry.st_ino, entry.st_size,
                        entry.st_mtime_ns, entry.st_ctime_ns]
    return result


def context(path):
    with path.open("w") as stream:
        print(time.time_ns(), time.monotonic_ns(), file=stream, flush=True)
        for command in ("uptime", "vm_stat"):
            subprocess.run([command], stdout=stream, check=True)


def measure(block):
    directory = OUT / block
    directory.mkdir()
    if WORK.exists() or REPORT.exists():
        raise ValueError("unexpected previous workload")
    before = None
    if block.startswith("R"):
        hit = os.environ.pop("HIT")
        key = os.environ.pop("MATCHED")
        save(directory / "restore.json", dict(hit=hit, key=key))
        if hit != "true" or key != os.environ["CACHE_KEY"]:
            raise ValueError("no exact restore")
        before = identity()
    elif os.path.lexists(CACHE):
        raise ValueError("generation requires an absent cache")
    save(directory / "before.json", before)
    command = [
        "target/release/storm-perf", "run", "--app", "target/release/openstorm",
        "--revision", REVISION, "--run-id", SOURCE, "--runs", "3", "--launches", "5",
        "--idle-secs", "30", "--out", str(REPORT), "--work", str(WORK),
        "--search-cache", str(CACHE),
    ]
    save(directory / "command.json", command)
    context(directory / "start.txt")
    with (directory / "harness.log").open("w") as stream:
        subprocess.run(command, check=True, stdout=stream, stderr=subprocess.STDOUT)
    context(directory / "end.txt")
    after = identity()
    save(directory / "after.json", after)
    if before is not None and before != after:
        raise ValueError("restored tree, ready marker or sentinel changed")
    REPORT.rename(directory / REPORT.name)
    WORK.rename(directory / "perf")
    CACHE.rename(directory / "fixture")


def record(lines, tag):
    line, = [line for line in lines if line.startswith(tag + " ")]
    pairs = [pair.split("=") for pair in line.split()[1:]]
    values = {k: int(v) for k, v in pairs}
    if len(values) != len(pairs) or min(values.values()) < 0:
        raise ValueError(f"invalid {tag} fields")
    return values


def collect(block):
    directory = OUT / block
    data = json.loads((directory / REPORT.name).read_text())
    idle = data["idle"]
    if (data["host"] != "macos-aarch64" or data["paired_launches"] is not False
            or idle["revision"] != REVISION or idle["run_id"] != int(SOURCE)
            or idle["role"] != "candidate" or idle["sample_seconds"] != 30):
        raise ValueError(f"{block} wrong workload or source")
    samples = data["samples"]
    for key, count in (("cold_start_ms", 15), ("open_to_highlight_ms", 15),
                       ("search_everywhere_p99_ms", 3), ("find_in_files_first_ms", 3)):
        if len(samples[key]) != count:
            raise ValueError(f"{block} wrong sample count for {key}")
    rows = []
    for r, hit in enumerate(samples["find_in_files_first_ms"]):
        log = directory / "perf" / "pr" / f"find-in-files-{r}.log"
        lines = log.read_text().splitlines()
        stage = record(lines, "find_stages")
        worker = record(lines, "find_worker")
        if (stage["first_hit_us"] / 1000 != hit or stage["visited"] != 2501
                or stage["searched"] != 2501 or stage["bytes_read"] != 114494
                or stage["skipped"] or stage["streams"] or stage["mixed_stream_us"]):
            raise ValueError(f"{log} callback or work mismatch")
        row = dict(block=block, round=r, **stage, **worker)
        print(json.dumps(row), flush=True)
        rows.append(row)
    return rows


def fingerprint(block):
    # All four workloads have ended. Include relative paths and complete bodies.
    parent = OUT / block / "fixture"
    if (parent / MARKER).read_bytes() != b"50000":
        raise ValueError(f"{block} invalid marker")
    root = parent / TREE
    digest = hashlib.sha256()
    count = 0
    for path in sorted(root.rglob("*")):
        if path.is_symlink():
            raise ValueError(f"unexpected link {path}")
        if path.is_dir():
            continue
        if not path.is_file() or path.suffix != ".tsx":
            raise ValueError(f"unexpected entry {path}")
        digest.update(path.relative_to(root).as_posix().encode() + b"\0")
        digest.update(hashlib.sha256(path.read_bytes()).digest())
        count += 1
    if count != 50000:
        raise ValueError(f"{block} has {count} files")
    return digest.hexdigest()


def compare():
    blocks = {name: collect(name) for name in ORDER}
    save(OUT / "observations.json", blocks)
    identities = [json.loads((OUT / name / "after.json").read_text()) for name in ORDER]
    for key in (TREE, MARKER, LAST):
        if len({tuple(item[key][:2]) for item in identities}) != len(ORDER):
            raise ValueError(f"reused identity for {key}")
    hashes = {name: fingerprint(name) for name in ORDER}
    save(OUT / "trees.json", hashes)
    if len(set(hashes.values())) != 1:
        raise ValueError("restored and generated projects differ")
    keys = ("first_hit_us", "open_read_us", "metadata_us", "slice_match_us",
            "elapsed_us", "thread_cpu_us", "process_cpu_us", "git_overlap_us", "index_overlap_us")
    for left, right in (("R1", "G1"), ("R2", "G2")):
        for i in range(3):
            print(left, "minus", right, "round", i,
                  {k: blocks[left][i][k] - blocks[right][i][k] for k in keys})


if __name__ == "__main__":
    action, = sys.argv[1:]
    if action == "compare":
        compare()
    elif action in ORDER:
        measure(action)
    else:
        raise ValueError(action)
