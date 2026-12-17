"""One instrumented A launch. No paired comparison or performance verdict."""

from contextlib import contextmanager
from datetime import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import select
import signal
import subprocess as sp
import sys
import tempfile
import time
import xml.etree.ElementTree as ET
import zipfile

TEMP = Path(os.environ["RUNNER_TEMP"])
OUT = TEMP / "idle-cap-407.json"
APP = TEMP / "openstorm"
RUN = 49936187168
ART = 17064732158
REV = "0955c401ab4ff67cc9bfe87458005a4f03621763"
DIGEST = "b1d800a4ec8e4e2bb24bd143bf024087dd09e1a3a98a70b0cef87f995b4ac893"
REPORT = dict(run=os.environ["GITHUB_RUN_ID"], attempt=os.environ["GITHUB_RUN_ATTEMPT"],
              head=os.environ["GITHUB_SHA"], source_run=RUN, source_revision=REV,
              artifact=ART, zip_sha256=DIGEST, attribution="unknown")
XC = ["/usr/bin/xcrun", "xctrace"]
NS = 10**9


def stage(name):
    REPORT["stage"] = name
    OUT.write_text(json.dumps(REPORT, indent=2) + "\n")


def require(ok):
    if not ok:
        raise ValueError()


def fetch():
    stage("source")
    api = "repos/harryy2510/openstorm/actions"
    for path in (f"runs/{RUN}", f"artifacts/{ART}"):
        obj = json.loads(sp.check_output(["gh", "api", f"{api}/{path}"], timeout=25,
                                         stderr=sp.DEVNULL))
        if path.startswith("runs"):
            require(obj["id"] == RUN and obj["head_sha"] == REV and obj["head_branch"] == "main"
                    and obj["event"] == "push" and obj["run_attempt"] == 1
                    and obj["conclusion"] == "success" and obj["name"] == "CI")
        else:
            require(obj["id"] == ART and obj["name"] == "macos-binaries" and not obj["expired"]
                    and obj["workflow_run"]["id"] == RUN and obj["workflow_run"]["head_sha"] == REV
                    and obj["digest"] == "sha256:" + DIGEST)
    with tempfile.TemporaryFile() as archive:
        sp.run(["gh", "api", f"{api}/artifacts/{ART}/zip"], stdout=archive,
               stderr=sp.DEVNULL, check=True, timeout=80)
        archive.seek(0)
        require(hashlib.sha256(archive.read()).hexdigest() == DIGEST)
        with zipfile.ZipFile(archive) as z:
            require(sorted(z.namelist()) == ["openstorm", "storm-perf"])
            require(z.getinfo("openstorm").file_size < 256 * 1024**2)
            data = z.read("openstorm")
    APP.write_bytes(data)
    APP.chmod(0o500)
    REPORT.update(source_attempt=1, app_sha256=hashlib.sha256(data).hexdigest())
    stage("verified")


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


def query(name, args, timeout):
    stage(name)
    with tempfile.TemporaryFile() as out:
        errors = sp.STDOUT if name == "templates" else sp.DEVNULL
        with child(XC + args, stdin=sp.DEVNULL, stdout=out, stderr=errors) as p:
            REPORT[name + "_exit"] = p.wait(timeout=timeout)
            require(p.returncode == 0)
        require(0 < out.tell() < 32 * 1024**2)
        out.seek(0)
        return out.read()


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


def record(trace):
    env = dict(os.environ, OPENSTORM_PERF="startup", OPENSTORM_PERF_IDLE_FOCUS="1")
    stage("launch")
    with tempfile.TemporaryFile() as err:
        start = time.monotonic_ns()
        before = time.time_ns()
        with child([APP], env=env, stdin=sp.PIPE, stdout=sp.PIPE, stderr=err) as app:
            after = time.time_ns()
            REPORT.update(pid=app.pid, launch_bounds_ns=[before, after])
            # Attach immediately. Waiting for the first frame costs early coverage.
            cmd = XC + ["record", "--no-prompt", "--template", "Time Profiler",
                        "--attach", str(app.pid), "--time-limit", "15s", "--output", trace]
            with child(cmd, stdin=sp.DEVNULL, stdout=sp.DEVNULL, stderr=sp.DEVNULL) as xc:
                deadline = time.monotonic() + 60
                stage("first_frame")
                reply(app, dict(event="first_frame", idle_focus=True))
                time.sleep(2)
                stage("begin")
                app.stdin.write(b"begin\n")
                app.stdin.flush()
                reply(app, dict(event="idle_begin", active_at_start=True))
                REPORT["begin_ack_ns"] = time.time_ns()
                stage("focused")
                time.sleep(30)
                REPORT["finish_request_ns"] = time.time_ns()
                app.stdin.write(b"finish\n")
                app.stdin.flush()
                reply(app, dict(event="idle_finish", active_throughout=True))
                REPORT["focused"] = True
                drift = time.time_ns() - before - (time.monotonic_ns() - start)
                REPORT["clock_drift_ns"] = drift
                require(abs(drift) < 5_000_000 and 0 <= after - before < NS)
                err.seek(0)
                activity, = re.findall(rb"^idle_activity renders=(\d+) paints=(\d+) "
                                       rb"pending_polls=(\d+) activations=(\d+)", err.read(), re.M)
                REPORT["activity"] = dict(zip(("renders", "paints", "polls", "activations"),
                                              map(int, activity)))
                require(activity[:2] == (b"0", b"0"))
                stage("record")
                REPORT["record_exit"] = xc.wait(timeout=max(0, deadline - time.monotonic()))
                require(xc.returncode == 0 and trace.is_dir())


def timestamp(run, field):
    stamp = run.findtext("info/summary/" + field)
    require(stamp.endswith("Z"))
    return round(datetime.fromisoformat(stamp[:-1] + "+00:00").timestamp() * NS)


