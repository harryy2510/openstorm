"""One private System Trace control. A negative result ends the experiment."""
import ctypes as ct
import hashlib
import json
import os
from pathlib import Path
import re
import select
import struct
import subprocess as sp
import sys
import tempfile
import threading
from time import monotonic_ns as now, sleep
import xml.etree.ElementTree as ET

from wake import SECOND, Unsupported, events, join, need, prove, summarize

SOURCES = {"A": "0955c401ab4ff67cc9bfe87458005a4f03621763",
           "B": "294326bbce595180d01e0ad97c4cfcf3101b7e6d"}
LOCK = "e0336cf0d7d9bea61cc25048a30f170c33d354b5"
ROOT = Path(os.environ["RUNNER_TEMP"])
REPORT = ROOT / "wake-report/report.json"
data = dict(sources=SOURCES, lock_blob=LOCK, patches=[], slots=[], status="initializing",
            runner=os.uname().machine, os=os.uname().release,
            identity={k: os.environ[k] for k in ("GITHUB_RUN_ID", "GITHUB_RUN_ATTEMPT",
                                                "REVIEWED_SOURCE", "GITHUB_SHA")})


def save(status):
    data["status"] = status
    content = json.dumps(data, indent=2)
    need(len(content) < 512 * 1024, "report limit")
    tmp = REPORT.with_suffix(".tmp")
    tmp.write_text(content)
    tmp.replace(REPORT)


def mark(fd):
    with open(os.devnull, "wb") as stream:
        os.dup2(stream.fileno(), fd)
        a = now()
        os.write(fd, b"x")
        b = now()
        os.close(fd)
    return fd, a, b


def control():
    # A new process gives the target a complete exported lifetime. The
    # parent is the known writer. The other reader must not be attributed.
    one, out = os.pipe()
    two, other = os.pipe()
    child = sp.Popen([sys.executable, "-I", "-c", """
import os, sys, threading, time
r, unrelated = map(int, sys.argv[1:])
def noise():
    span.append(threading.get_native_id())
    span.append(time.monotonic_ns())
    ready.set()
    os.read(unrelated, 1)
    span.append(time.monotonic_ns())
    time.sleep(.02)
span = []
ready = threading.Event()
t = threading.Thread(target=noise)
t.start()
ready.wait()
print(threading.get_native_id(), time.monotonic_ns(), flush=True)
os.read(r, 1)
a = time.monotonic_ns()
time.sleep(.35)
end = time.monotonic_ns()
t.join()
print(a, end, *span, flush=True)
time.sleep(.02)
""", str(one), str(two)], pass_fds=(one, two), stdout=sp.PIPE, stderr=sp.DEVNULL, bufsize=0)
    try:
        need(select.select([child.stdout], [], [], 3)[0], "control not ready")
        tid, begin = map(int, child.stdout.readline(128).split())
        snapshot(child.pid, tid)
        sleep(.25)
        os.write(other, b"x")
        sleep(.25)
        os.write(out, b"x")
        timer, end, unrelated, lo, hi = map(int, child.communicate(timeout=5)[0].split())
        need(child.returncode == 0 and tid != unrelated, "control process failed")
        sender = (os.getpid(), threading.get_native_id())
        return (child.pid, tid), (begin, end), [
            ("write", begin, timer, sender, out), ("timeout", timer, end, None, None)
        ], ((child.pid, unrelated), (lo, hi), [("write", lo, hi, sender, other)])
    finally:
        if child.poll() is None:
            child.kill()
            child.wait(timeout=3)
        for fd in (one, two, out, other):
            os.close(fd)


def export(trace, folder, *args):
    xml = folder / "private.xml"
    xml.unlink(missing_ok=True)
    result = sp.run(["xcrun", "xctrace", "export", "--input", trace, "--output", xml,
                     *args], stdout=sp.DEVNULL, stderr=sp.DEVNULL, timeout=120)
    need(result.returncode == 0 and xml.is_file(), "export unavailable")
    need(xml.stat().st_size <= 512 * 1024**2, "export size limit")
    return xml


def record(folder, work, slot):
    trace = folder / "private.trace"
    proc = sp.Popen(["xcrun", "xctrace", "record", "--template", "System Trace",
                     "--all-processes", "--time-limit", "12s" if slot is None else "50s",
                     "--output", trace], stdout=sp.DEVNULL, stderr=sp.DEVNULL)
    try:
        sleep(5)
        need(proc.poll() is None, "System Trace unavailable")
        a = mark(193)
        target, interval, expected, noise = work()
        b = mark(194)
        need(proc.wait(timeout=100) == 0, "capture unavailable")
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=3)
    return trace, [a, b], target, interval, expected, noise


