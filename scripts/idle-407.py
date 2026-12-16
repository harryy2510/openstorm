"""One disposable hosted Mac diagnostic. No production report or gate output."""

import hashlib
import json
import os
from pathlib import Path
import platform
import ctypes as ct
import shutil
import struct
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
PAIRS = ["CA", "AA", "CB", "BC", "CC", "AC"]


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


# Apple XNU bsd/sys/{proc_info,proc_info_private,resource}.h and
# osfmk/kern/bsd_kern.c. Query the running kernel, without task ports.
def thread_times(pid):
    proc = ct.CDLL("/usr/lib/libproc.dylib", use_errno=True)
    info = proc.proc_pidinfo
    info.argtypes = [ct.c_int, ct.c_int, ct.c_uint64, ct.c_void_p, ct.c_int]
    ids = (ct.c_uint64 * 512)()
    size = info(pid, 28, 0, ids, ct.sizeof(ids))  # PROC_PIDLISTTHREADIDS
    if size <= 0 or size % 8 or size >= ct.sizeof(ids):
        raise OSError(ct.get_errno(), f"thread list bytes {size}")
    threads = {}
    layout = struct.Struct("=QQ8i64s")  # proc_threadinfo
    buf = ct.create_string_buffer(layout.size)
    for tid in ids[:size // 8]:
        if info(pid, 15, tid, buf, layout.size) != layout.size:  # PROC_PIDTHREADID64INFO
            threads[str(tid)] = {"errno": ct.get_errno()}
            continue
        user, system, _, _, state, *_, name = layout.unpack(buf.raw)
        threads[str(tid)] = dict(user_ns=user, system_ns=system, state=state,
                                 name=name.split(b"\0")[0].decode(errors="replace"))
    return threads


def image(pid):
    proc = ct.CDLL("/usr/lib/libproc.dylib", use_errno=True)
    buf = ct.create_string_buffer(4096)
    if proc.proc_pidpath(pid, buf, len(buf)) <= 0:
        raise OSError(ct.get_errno(), "proc_pidpath")
    return Path(os.fsdecode(buf.value)).resolve()


def observe():
    # Only the disposable workload sees this PATH. Forward genuine /bin/ps
    # bytes and status. Never substitute counter values for process time.
    args = sys.argv[2:]
    if (len(args) != 4 or args[:3] != ["-o", "time=", "-p"]
            or image(os.getppid()) != (BIN / "storm-perf").resolve()):
        os.execv("/bin/ps", ["ps", *args])
    pid = int(args[3])
    app = image(pid)
    key, = [k for k in SOURCES if app == (BIN / k / "openstorm").resolve()]
    row = dict(pid=pid, source=key, parent=os.getppid(), start_ns=time.monotonic_ns())
    # XNU osfmk/kern/bsd_kern.c fill_taskthreadinfo and fill_task_rusage.
    # Thread times are ns. Preserve raw process ticks and the host timebase.
    row["threads"] = thread_times(pid)
    proc = ct.CDLL("/usr/lib/libproc.dylib", use_errno=True)
    usage = (ct.c_uint64 * 12)()  # bsd/sys/resource.h rusage_info_v0
    if proc.proc_pid_rusage(pid, 0, ct.byref(usage)) != 0:
        raise OSError(ct.get_errno(), "proc_pid_rusage")
    row.update(user_ticks=usage[2], system_ticks=usage[3], package_idle=usage[4],
               interrupt=usage[5], process_start=usage[10], ps_start_ns=time.monotonic_ns())
    result = sp.run(["/bin/ps", *args], stdout=sp.PIPE, timeout=5)
    row.update(end_ns=time.monotonic_ns(), raw=result.stdout.decode("ascii"), status=result.returncode)
    with Path(os.environ["IDLE_ENDPOINTS"]).open("a") as stream:
        print(json.dumps(row), file=stream)
    sys.stdout.buffer.write(result.stdout)
    sys.exit(result.returncode)


def centiseconds(raw):
    minutes, seconds = raw.strip().split(":")
    whole, fraction = seconds.split(".")
    if len(fraction) != 2 or not fraction.isdigit():
        raise ValueError("unexpected ps resolution")
    return (int(minutes) * 60 + int(whole)) * 100 + int(fraction)


def summarize(folder, order, harness_pid):
    points = [json.loads(line, object_pairs_hook=unique)
              for line in (folder / "endpoints.jsonl").read_text().splitlines()]
    if len(points) != 4 or points[0]["pid"] == points[2]["pid"]:
        raise ValueError("missing or ambiguous endpoint pair")
    summary = []
    for slot, key in enumerate(order):
        role = ("candidate", "baseline")[slot]
        report = json.loads((folder / f"{role}.json").read_text(), object_pairs_hook=unique)
        for metric in ("cold_start_ms", "open_to_highlight_ms", "keystroke_p99_ms",
                       "scroll_p99_ms", "search_everywhere_p99_ms", "find_in_files_first_ms",
                       "analysis_index_cold_ms", "analysis_saved_file_ms"):
            if len(report["samples"][metric]) != (15 if metric in (
                    "cold_start_ms", "open_to_highlight_ms") else 3):
                raise ValueError(f"incomplete {metric}")
        before, after = points[2 * slot:2 * slot + 2]
        idle = report["idle"]
        delta = centiseconds(after["raw"]) - centiseconds(before["raw"])
        if (any(p["parent"] != harness_pid or p["source"] != key or p["status"] != 0
                for p in (before, after))
                or before["pid"] != after["pid"] or before["process_start"] != after["process_start"]
                or after["start_ns"] - before["end_ns"] < 30_000_000_000
                or delta < 0 or delta / 100 != idle["process_cpu_seconds"]
                or idle["role"] != role or idle["revision"] != SOURCES[key][2]
                or idle["run_id"] != SOURCES[key][0] or idle["sample_seconds"] != 30):
            raise ValueError("inconsistent idle records")
        start, end = before["threads"], after["threads"]
        common = start.keys() & end.keys()
        cpu = {tid: sum(end[tid][k] - start[tid][k] for k in ("user_ns", "system_ns"))
               for tid in common if "errno" not in start[tid] and "errno" not in end[tid]}
        diff = {k: after[k] - before[k] for k in
                ("interrupt", "package_idle", "user_ticks", "system_ticks")}
        if any(v < 0 for v in [*cpu.values(), *diff.values()]):
            raise ValueError("counter regression")
        summary.append(dict(source=key, pid=before["pid"], idle=idle, **diff,
                            focused=idle["active_at_start"] is True and idle["active_throughout"] is True,
                            thread_cpu_ns=cpu, exited=sorted(start.keys() - end.keys()),
                            new=sorted(end.keys() - start.keys()), unreadable=sorted({tid for point in (start, end)
                                for tid, data in point.items() if "errno" in data})))
    (folder / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    return all(row["focused"] and row["thread_cpu_ns"] and not row["unreadable"] for row in summary)


def block(i, order, observer):
    folder = OUT / f"{i:02}-{order}"
    folder.mkdir()
    work = TEMP / f"work-{i}"
    # A fresh work directory makes the authenticated harness the only fixture
    # source. No restored cache or downloaded project. Keep only the logs.
    first, second = order
    cmd = [BIN / "storm-perf", "run", "--runs", "3", "--launches", "5", "--idle-secs", "30",
           "--app", BIN / first / "openstorm", "--base", BIN / second / "openstorm",
           "--revision", SOURCES[first][2], "--run-id", str(SOURCES[first][0]),
           "--base-revision", SOURCES[second][2], "--base-run-id", str(SOURCES[second][0]),
           "--out", folder / "candidate.json", "--base-out", folder / "baseline.json",
           "--work", work]
    env = {k: os.environ[k] for k in ("HOME", "PATH", "TMPDIR", "USER", "LANG", "RUNNER_TEMP")
           if k in os.environ}
    env.update(PATH=f"{observer}:{env['PATH']}", IDLE_ENDPOINTS=str(folder / "endpoints.jsonl"),
               OBSERVER_PYTHON=sys.executable, OBSERVER_SCRIPT=str(Path(__file__).resolve()))
    with (folder / "workload.log").open("wb") as log:
        with sp.Popen(cmd, stdout=log, stderr=sp.STDOUT, env=env, start_new_session=True) as child:
            try:
                if child.wait(timeout=600) != 0:
                    raise RuntimeError(f"workload exited {child.returncode}")
            except sp.TimeoutExpired:
                os.killpg(child.pid, 9)
                raise
            finally:
                for path in [*work.glob("*.log"), *work.glob("*/*.log")]:
                    target = folder / path.relative_to(work)
                    target.parent.mkdir(exist_ok=True)
                    shutil.copyfile(path, target)
    return summarize(folder, order, child.pid)


def measure():
    manifest = json.loads((OUT / "sources.json").read_text())
    for key in SOURCES:
        app = BIN / key / "openstorm"
        if hashlib.sha256(app.read_bytes()).hexdigest() != manifest[key]["app_sha256"]:
            raise ValueError("app changed")
    if hashlib.sha256((BIN / "storm-perf").read_bytes()).hexdigest() != manifest["A"]["harness_sha256"]:
        raise ValueError("harness changed")
    observer = TEMP / "endpoint-observer"
    observer.mkdir()
    ps = observer / "ps"
    ps.write_text('#!/bin/sh\nexec "$OBSERVER_PYTHON" -I "$OBSERVER_SCRIPT" observe "$@"\n')
    ps.chmod(0o500)
    base = (ct.c_uint32 * 2)()
    if ct.CDLL(None).mach_timebase_info(ct.byref(base)) != 0 or not all(base):
        raise RuntimeError("no Mach timebase")
    save("design.json", dict(
        plan=PAIRS, os=platform.mac_ver()[0], arch=platform.machine(),
        image=os.getenv("ImageVersion"), cores=os.cpu_count(),
        timebase_numer=base[0], timebase_denom=base[1],
        workload="A harness generates fresh fixtures per block. Three full rounds, five launches, 30 s idle.",
        contrast="Orient CA/AC and CB/BC by build and by position. Compare with AA/CC absolute gaps.",
        question="Do CPU gaps coincide with more process wakes, or more CPU at similar wake counts?",
        limitations=[
            "Only complete focused pairs. Compare thread IDs within a PID, account for churn and errors.",
            "Raw ps endpoints are quantized. Observer startup adds delay. Read elapsed and endpoint spans.",
            "Wakes count interrupt and package-idle events separately. Neither counts all scheduled work.",
            "One hosted VM. Preceding binaries also vary with order. Association cannot prove cause.",
            "No gate, reference verdict or substitution for original CI. No failed job replay."
        ]))
    incomplete = False
    for i, order in enumerate(PAIRS):
        print(i, order, flush=True)
        if not block(i, order, observer):
            incomplete = True
    if incomplete:
        raise SystemExit("Incomplete evidence. Inspect raw records.")


if __name__ == "__main__":
    if sys.argv[1] == "observe":
        try:
            observe()
        except Exception as exc:
            Path(os.environ["IDLE_ENDPOINTS"]).with_suffix(".error").write_text(repr(exc)[:512])
            raise
    else:
        {"fetch": fetch, "measure": measure}[sys.argv[1]]()
