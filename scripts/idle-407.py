"""One disposable hosted Mac diagnostic. No production report or gate output."""

import ctypes as ct
import hashlib
import json
import os
from pathlib import Path
import platform
import select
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


def wakeups(pid):
    proc = ct.CDLL("/usr/lib/libproc.dylib", use_errno=True)
    usage = (ct.c_uint64 * 12)()  # rusage_info_v0, starts with 16-byte UUID
    if proc.proc_pid_rusage(pid, 0, ct.byref(usage)) != 0:
        raise OSError(ct.get_errno(), "proc_pid_rusage")
    return dict(package_idle=usage[4], interrupt=usage[5])


def snapshot(pid):
    result = {"start_ns": time.monotonic_ns()}
    for key, probe in [("threads", thread_times), ("wakeups", wakeups)]:
        try:
            result[key] = probe(pid)
        except (AttributeError, OSError) as exc:
            result[key + "_unavailable"] = str(exc)[:256]
    result["end_ns"] = time.monotonic_ns()
    return result


def stacks(pid, row):
    # Keep only a bounded prefix. sample includes waits, so correlate thread
    # numbers with the same session's positive CPU deltas before reading paths.
    path = TEMP / (row["id"] + ".sample")
    with tempfile.TemporaryFile() as log:
        try:
            p = sp.run(["/usr/bin/sample", str(pid), "15", "1", "-file", str(path)],
                       stdout=log, stderr=sp.STDOUT, timeout=45)
            row["sample_status"] = p.returncode
        except (OSError, sp.TimeoutExpired) as exc:
            row["sample_error"] = str(exc)[:256]
        log.seek(0)
        row["sample_log"] = log.read(2048).decode(errors="replace")
    if path.exists():
        row["sample_bytes"] = path.stat().st_size
        with path.open("rb") as f:
            (OUT / path.name).write_bytes(f.read(2 * 1024**2))
        path.unlink()
    else:
        row["sample_bytes"] = 0


def attribution(pid, row):
    before = row["before"] = snapshot(pid)
    if row["mode"] == "stacks":
        stacks(pid, row)
    else:
        time.sleep(30)
    after = row["after"] = snapshot(pid)
    if "wakeups" in before and "wakeups" in after:
        row["wakeups_delta"] = {k: v - before["wakeups"][k] for k, v in after["wakeups"].items()}
    common = row["thread_delta_ns"] = {}
    for tid, end in after.get("threads", {}).items():
        start = before.get("threads", {}).get(tid, {})
        if "user_ns" in start and "user_ns" in end:
            common[tid] = {k: end[k] - start[k] for k in ("user_ns", "system_ns")}
    row["active_tids"] = [tid for tid, d in common.items() if sum(d.values()) > 0]


def session(app, row):
    env = {k: os.environ[k] for k in ("HOME", "PATH", "TMPDIR", "USER", "LANG") if k in os.environ}
    env.update(OPENSTORM_PERF="startup", OPENSTORM_PERF_IDLE_FOCUS="1")
    with tempfile.TemporaryFile() as log, sp.Popen(
            [app], stdin=sp.PIPE, stdout=sp.PIPE, stderr=log, env=env, bufsize=0) as child:
        try:
            row["pid"] = child.pid
            frame = event(child, 25)
            if (frame.get("event") != "first_frame" or frame.get("idle_focus") is not True
                    or len(frame) != 2):
                raise ValueError("no focused idle capability")
            time.sleep(2)
            row["active_at_start"] = request(child, "begin", "active_at_start")
            if row["mode"] == "timing":
                timing(child.pid, row)
            elif row["mode"] != "warm":
                attribution(child.pid, row)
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


def measure():
    manifest = json.loads((OUT / "sources.json").read_text())
    plan = [("warm", "ABC"), *(("timing", pair) for pair in PAIRS),
            ("counters", "ABC"), ("counters", "CBA"), ("stacks", "BCA")]
    save("design.json", dict(
        plan=plan, os=platform.mac_ver()[0], arch=platform.machine(),
        image=os.getenv("ImageVersion"), cores=os.cpu_count(),
        monotonic=vars(time.get_clock_info("monotonic")),
        limitations=[
            "Only completed focused rows qualify. Warmups excluded. No prior editor or search load.",
            "ps prints centiseconds. Both endpoints quantized. Percent uses 30 s, elapsed includes final ps.",
            "Counters and stacks are separate launches. Thread times in ns from microsecond fields.",
            "Only matched TIDs have deltas. Snapshots are staggered and can miss transient work.",
            "Wakeups are process package-idle and interrupt counts, not all wakes or per-thread counts.",
            "sample perturbs the app and includes blocked frames. Match active TIDs in that session.",
            "15 s at 1 ms requested, first 2 MiB retained. Rare activity can be missed.",
            "Missing or denied probes are unknown. This VM cannot establish a cause or reference budget."
        ]))
    incomplete = False
    for block, (mode, order) in enumerate(plan):
        for slot, key in enumerate(order):
            name = f"{block:02}-{slot}-{mode}-{key}"
            print(name, flush=True)
            app = BIN / key / "openstorm"
            if hashlib.sha256(app.read_bytes()).hexdigest() != manifest[key]["app_sha256"]:
                raise ValueError("app changed")
            row = dict(id=name, mode=mode, block=block, order=order, slot=slot, source=key,
                       revision=SOURCES[key][2], run=SOURCES[key][0], completed=False)
            save(name + ".json", row)
            try:
                session(app, row)
                row["completed"] = True
                if mode != "warm" and not row["focused"]:
                    incomplete = True
            except Exception as exc:
                row["error"] = repr(exc)[:512]
                incomplete = True
            save(name + ".json", row)
    if incomplete:
        raise SystemExit("Some sessions failed or lost focus. Inspect individual records.")


if __name__ == "__main__":
    {"fetch": fetch, "measure": measure}[sys.argv[1]]()