def capture(work, slot):
    with tempfile.TemporaryDirectory(dir=ROOT) as temp:
        folder = Path(temp)
        trace, (a, b), target, interval, expected, noise = record(folder, work, slot)
        toc = ET.parse(export(trace, folder, "--toc"))
        tables = [t.get("schema", "") for t in toc.findall("./run/data/table")]
        candidates = [s for s in tables if re.fullmatch("[a-zA-Z0-9._-]{1,80}", s)
                      and re.search("kdebug|kdbg|kernel-event", s, re.I)]
        if slot is None:
            data["discovery"] = dict(table_count=len(tables), raw_candidates=len(candidates))
        need(len(candidates) == 1, "no unique raw kernel event export")
        xml = export(trace, folder, "--xpath",
                     f'/trace-toc/run[@number="1"]/data/table[@schema="{candidates[0]}"]')
        observer = (os.getpid(), threading.get_native_id())
        rows, error = join(events(xml), target, observer, [a, b], interval)
        if slot is None:
            prove(rows, expected)
            unrelated, span, other = noise
            alternate, _ = join(events(xml), unrelated, observer, [a, b], span)
            prove(alternate, other)
            data["control"] = dict(explicit=True, timer=True, unrelated=True, native_id=True,
                                   clock_error_ns=error)
        else:
            slot["clock_error_ns"] = error
            slot["whole"] = summarize(rows, *interval, error)
            for window in slot["windows"]:
                if window["coverage_ns"]:
                    window.update(summarize(rows, window["start"], window["end"], error))


