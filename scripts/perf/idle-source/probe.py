"""One private control only. Never invoke the historical app experiment."""
import json
import os
from pathlib import Path
import re
import signal
import tempfile
import threading
import xml.etree.ElementTree as ET

import measure
from selection import decode, select
from wake import (BLOCK, EXIT, HANDOFF, NEW, READY, SWITCH, TIMER, WRITE,
                  Unsupported, join, need, prove)

SECONDS = 900
DISCOVERY = {
    "table limit", "candidate limit", "attribute limit", "byte limit", "row limit",
    "reference limit", "depth limit", "export failed", "invalid toc", "unresolved run",
    "unresolved attributes", "unresolved table", "unresolved schema", "multiple tables",
    "missing schema", "invalid export", "invalid schema", "invalid row", "invalid identity", "ambiguous identity",
    "invalid scalar type", "invalid scalar", "invalid debug ID", "ambiguous fields",
    "ambiguous reference", "unresolved reference", "no complete stream", "multiple complete streams",
}
CLOCK = {"missing clock anchors", "uncertain clock anchor", "clock drift"}
LIFETIME = {"invalid target lifetime", "incomplete lifetime or coverage",
            "coverage outside target lifetime", "reused thread ID", "reused target identity"}


def test_stream(selected, observation, observer, report):
    anchors, target, interval, expected, noise = observation
    other, span, alternate = noise
    need(len({observer[1], target[1], other[1]}) == 3, "reused thread ID")
    readers = (target, other)
    presence = report["events"] = dict.fromkeys(
        ("birth", "exit", "block", "runnable", "switch_in", "switch_out", "write", "timer"), False)
    ids = {tid for _, tid in readers}
    descriptors = {expected[0][-1], alternate[0][-1]}
    need(len(descriptors) == 2, "ambiguous destination")
    seen = set()
    for e in decode(*selected, set()):
        who = e.pid, e.tid
        if e.tid == observer[1]:
            need(who == observer, "reused thread ID")
        if e.code in (NEW, EXIT):
            need(e.a != observer[1], "reused thread ID")
            if e.a in ids:
                seen.add(("birth" if e.code == NEW else "exit", e.a))
        if e.code == BLOCK and who in readers:
            seen.add(("block", e.tid))
        if e.code == READY and e.a in ids:
            seen.add(("runnable", e.a))
        if e.code in (SWITCH, HANDOFF):
            if e.b in ids:
                seen.add(("switch_in", e.b))
            if e.tid in ids:
                seen.add(("switch_out", e.tid))
        if e.code == WRITE + 1 and who == observer and e.a in descriptors:
            seen.add(("write", e.a))
        if e.code == TIMER + 1:
            presence["timer"] = True
    for key in ("birth", "exit", "block", "runnable", "switch_in", "switch_out"):
        presence[key] = all((key, t) in seen for _, t in readers)
    presence["write"] = all(("write", fd) in seen for fd in descriptors)
    need(all(presence.values()), "missing event classes")
    for identity, bounds, cases in ((target, interval, expected), (other, span, alternate)):
        rows, _ = join(decode(*selected, set()), identity, observer, anchors, bounds)
        prove(rows, cases)
        # One observer write may not also wake the other reader.
        for _, _, ready, (kind, who, _, fd) in rows:
            if ready is not None and kind == "write" and who == observer:
                need(fd == cases[0][-1], "ambiguous destination")
    report.update(explicit=True, timer=True, unrelated=True)


def expire(*_):
    raise Unsupported("time limit")


def run(folder, report, observer):
    phase = "capture unavailable"
    try:
        need(os.uname().machine == "arm64", "requires Apple silicon")
        trace, *observation = measure.record(folder, measure.control, None)
        phase = "export failed"
        selected = select(trace, report)
        phase = "source failure"
        test_stream(selected, observation, observer, report)
        report.update(status="control proven")
        return
    except Unsupported as exc:
        reason = str(exc)
        if reason in CLOCK:
            phase = "clock failure"
        elif reason in LIFETIME:
            phase = "lifetime failure"
        elif reason in DISCOVERY | {"time limit", "missing event classes", "lost or reordered events"}:
            phase = reason
    except (ET.ParseError, LookupError, UnicodeError):
        phase = "malformed XML"
    except Exception:
        # Never let platform, subprocess or decoder exception text cross
        # the private trace boundary. Only the fixed phase may escape.
        pass
    report.update(status="unsupported", reason=phase)


def main():
    head, run_id = os.environ["REVIEWED_SOURCE"], os.environ["GITHUB_RUN_ID"]
    need(re.fullmatch("[0-9a-f]{40}", head) and re.fullmatch("[0-9]{1,20}", run_id)
         and os.environ["GITHUB_RUN_ATTEMPT"] == "1", "invalid provenance")
    report = dict(head=head, run=run_id, attempt=1, attribution="open")
    with tempfile.TemporaryDirectory(dir=measure.ROOT) as temp:
        signal.signal(signal.SIGALRM, expire)
        signal.alarm(SECONDS)
        try:
            run(Path(temp), report, (os.getpid(), threading.get_native_id()))
        finally:
            signal.alarm(0)
    content = json.dumps(report, indent=2)
    need(len(content) <= 4096, "report limit")
    measure.REPORT.write_text(content)
    print(report["status"], report.get("reason", ""))


if __name__ == "__main__":
    os.umask(0o077)
    main()
