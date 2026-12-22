"""One fixed pass. Stop on the first invalid invocation and retain its evidence."""
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import setup_capture as setup
from setup_capture import PLAN, OUT, REVISIONS, balance, decode, digest, failure, read, require, save, typing

RECORDS = ["editor-rounds.log", "startup.jsonl", "events.jsonl", *typing.REPORTS.values()]
TRACES = [f"traces/{3 + 24*r + k}.json" for r in range(3) for k in range(10)]
LABELS = {*REVISIONS.values(), *typing.LOGS, *balance.ROLES, "macos-aarch64", "E", "on", "off",
          "prepared", "launch", "complete", "first_highlight", "warmup", "startup",
          "open", "type", "scroll", "search"}


def clean(data, paths):
    if isinstance(data, dict):
        return {k: clean(v, paths) for k, v in data.items() if re.fullmatch("[a-z][a-z0-9_]{0,47}", k)}
    if isinstance(data, list):
        return [clean(v, paths) for v in data]
    if isinstance(data, str):
        return data if data in LABELS else paths.get(data, "[redacted]")
    return data


def retain(root, work, out, hashes):
    paths = {str(path): str(path.relative_to(root)) for path in
             [root/"A", root/"B", root/"cache"/typing.measure.FIXTURE, work/"5000.ts", work/"10000.ts"]}
    bad = []
    for name in [*RECORDS, *TRACES, *typing.LOGS]:
        try:
            path = work/name
            if not path.exists():
                continue
            data = read(path, 65536 if name in typing.LOGS else 1 << 20)
            hashes[name] = digest(data)
            # Arbitrary child stderr stays private. Keep only hashes.
            if name in typing.LOGS:
                continue
            rows = data.splitlines() if name.endswith((".log", ".jsonl")) else [data]
            dest = out/name
            dest.parent.mkdir(exist_ok=True)
            with dest.open("xb") as file:
                for row in rows:
                    line = json.dumps(clean(decode(row), paths), allow_nan=False, separators=(",", ":"))
                    require(file.tell() + len(line) < 1 << 20, "oversize evidence")
                    file.write(line.encode("ascii") + b"\n")
        except Exception:
            bad.append(name)
    require(not bad, "invalid or oversized record")


def launch(root, slot, run_id, manifest, snapshot, run, pids):
    i, pair, mode = slot["invocation"], slot["pair"], slot["mode"]
    private, out = root/f"pair-{i}", OUT/f"pair-{i}"
    out.mkdir()
    private.mkdir(mode=0o700)
    work = private/"work"
    targets = {role: dict(executable=str(root/letter), revision=REVISIONS[letter], run_id=run_id)
               for role, letter in zip(balance.ROLES, pair)}
    prepared = dict(event="prepared", condition="E", invocation=i, mode=mode,
                    input=str(root/"cache"/typing.measure.FIXTURE))
    argv = [str(root/"driver"), "run", "--app", str(root/pair[0]), "--base", str(root/pair[1]),
            "--revision", targets["candidate"]["revision"], "--base-revision", targets["baseline"]["revision"],
            "--run-id", str(run_id), "--base-run-id", str(run_id), "--runs", "3", "--launches", "5",
            "--idle-secs", "30", "--search-cache", str(root/"cache"), "--work", str(work),
            "--out", str(work/"pr.json"), "--base-out", str(work/"main.json"),
            "--mode", mode, "--invocation", str(i)]
    journal = dict(invocation=i, pair=pair, mode=mode, files={})
    try:
        require(private.resolve() == private and not work.exists(), "stale or linked work")
        journal["before"] = typing.verify(root, manifest, snapshot)
        save(out/"started.json", journal)
        env = dict(PATH="/usr/bin:/bin:/usr/sbin:/sbin", HOME=str(private), TMPDIR=str(private))
        try:
            result = run(argv.copy(), cwd=private, env=env, timeout=900)
            journal["exit"] = result.returncode
            require(result.args == argv, "substituted command")
            journal["argv"] = [arg.replace(str(root)+"/", "") for arg in result.args]
        finally:
            try:
                journal["after"] = typing.verify(root, manifest, snapshot)
            finally:
                try:
                    retain(root, work, out, journal["files"])
                finally:
                    typing.driver_log(private, out, journal)
        expected = [*typing.LOGS, *RECORDS, *(TRACES if mode == "on" else [])]
        require(journal["exit"] == 0 and set(journal["files"]) == set(expected)
                and work.resolve() == work and not work.stat().st_mode & 0o077, "incomplete launch")
        for n in (5000, 10000):
            data = read(work/f"{n}.ts", 2 << 20)
            require(data == typing.source(n), "substituted editor source")
            journal["files"][f"{n}.ts"] = digest(data)
        reports = {role: decode(read(work/name)) for role, name in typing.REPORTS.items()}
        for report in reports.values():
            typing.project(report)
        args = work, targets, prepared, reports
        balance.bind(*args)
        for event in balance.records(work/"events.jsonl", 150)[1::2]:
            require(event["pid"] not in pids, "reused child")
            pids.add(event["pid"])
        return args, journal
    finally:
        save(out/"journal.json", journal)


