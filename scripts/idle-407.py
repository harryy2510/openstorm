"""One disposable hosted Mac diagnostic. No production report or gate output."""

import hashlib
import json
import os
from pathlib import Path
import platform
import select
import subprocess as sp
import sys
import tempfile
import time
import zipfile

TEMP = Path(os.environ["RUNNER_TEMP"])
OUT = TEMP / "evidence"
BIN = TEMP / "idle-binaries"
# A is the CI baseline. B is the actual merge parent. C is the tested merge.
SOURCES = {
    "A": (49744187572, 16974342337, "ba9b86a14e3fd833bd951c36f5cac0cd546bd02e",
          "e53764fcef9bb3c9abba8aa84141400322b0eba2d5e36093bda1616885ccef04"),
    "B": (49748808310, 16977305765, "12dcc1a49997cb7783578c2b90383b731c42ea8c",
          "2fc9d9c9b92a89d1cd2c9d465d94f71bf81b921d8a88c21307bf5246f386a762"),
    "C": (49749778788, 16977810315, "e31034594bfec804384381790ee81b6ae7d015a4",
          "58d30af9dd93d91e8f6302ec9d1540acc61586544de14ad9484272d80a36c24b"),
}
HEAD = "3cce622469cae2264bfb4b9819456c8023a8f4f4"
PAIRS = ["CA", "BB", "AB", "CC", "BC", "AC", "AA", "BA", "CB"]


def save(name, value):
    (OUT / name).write_text(json.dumps(value, indent=2) + "\n")


def fetch():
    BIN.mkdir()
    manifest = {}
    for key, (run, artifact, revision, digest) in SOURCES.items():
        item = manifest[key] = dict(run=run, artifact=artifact, revision=revision,
                                    head=HEAD if key == "C" else revision,
                                    expected_zip_sha256=digest, verified=False)
        save("sources.json", manifest)
        url = f"repos/harryy2510/openstorm/actions/artifacts/{artifact}/zip"
        with tempfile.TemporaryFile() as archive:
            sp.run(["gh", "api", url], stdout=archive, timeout=80, check=True)
            archive.seek(0)
            item["zip_sha256"] = hashlib.sha256(archive.read()).hexdigest()
            save("sources.json", manifest)
            if item["zip_sha256"] != digest:
                raise ValueError(f"{key} archive digest mismatch")
            with zipfile.ZipFile(archive) as z:
                if sorted(z.namelist()) != ["openstorm", "storm-perf"]:
                    raise ValueError(f"{key} unexpected archive members")
                if z.getinfo("openstorm").file_size > 256 * 1024**2:
                    raise ValueError("oversized app")
                data = z.read("openstorm")
                if key == "A":
                    if z.getinfo("storm-perf").file_size > 64 * 1024**2:
                        raise ValueError("oversized harness")
                    harness = BIN / "storm-perf"
                    harness.write_bytes(z.read("storm-perf"))
                    harness.chmod(0o500)
                    item["harness_sha256"] = hashlib.sha256(harness.read_bytes()).hexdigest()
        app = BIN / key / "openstorm"
        app.parent.mkdir()
        app.write_bytes(data)
        app.chmod(0o500)
        item.update(app_sha256=hashlib.sha256(data).hexdigest(), verified=True)
        save("sources.json", manifest)


