"""One A launch. Times are Mach ticks except explicit nanoseconds. No gate verdict."""
from collections import Counter, defaultdict
from contextlib import contextmanager
import ctypes as ct
import hashlib
import json
import os
from pathlib import Path
import re
import select
import signal
import struct
import subprocess as sp
import tempfile
import time

OUT = Path(os.environ["RUNNER_TEMP"]) / "native-407.json"
APP = Path("target/release/openstorm").resolve()
NS = 10**9
LIMIT = 5_000_000
REPORT = dict(run=os.environ["GITHUB_RUN_ID"], attempt=os.environ["GITHUB_RUN_ATTEMPT"],
              head=os.environ["GITHUB_SHA"], source=os.environ["SOURCE_A"],
              attribution="unknown", sites=["unused", "display_layer", "CV_step",
              "CA_frame", "draw_after_input", "view_event", "CV_output",
              "activation_request", "runnable", "idle_command_197", "begin", "finish", "init",
              "app_send_event", "app_update_windows", "window_send_event"],
              columns="signed_site depth tick_before tick_after cpu_ns tid main",
              markers="10 begin 11 finish 12 init 100+CFRunLoopActivity phase only")
lib = ct.CDLL(None)
tick = lib.mach_absolute_time
tick.restype = ct.c_uint64
base = (ct.c_uint32 * 2)()
info = ct.CDLL("/usr/lib/libproc.dylib").proc_pidinfo
info.argtypes = [ct.c_int, ct.c_int, ct.c_uint64, ct.c_void_p, ct.c_int]


def stage(name):
    REPORT["stage"] = name
    OUT.write_text(json.dumps(REPORT) + "\n")


def require(ok):
    if not ok:
        raise ValueError(REPORT["stage"])


def ns(ticks):
    return ticks * base[0] // base[1]


def age():
    return ns(tick() - REPORT["zero"])


def observe(pid, tid):
    # XNU bsd/sys/proc_info.h PROC_PIDTHREADID64INFO, proc_threadinfo.
    # Only the two CPU fields leave this call. No thread names or addresses.
    buf = ct.create_string_buffer(112)
    lo = tick()
    size = info(pid, 15, tid, buf, len(buf))
    hi = tick()
    if size != len(buf) or not 0 <= ns(hi-lo) < LIMIT:
        REPORT["invalid_read"] = dict(ticks=[lo, hi], size=size)
        stage("invalid_read")
    require(size == len(buf) and 0 <= ns(hi-lo) < LIMIT)
    return [lo, hi, sum(struct.unpack_from("=QQ", buf.raw))]


def bounded(reads, start, end):
    inside = [r for r in reads if start * NS <= ns(r[0]-REPORT["zero"])
              and ns(r[1]-REPORT["zero"]) <= end * NS]
    if len(inside) < 2:
        return None
    left, right = inside[0], inside[-1]
    require(left[1] < right[0] and right[2] >= left[2])
    return dict(bounds=[left, right],
                covered_age_ns=[ns(left[1]-REPORT["zero"]), ns(right[0]-REPORT["zero"])],
                observed_main_ns=right[2]-left[2])


def exposures(pid, tid):
    windows = {}
    REPORT["observations"] = {}
    for name, start, end in (("early", 4, 8), ("quiet", 12, 16)):
        # Predetermined interior readings. Keep a complete subinterval when a
        # later wake overshoots, without clipping any CPU delta to fit.
        reads = []
        record = dict(entry_age_ns=age(), reads=reads, schedule=[])
        REPORT["observations"][name] = record
        for target in (start + 0.15, end - 0.65, end - 0.15):
            if age() >= end * NS:
                record["schedule"].append([target, "past_end"])
                continue
            time.sleep(max(0, target - age() / NS))
            read = observe(pid, tid)
            reads.append(read)
            record["schedule"].append([target, "before" if ns(read[0]-REPORT["zero"]) < start*NS
                                       else "after" if ns(read[1]-REPORT["zero"]) > end*NS
                                       else "inside"])
        windows[name] = bounded(reads, start, end)
        record["usable"] = windows[name] is not None
        stage("observations")
    return windows


