"""Synthetic controls for both real child transports. No System Trace in these tests."""
from contextlib import contextmanager, redirect_stdout, redirect_stderr
from copy import deepcopy
import io
import json
import os
from pathlib import Path
import re
import sys
import tempfile
import unittest
from unittest.mock import patch

import measure
import opening
import probe
import selection
from test_export import FIELDS, OBS, ROWS, SECRET, WRITER, writer, xml
import transport as t
from wake import READY, Unsupported, WRITE

ENV = dict(GITHUB_REPOSITORY=opening.REPO, GITHUB_RUN_ID="123", GITHUB_RUN_ATTEMPT="1",
           RUNNER_ARCH="ARM64", RUNNER_ENVIRONMENT="github-hosted", RUNNER_OS="macOS",
           GITHUB_EVENT_NAME="pull_request", REVIEWED_SOURCE="a"*40, CHECKED_HEAD="a"*40,
           ImageVersion="20261201.001")
EVENT = dict(action="opened", pull_request=dict(
    body="Review\r\nIndependent GO " + "a"*40 + "\r\n",
    head=dict(repo=dict(full_name=opening.REPO), ref="agent/T138-wake-transport", sha="a"*40),
    base=dict(repo=dict(full_name=opening.REPO), ref="main")))
FULL = ("1", "main", xml())
PARTIAL = ("1", "other", xml(fields=FIELDS[:-1]))
CHILD = """
import os, resource, signal, sys, time
os.write(2, b'private-kdebug-8127364')
if "--output" in sys.argv:
    os.write(1, b'unexpected-file-stdout')
mode, limit, source = sys.argv[1:4]
limit = int(limit)
if mode == "exit":
    sys.exit(7)
if mode == "signal":
    os.kill(os.getpid(), signal.SIGTERM)
if mode == "timeout":
    time.sleep(60)
if mode == "missing":
    sys.exit(0)
data = b'<trace-toc/>'.ljust(limit if mode == 'cap' else 500000 if mode == 'large' else 32)
if mode in ('ok', 'parse', 'discovery') and os.path.isfile(source):
    with open(source, 'rb') as fixture:
        data = fixture.read()
if "--output" in sys.argv:
    assert resource.getrlimit(resource.RLIMIT_FSIZE) == (limit, limit)
    with open(sys.argv[5], 'wb') as out:
        out.write(data)
else:
    sys.stdout.buffer.write(data)
"""


@contextmanager
def capture_fd(fd):
    # Python stream redirection alone leaves inherited child descriptors unchanged.
    with tempfile.TemporaryFile() as log:
        original = os.dup(fd)
        try:
            os.dup2(log.fileno(), fd)
            yield log
        finally:
            os.dup2(original, fd)
            os.close(original)


def child(transfer, case, mode, trace, path, limit, *args):
    cmd = (sys.executable, "-I", "-c", CHILD, case, str(limit))
    if case == "spawn":
        cmd = (path.parent / "absent",)
    with patch.object(t, "EXPORT", cmd):
        if case in ("timeout", "cleanup"):
            return timed_child(transfer, case, mode, trace, path, limit, *args)
        return transfer(mode, trace, path, limit, *args, seconds=10)


def timed_child(transfer, case, *args):
    popen = t.sp.Popen
    children = []

    def retain(*args, **kwargs):
        proc = popen(*args, **kwargs)
        children.append(proc)
        return proc

    try:
        with patch.object(t.sp, "Popen", retain):
            if case == "timeout":
                result = transfer(*args, seconds=2)
                # Polling here could reap the child and hide a missing wait.
                proc, = children
                if proc.returncode != -t.signal.SIGKILL:
                    raise AssertionError("timeout child was not killed and reaped")
                return result
            # Expire before select or the normal wait. Only the reap can call wait.
            with patch.object(popen, "wait", side_effect=t.sp.TimeoutExpired(SECRET, 3)) as wait:
                try:
                    transfer(*args, seconds=0)
                except Unsupported:
                    wait.assert_called_once_with(timeout=3)
                    raise
                raise AssertionError("reap timeout did not reject the export")
    finally:
        for proc in children:
            if proc.returncode is None:
                proc.kill()
                proc.wait(timeout=3)


