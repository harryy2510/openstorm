"""One private trace. Only the predeclared stdout transport can supply rows."""
import os
import resource
import select
import signal
import subprocess as sp
from time import monotonic
import xml.etree.ElementTree as ET

import selection
from wake import Unsupported, need

ORDER = ("file", "stream")
TOC = 2 << 20
EXPORT = ("xcrun", "xctrace", "export", "--input")
FAILURES = {"spawn", "exit", "signal", "timeout", "missing", "cap", "io", "cleanup",
            "parse", "discovery"}
REASONS = {"inventory conflict", "incomplete inventory", "candidate export failed",
           "incomplete pair", "invalid handoff"}


def transfer(mode, trace, path, limit, *args, seconds=120):
    """Return a fixed outcome. Never retain stderr or trust a prefix at the cap."""
    deadline = monotonic() + seconds

    def cap():
        resource.setrlimit(resource.RLIMIT_FSIZE, (limit, limit))

    def remaining():
        left = deadline - monotonic()
        if left <= 0:
            raise TimeoutError
        return left

    file = mode == "file"
    cmd = [*EXPORT, trace, *(("--output", path) if file else ()), *args]
    try:
        proc = sp.Popen(cmd, stdin=sp.DEVNULL, stdout=sp.DEVNULL if file else sp.PIPE,
                        stderr=sp.DEVNULL, start_new_session=True, bufsize=0,
                        preexec_fn=cap if file else None)
    except (OSError, sp.SubprocessError):
        return "spawn"
    try:
        if not file:
            with path.open("xb") as out:
                while True:
                    if not select.select([proc.stdout], [], [], remaining())[0]:
                        raise TimeoutError
                    data = os.read(proc.stdout.fileno(), min(65536, limit - out.tell()))
                    if not data:
                        break
                    out.write(data)
                    if out.tell() >= limit:
                        return "cap"
        status = proc.wait(timeout=remaining())
        if path.exists() and path.stat().st_size >= limit:
            return "cap"
        if status:
            return "signal" if status < 0 else "exit"
        if not path.is_file() or not path.stat().st_size:
            return "missing"
        return "ok"
    except (TimeoutError, sp.TimeoutExpired):
        return "timeout"
    except OSError:
        return "io"
    finally:
        if proc.stdout is not None:
            proc.stdout.close()
        if proc.returncode is None:
            # The direct child may have exited with a descendant holding stdout.
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            try:
                proc.wait(timeout=3)
            except sp.TimeoutExpired:
                raise Unsupported("cleanup") from None


def inventory(path, slot):
    root = ET.parse(path).getroot()
    queries = selection.candidates(root, slot)
    runs = root.findall("run")
    numbers = [run.get("number") for run in runs]
    need(len(runs) <= selection.MAX_TABLES, "table limit")
    need(0 < slot["tables"] and all(numbers) and len(set(numbers)) == len(numbers)
         and len(runs) == len(root.findall(".//run")), "invalid toc")
    # Include non-candidates, empty runs, duplicate multiplicity and order.
    signature = [(run.get("number"), [table.attrib for table in run.findall("./data/table")])
                 for run in runs]
    return signature, queries


def select_stream(trace, report):
    budget = selection.MAX_TOTAL
    observed = report["observed"] = []
    successful = {}
    for mode in ORDER:
        slot = {"transport": mode, "status": "io", "bytes": 0}
        observed.append(slot)
        path = trace.parent / f"{mode}.xml"
        try:
            status = transfer(mode, trace, path, TOC, "--toc")
            need(status in FAILURES | {"ok"}, "invalid toc")
            size = min(path.stat().st_size, TOC) if path.is_file() else 0
            slot.update(status=status, bytes=size)
            budget -= size
            if status != "ok":
                continue
            need(0 < size < TOC, "invalid toc")
            successful[mode] = inventory(path, slot)
        except (ET.ParseError, UnicodeError, LookupError):
            slot["status"] = "parse"
        except Unsupported as exc:
            if str(exc) == "time limit":
                raise
            slot["status"] = "cleanup" if str(exc) == "cleanup" else "discovery"
        except Exception:
            slot["status"] = "io"
    need("stream" in successful and all(s["status"] not in ("discovery", "cleanup")
                                        for s in observed), "incomplete inventory")
    signature, queries = successful["stream"]
    need(all(other == signature for other, _ in successful.values()), "inventory conflict")
    report.update(agreement=True, candidates=len(queries), compared=len(successful) == 2)

    def fetch(path, cap, *args):
        nonlocal budget
        limit = min(budget, cap)
        need(limit > 0, "byte limit")
        status = transfer("stream", trace, path, limit, *args)
        need(status in FAILURES | {"ok"}, "export failed")
        if status != "ok":
            report["candidate_failure"] = status
            raise Unsupported("candidate export failed")
        size = path.stat().st_size
        need(0 < size < limit, "byte limit")
        budget -= size

    return selection.inspect_all(trace, report, queries, fetch)


def handoff(report):
    slots = report.get("observed", [])
    need(report.get("scheduled") == list(ORDER) and
         [s["transport"] for s in slots] == list(ORDER) and
         slots[0]["status"] in (FAILURES - {"discovery", "cleanup"}) | {"ok"} and
         slots[1]["status"] == "ok" and report.get("agreement") is True,
         "incomplete pair")
    need(report.get("compared") is (slots[0]["status"] == "ok"), "incomplete pair")
    for slot in slots:
        need(0 <= slot["bytes"] <= TOC, "incomplete pair")
        if slot["status"] == "ok":
            need(0 < slot["bytes"] < TOC and
                 0 < slot["candidates"] == report["candidates"] <= slot["tables"]
                 <= selection.MAX_TABLES and slot["tables"] == slots[1]["tables"],
                 "incomplete inventory")
    need(report.get("complete") == 1 and "candidate_failure" not in report and
         all(report.get("events", {}).get(key) is True for key in
             ("birth", "exit", "block", "runnable", "switch_in", "switch_out", "write", "timer")) and
         0 < report["inspected"] == report["candidates"] <= selection.MAX_CANDIDATES and
         all(report.get(key) is True for key in ("explicit", "timer", "unrelated")),
         "invalid handoff")
    # The reviewed head pins the exact selector. Never emit a private XPath.
    return dict(selector="unique complete T129 projection", transport="stream",
                next="separate reviewed comparison", sources={
                    "A": "0955c401ab4ff67cc9bfe87458005a4f03621763",
                    "B": "294326bbce595180d01e0ad97c4cfcf3101b7e6d"},
                orders=["AB", "BA", "AA", "BB"], untraced=True, focused_seconds=30,
                cpu=["process", "main", "other"], launcher_counts=True,
                age_intersections_seconds=[[4, 8], [12, 16]],
                joins=["initiator", "runnable", "disjoint running"],
                separate=["boundary", "unknown"])
