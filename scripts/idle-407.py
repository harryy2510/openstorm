"""One disposable hosted Mac diagnostic. No production report or gate output."""

import hashlib
import json
import os
from pathlib import Path
import platform
import runpy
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
# Each build sees both relative orders for every pair of modes.
PLAN = [("A", "UST"), ("B", "STU"), ("C", "TUS"),
        ("C", "SUT"), ("B", "UTS"), ("A", "TSU")]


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
                or idle["run_id"] != SOURCES[key][0] or idle["sample_seconds"] != 30):
            raise ValueError("inconsistent idle records")
        summary.append(dict(**row, idle=idle,
                            focused=idle["active_at_start"] is True and idle["active_throughout"] is True))
    (folder / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    return complete(summary)


def deadline_expired(signum, frame):
    raise TimeoutError("diagnostic deadline exceeded")


def event(child, transcript):
    while True:
        line = child.stdout.readline(4097)
        transcript.write(line)
        if not line.endswith(b"\n") or len(line) > 4096:
            raise ValueError("missing or oversized idle event")
        if line.startswith(b"openstorm-perf "):
            return json.loads(line[len(b"openstorm-perf "):], object_pairs_hook=unique)


def request(child, transcript, command, field):
    # One boundary check with an unbuffered pipe, only before begin/finish.
    fd = child.stdout.fileno()
    os.set_blocking(fd, False)
    try:
        if child.stdout.read(1) is not None:
            raise ValueError("premature output or closed pipe")
    finally:
        os.set_blocking(fd, True)
    child.stdin.write((command + "\n").encode())
    reply = event(child, transcript)
    if (reply.get("event") != "idle_" + command or len(reply) != 2
            or type(reply.get(field)) is not bool):
        raise ValueError("invalid idle reply")
    return reply[field]


def launch(folder, key, env, mode, base, probes, tools):
    # Match the A harness startup protocol and two-second settle. The app
    # latches any loss of activation between begin and finish (perf/idle.rs).
    stem = folder / mode
    captures = []
    app_env = dict(env, OPENSTORM_PERF="startup", OPENSTORM_PERF_IDLE_FOCUS="1")
    points = []
    with stem.with_suffix(".log").open("wb") as log, \
            stem.with_suffix(".stdout").open("wb") as transcript, \
            stem.with_suffix(".jsonl").open("x") as raw:
        launched = time.monotonic_ns()
        with sp.Popen([BIN / key / "openstorm"], stdin=sp.PIPE, stdout=sp.PIPE,
                      stderr=log, env=app_env, bufsize=0) as child:
            try:
                signal.alarm(120)
                frame = event(child, transcript)
                while frame.get("event") == "phase" and isinstance(frame.get("phase"), str):
                    frame = event(child, transcript)
                if frame.get("idle_focus") is not True or frame != {
                        "event": "first_frame", "idle_focus": True}:
                    raise ValueError("missing focus probe")
                frame_ns = time.monotonic_ns()
                time.sleep(2)
                start = request(child, transcript, "begin", "active_at_start")
                signal.alarm(0)
                for index in range(4):
                    if index:
                        deadline = time.monotonic_ns() + 30_000_000_000
                        captures.append(probes["capture"](folder, child.pid, mode, index, tools))
                        time.sleep(max(0, deadline - time.monotonic_ns()) / 1e9)
                    point = endpoint(child.pid, os.getpid())
                    print(json.dumps(point), file=raw, flush=True)
                    points.append(point)
                signal.alarm(15)
                active = request(child, transcript, "finish", "active_throughout")
                if active and not start:
                    raise ValueError("contradictory focus flags")
            finally:
                signal.alarm(0)
                child.kill()
                child.wait(timeout=5)
            os.set_blocking(child.stdout.fileno(), False)
            if child.stdout.read(1) != b"":
                raise ValueError("trailing idle output")
    rows = []
    for offset, (before, after) in enumerate(zip(points, points[1:])):
        row = window(before, after, key, os.getpid(), base)
        rows.append(dict(**row, mode=mode, slot=1 + offset, launched_ns=launched,
                         probe=captures[offset],
                         first_frame_ns=frame_ns, age_ns=before["ps_start_ns"] - launched,
                         raw=stem.name + ".jsonl", endpoint_indices=[offset, offset + 1],
                         active_at_start=start, active_throughout=active, focused=start and active))
    return rows


def block(i, key, modes, observer, base, probes, tools):
    order = key * 2
    folder = OUT / f"{i:02}-{order}-{modes}"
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
    controls = summarize(folder, order, child.pid, base)
    rows = []
    for mode in modes:
        rows.extend(launch(folder, key, env, mode, base, probes, tools))
        save(folder / "windows.json", rows)
    if (len({(r["pid"], r["process_start"]) for r in rows}) != 3
            or [(r["mode"], r["slot"]) for r in rows] != [(m, s) for m in modes for s in (1, 2, 3)]):
        raise ValueError("missing launch or slot")
    for row in rows:
        probes["finish"](folder, row)
        save(folder / "windows.json", rows)
    return controls and complete(rows)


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
    probes = runpy.run_path(str(Path(__file__).with_name("idle-stacks.py")))
    probes["check_parser"]()
    tools = probes["availability"]()
    save("profilers.json", tools)
    save("design.json", dict(
        plan=PLAN, os=platform.mac_ver()[0], arch=platform.machine(),
        image=os.getenv("ImageVersion"), cores=os.cpu_count(),
        timebase_numer=base[0], timebase_denom=base[1],
        workload="A harness generates fresh fixtures per block. Three full rounds, five launches, 30 s idle.",
        modes=dict(U="Three retained 30 s windows with no profiler.",
                   S="Same with sample in slots 1 and 3, 15 s at 1 ms requested.",
                   T="Same with Time Profiler in slots 1 and 3, 15 s requested."),
        contrast="By build and order show S-U and T-U per slot and change from slot 1 to 3.",
        question="Which active main and worker paths differ between first and older focused windows?",
        limitations=[
            "Only complete focused pairs. Compare thread IDs within a PID, account for churn and errors.",
            "Raw ps endpoints are quantized. Observer startup adds delay. Read elapsed and endpoint spans.",
            "Wakes count interrupt and package-idle events separately. Neither counts all scheduled work.",
            "One focus latch per launch. Check all three slots. Slot 2 may show observer carryover.",
            "Report actual probe spans and failures. Missing, denied, truncated or unmatched stacks are unknown.",
            "Time Profiler requires target PID, same-window TID and running samples in the exported table.",
            "sample includes sleeping stacks. Positive TID delta and non-wait leaves are only candidates.",
            "Observer cost includes startup and teardown. No subtraction gives unobserved stack counts.",
            "One hosted VM. Association cannot prove cause. Job success does not imply usable profiles.",
            "No gate, reference verdict or substitution for original CI. No failed job replay."
        ]))
    incomplete = False
    for i, (key, modes) in enumerate(PLAN):
        print(i, key, modes, flush=True)
        if not block(i, key, modes, observer, base, probes, tools):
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