class Transport(unittest.TestCase):
    def exercise(self, entries=(FULL,), outcomes=("ok", "ok"), first=None, candidate="ok",
                 real=False):
        log = io.StringIO()
        calls = []
        transfer = t.transfer

        def send(mode, trace, path, limit, *args):
            calls.append((mode, trace, path, limit, args))
            if real:
                case = outcomes[len(calls)-1] if args == ("--toc",) else candidate
                if case == "parse":
                    trace.write_text("<" + SECRET)
                elif case == "discovery":
                    trace.write_text("<trace-toc/>")
                else:
                    writer(entries)(trace, trace, limit, *args)
                return child(transfer, case, mode, trace, path, limit, *args)
            if args == ("--toc",):
                status = outcomes[len(calls)-1]
                if status == "parse":
                    path.write_text("<" + SECRET)
                    return "ok"
                if status == "discovery":
                    path.write_text("<trace-toc/>")
                    return "ok"
                if status != "ok":
                    return status
            elif candidate != "ok":
                return candidate
            source = first if first is not None and mode == "file" else entries
            writer(source)(trace, path, limit, *args)
            return "ok"

        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "report.json"
            with patch.object(measure, "REPORT", path), patch.object(os, "uname") as uname, \
                    patch.object(opening, "start", return_value=opening.initial(ENV, EVENT)), \
                    patch.object(measure, "record", side_effect=lambda f, *_: (f/"trace", *OBS)) as record, \
                    patch.object(measure, "builds") as builds, patch.object(measure, "sample") as sample, \
                    patch.object(t, "transfer", side_effect=send), \
                    patch.object(os, "getpid", return_value=WRITER[0]), \
                    patch.object(probe.threading, "get_native_id", return_value=WRITER[1]), \
                    redirect_stderr(log), redirect_stdout(log), capture_fd(1) as out, capture_fd(2) as err:
                uname.return_value.machine = "arm64"
                probe.main()
                self.assertTrue(all(not call[2].parent.exists() for call in calls))
                self.assertEqual((out.tell(), err.tell()), (0, 0))
                record.assert_called_once()
                builds.assert_not_called()
                sample.assert_not_called()
            content = path.read_text()
            self.assertLessEqual(len(content), 4096)
            saved = json.loads(content)
            for private in (SECRET, "unexpected-file-stdout", temp, "<", "trace-toc", "xpath",
                            "stderr", "private.xml"):
                self.assertNotIn(private, content + log.getvalue())
            self.assertEqual(log.getvalue(), saved["status"] + " " + saved.get("reason", "") + "\n")
            self.assertEqual([x[0] for x in calls[:2]], ["file", "stream"])
            self.assertEqual([x[3:] for x in calls[:2]], [(2 << 20, ("--toc",))]*2)
            self.assertEqual(len(set(x[1] for x in calls)), 1)
            self.assertEqual(len(set(x[2] for x in calls)), len(calls))
            self.assertTrue(all(x[0] == "stream" and x[4][0] == "--xpath" for x in calls[2:]))
            self.assertEqual([x["status"] for x in saved["observed"]], list(outcomes))
            self.assertEqual(saved["attribution"], "open")
            self.assertEqual("handoff" in saved, saved["status"] == "control proven")
            return saved

    def test_wake_transport_pair(self):
        for mode in t.ORDER:
            for case in ("spawn", "exit", "signal", "missing", "cap", "large", "ok", "timeout"):
                with self.subTest(mode=mode, case=case), tempfile.TemporaryDirectory() as temp:
                    path = Path(temp) / "result"
                    with capture_fd(1) as out, capture_fd(2) as err:
                        result = child(t.transfer, case, mode, path.parent / "trace", path, 4096, "--toc")
                        self.assertEqual((out.tell(), err.tell()), (0, 0))
                        if path.exists():
                            self.assertNotIn(SECRET.encode(), path.read_bytes())
                            self.assertNotIn(b"unexpected-file-stdout", path.read_bytes())
                        self.assertEqual(result, "cap" if case == "large" else case)
                        if case == "ok":
                            self.assertEqual(path.read_bytes(), b"<trace-toc/>".ljust(32))
                        if case in ("cap", "large"):
                            self.assertEqual(path.stat().st_size, 4096)
        for outcomes in (("cleanup", "ok"), ("ok", "cleanup")):
            with self.subTest(outcomes=outcomes):
                report = self.exercise(real=True, outcomes=outcomes)
                self.assertEqual(report["status"], "unsupported")
                self.assertEqual(report["reason"], "incomplete inventory")
                self.assertNotIn("handoff", report)
        for first in [[("2", "main", xml())], [("1", "different", xml())], [PARTIAL, FULL]]:
            report = self.exercise(first=first)
            self.assertEqual(report["reason"], "inventory conflict")
            self.assertNotIn("inspected", report)
        self.assertEqual(self.exercise(outcomes=("exit", "timeout"))["reason"], "incomplete inventory")

    def test_wake_transport_selection(self):
        self.assertEqual(self.exercise([PARTIAL, FULL])["inspected"], 2)
        self.assertEqual(self.exercise(outcomes=("exit", "ok"))["status"], "control proven")
        self.assertEqual(self.exercise(outcomes=("ok", "exit"))["reason"], "incomplete inventory")
        for entries, reason in [
            ([FULL, ("1", "other", Unsupported(SECRET))], "export failed"),
            ([FULL, ("1", "other", xml([]))], "multiple complete streams"),
            ([("1", "main", xml(fields=FIELDS+["arg1"]))], "ambiguous fields"),
            ([("1", "main", xml([e for e in ROWS if e.code != READY]))], "missing event classes"),
            ([("1", "main", xml([e for e in ROWS if e.ns != 27]))], "source failure"),
        ]:
            with self.subTest(reason):
                self.assertEqual(self.exercise(entries)["reason"], reason)
        with patch.object(selection, "MAX_TOTAL", 512):
            self.assertEqual(self.exercise()["reason"], "byte limit")

    def test_wake_transport_privacy(self):
        self.assertEqual(self.exercise(real=True)["status"], "control proven")
        for case in ("spawn", "exit", "signal", "missing", "cap", "timeout", "parse", "discovery"):
            with self.subTest(real_child=case):
                report = self.exercise(real=True, outcomes=(case, case))
                self.assertEqual(report["status"], "unsupported")
        self.assertEqual(self.exercise()["status"], "control proven")
        for failure in t.FAILURES:
            with self.subTest(failure):
                report = self.exercise(outcomes=(failure, failure))
                self.assertEqual(report["status"], "unsupported")
                report = self.exercise(candidate=failure)
                self.assertEqual(report["candidate_failure"], failure)
                self.assertNotIn("handoff", report)
        self.assertEqual(self.exercise([("1", "main", OSError(SECRET))])["reason"], "export failed")

    def test_wake_transport_handoff(self):
        report = self.exercise()
        plan = report["handoff"]
        self.assertEqual(plan["sources"], measure.SOURCES)
        self.assertEqual(plan["orders"], ["AB", "BA", "AA", "BB"])
        self.assertTrue(plan["untraced"] and plan["launcher_counts"])
        self.assertEqual(plan["focused_seconds"], 30)
        self.assertEqual(plan["age_intersections_seconds"], [[4, 8], [12, 16]])
        self.assertEqual(plan["cpu"], ["process", "main", "other"])
        self.assertEqual(plan["joins"], ["initiator", "runnable", "disjoint running"])
        self.assertEqual(plan["separate"], ["boundary", "unknown"])
        for fd in (24, 25):
            rows = [e._replace(tid=42) if e.code == WRITE + 1 and e.a == fd else e for e in ROWS]
            self.assertNotIn("handoff", self.exercise([("1", "main", xml(rows))]))
        file, stream = report["observed"]
        for invalid in [dict(observed=slots) for slots in
                        ([], [stream], [stream, file], [file, file], [file, dict(stream, transport="other")])] + [
                dict(events={}), dict(candidate_failure="timeout"),
                dict(complete=2), dict(inspected=0), dict(agreement=False), dict(explicit=False),
                dict(timer=False), dict(unrelated=False), dict(scheduled=["stream", "file"])]:
            with self.assertRaises(Unsupported):
                t.handoff(dict(report, **invalid))

    def test_wake_transport_opening(self):
        workflow = Path(".github/workflows/idle-source.yml").read_text()
        self.assertIn("permissions:\n  contents: read\njobs:", workflow)
        self.assertIn("persist-credentials: false", workflow)
        self.assertEqual(len(re.findall(r"uses: actions/[a-z-]+@[0-9a-f]{40} ", workflow)), 2)
        self.assertEqual(workflow.count("runs-on: macos-latest"), 1)
        self.assertEqual(workflow.count('export CHECKED_HEAD="$(git rev-parse HEAD)"'), 2)
        go = "Independent GO " + ENV["REVIEWED_SOURCE"]
        for body in (None, "", "Independent GO " + "b"*40, go+"\n"+go, go+" extra"):
            with self.subTest(body=body), self.assertRaises(Unsupported):
                opening.initial(ENV, dict(EVENT, pull_request=dict(EVENT["pull_request"], body=body)))
        for key in ENV:
            with self.subTest(key), self.assertRaises(Unsupported):
                opening.initial(dict(ENV, **{key: "wrong"}), EVENT)
        for path in ["action", "pull_request.head.repo.full_name", "pull_request.base.repo.full_name",
                     "pull_request.head.ref", "pull_request.base.ref", "pull_request.head.sha"]:
            event = deepcopy(EVENT)
            node = event
            *prefix, key = path.split(".")
            for part in prefix:
                node = node[part]
            node[key] = "wrong"
            with self.subTest(path), self.assertRaises(Unsupported):
                opening.initial(ENV, event)


if __name__ == "__main__":
    unittest.main()
