"""Synthetic T166 records, ordinary T95 files and reports. No child is run."""
from copy import deepcopy
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import prefix
from sources import Invalid

ROLES = ("candidate", "baseline")
START, OPEN = "cold_start_ms", "open_to_highlight_ms"
DROP, MISS = "scroll_frames_over_budget", "keystroke_missed"


def write_rows(work, rows):
    (work / "editor-rounds.log").write_text("".join(json.dumps(row) + "\n" for row in rows))


def case(work, condition="E", same=True):
    prepared = dict(event="prepared", invocation=7, mode="off",
                    condition=condition, input="/cache/search-fixture-v1")
    events, rows = [prepared.copy()], []
    targets, reports = {}, {}
    for side, role in enumerate(ROLES):
        (work / ("pr", "main")[side]).mkdir()
        targets[role] = dict(executable="/app" if same or not side else "/other",
                             revision="a" * 40 if same or not side else "b" * 40,
                             run_id=123 if same or not side else 456)
        reports[role] = dict(samples={}, metrics={})

    def child(side, kind, r, pos, source=None, **result):
        role = ROLES[side]
        seq = len(events) // 2 + 1
        identity = dict(sequence=seq, role=role, executable=targets[role]["executable"],
                        pid=100 + seq, invocation=7, session=kind, round=r, position=pos,
                        input=source)
        events.append(dict(identity, event="launch"))
        if kind != "search":
            events.append(dict(identity, event="complete", success=True, **result))

    if condition == "E":
        small, large = work / "5000.ts", work / "10000.ts"
        small.write_bytes(b"let a = 1;\n" * 5000)
        large.write_bytes(b"// line\n" * 10000)
        child(0, "warmup", 0, 1)
        child(1, "warmup", 0, 2)
        # Explicit first sides for the five pairs. Round two continues round one.
        for r, (starts, opens, sides) in enumerate((
                ("01010", "10101", (0, 1)),
                ("10101", "01010", (1, 0)),
                ("01010", "10101", (0, 1))), 1):
            for kind, metric, pairs in (("startup", START, starts), ("open", OPEN, opens)):
                for first in pairs:
                    for pos, side in enumerate((int(first), 1 - int(first)), 1):
                        sample = float(len(events))
                        extra = {} if kind == "startup" else dict(
                            source=str(small), milestone="first_highlight")
                        child(side, kind, r, pos, value_ms=sample, **extra)
                        reports[ROLES[side]]["samples"].setdefault(metric, []).append(sample)
            for pos, side in enumerate(sides, 1):
                role = ROLES[side]
                report = reports[role]
                samples = report["samples"]
                for kind, key, counter, path in (("type", "keystroke", MISS, small),
                                                  ("scroll", "scroll", DROP, large)):
                    log = f"{('pr', 'main')[side]}/{kind}-{r}.log"
                    (work / log).touch()
                    missed = r - 1
                    base = float(r + side)
                    frames = [base] * (980 - missed) + [9.0] * 20
                    child(side, kind, r, pos, str(path), milestone="first_highlight",
                          samples_ms=frames, missed=missed)
                    pool = samples.setdefault(key + "_ms", [])
                    rows.append(dict(session=kind, round=r, position=pos, role=role,
                                     revision=targets[role]["revision"], run_id=targets[role]["run_id"],
                                     log=log, success=True, sample_index=r - 1,
                                     frame_start=len(pool), frame_end=len(pool) + len(frames)))
                    pool.extend(frames)
                    samples.setdefault(key + "_p50_ms", []).append(base)
                    samples.setdefault(key + "_p99_ms", []).append(9.0)
                    samples.setdefault(counter, []).append(missed + (20 if kind == "scroll" else 0))
        write_rows(work, rows)
        for side, report in enumerate(reports.values()):
            metrics = report["metrics"]
            for key in (START, OPEN):
                metrics[key] = report["samples"][key][7]
            metrics.update(keystroke_missed=1.0, scroll_frames_over_budget=21.0,
                           keystroke_p50_ms=2 + side, scroll_p50_ms=2 + side,
                           keystroke_p99_ms=9.0, scroll_p99_ms=9.0)
    child(0, "search", 1, 1, prepared["input"])
    return (work, targets, prepared, events, reports), rows


