"""One fixed pass through T170, T171 and T172. Keep failed attempts."""
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import binding
import tail
import provision as p
from prefix import ROLES, SEARCH, number, rank
from provision import OUT, decode, digest, measure, read, require, save
from sources import Invalid

TRACE_IDS = (23, 25, 47, 49, 71, 73)
REPORTS = dict(candidate="pr.json", baseline="main.json")
PROJECT = SEARCH | {"analysis_index_cold_ms", "analysis_saved_file_ms"}
LOGS = [f"{folder}/{name}.log" for folder in ("pr", "main")
        for name in ["startup", "open", "idle",
                     *(f"{kind}-{i+1}" for i in range(3) for kind in ("type", "scroll")),
                     *(f"{kind}-{i}" for i in range(3) for kind in ("search", "find-in-files", "analysis"))]]
RECORDS = ["editor-rounds.log", "typing.jsonl", "events.jsonl", *REPORTS.values()]
TRACES = [f"traces/{i}.json" for i in TRACE_IDS]


def source(lines):
    # Independent byte check against session::source, including the final LF.
    return "".join((
        f"export const value{i}: number = {i}; // comment {i}\n",
        f'const label{i} = "item {i}";\n',
        f"export function f{i}(a: number, b: string): Promise<void> {{ return g(a, `x${{b}}`); }}\n",
        f"let flag{i} = value{i-3} > {i} && label{i-2} !== '';\n",
    )[i % 4] for i in range(lines)).encode()


def project(report):
    idle, metrics, samples = report["idle"], report["metrics"], report["samples"]
    require(report["paired_launches"] is True and report["host"] == "macos-aarch64"
            and type(idle["active_at_start"]) is type(idle["active_throughout"]) is bool
            and (idle["active_at_start"] or not idle["active_throughout"])
            and idle["sample_seconds"] == 30 and number(idle["elapsed_seconds"])
            and idle["elapsed_seconds"] >= 30 and number(idle["process_cpu_seconds"])
            and number(metrics["idle_cpu_percent"]) and number(metrics["empty_window_rss_mb"])
            and abs(metrics["idle_cpu_percent"] - idle["process_cpu_seconds"]/30*100) <= 1e-9,
            "incomplete idle pair")
    for key in PROJECT:
        values = samples[key]
        require(type(values) is list and len(values) == 3 and all(map(number, values))
                and number(metrics[key]), "incomplete project rounds")
        if key not in measure.PICKER:
            require(metrics[key] == rank(values, 50), "wrong project median")
    lo, hi = measure.PICKER
    require(metrics[lo] <= metrics[hi] and all(x <= y for x, y in zip(samples[lo], samples[hi])),
            "inverted picker percentiles")


def safe(data, paths):
    # JSON values never need free text. Keep only known labels and relative paths.
    if isinstance(data, dict):
        return {k: safe(v, paths) for k, v in data.items() if re.fullmatch("[a-z][a-z0-9_]{0,47}", k)}
    if isinstance(data, list):
        return [safe(v, paths) for v in data]
    if isinstance(data, str):
        if data in paths:
            return paths[data]
        if data not in (*tail.REVISIONS.values(), *LOGS, *ROLES, "macos-aarch64", "E", "on", "off",
                        "prepared", "launch", "complete", "first_highlight", "keystrokes",
                        "warmup", "startup", "open", "type", "scroll", "search"):
            return "[redacted]"
    return data


def retain(root, work, out, hashes):
    paths = {str(path): str(path.relative_to(root)) for path in
             [root/"A", root/"B", root/"cache"/measure.FIXTURE,
              *(work/name for name in ["5000.ts", "10000.ts", *TRACES])]}
    bad = []
    for name in [*RECORDS, *TRACES, *LOGS]:
        try:
            path = work/name
            if not path.exists():
                continue
            data = read(path, 65536 if name in LOGS else 1 << 20)
            hashes[name] = digest(data)
            if name in LOGS:
                # Never export arbitrary stderr, even from a failed launch.
                lines = [line for line in data.splitlines() if len(line) < 2048 and re.fullmatch(
                    rb"idle_activity( unavailable|( [a-z_]+=(?:[0-9]{1,12}|true|false|unknown|C[AV]DisplayLink))+)|"
                    rb"(find_worker|find_stages|find_io)( [a-z_]+=[0-9]{1,12})+|\[stderr truncated\]", line)]
                clean = b"\n".join(lines)
            else:
                rows = data.splitlines() if name.endswith((".log", ".jsonl")) else [data]
                lines = []
                for row in rows:
                    try:
                        lines.append(json.dumps(safe(decode(row), paths), allow_nan=False,
                                                separators=(",", ":")).encode())
                    except Exception:
                        bad.append(name)
                        break
                clean = b"\n".join(lines)
            require(len(clean) <= 1 << 20, "oversize sanitized evidence")
            dest = out/name
            dest.parent.mkdir(exist_ok=True)
            dest.write_bytes(clean)
        except Exception:
            bad.append(name)
    require(not bad, "invalid or oversized record")


