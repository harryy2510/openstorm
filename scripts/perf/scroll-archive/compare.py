"""Reconcile ordinary paired runs against an independent editor launch schedule."""
import math
from pathlib import Path
import re
import stat
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from sources import INDEX, OUT, REPORTS, SOURCE, TOOLS, decode, digest, failure, require, save

ORDER = ("BA", "AA", "BB", "AB", "AB", "BB", "AA", "BA")
ROLES = ("candidate", "baseline")
COUNT = "scroll_frames_over_budget"


def read(path, limit=1 << 20):
    info = path.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and info.st_size <= limit
            and path.resolve() == path.absolute(), "linked, reused or oversize evidence")
    return path.read_bytes()


def preserve(path, dest):
    # Copy only fixed report/index/log names. Never follow an index-supplied path.
    for name in REPORTS + [INDEX] + [f"target/perf/{role}/{kind}-{r}.log"
            for role in ("pr", "main") for kind in ("type", "scroll") for r in range(1, 4)]:
        source = path / name
        if not source.exists():
            continue
        data = read(source, 1 << 20 if name in REPORTS else 65536)
        if name.endswith(".log") and name != INDEX:
            data = re.sub(rb"[^\t\n -~]", b"?", data)
            data = re.sub(rb"(?:https?://|/Users/|/private/|/var/)\S+", b"[redacted]", data)
        target = dest / name
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)


