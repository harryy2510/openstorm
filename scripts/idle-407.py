"""One disposable hosted Mac diagnostic. No production report or gate output."""

import hashlib
import json
import os
from pathlib import Path
import platform
import ctypes as ct
import shutil
import signal
import struct
import subprocess as sp
import sys
import tempfile
import time
import zipfile

TEMP = Path(os.environ["RUNNER_TEMP"])
OUT = TEMP / "evidence"
BIN = TEMP / "idle-binaries"
# A is the CI baseline and merge parent. B is PR 126's tested merge.
SOURCES = {
    "A": (49936187168, 17064732158, "0955c401ab4ff67cc9bfe87458005a4f03621763",
          "b1d800a4ec8e4e2bb24bd143bf024087dd09e1a3a98a70b0cef87f995b4ac893"),
    "B": (49940497766, 17067265023, "294326bbce595180d01e0ad97c4cfcf3101b7e6d",
          "1fac87b0926fbb5dea813d35be7962d2661696ef8da045dfda182ce5adf81f10"),
}
HEAD = "1f3c3a30454a85fc4578566dbc47c8fe388ae87e"
# Mirror the four pairs so each order has the same mean position.
PLAN = ["BA", "AA", "BB", "AB", "AB", "BB", "AA", "BA"]


def save(name, value):
    (OUT / name).write_text(json.dumps(value, indent=2) + "\n")


def fetch():
    BIN.mkdir()
    manifest = {}
    for key, (run, artifact, revision, digest) in SOURCES.items():
        item = manifest[key] = dict(run=run, artifact=artifact, revision=revision,
                                    head=HEAD if key == "B" else revision,
                                    expected_zip_sha256=digest, verified=False)
        save("sources.json", manifest)
        url = f"repos/harryy2510/openstorm/actions/artifacts/{artifact}/zip"
        meta = json.loads(sp.check_output(["gh", "api", url[:-4]], timeout=30))
        source = meta["workflow_run"]
        if (meta["name"] != "macos-binaries" or meta["id"] != artifact or meta["expired"]
                or meta["digest"] != "sha256:" + digest or source["id"] != run
                or source["head_sha"] != item["head"]):
            raise ValueError(f"{key} inconsistent artifact source")
        item["workflow_run"] = source
        save("sources.json", manifest)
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
    row = endpoint(int(args[3]), os.getppid())
    with Path(os.environ["IDLE_ENDPOINTS"]).open("a") as stream:
        print(json.dumps(row), file=stream)
    sys.stdout.buffer.write(row["raw"].encode("ascii"))
    sys.exit(row["status"])


def endpoint(pid, parent):
    app = image(pid)
    key, = [k for k in SOURCES if app == (BIN / k / "openstorm").resolve()]
    row = dict(pid=pid, source=key, image=str(app), parent=parent, start_ns=time.monotonic_ns())
    # XNU osfmk/kern/bsd_kern.c fill_taskthreadinfo and fill_task_rusage.
    # Thread times are ns. Preserve raw process ticks and the host timebase.
    row["threads"] = thread_times(pid)
    proc = ct.CDLL("/usr/lib/libproc.dylib", use_errno=True)
    usage = (ct.c_uint64 * 12)()  # bsd/sys/resource.h rusage_info_v0
    if proc.proc_pid_rusage(pid, 0, ct.byref(usage)) != 0:
        raise OSError(ct.get_errno(), "proc_pid_rusage")
    row.update(user_ticks=usage[2], system_ticks=usage[3], package_idle=usage[4],
               interrupt=usage[5], process_start=usage[10], ps_start_ns=time.monotonic_ns())
    result = sp.run(["/bin/ps", "-o", "time=", "-p", str(pid)], stdout=sp.PIPE, timeout=5)
    row.update(end_ns=time.monotonic_ns(), raw=result.stdout.decode("ascii"), status=result.returncode)
    return row


def centiseconds(raw):
    minutes, seconds = raw.strip().split(":")
    whole, fraction = seconds.split(".")
    if len(fraction) != 2 or not fraction.isdigit():
        raise ValueError("unexpected ps resolution")
    return (int(minutes) * 60 + int(whole)) * 100 + int(fraction)


