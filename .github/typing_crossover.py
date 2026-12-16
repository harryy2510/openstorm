"""One fixed typing crossover on archived binaries. No comparison gate."""
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import sys
import time
import zipfile

ORDER = ("CM", "MM", "CC", "MC", "MC", "CC", "MM", "CM")
MERGE = "de40fd08aaa298fb37fc5a887ad9098862ebdd69"
HEAD = "308521823bf4449c3bf139a9d42da54295e4ac3b"
MAIN = "af648ccd17d34e2fcc25c15e91e40e32fccea592"
SOURCES = {
    "C": (MERGE, 49907886383, 153812629733, 17049299480,
          "1b15d72ba362a8a23cd455d827bc62e10e3dbe0312caaca80d4efe3307b5d0ac"),
    "M": (MAIN, 49905845341, 153805373678, 17048718246,
          "c02b824ed6e99045e65fce173e8d218f68057d6235da0cb829430fb959a4c141"),
}
ROLES = {"A": ("candidate", "pr"), "B": ("baseline", "main")}
ROOT = Path("target")
HARNESS = ROOT / "C/storm-perf"
OUT = ROOT / "evidence"
CACHE = ROOT / "search-fixture"
REPO = "repos/harryy2510/openstorm"


def save(path, data):
    path.write_text(json.dumps(data, indent=2, allow_nan=False) + "\n")


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def api(route, name):
    value = json.loads(subprocess.check_output(["gh", "api", f"{REPO}/{route}"]))
    save(OUT / (name + ".json"), value)
    return value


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
            (HEAD, "agent/t120-find-probe", "pull_request", "failure") if label == "C"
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
                or a["workflow_run"]["head_sha"] != revision
                or a["workflow_run"]["head_branch"] != branch):
            raise ValueError(f"{label} source mismatch")
        src = ROOT / label
        src.mkdir()
        archive = src / "binaries.zip"
        with archive.open("xb") as stream:
            subprocess.run(["gh", "api", f"{REPO}/actions/artifacts/{artifact}/zip"],
                           stdout=stream, check=True)
        if digest(archive) != sha:
            raise ValueError(f"{label} digest mismatch")
        with zipfile.ZipFile(archive) as z:
            if sorted(z.namelist()) != ["openstorm", "storm-perf"]:
                raise ValueError("unexpected members")
            for name in z.namelist():
                path = Path(z.extract(name, src))
                path.chmod(0o555)
                hashes[label + "/" + name] = digest(path)
    save(OUT / "hashes.json", hashes)
    if hashes["C/storm-perf"] != hashes["M/storm-perf"]:
        raise ValueError("harness differs")


def source(slot, label):
    revision, run, *_ = SOURCES[label]
    return dict(role=ROLES[slot][0], revision=revision, run_id=run)


def command(directory, pair):
    a, b = pair
    return [
        str(HARNESS), "run", "--app", "target/A/openstorm", "--base", "target/B/openstorm",
        "--base-out", str(directory / "B.json"), "--base-revision", SOURCES[b][0],
        "--base-run-id", str(SOURCES[b][1]), "--revision", SOURCES[a][0],
        "--run-id", str(SOURCES[a][1]), "--runs", "3", "--launches", "5",
        "--idle-secs", "30", "--out", str(directory / "A.json"),
        "--work", str(directory / "work"), "--search-cache", str(CACHE),
    ]


def cache_identity():
    tree = CACHE / "search-fixture-v1"
    marker = CACHE / "search-fixture-v1.ready"
    last = tree / "packages/pkg39/src/feature249/Component49999.tsx"
    if not tree.is_dir() or not last.is_file() or marker.read_bytes() != b"50000":
        raise ValueError("incomplete search cache")
    return [p.stat().st_ino for p in (tree, marker, last)]


def measure():
    hit, key = os.environ["HIT"], os.environ["MATCHED"]
    save(OUT / "restore.json", dict(hit=hit, key=key))
    if hit != "true" or key != os.environ["CACHE_KEY"]:
        raise ValueError("missing exact restore")
    cache = cache_identity()
    hashes = json.loads((OUT / "hashes.json").read_text())
    # No Actions credentials, command files, app overrides or injected delay.
    env = {k: os.environ[k] for k in ("PATH", "HOME", "USER", "TMPDIR", "LANG",
                                     "LOGNAME", "__CF_USER_TEXT_ENCODING") if k in os.environ}
    sessions = []
    for block, pair in enumerate(ORDER, 1):
        directory = OUT / str(block)
        directory.mkdir()
        argv = command(directory, pair)
        manifest = dict(block=block, pair=pair, command=argv, slots={}, cache=cache,
                        harness=str(HARNESS), harness_sha256=digest(HARNESS))
        if manifest["harness_sha256"] != hashes["C/storm-perf"] or cache_identity() != cache:
            raise ValueError("changed harness or cache")
        for slot, label in zip("AB", pair):
            # New inode on every copy, including consecutive identical blocks.
            folder = ROOT / slot
            folder.mkdir()
            path = folder / "openstorm"
            shutil.copyfile(ROOT / label / "openstorm", path)
            path.chmod(0o755)
            sha = digest(path)
            if sha != hashes[label + "/openstorm"]:
                raise ValueError("wrong executable")
            manifest["slots"][slot] = dict(source=label, path=str(path), sha256=sha,
                                            **source(slot, label))
        manifest["start_unix_ns"] = time.time_ns()
        save(directory / "manifest.json", manifest)
        try:
            with (directory / "harness.log").open("xb") as stream:
                print(f"Starting block {block} {pair}", flush=True)
                result = subprocess.run(argv, env=env, stdout=stream, stderr=subprocess.STDOUT)
                manifest["exit"] = result.returncode
                result.check_returncode()
        finally:
            manifest["end_unix_ns"] = time.time_ns()
            save(directory / "manifest.json", manifest)
        for slot in "AB":
            path = ROOT / slot / "openstorm"
            if digest(path) != manifest["slots"][slot]["sha256"]:
                raise ValueError("app changed during measurement")
            path.unlink()
            path.parent.rmdir()
        if cache_identity() != cache:
            raise ValueError("search cache changed")
        rows = collect(directory, block, pair)
        save(directory / "typing.json", rows)
        sessions.extend(rows)
    save(OUT / "positions.json", compare(sessions))