def parse(rows, main):
    stacks = defaultdict(list)
    previous = {}
    loops = 0
    phases = []
    markers = {}
    spans = []
    for site, depth, lo, hi, cpu, tid, flag in rows:
        last, prior = previous.get(tid, (REPORT["zero"], 0))
        require(tid > 0 and flag == int(tid == main) and last <= lo <= hi and prior <= cpu)
        previous[tid] = (hi, cpu)
        stack = stacks[tid]
        if site < 0:
            s, start, initial, level = stack.pop()
            require(s == -site and depth == level)
            spans.append((tid, s, start, hi, cpu-initial, level))
        require(depth == len(stack))
        if 1 <= site <= 9 or 13 <= site <= 15:
            stack.append((site, lo, cpu, depth))
        elif site >= 100:
            require(flag and site in (101, 102, 104, 132, 164, 228))
            if site == 101:
                loops += 1
            require(loops > 0)
            phases.append((site, lo, hi, loops))
            if site == 228:
                loops -= 1
        elif site >= 0:
            require(flag and site in (10, 11, 12) and site not in markers)
            markers[site] = [lo, hi]
    # The foreground runnable delivering finish can still be on the stack.
    # No open span is charged. Keep other complete work inside it visible.
    for tid, stack in stacks.items():
        for site, start, _, depth in stack:
            spans.append((tid, site, start, None, None, depth))
    return markers, spans, phases, loops


def price(window, main, spans, phases):
    left, right = window["bounds"]
    lo, hi = left[1], right[0]
    totals = defaultdict(lambda: dict(count=0, positive=0, inclusive_ns=0))
    straddlers = Counter()
    complete = []
    for tid, site, start, end, cpu, depth in spans:
        if start > right[1] or (end is not None and end < left[0]):
            continue
        key = ("main_" if tid == main else "other_") + str(site)
        if end is None or start < lo or end > hi:
            straddlers[key] += 1
            continue
        row = totals[key]
        row["count"] += 1
        row["positive"] += int(cpu > 0)
        row["inclusive_ns"] += cpu
        if tid == main:
            complete.append((start, depth, end, site, cpu))
    # Nested native and runnable times overlap. Count each outermost complete
    # main span once. Also provide a native-only union independent of dispatch.
    def union(native):
        until = -1
        total = 0
        for start, _, end, site, cpu in sorted(complete):
            if (native and site in (8, 9)) or start < until:
                continue
            total += cpu
            until = end
        return total
    charged = union(False)
    residual = window["observed_main_ns"] - charged
    window.update(inclusive_by_site=totals, boundary_or_open=straddlers,
                  phase_counts=Counter(site for site, a, b, _ in phases if lo <= a <= b <= hi),
                  main_union_ns=charged, native_main_union_ns=union(True),
                  unknown_residual_ns=residual, cpu_consistent=residual >= 0)


def accounting_test():
    sample = dict(bounds=[[9, 10, 0], [30, 31, 100]], observed_main_ns=100)
    price(sample, 1, [(1, 8, 11, 22, 50, 0), (1, 3, 12, 15, 20, 1),
                      (1, 1, 29, 32, 99, 0), (2, 6, 12, 20, 45, 0),
                      (2, 9, 2, None, None, 0)], [(104, 22, 23, 1)])
    require(sample["main_union_ns"] == 50 and sample["native_main_union_ns"] == 20
            and sample["unknown_residual_ns"] == 50
            and sample["boundary_or_open"] == {"main_1": 1, "other_9": 1})


@contextmanager
def child(cmd, **kwargs):
    proc = sp.Popen(cmd, start_new_session=True, **kwargs)
    try:
        yield proc
    finally:
        if proc.poll() is None:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            proc.wait(timeout=4)


def reply(app, expected):
    end = time.monotonic() + 10
    buf = b""
    while True:
        require(select.select([app.stdout], [], [], max(0, end - time.monotonic()))[0])
        chunk = os.read(app.stdout.fileno(), 4096)
        require(chunk and time.monotonic() < end)
        buf += chunk
        while b"\n" in buf:
            line, buf = buf.split(b"\n", 1)
            if line.startswith(b"openstorm-perf "):
                event = json.loads(line.split(b" ", 1)[1])
                if expected["event"] == "first_frame" and event.get("event") == "phase":
                    continue
                require(event == expected and not buf)
                return
        require(len(buf) <= 4096)