def rank(values, pct):
    return sorted(values)[(len(values) * pct + 99) // 100 - 1]


def counts(values, reference):
    require(0 < len(values) <= 1000 and all(type(v) in (float, int)
            and math.isfinite(v) and v >= 0 for v in values), "invalid painted frames")
    late = [i for i, ms in enumerate(values, 1) if ms > 1000 / 120]
    missed = 1000 - len(values)
    result = dict(painted=len(values), p99_ms=rank(values, 99), late=len(late),
                  misses=missed, drops=len(late) + missed)
    if not missed:
        result.update(ordinals=late, halves=[sum(i <= 500 for i in late), sum(i > 500 for i in late)],
                      recurrence=sorted(set(late).intersection(reference)))
    return result


def reconcile(path, pair, reference):
    rows = [decode(line) for line in read(path / INDEX).splitlines()]
    require(len(rows) == 12, "incomplete T95")
    reports = [decode(read(path / name)) for name in REPORTS]
    ends = {}
    totals = [[], []]
    sessions = []
    for side, report in enumerate(reports):
        idle = report["idle"]
        require(report["paired_launches"] is True and idle["role"] == ROLES[side]
                and (idle["revision"], idle["run_id"]) == SOURCE[pair[side]]
                and idle["sample_seconds"] == 30, "idle identity")
        samples = report["samples"]
        require(all(len(samples[key]) == 3 for key in (COUNT, "keystroke_missed",
                "scroll_p99_ms", "scroll_p50_ms", "keystroke_p99_ms", "keystroke_p50_ms")),
                "session sample lengths")
    for n, row in enumerate(rows):
        i, slot = divmod(n, 4)
        side = (slot // 2) ^ (i == 1)
        role, letter = ROLES[side], pair[side]
        rev, run = SOURCE[letter]
        kind, prefix = ("scroll", "scroll") if slot % 2 else ("type", "keystroke")
        log = f"{('pr', 'main')[side]}/{kind}-{i+1}.log"
        end = row["frame_end"]
        start = ends.get((side, kind), 0)
        expected = dict(session=kind, round=i+1, position=slot//2+1, role=role, revision=rev,
                        run_id=run, log=log, success=True, sample_index=i, frame_start=start, frame_end=end)
        require(row == expected and type(end) is int and all(type(row[k]) == type(v)
                for k, v in expected.items()), "T95 schedule, log or slice mismatch")
        read(path / "target/perf" / log, 65536)
        samples = reports[side]["samples"]
        pool = samples[prefix + "_ms"]
        require(start < end <= len(pool) and (i < 2 or end == len(pool)), "frame coordinates")
        ends[side, kind] = end
        frames = pool[start:end]
        stats = counts(frames, reference)
        for pct in (50, 99):
            require(rank(frames, pct) == samples[f"{prefix}_p{pct}_ms"][i], "session percentile")
        if kind == "scroll":
            totals[side].append(stats["drops"])
            sessions.append(dict(index=n, round=i+1, position=slot//2+1, role=role, binary=letter, **stats))
        else:
            require(stats["misses"] == samples["keystroke_missed"][i], "typing slice")
    for report, values in zip(reports, totals):
        require(report["samples"][COUNT] == values and report["metrics"][COUNT] == sum(values)/3
                and report["metrics"]["scroll_p99_ms"] == rank(report["samples"]["scroll_ms"], 99),
                "drop count, mean or pooled p99 mismatch")
    return dict(pair=pair, sessions=sessions, mean_drops=dict(zip(ROLES, [sum(v)/3 for v in totals])))


def contrast(runs):
    require(tuple(r["pair"] for r in runs) == ORDER, "missing or reordered invocation")
    blocks = []
    for start in (0, 4):
        means, comparisons = {}, []
        for run in runs[start:start+4]:
            pair, rows = run["pair"], run["sessions"]
            require(len(rows) == 6, "incomplete rounds")
            deltas = []
            for i in range(3):
                first, second = rows[2*i:2*i+2]
                order = pair[::-1] if i == 1 else pair
                for pos, entry in enumerate((first, second)):
                    require((entry["round"], entry["position"], entry["binary"], entry["role"]) ==
                            (i+1, pos+1, order[pos], ROLES[pos ^ (i == 1)]), "launch order")
                diff = second["drops"] - first["drops"]
                # Controls always measure second minus first. Cross pairs measure B minus A.
                delta = -diff if order == "BA" else diff
                deltas.append(delta)
                comparisons.append(dict(pair=pair, round=i+1, order=order, delta=delta))
            means[pair] = sum(deltas)/3
        drift = max(abs(means["AA"]), abs(means["BB"]))
        blocks.append(dict(block=1+start//4, rounds=comparisons, means=means, drift=drift,
                           excess=min(means["AB"], means["BA"]) > drift))
    repeat = all(b["excess"] for b in blocks)
    return dict(blocks=blocks, repeated_binary_association=repeat,
                handoff=("DM: compare affected rounds and known ordinals in counts.json with matched canvas, "
                         "highlight delivery and row work." if repeat else
                         "DM: order reversal or overlap with control drift remains unresolved."),
                limits="Ordinary data cannot establish geometry, native work or cause. #146 stays blocked "
                       "pending mechanism, failing case, interrupted-read coverage, fresh gate and reviews.")


def command(root, pair):
    app, base = pair
    rev, run = SOURCE[app]
    other, other_run = SOURCE[base]
    return [str(root/"B/storm-perf"), "run", "--app", str(root/app/"openstorm"),
            "--base", str(root/base/"openstorm"), "--base-out", REPORTS[1],
            "--base-revision", other, "--base-run-id", str(other_run), "--revision", rev,
            "--run-id", str(run), "--runs", "3", "--launches", "5", "--idle-secs", "30",
            "--out", REPORTS[0], "--work", "target/perf", "--search-cache", "target/search-fixture"]


def check_command(root, argv, index):
    pair = ORDER[index]
    flags = dict(zip(argv[2::2], argv[3::2]))
    require(argv[:2] == [str(root/"B/storm-perf"), "run"] and len(argv) == 28 and len(flags) == 13,
            "wrong harness or argument count")
    for side, flag, prefix in zip(pair, ("--app", "--base"), ("--", "--base-")):
        require(flags[flag] == str(root/side/"openstorm")
                and (flags[prefix+"revision"], int(flags[prefix+"run-id"])) == SOURCE[side], "swapped source")
    require((flags["--runs"], flags["--launches"], flags["--idle-secs"], flags["--out"],
             flags["--base-out"], flags["--work"], flags["--search-cache"]) ==
            ("3", "5", "30", *REPORTS, "target/perf", "target/search-fixture"), "workload mismatch")


def hashes(root, expected):
    actual = {f"{side}/{tool}": digest(read(root/side/tool, 128 << 20))
              for side in SOURCE for tool in TOOLS}
    require(actual == expected, "executable digest drift")
    return actual


def launch(root, index, expected, fixture, execute=subprocess.run):
    pair = ORDER[index]
    path = root / str(index+1)
    path.mkdir(mode=0o700)
    dest = OUT / path.name
    dest.mkdir()
    argv = command(root, pair)
    check_command(root, argv, index)
    journal = dict(pair=pair, cwd=str(path), argv=argv, before=hashes(root, expected))
    save(dest / "launch.json", journal)
    try:
        execute(argv, cwd=path, env={"PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "HOME": str(path),
                "TMPDIR": str(path)}, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                timeout=840, check=True)
    finally:
        preserve(path, dest)
        journal["after"] = hashes(root, expected)
        journal["fixture"] = {name: digest(read(path/"target/perf"/name))
                              for name in ("5000.ts", "10000.ts") if (path/"target/perf"/name).exists()}
        save(dest / "launch.json", journal)
    require(len(journal["fixture"]) == 2 and (not fixture or fixture == journal["fixture"]), "fixture drift")
    fixture.update(journal["fixture"])
    return dest


def main(root):
    original = OUT / "original"
    preserve(root/"report", original)
    spike = reconcile(original, "BA", [])["sessions"][4]
    require(spike["drops"] == 20 and spike.get("halves") == [10, 10], "original spike mismatch")
    reference = spike["ordinals"]
    save(original/"counts.json", reconcile(original, "BA", reference))
    expected = decode(read(OUT/"executables.json"))
    runs, fixture = [], {}
    for index, pair in enumerate(ORDER):
        dest = launch(root, index, expected, fixture)
        result = reconcile(dest, pair, reference)
        save(dest / "counts.json", result)
        runs.append(result)
    save(OUT / "contrast.json", contrast(runs))


if __name__ == "__main__":
    try:
        main(Path(sys.argv[1]).resolve())
    except Exception as error:
        failure("comparison", error)
