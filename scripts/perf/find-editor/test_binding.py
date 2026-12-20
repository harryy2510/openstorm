"""Drive the paired decoder with six independent synthetic T151 sidecars."""
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import binding
from sources import Invalid
from pairs import IDS
from test_visit_binding import TOTAL, encode, logs, operations

READY = b"isolated_git_ready" + b"".join(
    b" " + key + b"=1,1,1,1,1,1,0,0" for key in (b"ready", b"start", b"end", b"returned")) + b"\n"
ORDER = ("candidate", "baseline", "baseline", "candidate", "candidate", "baseline")
HIT = "find_in_files_first_ms"
P50, P99 = "search_everywhere_p50_ms", "search_everywhere_p99_ms"


class Paired(unittest.TestCase):
    def prepare(self, condition="S", mode="off"):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        work = Path(tmp.name).resolve()
        app, fixture = work/"app", work/"snapshot"
        invocation = (1 if condition == "E" else 2) + (8 if mode == "on" else 0)
        self.events = [dict(event="prepared", condition=condition, input=str(fixture),
                            invocation=invocation, mode=mode)]
        reports = {}
        self.args = dict(work=work, events=self.events, reports=reports, invocation=invocation,
                         condition=condition, mode=mode, app=app, fixture=fixture,
                         tickets=list(range(91, 97)))
        for role, name, indices in [("candidate", "pr", [0, 3, 4]), ("baseline", "main", [1, 2, 5])]:
            (work/name).mkdir()
            reports[role] = work/(name+".json")
            samples = {HIT: [40+i for i in indices], P50: [100*i+50 for i in indices],
                       P99: [100*i+99 for i in indices]}
            metrics = {HIT: 40+indices[1], P50: 100*indices[1]+50, P99: 100*indices[2]+97}
            if condition == "E":
                samples["cold_start_ms"] = [117]*15
                metrics["cold_start_ms"] = 117
            reports[role].write_bytes(encode(dict(host="macos-aarch64", paired_launches=condition=="E",
                                                 samples=samples, metrics=metrics)))
        on = int(mode == "on")
        rows = encode(operations() if on else [])
        for i, role in enumerate(ORDER):
            index, pos = divmod(i, 2)
            folder = work/("pr" if role == "candidate" else "main")
            path = work/f"visits-{i+1}.txt"
            for j, session in enumerate(("search", "find_in_files")):
                event = dict(invocation=invocation, sequence=(75 if condition=="E" else 1)+2*i+j,
                             pid=100+2*i+j, role=role, executable=str(app), input=str(fixture),
                             round=index+1, position=pos+1, session=session)
                samples = list(range(100*i+100, 100*i, -1))
                if j:
                    event.update(mode=mode, ticket=str(91+i), sidecar=str(path))
                    samples = [40+i]
                self.events.extend([dict(event, event="launch"),
                                    dict(event, event="complete", samples_ms=samples, success=True)])
            us = 40000 + 1000*i
            header = [91+i, on, 101+2*i, 42*on, 1, 1000, 0, 10250, 1, 1, 0, 1,
                      us, 42, TOTAL, TOTAL, TOTAL, TOTAL, 3*TOTAL]
            log = logs(cpu=31000+i).replace(b"40000", str(us).encode()).replace(
                b"40005", str(us+5).encode())
            (folder/f"search-{index}.log").write_bytes(b"")
            (folder/f"find-in-files-{index}.log").write_bytes(log + READY)
            path.write_bytes(encode(header) + encode(IDS) + rows + log)
        self.path = work/"visits-1.txt"
        self.log = work/"pr/find-in-files-0.log"

    def decode(self, seen=None):
        self.journal = []
        return binding.decode(**self.args, journal=self.journal, seen=set() if seen is None else seen)

    def rejected(self, path, raw, error=Invalid):
        original = path.read_bytes()
        try:
            path.write_bytes(raw)
            with self.assertRaises(error):
                self.decode()
        finally:
            path.write_bytes(original)

    def test_editor_find_binding(self):
        for condition in ("E", "S"):
            self.prepare(condition)
            seen = set()
            slots = self.decode(seen)
            self.assertEqual([(s["round"], s["position"], s["role"]) for s in slots],
                             [(i//2+1, i%2+1, role) for i, role in enumerate(ORDER)])
            self.assertEqual([s["costs"]["first_hit_us"] for s in slots], list(range(40000, 46000, 1000)))
            self.assertEqual([s["sidecar"]["pid"] for s in slots], list(range(101, 113, 2)))
            self.assertTrue(all(s["sidecar"]["visits"] == [] for s in slots))
            for key in (("ticket", 91), ("pid", 101), ("Find log", self.journal[0]["log_hash"])):
                with self.assertRaises(Invalid):
                    self.decode({key})
            for index, field, wrong in (
                (0, "input", "/other"), (1, "sequence", True), (2, "success", 1),
                (3, "session", "search"), (4, "samples_ms", [41]), (5, "position", 1),
                (7, "ticket", "91"), (8, "pid", 101), (9, "role", "candidate"),
                (10, "round", 1), (11, "sidecar", str(self.path)), (12, "mode", "on"),
                (13, "pid", 100), (19, "executable", "/other"), (24, "success", False),
                (2, "samples_ms", [1]*99), (2, "samples_ms", [1]*101),
            ):
                with self.subTest(field=field, index=index), patch.dict(self.events[index], {field: wrong}):
                    with self.assertRaises(Invalid):
                        self.decode()
            for value in (True, -1, 0.0001, float("nan"), float("inf"), 180000, "100"):
                samples = [value] + self.events[2]["samples_ms"][1:]
                with patch.dict(self.events[2], samples_ms=samples), self.assertRaises(Invalid):
                    self.decode()
            with patch.dict(self.args, events=self.events[:-4]), self.assertRaises(Invalid):
                self.decode()
            swapped = self.events[:1] + self.events[9:17] + self.events[1:9] + self.events[17:]
            with patch.dict(self.args, events=swapped), self.assertRaises(Invalid):
                self.decode()
            reports = self.args["reports"]
            base = reports["baseline"]
            self.rejected(base, reports["candidate"].read_bytes())
            for key in (P50, P99, HIT):
                data = json.loads(base.read_bytes())
                data["samples"][key].reverse()
                self.rejected(base, encode(data))
                data = json.loads(base.read_bytes())
                data["metrics"][key] += 1
                self.rejected(base, encode(data))
            self.rejected(self.log, (self.log.parent/"find-in-files-1.log").read_bytes())
            self.rejected(self.path, (self.path.parent/"visits-2.txt").read_bytes())
            base.unlink()
            with self.assertRaises(FileNotFoundError):
                self.decode()

    def test_editor_find_work(self):
        for mode in ("off", "on"):
            self.prepare("E", mode)
            slots = self.decode()
            for slot in slots:
                self.assertEqual(slot["mode"], mode)
                self.assertEqual(slot["invocation"], 9 if mode == "on" else 1)
                self.assertEqual(slot["sidecar"]["ids"], IDS)
                self.assertEqual(len(slot["sidecar"]["visits"]), 2501 if mode == "on" else 0)
                self.assertEqual(slot["costs"]["open_total_us"], TOTAL//1000)
            raw = self.log.read_bytes()
            self.rejected(self.log, raw.replace(b"git_jobs=0 git_overlap_us=0",
                          b"git_jobs=1 git_overlap_us=815"), binding.m.BackgroundWork)
            self.assertEqual(self.journal[0]["logs"]["find_worker"]["git_overlap_us"], 815)
            for phase in (b"ready", b"start", b"end", b"returned"):
                self.rejected(self.log, raw.replace(phase+b"=1,", phase+b"=2,"), ValueError)
            for before, after in ((b"114494", b"114495"), (b"skipped=0", b"skipped=1"),
                                  (b"streams=0", b"streams=1"), (b"index_jobs=0", b"index_jobs=1"),
                                  (b"find_io first_hit_us=40000", b"find_io first_hit_us=40001"),
                                  (b"find_stages first_hit_us=40000", b"find_stages first_hit_us=40001")):
                self.rejected(self.log, raw.replace(before, after))
            self.rejected(self.log, raw.ljust(65537))
            self.rejected(self.path, self.path.read_bytes().ljust((4 << 20)+1))
            lines = self.path.read_bytes().splitlines(keepends=True)
            for index, wrong in ((0, 42), (1, int(mode=="off")), (2, 999), (9, 0), (12, 40001)):
                header = json.loads(lines[0])
                header[index] = wrong
                self.rejected(self.path, encode(header) + b"".join(lines[1:]))
            self.rejected(self.path, lines[0] + encode(IDS[::-1]) + b"".join(lines[2:]))
            rows = operations()
            if mode == "on":
                rows[1][7] -= 1000
            self.rejected(self.path, b"".join(lines[:2]) + encode(rows) + b"".join(lines[3:]))
            self.path.unlink()
            with self.assertRaises(FileNotFoundError):
                self.decode()


if __name__ == "__main__":
    unittest.main()
