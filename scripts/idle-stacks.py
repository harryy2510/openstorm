"""Hosted Mac probes only. Export data after the three launches have ended."""

import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess as sp
import tempfile
import time

TEMP = Path(os.environ["RUNNER_TEMP"])
SAMPLE = "/usr/bin/sample"
XCRUN = "/usr/bin/xcrun"


def invoke(cmd, seconds, output=None):
    info = dict(argv=list(map(str, cmd)), start_ns=time.monotonic_ns(), status=None)
    with tempfile.TemporaryFile() as log:
        try:
            with sp.Popen(cmd, stdin=sp.DEVNULL, stdout=output or log, stderr=log,
                          start_new_session=True) as child:
                try:
                    info["status"] = child.wait(timeout=seconds)
                except sp.TimeoutExpired:
                    info["timeout"] = True
                    try:
                        os.killpg(child.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                    child.wait(timeout=4)
        except OSError as exc:
            info["error"] = str(exc)[:512]
        info["end_ns"] = time.monotonic_ns()
        log.seek(0)
        info["log"] = log.read(16384).decode(errors="replace")
    return info


def availability():
    templates = invoke([XCRUN, "xctrace", "list", "templates"], 40)
    return dict(S=os.access(SAMPLE, os.X_OK),
                T=templates["status"] == 0 and "Time Profiler" in templates["log"],
                templates=templates, xcode=invoke([XCRUN, "xcodebuild", "-version"], 15))


def capture(folder, pid, mode, slot, tools):
    if mode == "U" or slot == 2:
        return None
    tag = f"{mode}{slot}"
    path = TEMP / f"{folder.name}-{tag}"
    report = dict(pid=pid, mode=mode, slot=slot, available=tools[mode],
                  attribution="unknown")
    if tools[mode]:
        if mode == "T":
            cmd = [XCRUN, "xctrace", "record", "--no-prompt", "--template", "Time Profiler",
                   "--attach", str(pid), "--time-limit", "15s", "--output", path.with_suffix(".trace")]
        else:
            cmd = [SAMPLE, str(pid), "15", "1", "-file", path.with_suffix(".sample")]
        report["record"] = invoke(cmd, 28)
    (folder / f"{tag}.record.json").write_text(json.dumps(report, indent=2))
    return report


# sample is a wall-clock call tree. Even a non-wait leaf on a thread with
# positive CPU is only a candidate. Do not assign CPU time to these paths.
WAIT = re.compile(r"mach_msg|semaphore_wait|kevent|__workq_kernreturn|__psynch_|"
                  r"__ulock_wait|__semwait_signal|__select|__poll|__read|"
                  r"__recv|__sigsuspend|__wait|_kernelrpc_|mach_wait|swtch|sleep|"
                  r"pthread_cond_wait|os_unfair_lock_lock_slow|__accept|__kdebug_trace")


def leaves(text, row):
    if not re.search(rf"^Process:\s+openstorm \[{row['pid']}\]\s*$", text, re.M):
        raise ValueError("unexpected sample identity")
    _, marker, tail = text.partition("\nCall graph:\n")
    graph, stop, _ = tail.partition("\nTotal number in stack")
    if not marker or not stop:
        raise ValueError("unknown sample layout")
    stack, result = [], []

    def pop():
        depth, count, line_no, label = stack.pop()
        if count < 0:
            raise ValueError("inconsistent child counts")
        if not count:
            return
        tid = thread.group(1)
        cpu = row["thread_cpu_ns"].get(tid)
        role = ("unknown" if cpu is None or not row["main_tid"] else
                "main" if tid == row["main_tid"] else "worker")
        kind = ("wait_like" if WAIT.search(label) else
                "unknown" if not row["focused"] or not stack or "???" in label or not cpu or role == "unknown"
                else "candidate")
        result.append(dict(group=stack[0][3] if stack else label, tid=tid, role=role,
                           kind=kind, count=count, graph_line=line_no, leaf=label))

    thread = None
    for i, line in enumerate(graph.splitlines(), 1):
        if not line.strip():
            continue
        match = re.fullmatch(r"([ +!:|]+)([0-9]+) (.+)", line)
        if not match:
            raise ValueError(f"unrecognized graph line {i}")
        depth, count, label = len(match[1]), int(match[2]), match[3]
        while stack and stack[-1][0] >= depth:
            pop()
        if depth == 4:
            thread = re.match(r"Thread_([0-9]+|<multiple>)(?=[: ]|$)", label)
            if not thread:
                raise ValueError(f"unknown thread at {i}")
        elif not stack or depth != stack[-1][0] + 2:
            raise ValueError(f"unknown indentation at {i}")
        else:
            stack[-1][1] -= count
        stack.append([depth, count, i, label])
    while stack:
        pop()
    if not result:
        raise ValueError("empty sample")
    return result


def check_parser():
    text = """Process: openstorm [42]
Call graph:
    8 Thread_11
    + 8 start
    +   7 mach_msg2_trap
    +   1 callback
    1 Thread_12
    + 1 worker
    1 Thread_<multiple>
      1 unknown
Total number in stack"""
    row = dict(pid=42, main_tid="11", thread_cpu_ns={"11": 1, "12": 2}, focused=True)
    if [(e["role"], e["kind"], e["count"]) for e in leaves(text, row)] != [
            ("main", "wait_like", 7), ("main", "candidate", 1),
            ("worker", "candidate", 1), ("unknown", "unknown", 1)]:
        raise ValueError("unexpected stack classification")
    for changed in [dict(focused=False), dict(main_tid=None),
                    dict(thread_cpu_ns={"11": 0})]:
        if any(e["kind"] == "candidate" for e in leaves(text, dict(row, **changed))):
            raise ValueError("unsupported attribution")
    try:
        leaves(text, dict(row, pid=43))
    except ValueError:
        return
    raise ValueError("accepted wrong sample pid")


def retain(src, dst, limit):
    if not src.is_file():
        return dict(missing=True)
    total = src.stat().st_size
    with src.open("rb") as f:
        dst.write_bytes(f.read(limit))
    return dict(file=dst.name, size=total, truncated=total > limit)


def finish(folder, row):
    report = row["probe"]
    if not report or not report.get("record"):
        return
    tag = f"{row['mode']}{row['slot']}"
    path = TEMP / f"{folder.name}-{tag}"
    ok = report["record"]["status"] == 0
    if row["mode"] == "S":
        src = path.with_suffix(".sample")
        dst = folder / f"{tag}.sample"
        data = report["sample"] = retain(src, dst, 2 * 1024**2)
        src.unlink(missing_ok=True)
        if ok and data.get("truncated") is False:
            try:
                entries = leaves(dst.read_text(errors="replace"), row)
                (folder / f"{tag}.leaves.json").write_text(json.dumps(entries, indent=2))
                report["attribution"] = "wall clock leaves only"
            except ValueError as exc:
                report["parse_error"] = str(exc)
    else:
        trace = path.with_suffix(".trace")
        report["trace_present"] = trace.is_dir()
        if not trace.is_dir():
            return
        try:
            if ok:
                for name, args in [("toc", ["--toc"]), ("cpu", ["--xpath",
                                   '/trace-toc/run[@number="1"]/data/table[@schema="time-profile"]'])]:
                    with tempfile.NamedTemporaryFile(dir=TEMP) as output:
                        result = invoke([XCRUN, "xctrace", "export", "--input", trace, *args], 45, output)
                        result["xml"] = retain(Path(output.name), folder / f"{tag}.{name}.xml", 4 * 1024**2)
                        report[name] = result
                report["requires_review"] = "Check exports, target PID, TID, state and frame references"
        finally:
            # Raw traces can include unrelated system metadata and large binaries.
            shutil.rmtree(trace)