def export(trace):
    # Same verbs, options and schema as hosted #98, run 49788645448, 04-BB-UTS/T1.
    base = ["export", "--input", trace]
    toc = ET.fromstring(query("toc", base + ["--toc"], 45))
    run, = toc.findall("run")
    target, = run.findall("info/target/process")
    pid = REPORT["pid"]
    require(run.get("number") == "1" and target.get("type") == "attached"
            and target.get("name") == "openstorm" and target.get("pid") == str(pid)
            and run.findtext("info/summary/template-name") == "Time Profiler")
    table, = run.findall('data/table[@schema="time-profile"]')
    require(table.get("target-pid") == "SINGLE" and table.get("record-waiting-threads") == "0")
    origin = timestamp(run, "start-date")
    end = timestamp(run, "end-date")
    before, after = REPORT["launch_bounds_ns"]
    require(before <= origin < end)
    REPORT.update(attached_pid=pid, trace_start_ns=origin, trace_end_ns=end)
    xpath = '/trace-toc/run[@number="1"]/data/table[@schema="time-profile"]'
    root = ET.fromstring(query("cpu", base + ["--xpath", xpath], 45))
    stage("schema")
    node, = root.findall("node")
    require(node.find("schema").get("name") == "time-profile")
    ids = {}
    for item in node.iter():
        if "id" in item.attrib:
            key = item.attrib["id"]
            require(key not in ids)
            ids[key] = item

    def resolve(item):
        if "ref" not in item.attrib:
            return item
        value = ids[item.attrib["ref"]]
        require(value.tag == item.tag)
        return value

    def get(parent, name):
        child_node, = parent.findall(name)
        return resolve(child_node)

    def matches(process):
        return (process.get("fmt") == f"openstorm ({pid})"
                and get(process, "pid").text == str(pid))

    # Capture launch uncertainty, millisecond TOC rounding and observed clock drift.
    guard = 7_000_000
    REPORT.update(guard_ns=guard, main_running=0, early_running=0, rows=len(node.findall("row")))
    handlers = {
        "UC::MakeMethod<&UC::DriverCore::returnHandler()>::call(void*)": "UC_DriverCore_returnHandler",
        "UC::LoopTapCFRunLoop::onEntry(__CFRunLoopObserver*, unsigned long, void*)": "UC_LoopTapCFRunLoop_onEntry",
    }
    samples = []
    redacted = []
    stage("rows")
    for row in node.findall("row"):
        if not matches(get(row, "process")) or get(row, "thread-state").text != "Running":
            continue
        thread = get(row, "thread")
        tid = int(get(thread, "tid").text)
        if thread.get("fmt") != f"Main Thread ({tid:#x}) (openstorm, pid: {pid})":
            continue
        require(matches(get(thread, "process")) and REPORT.setdefault("main_tid", tid) == tid)
        REPORT["main_running"] += 1
        offset = int(get(row, "sample-time").text)
        at = origin + offset
        require(offset >= 0 and at <= end + guard)
        low, high = at - after - guard, at - before + guard
        if not (4 * NS <= low and high < 8 * NS and REPORT["begin_ack_ns"] <= at - guard
                and at + guard < REPORT["finish_request_ns"]):
            continue
        REPORT["early_running"] += 1
        stack = get(get(row, "tagged-backtrace"), "backtrace")
        frames = []
        for index, frame in enumerate(stack.findall("frame")[:32]):
            frame = resolve(frame)
            symbol = frame.get("name", "")
            image = get(frame, "binary").get("name", "")
            if image == "UpdateCycle":
                symbol = handlers.get(symbol, symbol)
            # Only symbol and image identifiers. No paths, addresses or formatted stacks.
            if (re.fullmatch(r"[A-Za-z_][A-Za-z0-9_.$]{0,255}|[-+]\[[A-Za-z0-9_(): ]{1,240}\]", symbol)
                    and re.fullmatch(r"[A-Za-z_][A-Za-z0-9_.-]{0,90}", image)):
                frames.append([index, image, symbol])
        destination = samples if frames and frames[0][0] == 0 else redacted
        destination.append(dict(offset_ns=offset, age_bounds_ns=[low, high],
                                weight_ns=int(get(row, "weight").text), frames=frames))
    REPORT.update(symbolized_leaves=len(samples), samples=samples[:128],
                  redacted_leaves=len(redacted), redacted_leaf_samples=redacted[:128])
    if samples:
        REPORT["attribution"] = "Running main thread samples only. Wake origin and cause unknown."
    stage("complete")


def probe():
    REPORT.update(json.loads(OUT.read_text()))
    require(REPORT["stage"] == "verified" and REPORT["head"] == os.environ["GITHUB_SHA"]
            and hashlib.sha256(APP.read_bytes()).hexdigest() == REPORT["app_sha256"])
    templates = query("templates", ["list", "templates"], 35)
    REPORT["time_profiler"] = b"Time Profiler" in templates
    require(REPORT["time_profiler"])
    with tempfile.TemporaryDirectory(dir=TEMP) as folder:
        trace = Path(folder) / "idle.trace"
        record(trace)
        export(trace)


def interrupted(*args):
    raise InterruptedError()


signal.signal(signal.SIGTERM, interrupted)
try:
    if sys.argv[1] == "fetch":
        fetch()
    else:
        probe()
except (Exception, KeyboardInterrupt) as exc:
    REPORT.update(error=type(exc).__name__, attribution="unknown")
    stage(REPORT.get("stage", "start"))
    if sys.argv[1] == "fetch" or isinstance(exc, (KeyboardInterrupt, InterruptedError)):
        sys.exit(1)
finally:
    if sys.argv[1] == "probe":
        APP.unlink(missing_ok=True)
