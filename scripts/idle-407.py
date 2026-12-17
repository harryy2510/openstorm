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
from contextlib import ExitStack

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


# Apple XNU bsd/sys/{proc_info,resource}.h and
# osfmk/kern/bsd_kern.c. Query the running kernel, without task ports.
def thread_times(pid):
    proc = ct.CDLL("/usr/lib/libproc.dylib", use_errno=True)
    info = proc.proc_pidinfo
    info.argtypes = [ct.c_int, ct.c_int, ct.c_uint64, ct.c_void_p, ct.c_int]
    ids = (ct.c_uint64 * 512)()
    size = info(pid, 6, 0, ids, ct.sizeof(ids))  # PROC_PIDLISTTHREADS
    if size <= 0 or size % 8 or size >= ct.sizeof(ids):
        raise OSError(ct.get_errno(), f"thread list bytes {size}")
    threads = {}
    layout = struct.Struct("=QQ8i64s")  # proc_threadinfo
    buf = ct.create_string_buffer(layout.size)
    for tid in ids[:size // 8]:
        if info(pid, 5, tid, buf, layout.size) != layout.size:  # PROC_PIDTHREADINFO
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
    key, = [k for k in SOURCES if app == (BIN / k / "observed").resolve()]
    row = snapshot(pid)
    row.update(source=key, image=str(app), parent=parent, ps_start_ns=time.monotonic_ns())
    result = sp.run(["/bin/ps", "-o", "time=", "-p", str(pid)], stdout=sp.PIPE, timeout=5)
    row.update(end_ns=time.monotonic_ns(), raw=result.stdout.decode("ascii"), status=result.returncode)
    return row


def snapshot(pid):
    row = dict(pid=pid, start_ns=time.monotonic_ns())
    proc = ct.CDLL("/usr/lib/libproc.dylib", use_errno=True)
    usage = (ct.c_uint64 * 12)()  # bsd/sys/resource.h rusage_info_v0
    if proc.proc_pid_rusage(pid, 0, ct.byref(usage)) != 0:
        raise OSError(ct.get_errno(), "proc_pid_rusage")
    row.update(user_ticks=usage[2], system_ticks=usage[3], package_idle=usage[4],
               interrupt=usage[5], process_start=usage[10], read_ns=time.monotonic_ns())
    try:
        row["threads"] = thread_times(pid)
    except OSError as exc:
        row.update(threads={}, error=str(exc))
    row["ps_start_ns"] = time.monotonic_ns()
    return row


def finish_stream(log, stream, folder, role, pid, started):
    # Only export structural metadata from the observed process. No messages,
    # arguments or unrelated unified log records enter the artifact.
    running = log.poll() is None
    if running:
        log.send_signal(signal.SIGINT)
    try:
        log.wait(timeout=2)
    except sp.TimeoutExpired:
        log.kill()
        log.wait()
    stream.seek(0)
    rows = []
    skipped = 0
    for line in stream:
        try:
            row = json.loads(line)
        except (ValueError, UnicodeError):
            skipped += 1
            continue
        if not isinstance(row, dict) or row.get("processID") != pid or not row.get("signpostName"):
            skipped += 1
            continue
        fields = ("processID", "threadID", "machTimestamp", "timestamp", "signpostName",
                  "signpostType", "signpostID", "subsystem", "category", "senderImagePath")
        rows.append({k: row.get(k) for k in fields})
    save(folder / f"{role}-signposts.json", dict(pid=pid, started=started, ended=time.monotonic_ns(),
         running_at_stop=running, exit=log.returncode, skipped=skipped, rows=rows))
    Path(stream.name).unlink()


def monitor(child, work, folder, order, base):
    # The first line in each idle stderr file is written at Rust main.
    # No extra threads in either target, no reads of the harness socket.
    for slot, role in enumerate(("pr", "main")):
        path = work / role / "idle.log"
        with ExitStack() as stack, (folder / f"{role}-samples.jsonl").open("w") as raw:
            pid = None
            while child.poll() is None:
                if pid is None:
                    if path.exists():
                        lines = path.read_text(errors="replace").splitlines()
                        matches = [l for l in lines if l.startswith("age_pid ")]
                        if matches and matches[0].split()[-1].isdigit():
                            pid = int(matches[0].split()[1])
                            if image(pid) != (BIN / order[slot] / "observed").resolve():
                                raise ValueError("unexpected idle image")
                            stream = stack.enter_context((TEMP / f"stream-{pid}.ndjson").open("w+b"))
                            err = stack.enter_context((folder / f"{role}-log-stderr.txt").open("wb"))
                            started = time.monotonic_ns()
                            help_text = (OUT / "log-help.txt").read_text()
                            flags = ["--signpost"] if "--signpost" in help_text else ["--type", "signpost"]
                            log = sp.Popen(["/usr/bin/log", "stream", "--style", "ndjson",
                                            "--level", "debug", *flags,
                                            "--predicate", f"processID == {pid}"],
                                           stdout=stream, stderr=err)
                            stack.callback(finish_stream, log, stream, folder, role, pid, started)
                            continue
                    time.sleep(.01 if path.exists() else .05)
                    continue
                try:
                    row = snapshot(pid)
                except OSError as err:
                    print(json.dumps(dict(pid=pid, error=str(err), at=time.monotonic_ns())), file=raw)
                    break
                print(json.dumps(row), file=raw)
                age = row["read_ns"] - scale(row["process_start"], base)
                time.sleep(.025 if age < 4_000_000_000 else .1)
    return child.wait()


def scale(ticks, base):
    return ticks * base[0] // base[1]


def curve(folder, role, before, after, base):
    from bisect import bisect_right
    zero = scale(before["process_start"], base)
    lines = (folder / role / "idle.log").read_text().splitlines()
    events = []
    markers = {}
    for line in lines:
        if not line.startswith("age "):
            continue
        _, kind, start, cpu, end, stop, handle, main, named, thread_id, *site = line.split()
        event = dict(kind=kind, start=scale(int(start), base)-zero,
                     end=scale(int(end), base)-zero, handle=handle, main=main == "true", named=int(named),
                     thread_id=int(thread_id), site=" ".join(site), cpu=int(cpu), stop=int(stop))
        events.append(event)
        if kind in ("main", "first_frame", "begin", "finish"):
            if kind in markers:
                raise ValueError("duplicate marker")
            markers[kind] = event["start"]
    if f"age_end {len(events)} 0" not in lines:
        raise ValueError("incomplete callback trace")
    markers.update(meter_start=before["ps_start_ns"]-zero, meter_start_end=before["end_ns"]-zero,
                   meter_stop=after["ps_start_ns"]-zero, meter_stop_end=after["end_ns"]-zero)
    sequence = [markers[k] for k in ("main", "first_frame", "begin", "meter_start",
                                     "meter_start_end", "meter_stop", "meter_stop_end", "finish")]
    if sequence != sorted(sequence) or sequence[0] < 0:
        raise ValueError("clock or boundary order mismatch")
    signs = json.loads((folder / f"{role}-signposts.json").read_text())
    main_id, = {e["thread_id"] for e in events if e["main"]}
    if not main_id or signs["pid"] != before["pid"]:
        raise ValueError("unmatched signpost process or main thread")
    active = []
    wake = None
    for e in events:
        if e["kind"] == "awake":
            wake = e
        elif e["kind"] == "sleep" and wake is not None:
            if markers["meter_start_end"] <= wake["start"] <= e["start"] <= markers["meter_stop"]:
                active.append(dict(start=wake["start"], end=e["start"], cpu=e["cpu"]-wake["cpu"]))
            wake = None
    aligned = []
    for r in signs["rows"]:
        if not isinstance(r["machTimestamp"], int) or r["threadID"] != main_id:
            continue
        age = scale(r["machTimestamp"], base) - zero
        if markers["meter_start_end"] <= age <= markers["meter_stop"]:
            hits = [i for i, span in enumerate(active) if span["start"] <= age <= span["end"]]
            aligned.append(dict(age=age, name=r["signpostName"], sender=r["senderImagePath"],
                                subsystem=r["subsystem"], spans=hits))
    # Require the same named source in distinct awake intervals, spread
    # across at least two seconds of the early burst before running controls.
    recurrent = {}
    for item in aligned:
        if item["age"] < 15_000_000_000 and item["sender"] and len(item["spans"]) == 1:
            key = (item["sender"], item["subsystem"], item["name"])
            recurrent.setdefault(key, set()).add(item["spans"][0])
    signals = [dict(source=key, count=len(ids)) for key, ids in recurrent.items()
               if len(ids) >= 10 and active[max(ids)]["start"] - active[min(ids)]["start"] >= 2_000_000_000]
    save(folder / f"{role}-aligned.json", dict(main_id=main_id, active=active, aligned=aligned,
         signals=signals, observed=bool(signals) and signs["running_at_stop"]))
    points = []
    for line in (folder / f"{role}-samples.jsonl").read_text().splitlines():
        p = json.loads(line)
        if "read_ns" not in p:
            continue
        if p["pid"] != before["pid"] or p["process_start"] != before["process_start"]:
            raise ValueError("PID reuse")
        if p["read_ns"] - zero <= markers["finish"]:
            points.append(p)
    points = sorted([*points, before, after], key=lambda p: p["read_ns"])
    ages = [p["read_ns"] - zero for p in points]
    if ages[0] >= markers["begin"] or max(b-a for a,b in zip(ages, ages[1:])) > 750_000_000:
        raise ValueError("incomplete age sampling")
    intervals = []
    for i, p in enumerate(points):
        intervals.append(dict(age=ages[i], irq=p["interrupt"], pkg=p["package_idle"],
                              cpu=scale(p["user_ticks"] + p["system_ticks"], base)))
    bins = []
    for right in range(250_000_000, markers["meter_stop"]+1, 250_000_000):
        left = right - 250_000_000
        j = bisect_right(ages, right) - 1
        h = bisect_right(ages, left) - 1
        if j < 0:
            continue
        row = dict(right=right, prior=intervals[j], following=intervals[j+1] if j+1 < len(ages) else None)
        if h >= 0 and j > h:
            a, b = points[h]["threads"], points[j]["threads"]
            classes = dict(main=0, unnamed=0, named=0)
            missing = set(a) ^ set(b)
            for tid in a.keys() & b.keys():
                if "errno" in a[tid] or "errno" in b[tid] or a[tid]["name"] != b[tid]["name"]:
                    missing.add(tid)
                    continue
                cpu = sum(b[tid][k]-a[tid][k] for k in ("user_ns", "system_ns"))
                if cpu < 0:
                    missing.add(tid)
                    continue
                name = a[tid]["name"]
                classes["main" if name == "main" else "named" if name else "unnamed"] += cpu
            row.update(span=[ages[h], ages[j]], matched_ns=classes, churn=sorted(missing),
                       residual=intervals[j]["cpu"]-intervals[h]["cpu"]-sum(classes.values()))
        sources = {}
        for e in events:
            if not left <= e["end"] < right:
                continue
            key = ("main " if e["main"] else {0:"unnamed ",1:"named ",-1:"unknown "}[e["named"]]) + e["kind"] + " " + e["site"]
            counts = sources.setdefault(key, [0, 0, 0, 0])
            counts[0] += 1
            if e["cpu"] >= 0 and e["stop"] >= e["cpu"]:
                counts[1] += e["stop"] - e["cpu"]
            else:
                counts[2] += 1
            counts[3] += int(e["start"] < left)
        row["sources"] = sources
        bins.append(row)
    result = dict(zero=zero, markers=markers, events=events, bins=bins)
    (folder / f"{role}-curve.json").write_text(json.dumps(result))
    return result


def compare(folder, order, curves):
    a, b = curves if order != "BA" else curves[::-1]
    result = []
    for x, y in zip(a["bins"], b["bins"]):
        if x["right"] != y["right"]:
            raise ValueError("age mismatch")
        result.append(dict(right=x["right"], delta={k:y["prior"][k]-x["prior"][k]
                                                  for k in ("irq","pkg","cpu","age")},
                           slots=[x,y]))
    (folder / "paired-age.json").write_text(json.dumps(result))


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
    if any(v < 0 for v in diff.values()):
        raise ValueError("counter regression")
    ambiguous = [tid for tid, ns in cpu.items() if ns < 0 or start[tid]["name"] != end[tid]["name"]]
    for tid in ambiguous:
        del cpu[tid]
    # Prior raw records identify the main thread as "main". Do not infer it
    # from TID order. Process time includes work by threads that disappeared.
    mains = [{tid for tid, data in point.items() if data.get("name") == "main"}
             for point in (start, end)]
    main = next(iter(mains[0])) if mains[0] == mains[1] and len(mains[0]) == 1 else None
    if main not in cpu:
        main = None
    process_ns = (diff["user_ticks"] + diff["system_ticks"]) * base[0] / base[1]
    return dict(source=key, pid=before["pid"], process_start=before["process_start"],
                elapsed_ns=elapsed, ps_centiseconds=delta, process_cpu_ns=process_ns, **diff,
                thread_cpu_ns=cpu, ambiguous=ambiguous, main_tid=main, main_cpu_ns=cpu.get(main),
                matched_worker_cpu_ns=sum(cpu.values()) - cpu[main] if main else None,
                process_minus_matched_ns=process_ns - sum(cpu.values()),
                exited=sorted(start.keys() - end.keys()), new=sorted(end.keys() - start.keys()),
                unreadable=sorted({tid for point in (start, end)
                                   for tid, data in point.items() if "errno" in data}))


def complete(rows):
    return all(row["focused"] for row in rows)


def summarize(folder, order, harness_pid, base):
    points = [json.loads(line, object_pairs_hook=unique)
              for line in (folder / "endpoints.jsonl").read_text().splitlines()]
    if len(points) != 4 or points[0]["pid"] == points[2]["pid"]:
        raise ValueError("missing or ambiguous endpoint pair")
    summary = []
    curves = []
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
        curves.append(curve(folder, ("pr", "main")[slot], before, after, base))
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
    if complete(summary):
        compare(folder, order, curves)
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
           "--app", BIN / first / "observed", "--base", BIN / second / "observed",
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
                if monitor(child, work, folder, order, base) != 0:
                    raise RuntimeError(f"workload exited {child.returncode}")
            except BaseException:
                if child.poll() is None:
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
        contrast="B minus A within BA and AB, alongside second minus first within AA and BB.",
        question="Which system main-thread signposts recur within early CF awake spans and disappear with the burst?",
        clock=time.get_clock_info("monotonic").implementation,
        fields="ns except raw ticks. prior/following bracket bin edge. Paired delta uses prior with age skew.",
        sources="Counts, thread CPU ns, unavailable CPU count, straddlers by completion bin and spawn site.",
        limitations=[
            "Inspect main-queue idle signposts by sender and exact thread ID. No labels means unknown.",
            "Live signpost streaming can change OS instrumentation. A temporal match does not prove a wake source.",
            "Observer boundaries omit work outside common modes. An awake span is not a callback duration.",
            "Observed rebuilds only. Run IDs in harness refer to original pins, not diagnostic binaries.",
            "PID and four marker readings write to stderr. Early launch before first sample is cumulative only.",
            "CF common-mode wait transitions are not wake causes. Dispatch site is spawn, not reschedule.",
            "Main and worker GPUI callbacks exclude OS code outside them. Do not equate dispatch and IRQ.",
            "Blocking callbacks can straddle bins. CPU posted in completion bin. Finish dump after both ps.",
            "Public pthread handles may be reused. Unnamed threads are not necessarily dispatch workers.",
            "Observer polls every 25/100 ms, changes scheduling. CPU clocks and mutex add in-process cost.",
            "A common A harness runs each pair. The preceding workload follows the same build order.",
            "Only complete focused pairs. Compare thread IDs within a PID. Report churn and residuals.",
            "Raw ps endpoints are quantized. Observer startup adds delay. Read elapsed and endpoint spans.",
            "Thread and process counters are adjacent reads. Neither identifies a function or call site.",
            "Fresh fixtures without restored cache on one hosted VM. No gate or reference verdict."
        ]))
    incomplete = False
    for i, order in enumerate(PLAN):
        print(i, order, flush=True)
        try:
            if not block(i, order, observer, base):
                incomplete = True
        except (ValueError, KeyError) as error:
            save(f"incomplete-{i}.json", {"error": str(error)})
            incomplete = True
        if i == 0:
            streams = list((OUT / f"{i:02}-{order}").glob("*-aligned.json"))
            if not any(json.loads(path.read_text())["observed"] for path in streams):
                raise SystemExit("No sustained early main-thread signpost overlap in first pair. Stop without repeats.")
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