def ranks(frames):
    ordered = sorted(frames)
    return {f"p{q}": ordered[math.ceil(q / 100 * len(frames)) - 1]
            for q in (50, 95, 99, 100)}


def collect(directory, block, pair):
    work = directory / "work"
    index = [json.loads(line) for line in (work / "editor-rounds.log").read_text().splitlines()]
    if len(index) != 12:
        raise ValueError("expected 12 attempts")
    samples = {}
    offsets = {}
    for slot, label in zip("AB", pair):
        report = json.loads((directory / f"{slot}.json").read_text())
        idle = report["idle"]
        if (report["host"] != "macos-aarch64" or report["paired_launches"] is not True
                or any(idle[k] != v for k, v in source(slot, label).items())
                or idle["sample_seconds"] != 30
                or any(type(idle[k]) is not bool for k in ("active_at_start", "active_throughout"))):
            raise ValueError("wrong report source or workload")
        samples[slot] = s = report["samples"]
        for name in ("cold_start_ms", "open_to_highlight_ms", "search_everywhere_p99_ms",
                     "find_in_files_first_ms", "keystroke_p50_ms", "keystroke_p99_ms",
                     "scroll_p50_ms", "scroll_p99_ms", "keystroke_missed", "scroll_frames_over_budget"):
            if len(s[name]) != (15 if name in ("cold_start_ms", "open_to_highlight_ms") else 3):
                raise ValueError(f"wrong sample count for {name}")
        for kind in ("keystroke", "scroll"):
            offsets[slot, kind] = 0

    sessions = []
    for i, row in enumerate(index):
        sample = i // 4
        position = 1 + (i // 2) % 2
        slot = ("AB" if sample != 1 else "BA")[position - 1]
        label = pair["AB".index(slot)]
        session, kind = ("scroll", "scroll") if i % 2 else ("type", "keystroke")
        log = f"{ROLES[slot][1]}/{session}-{sample + 1}.log"
        end = row["frame_end"]
        start = offsets[slot, kind]
        expected = dict(session=session, round=sample + 1, position=position,
                        log=log, success=True, sample_index=sample, frame_start=start,
                        frame_end=end, **source(slot, label))
        if (row != expected or any(type(row[k]) is not type(v) for k, v in expected.items())
                or type(end) is not int or not (work / log).is_file()):
            raise ValueError(f"invalid index row {i}")
        s = samples[slot]
        pool = s[kind + "_ms"]
        if not start < end <= min(start + 1000, len(pool)):
            raise ValueError("invalid frame slice")
        offsets[slot, kind] = end
        frames = pool[start:end]
        if any(type(t) not in (float, int) or not math.isfinite(t) or t < 0 for t in frames):
            raise ValueError("invalid frame")
        stats = ranks(frames)
        for q in ("p50", "p99"):
            if s[f"{kind}_{q}_ms"][sample] != stats[q]:
                raise ValueError("percentile mismatch")
        misses = 1000 - len(frames)
        if session == "scroll":
            if s["scroll_frames_over_budget"][sample] != misses + sum(t > 1000 / 120 for t in frames):
                raise ValueError("scroll count mismatch")
        else:
            if s["keystroke_missed"][sample] != misses:
                raise ValueError("typing count mismatch")
            sessions.append(dict(block=block, pair=pair, slot=slot, source=label,
                                 missed=misses, frames_ms=frames, **row, **stats))
    for (slot, kind), end in offsets.items():
        if end != len(samples[slot][kind + "_ms"]):
            raise ValueError("unindexed frames")
    return sessions


def compare(rows):
    # Within each execution position, compare median session p99 in ms.
    # Controls show the observed A-B spread with each source held fixed.
    result = {}
    for position in (1, 2):
        groups = {}
        for pair in ("CM", "MC", "CC", "MM"):
            for slot in "AB":
                part = [r for r in rows if r["pair"] == pair and r["slot"] == slot
                        and r["position"] == position]
                if len(part) != (4 if (slot == "A") == (position == 1) else 2):
                    raise ValueError("unbalanced crossover")
                groups[pair + slot] = dict(source=part[0]["source"], slot=slot, pair=pair,
                    p99_ms=[r["p99"] for r in part], missed=sum(r["missed"] for r in part),
                    median_p99_ms=statistics.median(r["p99"] for r in part))
        m = {k: v["median_p99_ms"] for k, v in groups.items()}
        spreads = {pair: m[pair + "A"] - m[pair + "B"] for pair in ("CC", "MM")}
        swaps = {"A": m["CMA"] - m["MCA"], "B": m["MCB"] - m["CMB"]}
        control = max(map(abs, spreads.values()))
        result[position] = dict(groups=groups, control_A_minus_B_ms=spreads,
            swap_C_minus_M_ms=swaps, largest_absolute_control_ms=control,
            swap_magnitude_beyond_controls={k: abs(v) > control for k, v in swaps.items()},
            mixed_A_minus_B_ms={p: m[p + "A"] - m[p + "B"] for p in ("CM", "MC")})
        print(json.dumps(result[position]))
    return result


if __name__ == "__main__":
    action, = sys.argv[1:]
    {"pin": pin, "measure": measure}[action]()