class Editor(unittest.TestCase):
    def make(self, *args):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        return case(Path(temp.name).resolve(), *args)

    def rejected(self, args):
        with self.assertRaises((Invalid, KeyError, OSError)):
            prefix.reconcile(*args)

    def test_editor_prefix_order(self):
        args, _ = self.make()
        events = args[3]
        self.assertEqual(len(events), 150)
        self.assertEqual(len(prefix.reconcile(*args)), 12)
        # Earlier preparation, either warmup, pair continuity, editor reversal,
        # exact completion identity and the boundary with the project workload.
        for index, field, value in (
                (0, "input", "/other"), (0, "invocation", 1), (1, "role", "baseline"),
                (3, "role", "candidate"), (5, "invocation", 8), (6, "sequence", 1),
                (7, "pid", 101), (8, "pid", 444), (9, "pid", True),
                (10, "success", 1), (11, "session", "search"), (12, "success", False),
                (13, "executable", "/other"), (15, "position", 1),
                (47, "session", "type"), (53, "role", "candidate"),
                (73, "role", "baseline"), (93, "role", "candidate"),
                (149, "role", "baseline"), (149, "input", "/stale"),
                (149, "sequence", 74), (149, "pid", 174)):
            with self.subTest(index=index, field=field):
                broken = deepcopy(args)
                broken[3][index][field] = value
                self.rejected(broken)
        # Reverse both identities together, preserving launch/completion agreement.
        for first in (1, 53, 73):
            broken = deepcopy(args)
            for event in broken[3][first:first + 4]:
                event["role"] = "baseline" if event["role"] == "candidate" else "candidate"
            self.rejected(broken)
        for i in (2, 44, 148):
            broken = deepcopy(args)
            del broken[3][i]
            self.rejected(broken)
        other, _ = self.make("E", False)
        self.assertEqual(prefix.reconcile(*other)[4]["role"], "baseline")
        search, _ = self.make("S")
        self.assertEqual(prefix.reconcile(*search), [])
        broken = deepcopy(search)
        broken[3][1:1] = events[1:3]
        self.rejected(broken)
        for section in ("samples", "metrics"):
            broken = deepcopy(search)
            broken[4]["baseline"][section][START] = []
            self.rejected(broken)
        for name in ("editor-rounds.log", "pr/type-2.log", "main/startup.log", "5000.ts"):
            path = search[0] / name
            path.touch()
            self.rejected(search)
            path.unlink()

    def test_editor_prefix_samples(self):
        args, rows = self.make()
        work, _, _, _, reports = args
        sessions = prefix.reconcile(*args)
        self.assertEqual([x["misses"] for x in sessions], [0] * 4 + [1] * 4 + [2] * 4)
        self.assertEqual([x["drops"] for x in sessions[1::2]], [20, 20, 21, 21, 22, 22])
        self.assertEqual([x["sequence"] for x in sessions], [23, 24, 25, 26, 47, 48, 49, 50,
                                                            71, 72, 73, 74])
        for i, field, value in ((6, "value_ms", float("inf")), (26, "value_ms", -1),
                                (26, "milestone", "first_frame"), (25, "input", str(work / "10000.ts")),
                                (45, "input", None), (47, "input", str(work / "5000.ts")),
                                (46, "missed", 1), (48, "missed", False),
                                (48, "milestone", "end"), (48, "samples_ms", [1] * 1001)):
            with self.subTest(i=i, field=field):
                broken = deepcopy(args)
                broken[3][i][field] = value
                self.rejected(broken)
        for role in ROLES:
            for key in reports[role]["samples"]:
                with self.subTest(role=role, key=key):
                    broken = deepcopy(args)
                    broken[4][role]["samples"][key][-1] += 1
                    self.rejected(broken)
            for key in reports[role]["metrics"]:
                broken = deepcopy(args)
                broken[4][role]["metrics"][key] += 1
                self.rejected(broken)
        # Break both copies, including a non-finite frame or a boolean equal to one.
        for v in (float("nan"), -1, True):
            broken = deepcopy(args)
            broken[3][46]["samples_ms"][0] = v
            broken[4]["candidate"]["samples"]["keystroke_ms"][0] = v
            self.rejected(broken)
        broken = deepcopy(args)
        broken[4]["baseline"] = broken[4]["candidate"]
        self.rejected(broken)
        for field, value in (("log", rows[1]["log"]), ("success", False), ("role", "baseline"),
                             ("round", True), ("revision", "c" * 40), ("run_id", 9),
                             ("sample_index", 1), ("frame_start", 1), ("frame_end", 999)):
            write_rows(work, [dict(rows[0], **{field: value}), *rows[1:]])
            self.rejected(args)
        for changed in (rows[:-1], rows + rows[:1], [rows[1], *rows[1:]]):
            write_rows(work, changed)
            self.rejected(args)
        write_rows(work, rows)
        log = work / rows[-1]["log"]
        log.unlink()
        self.rejected(args)
        log.symlink_to(work / rows[0]["log"])
        self.rejected(args)
        log.unlink()
        log.write_bytes(b"x" * 65537)
        self.rejected(args)
        log.write_bytes(b"")
        (work / "10000.ts").write_bytes(b"// short\n" * 9999)
        self.rejected(args)


if __name__ == "__main__":
    unittest.main()