def unique(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError("duplicate event field")
    return obj


def event(child, timeout):
    deadline = time.monotonic() + timeout
    line = bytearray()
    while True:
        left = deadline - time.monotonic()
        if left <= 0 or not select.select([child.stdout], [], [], left)[0]:
            raise TimeoutError("idle reply")
        byte = child.stdout.read(1)  # unbuffered, so select sees trailing bytes
        if not byte:
            raise EOFError("idle reply")
        line.extend(byte)
        if len(line) > 4096:
            raise ValueError("long idle reply")
        if byte == b"\n":
            if line.startswith(b"openstorm-perf "):
                obj = json.loads(line[len(b"openstorm-perf "):], object_pairs_hook=unique)
                if obj.get("event") != "phase" or not isinstance(obj.get("phase"), str):
                    return obj
            line.clear()


def request(child, command, field):
    if select.select([child.stdout], [], [], 0)[0]:
        raise ValueError("premature idle response")
    child.stdin.write((command + "\n").encode())
    obj = event(child, 5)
    if (set(obj) != {"event", field} or obj["event"] != "idle_" + command
            or type(obj[field]) is not bool):
        raise ValueError("invalid " + command)
    return obj[field]


def ps(pid, field):
    return sp.check_output(["/bin/ps", "-o", field + "=", "-p", str(pid)],
                           text=True, timeout=5).strip()


def centiseconds(raw):
    minutes, seconds = raw.split(":")  # fresh process, under an hour
    whole, fraction = seconds.split(".")
    if len(fraction) != 2 or not fraction.isdigit():
        raise ValueError("unexpected ps resolution")
    return (int(minutes) * 60 + int(whole)) * 100 + int(fraction)


def timing(pid, row):
    # Mirror storm-perf/src/main.rs measure_idle and process.rs on macOS.
    row["rss_kib"] = int(ps(pid, "rss"))
    row["before"] = ps(pid, "time")
    start = time.monotonic_ns()
    time.sleep(30)
    row["after"] = ps(pid, "time")
    row["elapsed_ns"] = time.monotonic_ns() - start
    delta = centiseconds(row["after"]) - centiseconds(row["before"])
    if delta < 0:
        raise ValueError("process clock regressed")
    row.update(sample_seconds=30, process_cpu_seconds=delta / 100, cpu_percent=delta / 30)


def session(app, row):
    env = {k: os.environ[k] for k in ("HOME", "PATH", "TMPDIR", "USER", "LANG") if k in os.environ}
    env.update(OPENSTORM_PERF="startup", OPENSTORM_PERF_IDLE_FOCUS="1")
    row["launch_ns"] = time.monotonic_ns()
    with tempfile.TemporaryFile() as log, sp.Popen(
            # Launch timestamp brackets the gap after the paired analysis command.
            [app], stdin=sp.PIPE, stdout=sp.PIPE, stderr=log, env=env, bufsize=0) as child:
        try:
            row["pid"] = child.pid
            frame = event(child, 25)
            if (frame.get("event") != "first_frame" or frame.get("idle_focus") is not True
                    or len(frame) != 2):
                raise ValueError("no focused idle capability")
            time.sleep(2)
            row["active_at_start"] = request(child, "begin", "active_at_start")
            row["begin_ns"] = time.monotonic_ns()
            if row["mode"] == "timing":
                timing(child.pid, row)
            row["active_throughout"] = request(child, "finish", "active_throughout")
            if row["active_throughout"] and not row["active_at_start"]:
                raise ValueError("contradictory focus")
        finally:
            child.kill()
            child.wait(timeout=3)
            log.seek(0)
            row["stderr"] = log.read(4096).decode(errors="replace")
        if select.select([child.stdout], [], [], 0)[0] and child.stdout.read(1):
            raise ValueError("trailing idle output")
    row["focused"] = row["active_at_start"] and row["active_throughout"]


def condition(block, delay):
    # e310345 storm-perf/src/main.rs measure_sessions ends with three paired
    # analysis rounds CA, AC, CA then idle CA. A has identical harness source.
    prefix = f"{block:02}-analysis"
    reports = [OUT / f"{prefix}-{k}.json" for k in "CA"]
    cmd = [BIN / "storm-perf", "run", "--analysis-only", "--runs", "3",
           "--app", BIN / "C/openstorm", "--base", BIN / "A/openstorm",
           "--out", reports[0], "--base-out", reports[1], "--work", TEMP / prefix]
    env = {k: os.environ[k] for k in ("HOME", "PATH", "TMPDIR", "USER", "LANG") if k in os.environ}
    # Move the same pause across the workload to keep block duration comparable.
    time.sleep(35 - delay)
    start = time.monotonic_ns()
    with (OUT / f"{prefix}.log").open("wb") as log:
        sp.run(cmd, stdout=log, stderr=sp.STDOUT, timeout=60, check=True, env=env)
    end = time.monotonic_ns()
    for path in reports:
        data = json.loads(path.read_text(), object_pairs_hook=unique)
        for metric in ("analysis_index_cold_ms", "analysis_saved_file_ms"):
            if len(data["samples"][metric]) != 3:
                raise ValueError("incomplete paired analysis")
    time.sleep(delay)
    return dict(analysis_start_ns=start, analysis_end_ns=end, delay_seconds=delay)


def measure():
    manifest = json.loads((OUT / "sources.json").read_text())
    for key in SOURCES:
        app = BIN / key / "openstorm"
        if hashlib.sha256(app.read_bytes()).hexdigest() != manifest[key]["app_sha256"]:
            raise ValueError("app changed")
    if hashlib.sha256((BIN / "storm-perf").read_bytes()).hexdigest() != manifest["A"]["harness_sha256"]:
        raise ValueError("harness changed")
    plan = [(pair, delay) for i, pair in enumerate(PAIRS)
            for delay in ((0, 35) if i % 2 == 0 else (35, 0))]
    save("design.json", dict(
        plan=plan, os=platform.mac_ver()[0], arch=platform.machine(),
        image=os.getenv("ImageVersion"), cores=os.cpu_count(),
        monotonic=vars(time.get_clock_info("monotonic")),
        workload="A harness --analysis-only --runs 3, C vs A before every pair",
        contrast="First minus second CPU seconds with pause before analysis minus same gap with pause after.",
        limitations=[
            "Only completed focused pairs and complete matched contrasts qualify. Warmups excluded.",
            "ps prints centiseconds. Both endpoints quantized. Percent uses 30 s, elapsed includes final ps.",
            "Delay from harness exit includes report reads. Use launch_ns and begin_ns for actual gaps.",
            "No build, editor or search load. One VM, one block per order and delay, possible time drift.",
            "This isolates recent analysis exposure. It cannot establish cause or clear the CI failure."
        ]))
    for key in "ABC":
        warm = dict(mode="warm", source=key)
        session(BIN / key / "openstorm", warm)
        save(f"warm-{key}.json", warm)
    incomplete = False
    for block, (order, delay) in enumerate(plan):
        print(block, order, delay, flush=True)
        workload = condition(block, delay)
        for slot, key in enumerate(order):
            name = f"{block:02}-{slot}-timing-{key}"
            row = dict(id=name, mode="timing", block=block, order=order, slot=slot, source=key,
                       revision=SOURCES[key][2], run=SOURCES[key][0], completed=False, **workload)
            save(name + ".json", row)
            try:
                session(BIN / key / "openstorm", row)
                row["completed"] = True
                if not row["focused"]:
                    incomplete = True
            except Exception as exc:
                row["error"] = repr(exc)[:512]
                incomplete = True
            save(name + ".json", row)
    if incomplete:
        raise SystemExit("Some sessions failed or lost focus. Inspect individual records.")


if __name__ == "__main__":
    {"fetch": fetch, "measure": measure}[sys.argv[1]]()