def driver_log(private, out, journal):
    path = private/"driver.log"
    if not path.exists():
        return
    data = read(path, 65536)
    journal["stderr"] = digest(data)
    # Retain progress and fixed error categories only. Errors can include paths or child output.
    lines = []
    for line in data.splitlines():
        if re.fullmatch(rb"storm-perf: (editor round [123] of 3, (pr|main)|pr|main)", line):
            lines.append(line)
        else:
            for marker in (b"unexpected", b"invalid", b"exited", b"event within", b"stderr overflow",
                           b"timed out", b"early eof", b"lost", b"missing", b"expected", b"failed"):
                if marker in line.lower():
                    lines.append(marker)
                    break
    (out/"driver.log").write_bytes(b"\n".join(lines))


def execute(argv, cwd, env, timeout):
    with (cwd/"driver.log").open("xb") as log, subprocess.Popen(
            argv, cwd=cwd, env=env, stdout=subprocess.DEVNULL, stderr=log, start_new_session=True) as proc:
        try:
            proc.wait(timeout)
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            raise
        return subprocess.CompletedProcess(proc.args, proc.returncode)


def verify(root, manifest, snapshot):
    hashes = {name: digest(read(root/name, 128 << 20)) for name in ("driver", "A", "B")}
    require(hashes == manifest["hashes"], "binary drift")
    require(measure.snapshot(root/"cache") == snapshot, "fixture drift")
    return dict(hashes=hashes, fixture=snapshot)


def launch(root, i, run_id, manifest, snapshot, run, seen, pids):
    pair = tail.ORDER[i-1]
    mode = "off" if i <= 4 else "on"
    private, out = root/f"pair-{i}", OUT/f"pair-{i}"
    out.mkdir()
    private.mkdir(mode=0o700)
    work = private/"work"
    targets = {role: dict(executable=str(root/letter), revision=tail.REVISIONS[letter], run_id=run_id)
               for role, letter in zip(ROLES, pair)}
    prepared = dict(event="prepared", condition="E", invocation=i, mode=mode,
                    input=str(root/"cache"/measure.FIXTURE))
    argv = [str(root/"driver"), "run", "--app", str(root/pair[0]), "--base", str(root/pair[1]),
            "--revision", targets["candidate"]["revision"], "--base-revision", targets["baseline"]["revision"],
            "--run-id", str(run_id), "--base-run-id", str(run_id), "--runs", "3", "--launches", "5",
            "--idle-secs", "30", "--search-cache", str(root/"cache"), "--work", str(work),
            "--out", str(work/"pr.json"), "--base-out", str(work/"main.json"),
            "--mode", mode, "--invocation", str(i)]
    journal = dict(invocation=i, pair=pair, mode=mode, files={})
    try:
        require(private.resolve() == private and not work.exists(), "stale or linked work")
        journal["before"] = verify(root, manifest, snapshot)
        save(out/"started.json", journal)
        env = dict(PATH="/usr/bin:/bin:/usr/sbin:/sbin", HOME=str(private), TMPDIR=str(private))
        try:
            result = run(argv.copy(), cwd=private, env=env, timeout=900)
            journal["exit"] = result.returncode
            require(result.args == argv, "substituted command")
            journal["argv"] = [arg.replace(str(root)+"/", "") for arg in result.args]
        finally:
            try:
                journal["after"] = verify(root, manifest, snapshot)
            finally:
                try:
                    retain(root, work, out, journal["files"])
                finally:
                    driver_log(private, out, journal)
        expected = [*LOGS, *RECORDS, *(TRACES if mode == "on" else [])]
        require(journal["exit"] == 0 and set(journal["files"]) == set(expected)
                and work.resolve() == work and not work.stat().st_mode & 0o077, "incomplete launch")
        for n in (5000, 10000):
            data = read(work/f"{n}.ts")
            require(data == source(n), "substituted editor source")
            journal["files"][f"{n}.ts"] = digest(data)
        reports = {role: decode(read(work/name)) for role, name in REPORTS.items()}
        for report in reports.values():
            project(report)
        slots = binding.bind(work, targets, prepared, reports)
        for event in binding.records(work/"events.jsonl", 150)[1::2]:
            require(event["pid"] not in pids, "reused child")
            pids.add(event["pid"])
        for slot in slots:
            vector = tuple(slot["samples_us"])
            require(vector not in seen, "reused typing session")
            seen.add(vector)
        return slots, journal
    finally:
        save(out/"journal.json", journal)