def exchange(app, command, focus):
    require(not select.select([app.stdout], [], [], 0)[0])
    before = tick()
    app.stdin.write(command.encode() + b"\n")
    app.stdin.flush()
    reply(app, {"event": "idle_" + command, focus: True})
    after = tick()
    REPORT[command] = [before, after]
    require(0 < ns(after-before) < NS)


def record():
    stage("accounting")
    accounting_test()
    require(lib.mach_timebase_info(ct.byref(base)) == 0 and all(base))
    REPORT.update(timebase=list(base), binary_sha256=hashlib.sha256(APP.read_bytes()).hexdigest())
    REPORT["zero"] = 0
    ticks = lambda seconds: seconds * NS * base[1] // base[0]
    reads = [[ticks(i), ticks(i)+1, i*100] for i in (3, 5, 7, 9)]
    require(bounded(reads, 4, 8)["bounds"] == reads[1:3])
    require(bounded(reads[2:], 4, 8) is None)
    sample = dict(bounds=[[9, 10, 0], [30, 31, 100]], observed_main_ns=100)
    price(sample, 1, [(1, 13, 11, 22, 50, 0), (1, 15, 12, 15, 20, 1),
                      (1, 14, 23, None, None, 0)], [])
    require(sample["native_main_union_ns"] == sample["main_union_ns"] == 50
            and sample["boundary_or_open"] == {"main_14": 1})
    del REPORT["zero"]
    stage("launch")
    env = dict(os.environ, OPENSTORM_PERF="startup", OPENSTORM_PERF_IDLE_FOCUS="1")
    with tempfile.TemporaryFile() as err:
        clock = time.monotonic_ns()
        before = tick()
        with child([APP], env=env, stdin=sp.PIPE, stdout=sp.PIPE, stderr=err) as app:
            after = tick()
            REPORT.update(pid=app.pid, launch=[before, after])
            stage("first_frame")
            reply(app, dict(event="first_frame", idle_focus=True))
            header, = re.findall(rb"^native_start (\d+) (\d+) (\d+)$",
                                 os.pread(err.fileno(), 65536, 0), re.M)
            pid, main, zero = map(int, header)
            REPORT.update(main_tid=main, zero=zero)
            require(pid == app.pid and main > 0 and before <= zero <= after and ns(after-before) < NS)
            time.sleep(2)
            stage("begin")
            exchange(app, "begin", "active_at_start")
            windows = exposures(pid, main)
            time.sleep(max(0, 30 - ns(tick()-REPORT["begin"][1]) / NS))
            exchange(app, "finish", "active_throughout")
            drift = time.monotonic_ns() - clock - ns(tick()-before)
            REPORT.update(focused=True, clock_drift_ns=drift, windows=windows)
            stage("clock")
            require(abs(drift) < LIMIT and ns(REPORT["finish"][0]-REPORT["begin"][1]) >= 30*NS)
            require(os.fstat(err.fileno()).st_size < 48*1024**2)
            raw = os.pread(err.fileno(), 48*1024**2, 0)
    stage("activity")
    activity, = re.findall(rb"^idle_activity renders=(\d+) paints=(\d+) "
                           rb"pending_polls=(\d+) activations=(\d+)", raw, re.M)
    REPORT["activity"] = dict(zip(("renders", "paints", "polls", "activations"), map(int, activity)))
    require(activity[:2] == (b"0", b"0"))
    stage("loss")
    footer, = re.findall(rb"^native_end (\d+) (\d+)$", raw, re.M)
    count, lost = map(int, footer)
    rows = [list(map(int, line.split()[1:])) for line in raw.splitlines() if line.startswith(b"native ")]
    REPORT.update(count=count, lost=lost, received=len(rows))
    require(count == len(rows) and lost == 0)
    stage("nesting")
    markers, spans, phases, loops = parse(rows, main)
    REPORT.update(open_loop_depth=loops, markers=markers, phases_with_depth=phases,
                  open_spans=sum(s[3] is None for s in spans))
    require(markers[12][1] <= REPORT["begin"][0])
    for name, site in (("begin", 10), ("finish", 11)):
        require(REPORT[name][0] <= markers[site][0] <= markers[site][1] <= REPORT[name][1])
    for window in windows.values():
        if window:
            require(REPORT["begin"][1] <= window["bounds"][0][0]
                    and window["bounds"][1][1] <= REPORT["finish"][0])
            price(window, main, spans, phases)
    REPORT["edges"] = rows
    stage("complete")


record()