def snapshot(pid, expected=None):
    # XNU bsd/sys/resource.h rusage_info_v0.
    lib = ct.CDLL("/usr/lib/libproc.dylib")
    info = lib.proc_pidinfo
    info.argtypes = [ct.c_int, ct.c_int, ct.c_uint64, ct.c_void_p, ct.c_int]
    usage = (ct.c_uint64 * 12)()
    base = (ct.c_uint32 * 2)()
    start = now()
    need(lib.proc_pid_rusage(pid, 0, ct.byref(usage)) == 0 and
         ct.CDLL(None).mach_timebase_info(ct.byref(base)) == 0, "process endpoint failed")
    main, rejected = native_thread(info, pid, expected)
    return dict(start=start, end=now(), birth=usage[10] * base[0] // base[1],
                process_ns=[v * base[0] // base[1] for v in usage[2:4]],
                main=main, rejected_threads=rejected)


def native_thread(info, pid, expected):
    # XNU bsd/sys/proc_info_private.h PROC_PIDLISTTHREADIDS and proc_info.h
    # PROC_PIDTHREADID64INFO select thread_id in osfmk/kern/bsd_kern.c.
    # Do not fall back to pthread addresses if enumeration is unsupported.
    ids = (ct.c_uint64 * 512)()
    size = info(pid, 28, 0, ids, ct.sizeof(ids))
    need(0 < size < ct.sizeof(ids) and size % 8 == 0, "thread enumeration failed")
    layout = struct.Struct("=QQ8i64s")
    buf = ct.create_string_buffer(layout.size)
    mains, rejected = [], 0
    for tid in ids[:size // 8]:
        if info(pid, 15, tid, buf, layout.size) != layout.size:
            rejected += 1
            continue
        user, system, *_, name = layout.unpack(buf.raw)
        if (tid == expected if expected is not None else name.split(b"\0")[0] == b"main"):
            mains.append((tid, user, system))
    need(len(mains) == 1, "ambiguous main thread")
    return mains[0], rejected


def reply(child, command=None):
    if command:
        need(not select.select([child.stdout], [], [], 0)[0], "premature reply")
        child.stdin.write(command.encode() + b"\n")
    while True:
        need(select.select([child.stdout], [], [], 12)[0], "missing reply")
        line = child.stdout.readline(4097)
        need(line.endswith(b"\n") and len(line) <= 4096, "invalid reply")
        if line.startswith(b"openstorm-perf "):
            prefix = b"openstorm-perf "
            message = json.loads(line[len(prefix):])
            if not command and message.get("event") == "phase":
                continue
            return message


def counters(point):
    return point["process_ns"] + list(point["main"][1:])


def cpu_window(first, last, age, reads):
    lo = max(first["end"], first["birth"] + age * SECOND)
    hi = min(last["start"], first["birth"] + (age + 4) * SECOND)
    result = dict(age=age, start=lo, end=hi, coverage_ns=max(0, hi - lo),
                  cpu_coverage_ns=0, accepted=[])
    prior = first
    points = []
    for index, read in enumerate(reads):
        if read["window"] != age or "point" not in read:
            continue
        point = read["point"]
        if point["birth"] != first["birth"] or point["main"][0] != first["main"][0]:
            read["rejected"] = "identity changed"
        elif point["start"] >= hi:
            read["rejected"] = "late"
        elif point["start"] < lo or point["end"] > hi:
            read["rejected"] = "boundary"
        elif point["start"] < prior["end"] or point["end"] < point["start"] or not all(
                a <= b <= c for a, b, c in zip(counters(prior), counters(point), counters(last))):
            read["rejected"] = "clock regression"
        else:
            result["accepted"].append(index)
            points.append(point)
            prior = point
    if len(points) >= 2:
        a, b = points[0], points[-1]
        # The interval entirely between reads is a lower bound on coverage.
        result.update(cpu_start=a["end"], cpu_end=b["start"],
                      cpu_coverage_ns=b["start"] - a["end"])
    return result


def sample(app, slot):
    with tempfile.TemporaryDirectory(dir=ROOT) as home, tempfile.TemporaryFile(dir=ROOT) as log:
        env = dict(os.environ, HOME=home, OPENSTORM_PERF="startup", OPENSTORM_PERF_IDLE_FOCUS="1")
        child = sp.Popen([app], env=env, stdin=sp.PIPE, stdout=sp.PIPE, stderr=log, bufsize=0)
        try:
            need(reply(child) == {"event": "first_frame", "idle_focus": True}, "wrong first frame")
            sleep(2)
            begin = reply(child, "begin")
            need(begin.get("event") == "idle_begin" and type(begin.get("active_at_start")) is bool,
                 "invalid begin")
            slot["active_at_start"] = begin["active_at_start"]
            first = snapshot(child.pid)
            slot["before"] = first
            deadline = first["end"] + 30 * SECOND
            reads = []
            slot["reads"] = reads
            for age in (4, 12):
                lo = first["birth"] + age * SECOND
                for due in (max(first["end"], lo), lo + 2 * SECOND, lo + 3_900_000_000):
                    read = dict(window=age, due=due)
                    reads.append(read)
                    if due >= lo + 4 * SECOND or due < first["end"]:
                        read["rejected"] = "already elapsed"
                        continue
                    sleep(max(0, due - now()) / SECOND)
                    read["start"] = now()
                    try:
                        read["point"] = snapshot(child.pid)
                    except Unsupported as exc:
                        read["rejected"] = str(exc)
                    finally:
                        read["end"] = now()
            sleep(max(0, deadline - now()) / SECOND)
            last = snapshot(child.pid)
            slot["after"] = last
            end = reply(child, "finish")
            need(end.get("event") == "idle_finish" and type(end.get("active_throughout")) is bool,
                 "invalid finish")
            slot["active_throughout"] = end["active_throughout"]
            log.seek(0)
            counts, = re.findall(rb"^idle_activity renders=(\d+) paints=(\d+) pending_polls=(\d+) activations=(\d+)",
                                 log.read(65536), re.M)
            slot["launcher"] = dict(zip(("renders", "paints", "pending_polls", "activations"),
                                       map(int, counts)))
            need(slot["active_at_start"] and slot["active_throughout"], "focus lost")
            need(last["birth"] == first["birth"] and last["main"][0] == first["main"][0]
                 and last["start"] >= deadline, "invalid session endpoints")
            need(all(a <= b for a, b in zip(counters(first), counters(last))), "CPU counter regression")
            slot["windows"] = [cpu_window(first, last, age, reads) for age in (4, 12)]
            return (child.pid, first["main"][0]), (first["end"], last["start"]), None, None
        finally:
            child.kill()
            child.wait()


def builds(folder):
    bins = {}
    data["binaries"] = {}
    for key, sha in SOURCES.items():
        src = folder / key
        sp.run(["git", "fetch", "--depth=1", "origin", sha], check=True)
        sp.run(["git", "worktree", "add", "--detach", src, sha], check=True)
        lock = sp.check_output(["git", "rev-parse", sha + ":Cargo.lock"], text=True).strip()
        need(lock == LOCK, "historic dependency lock changed")
        target = folder / ("target-" + key)
        sp.run(["cargo", "build", "--release", "--locked", "--target-dir", target,
                "-p", "storm-app", "--bin", "openstorm"], cwd=src, check=True)
        bins[key] = target / "release/openstorm"
        data["binaries"][key] = hashlib.sha256(bins[key].read_bytes()).hexdigest()
        save("building")
    return bins


def main():
    save("control pending")
    need(os.uname().machine == "arm64", "requires Apple silicon")
    try:
        capture(control, None)
        proof = data.get("control", {})
        need(all(proof.get(k) is True for k in ("explicit", "timer", "unrelated", "native_id"))
             and 0 <= proof.get("clock_error_ns", -1) <= 1_000_000, "incomplete control")
    except Unsupported as exc:
        data["reason"] = str(exc)
        save("unsupported, attribution open")
        return
    except (OSError, sp.SubprocessError, ET.ParseError, ValueError, KeyError, IndexError,
            TypeError, AttributeError) as exc:
        data["reason"] = type(exc).__name__
        save("unsupported control or export, attribution open")
        return
    save("control proven")
    with tempfile.TemporaryDirectory(dir=ROOT) as temp:
        apps = builds(Path(temp))
        need(len(data["binaries"]) == 2, "missing executable")
        for order in ("AB", "BA", "AA", "BB"):
            for traced in (False, True):
                for key in order:
                    slot = dict(order=order, traced=traced, side=key)
                    data["slots"].append(slot)
                    save("observing")
                    if traced:
                        capture(lambda: sample(apps[key], slot), slot)
                    else:
                        sample(apps[key], slot)
                    save("slot complete")
    save("complete, historical attribution open")


if __name__ == "__main__":
    os.umask(0o077)
    try:
        main()
    except Exception as exc:
        data["reason"] = str(exc) if isinstance(exc, Unsupported) else type(exc).__name__
        save("incomplete, attribution open")
        sys.exit(1)