def assess(report):
    reasons = []
    if not all(row["slowdown"] for row in report["invocations"] if "slowdown" in row):
        reasons.append("B slowdown did not repeat in both orders with tracing on and off")
    phases = set()
    for c in report["comparisons"]:
        if c["kind"] == "second_minus_first":
            continue
        left = c["left"]
        controls = [abs(x["delta"]["p99_us"]) for x in report["comparisons"]
                    if x["kind"] == "second_minus_first" and x["left"]["mode"] == left["mode"]
                    and x["left"]["round"] == left["round"]]
        if max(controls) >= c["delta"]["p99_us"]:
            reasons.append("same-round control reaches or exceeds cross gap")
        for key in c["keys"] or []:
            b = key["right"]
            if not b:
                reasons.append("missing B paint")
                continue
            if not (b["session_tail"] or b["pooled_tail"] or b["over_8ms"]):
                continue
            if (key["status"] != "matched" or key["d14_delta_ns"] <= 0
                    or (b["over_8ms"] and not key["on_time_match"])):
                reasons.append("unmatched or nonpositive B tail")
                continue
            # A consistent, unique largest wall excess inside D14 is a lead only.
            values = {k: v[0] for k, v in key["phase_delta_ns"].items() if k != "paint_to_return"}
            phases.update(k for k, v in values.items() if v == max(values.values()))
    if len(phases) != 1:
        reasons.append("ambiguous phase evidence")
    return dict(pr=191, outcome="inconclusive" if reasons else "mechanism review",
                reasons=sorted(set(reasons)), phases=sorted(phases),
                limits="No historical attribution or clearance. Require a demonstrated cause, failing regression "
                       "case, passing correction, fresh ordinary gate and independent reviews.")


def failure(stage, error):
    reason = str(error) if isinstance(error, Invalid) else type(error).__name__
    save(OUT/"failure.json", dict(pr=191, stage=stage, reason=reason, outcome="inconclusive"))
    raise SystemExit(f"{stage} stopped: {reason}") from None


def collect(root, run=execute):
    manifest = decode(read(OUT/"sources.json"))
    schedule = decode(read(OUT/"schedule.json"))
    snapshot = decode(read(OUT/"fixture.json"))
    run_id = int(schedule["GITHUB_RUN_ID"])
    require(run_id > 0 and schedule["plan"] == list(tail.schedule()) and manifest["mounted"] == p.TESTS
            and manifest["trees"] == p.TREES and manifest["checkouts"] == p.SOURCE
            and manifest["inputs"] == p.INPUTS and digest(read(OUT/"driver.patch")) == manifest["patch"]
            and digest(read(OUT/"toolchain.txt")) == manifest["toolchain"], "wrong capture inputs")
    slots, journals, seen, pids = [], [], set(), set()
    for i in range(1, 9):
        try:
            rows, journal = launch(root, i, run_id, manifest, snapshot, run, seen, pids)
            slots.extend(rows)
            journals.append(journal)
        except Exception as error:
            failure(f"pair-{i}", error)
    for i, journal in enumerate(journals, 1):
        for name, sha in journal["files"].items():
            require(digest(read(root/f"pair-{i}"/"work"/name)) == sha, "changed launch evidence")
    report = tail.report(slots)
    data = json.dumps(report, separators=(",", ":"), allow_nan=False).encode()
    require(len(data) <= 32 << 20, "oversize comparison")
    (OUT/"contrasts.json").write_bytes(data)
    save(OUT/"assessment.json", assess(report))


if __name__ == "__main__":
    try:
        collect(Path(sys.argv[1]).resolve())
    except Exception as error:
        failure("comparison", error)
