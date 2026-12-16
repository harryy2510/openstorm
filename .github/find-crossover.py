"""Branch-only diagnostic. Keep the archived harness and both applications untouched."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import time
import zipfile

# (pr source, main source, pr path). Roles are positions, not identities.
# Mirror pair types across time and reverse the paths on the second pass.
ORDER = {
    "A": ("M", "M", "release"), "B": ("P", "M", "other"),
    "C": ("P", "P", "release"), "D": ("M", "P", "other"),
    "E": ("M", "P", "release"), "F": ("P", "P", "other"),
    "G": ("P", "M", "release"), "H": ("M", "M", "other"),
}
# Prior verified crossover 49814836747, computed only after all timing.
EXPECTED_TREE = "ff173abbd818aa84cc731ab866d6f15b3de6408ca6c4c98039aa2cc28b01a122"
MERGE = "87575704e6837d1e2712cf317110e4eff8465eef"
HEAD = "a8d0411e026838788cc1f4ee923913ab65ade3de"
MAIN = "a7a9de2f8ca1020b69215bc382cf303cd2770a3d"
SOURCES = {
    "P": (MERGE, 49808914929, 153460754549, 17005814483,
          "ed0d2e3d17e3b4d3c04e8b4736dd11d2a16bb4968a943c688f4a3d484683e92c"),
    "M": (MAIN, 49806460277, 153451743546, 17006706237,
          "36af344511682da5f546dc66b0cd7438bc32a7b708fc636950cf75a21c68cf06"),
}
RELEASE = Path("target/release/openstorm")
OTHER = Path("perf-main/openstorm")
HARNESS = Path("target/release/storm-perf")
BASE = Path("perf-main.json")
OUT = Path("target/evidence")
CACHE = Path("target/search-fixture")
WORK = Path("target/perf")
REPORT = Path("perf-report.json")
TREE = "search-fixture-v1"
MARKER = TREE + ".ready"
LAST = TREE + "/packages/pkg39/src/feature249/Component49999.tsx"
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


def api(route, name):
    url = f"repos/{os.environ['GITHUB_REPOSITORY']}/{route}"
    value = json.loads(subprocess.check_output(["gh", "api", url]))
    save(OUT / (name + ".json"), value)
    return value


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def pin():
    OUT.mkdir(parents=True)
    save(OUT / "runner.json", {k: os.getenv(k) for k in (
        "GITHUB_SHA", "GITHUB_RUN_ID", "GITHUB_RUN_ATTEMPT", "ImageVersion", "ImageOS")})
    if os.uname().machine != "arm64" or os.environ["GITHUB_RUN_ATTEMPT"] != "1":
        raise ValueError("requires first attempt on Apple silicon")
    merge = api(f"commits/{MERGE}", "merge")
    if merge["sha"] != MERGE or [p["sha"] for p in merge["parents"]] != [MAIN, HEAD]:
        raise ValueError("different merge")
    key = os.environ["CACHE_KEY"]
    caches = api(f"actions/caches?key={key}&ref=refs/heads/main", "cache")
    if [c["id"] for c in caches["actions_caches"] if c["key"] == key and
        c["version"] == "1676cb9347f3945169eadbb9e8235297b0438a03aecbb50e5a0c04254665565d"
        and c["size_in_bytes"] == 1898006] != [12130608862] or CACHE.exists():
        raise ValueError("wrong cache")
    hashes = {}
    for label, (_, run, job, artifact, sha) in SOURCES.items():
        revision, branch, event, result = (
            (HEAD, "agent/t110-idle-activity", "pull_request", "failure") if label == "P"
            else (MAIN, "main", "push", "success"))
        r = api(f"actions/runs/{run}", label + "-run")
        j = api(f"actions/jobs/{job}", label + "-job")
        a = api(f"actions/artifacts/{artifact}", label + "-artifact")
        if (r["id"] != run or r["head_branch"] != branch or r["event"] != event
                or r["path"] != ".github/workflows/ci.yml" or j["id"] != job
                or j["name"] != "macos" or j["run_id"] != run
                or any(x["head_sha"] != revision or x["conclusion"] != result
                       or x["run_attempt"] != 1 for x in (r, j))
                or a["id"] != artifact or a["name"] != "macos-binaries" or a["expired"]
                or a["digest"] != "sha256:" + sha or a["workflow_run"]["id"] != run
                or a["workflow_run"]["head_sha"] != revision):
            raise ValueError(f"{label} source mismatch")
        src = Path("target") / label
        src.mkdir()
        archive = src / "binaries.zip"
        with archive.open("wb") as stream:
            subprocess.run(["gh", "api", f"repos/{os.environ['GITHUB_REPOSITORY']}/actions/artifacts/{artifact}/zip"],
                           stdout=stream, check=True)
        if digest(archive) != sha:
            raise ValueError(f"{label} digest mismatch")
        with zipfile.ZipFile(archive) as z:
            if sorted(z.namelist()) != ["openstorm", "storm-perf"]:
                raise ValueError("unexpected members")
            for name in z.namelist():
                path = Path(z.extract(name, src))
                path.chmod(0o755)
                hashes[label + "/" + name] = digest(path)
    if hashes["P/storm-perf"] != hashes["M/storm-perf"]:
        raise ValueError("different harnesses")
    save(OUT / "hashes.json", hashes)
    RELEASE.parent.mkdir()
    OTHER.parent.mkdir()
    Path("target/P/storm-perf").rename(HARNESS)


def positions(block):
    first, second, path = ORDER[block]
    left, right = (RELEASE, OTHER) if path == "release" else (OTHER, RELEASE)
    return {"pr": (first, left), "main": (second, right)}


def measure(block):
    sides = positions(block)
    first, app = sides["pr"]
    second, base = sides["main"]
    directory = OUT / block
    directory.mkdir()
    hit, key = os.environ.pop("HIT"), os.environ.pop("MATCHED")
    save(directory / "restore.json", dict(hit=hit, key=key))
    if hit != "true" or key != os.environ["CACHE_KEY"]:
        raise ValueError("missing exact restore")
    if any(p.exists() for p in (WORK, REPORT, BASE, RELEASE, OTHER)):
        raise ValueError("previous block not parked")
    before = identity()
    save(directory / "before.json", before)
    hashes = json.loads((OUT / "hashes.json").read_text())
    manifest = {}
    for side, (label, path) in sides.items():
        shutil.copy2(Path("target") / label / "openstorm", path)
        sha = digest(path)
        if sha != hashes[label + "/openstorm"]:
            raise ValueError("app mismatch")
        manifest[side] = dict(binary=label, path=str(path), sha256=sha,
                              revision=SOURCES[label][0], run_id=SOURCES[label][1])
    save(directory / "positions.json", manifest)
    if digest(HARNESS) != hashes["P/storm-perf"]:
        raise ValueError("harness mismatch")
    command = [
        str(HARNESS), "run", "--app", str(app), "--base", str(base),
        "--base-out", str(BASE), "--base-revision", SOURCES[second][0],
        "--base-run-id", str(SOURCES[second][1]), "--revision", SOURCES[first][0],
        "--run-id", str(SOURCES[first][1]), "--runs", "3", "--launches", "5",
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
    if before != after:
        raise ValueError("restored tree, ready marker or sentinel changed")
    for label, path in sides.values():
        if digest(path) != hashes[label + "/openstorm"]:
            raise ValueError("changed executable")
        path.unlink()
    for path in (REPORT, BASE, WORK):
        path.rename(directory / path.name)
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
    rows = []
    for side, (label, path) in positions(block).items():
        revision, run = SOURCES[label][:2]
        report, role = (REPORT, "candidate") if side == "pr" else (BASE, "baseline")
        data = json.loads((directory / report.name).read_text())
        idle = data["idle"]
        if (data["host"] != "macos-aarch64" or data["paired_launches"] is not True
                or idle["revision"] != revision or idle["run_id"] != run
                or idle["role"] != role or idle["sample_seconds"] != 30
                or not isinstance(idle["active_at_start"], bool)
                or not isinstance(idle["active_throughout"], bool)):
            raise ValueError(f"{block} wrong workload, focus or source")
        samples = data["samples"]
        for key, count in (("cold_start_ms", 15), ("open_to_highlight_ms", 15),
                           ("search_everywhere_p99_ms", 3), ("find_in_files_first_ms", 3)):
            if len(samples[key]) != count:
                raise ValueError(f"{block} wrong sample count for {key}")
        for r, hit in enumerate(samples["find_in_files_first_ms"]):
            log = directory / "perf" / side / f"find-in-files-{r}.log"
            lines = log.read_text().splitlines()
            stage = record(lines, "find_stages")
            worker = record(lines, "find_worker")
            if (stage["first_hit_us"] / 1000 != hit or stage["visited"] != 2501
                    or stage["searched"] != 2501 or stage["bytes_read"] != 114494
                    or stage["skipped"] or stage["streams"] or stage["mixed_stream_us"]):
                raise ValueError(f"{log} callback or work mismatch")
            # measure_project visits pr/main, main/pr, pr/main.
            slot = {"pr": (1, 4, 5), "main": (2, 3, 6)}[side][r]
            rows.append(dict(block=block, slot=slot, round=r, side=side, binary=label,
                             idle_active_at_start=idle["active_at_start"],
                             idle_active_throughout=idle["active_throughout"],
                             path=str(path), **stage, **worker))
    return sorted(rows, key=lambda row: row["slot"])


def fingerprint(block):
    # All eight workloads have ended. Include relative paths and complete bodies.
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
    pairs = []
    for block, rows in blocks.items():
        if [x["side"] for x in rows] != ["pr", "main", "main", "pr", "pr", "main"]:
            raise ValueError("invalid session order")
        for a, b in zip(rows[::2], rows[1::2]):
            # Keep opening pairs separate. Always subtract earlier from later.
            pairs.append(dict(block=block, round=a["round"], slots=[a["slot"], b["slot"]],
                              sources=a["binary"] + b["binary"], first_path=a["path"],
                              second_minus_first_us={k: b[k] - a[k] for k in (
                                  "first_hit_us", "open_read_us", "metadata_us", "thread_cpu_us",
                                  "process_cpu_us", "git_overlap_us", "index_overlap_us")}))
    save(OUT / "pairs.json", pairs)
    identities = [json.loads((OUT / name / "after.json").read_text()) for name in ORDER]
    for key in (TREE, MARKER, LAST):
        if len({tuple(item[key][:2]) for item in identities}) != len(ORDER):
            raise ValueError(f"reused identity for {key}")
    hashes = {name: fingerprint(name) for name in ORDER}
    save(OUT / "trees.json", hashes)
    if set(hashes.values()) != {EXPECTED_TREE}:
        raise ValueError("restored projects differ from crossover")
    for rows in blocks.values():
        for row in rows:
            print(json.dumps(row), flush=True)


if __name__ == "__main__":
    action, = sys.argv[1:]
    if action == "pin":
        pin()
    elif action == "compare":
        compare()
    elif action in ORDER:
        measure(action)
    else:
        raise ValueError(action)