def phase(row):
    # Split the pre-write interval at the first flush and nested registration.
    # Do not count the second write again. It can overlap both delivery stages.
    d = row["delivery_ns"]
    if row["cold_ns"] <= 0 or not d:
        return None
    parts = dict(callback=d["nested_to_entry"], write=d["frame1_write"],
                 other_app=d["pre_write"] - d["nested_to_entry"] - d["frame1_write"],
                 unresolved=d["pre_write_to_reader_change"], queue=d["queue_change"],
                 early=d["spawn_to_frame1"])
    lead = max(parts, key=parts.get)
    if lead not in ("callback", "queue") or 2 * parts[lead] <= sum(map(abs, parts.values())):
        return None
    if lead == "queue" and d["first_frame_queue"] <= 0:
        return None
    return lead


def compare_phases(rows, mode, reasons, leads):
    # In both modes the two receipt times must localize the excess to the
    # later interval. Only enabled launches can identify a component inside it.
    supported = 0
    for row in rows:
        early = row["phases_ns"]["frame1"]
        later = row["cold_ns"] - early
        lead = phase(row) if mode == "on" else None
        if later > abs(early) and (mode == "off" or lead):
            supported += 1
            if lead:
                leads.add(lead)
        elif row["crosses"]:
            reasons.add("unresolved threshold crossing")
    if supported < 8:
        reasons.add("insufficient matched phase evidence")


def assess(report):
    reasons, leads = set(), set()
    for mode in ("off", "on"):
        group = [s for s in report["invocations"] if s["mode"] == mode]
        drift = max(abs(s[k]) for s in group if s["direction"] == "second_minus_first"
                    for k in ("median_gap_ns", "candidate_minus_baseline_ns"))
        for s in group:
            if s["direction"] != "B_minus_A":
                continue
            if not s["median_crosses"] or s["median_gap_ns"] <= drift:
                reasons.add("median excess absent or within same-mode drift")
            compare_phases(s["pairs"], mode, reasons, leads)
        for position in (1, 2):
            rows = [r for r in report["same_position_b_minus_a"]
                    if r["mode"] == mode and r["position"] == position]
            if balance.rank([r["cold_ns"] for r in rows], 50) <= 0:
                reasons.add("same-position reversal")
            compare_phases(rows, mode, reasons, leads)
    if len(leads) != 1:
        reasons.add("ambiguous phase evidence")
    return dict(pr=292, outcome="inconclusive" if reasons else "mechanism for investigation",
                mechanism=None if reasons else next(iter(leads)), reasons=sorted(reasons),
                limits="No attribution to historical launches, timing correction or gate clearance.")


def capture(root, expected, run=typing.execute):
    raw = read(OUT/"sources.json")
    require(digest(raw) == expected, "changed build manifest")
    manifest = decode(raw)
    schedule = read(OUT/"schedule.json")
    metadata = decode(schedule)
    require(digest(schedule) == manifest["schedule"] and metadata["GITHUB_RUN_ATTEMPT"] == "1"
            and all(metadata[k] == v for k, v in PLAN.items())
            and manifest["mounted"] == setup.TESTS and manifest["inputs"] == setup.INPUTS
            and {role: digest(read(OUT/f"{role}.patch")) for role in setup.TESTS} == manifest["patches"]
            and manifest["patches"]["A"] == manifest["patches"]["B"]
            and digest(read(OUT/"toolchain.txt")) == manifest["toolchain"], "wrong capture inputs")
    run_id = int(metadata["GITHUB_RUN_ID"])
    require(run_id > 0 and not root.stat().st_mode & 0o077, "wrong run or directory")
    fixture = read(OUT/"fixture.json")
    require(digest(fixture) == manifest["fixture"], "changed fixture manifest")
    snapshot = decode(fixture)
    groups, pids = [], set()
    for slot in PLAN["plan"]:
        try:
            groups.append(launch(root, slot, run_id, manifest, snapshot, run, pids))
            for (work, *_), journal in groups:
                for name, sha in journal["files"].items():
                    require(digest(read(work/name, 2 << 20)) == sha, "changed launch evidence")
        except Exception as error:
            failure(f"pair-{slot['invocation']}", error)
    report = balance.report([args for args, _ in groups])
    for row in report["launches"]:
        row["executable"] = Path(row["executable"]).name
    data = json.dumps(report, allow_nan=False, separators=(",", ":")).encode()
    require(len(data) <= 2 << 20, "oversize comparison")
    (OUT/"contrasts.json").write_bytes(data)
    save(OUT/"assessment.json", assess(report))


if __name__ == "__main__":
    try:
        capture(Path(sys.argv[1]).resolve(), sys.argv[2])
    except Exception as error:
        failure("comparison", error)