def window(before, after, key, parent, base):
    elapsed = after["ps_start_ns"] - before["ps_start_ns"]
    delta = centiseconds(after["raw"]) - centiseconds(before["raw"])
    if (any(p["parent"] != parent or p["source"] != key or p["status"] != 0
            for p in (before, after))
            or before["pid"] != after["pid"] or before["process_start"] != after["process_start"]
            or after["start_ns"] - before["end_ns"] < 30_000_000_000 or delta < 0):
        raise ValueError("inconsistent idle endpoints")
    start, end = before["threads"], after["threads"]
    common = start.keys() & end.keys()
    cpu = {tid: sum(end[tid][k] - start[tid][k] for k in ("user_ns", "system_ns"))
           for tid in common if "errno" not in start[tid] and "errno" not in end[tid]}
    diff = {k: after[k] - before[k] for k in
            ("interrupt", "package_idle", "user_ticks", "system_ticks")}
    if any(v < 0 for v in [*cpu.values(), *diff.values()]):
        raise ValueError("counter regression")
    # Prior raw records identify the main thread as "main". Do not infer it
    # from TID order. Process time includes work by threads that disappeared.
    mains = [{tid for tid, data in point.items() if data.get("name") == "main"}
             for point in (start, end)]
    main = next(iter(mains[0])) if mains[0] == mains[1] and len(mains[0]) == 1 else None
    process_ns = (diff["user_ticks"] + diff["system_ticks"]) * base[0] / base[1]
    return dict(source=key, pid=before["pid"], process_start=before["process_start"],
                elapsed_ns=elapsed, ps_centiseconds=delta, process_cpu_ns=process_ns, **diff,
                thread_cpu_ns=cpu, main_tid=main, main_cpu_ns=cpu.get(main),
                matched_worker_cpu_ns=sum(cpu.values()) - cpu[main] if main else None,
                process_minus_matched_ns=process_ns - sum(cpu.values()),
                exited=sorted(start.keys() - end.keys()), new=sorted(end.keys() - start.keys()),
                unreadable=sorted({tid for point in (start, end)
                                   for tid, data in point.items() if "errno" in data}))


def complete(rows):
    return all(row["focused"] and row["main_tid"] and not row["unreadable"] for row in rows)


def summarize(folder, order, harness_pid, base):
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
        row = window(before, after, key, harness_pid, base)
        if (row["ps_centiseconds"] / 100 != idle["process_cpu_seconds"]
                or idle["role"] != role or idle["revision"] != SOURCES[key][2]
                or idle["run_id"] != SOURCES[key][0] or idle["sample_seconds"] != 30
                or not idle["elapsed_seconds"] >= 30):
            raise ValueError("inconsistent idle records")
        log = folder / ("pr", "main")[slot] / "idle.log"
        activity, = [line for line in log.read_text().splitlines() if line.startswith("idle_activity ")]
        summary.append(dict(**row, idle=idle, activity=activity,
                            focused=idle["active_at_start"] is True and idle["active_throughout"] is True))
    (folder / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    return complete(summary)


def deadline_expired(signum, frame):
    raise TimeoutError("diagnostic deadline exceeded")


def block(i, order, observer, base):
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
    workload_env = dict(env, PATH=f"{observer}:{env['PATH']}", IDLE_ENDPOINTS=str(folder / "endpoints.jsonl"),
                        OBSERVER_PYTHON=sys.executable, OBSERVER_SCRIPT=str(Path(__file__).resolve()))
    with (folder / "workload.log").open("wb") as log:
        with sp.Popen(cmd, stdout=log, stderr=sp.STDOUT, env=workload_env, start_new_session=True) as child:
            try:
                signal.alarm(600)
                if child.wait() != 0:
                    raise RuntimeError(f"workload exited {child.returncode}")
            except TimeoutError:
                os.killpg(child.pid, 9)
                raise
            finally:
                signal.alarm(0)
                for path in [*work.glob("*.log"), *work.glob("*/*.log")]:
                    target = folder / path.relative_to(work)
                    target.parent.mkdir(exist_ok=True)
                    shutil.copyfile(path, target)
    return summarize(folder, order, child.pid, base)


def measure():
    signal.signal(signal.SIGALRM, deadline_expired)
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
        plan=PLAN, os=platform.mac_ver()[0], arch=platform.machine(),
        image=os.getenv("ImageVersion"), cores=os.cpu_count(),
        timebase_numer=base[0], timebase_denom=base[1],
        workload="A harness generates fresh fixtures per block. Three full rounds, five launches, 30 s idle.",
        contrast="B minus A within BA and AB, alongside first minus second within AA and BB.",
        question="Does excess CPU follow the tested merge across orders and exceed self differences?",
        limitations=[
            "A common A harness runs each pair. The preceding workload follows the same build order.",
            "Only complete focused pairs. Compare thread IDs within a PID. Report churn and residuals.",
            "Raw ps endpoints are quantized. Observer startup adds delay. Read elapsed and endpoint spans.",
            "Thread and process counters are adjacent reads. Neither identifies a function or call site.",
            "Fresh fixtures without restored cache on one hosted VM. No gate or reference verdict."
        ]))
    incomplete = False
    for i, order in enumerate(PLAN):
        print(i, order, flush=True)
        if not block(i, order, observer, base):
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
