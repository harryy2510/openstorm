"""Synthetic T165 editor prefixes. Do not mount or run an app."""
from copy import deepcopy
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import balance
from sources import Invalid
from test_prefix import case, write_rows

MS = 1_000_000
ORDER = ("BA", "AA", "BB", "AB", "AB", "BB", "AA", "BA")


def journal(path, rows):
    path.write_text("".join(json.dumps(row) + "\n" for row in rows))


def synthetic(work, i):
    order = ORDER[i - 1]
    (work, targets, prepared, events, reports), index = case(work)
    enabled = i > 4
    prepared.update(invocation=i, mode="on" if enabled else "off")
    events[0] = prepared.copy()
    for role, name in zip(("candidate", "baseline"), order):
        rev = balance.REVISIONS[name]
        targets[role].update(revision=rev, executable=f"/apps/{name}", run_id=700)
        reports[role].update(idle=dict(role=role, revision=rev, run_id=700), paired_launches=True)
        reports[role]["samples"]["cold_start_ms"] = []
    for entry in index:
        entry.update(revision=targets[entry["role"]]["revision"], run_id=700)
    write_rows(work, index)
    traces = work / "traces"
    traces.mkdir()
    rows = []
    for event in events[1:]:
        role = event["role"]
        event.update(invocation=i, executable=targets[role]["executable"])
        if event["event"] != "complete" or event["session"] != "startup":
            continue
        samples = reports[role]["samples"]
        starts = samples["cold_start_ms"]
        k = len(starts)
        cold = (200 + k) * MS
        if order in ("AA", "BB"):
            cold += 40 * MS * (event["position"] - 1)
        elif event["executable"] == "/apps/B" and k < (5 if i <= 4 else 12):
            cold += 30 * MS
        event["value_ms"] = balance.milliseconds(cold)
        starts.append(event["value_ms"])
        # Frame1 can precede or follow paint1. Use distinct sub-ms times.
        phases = dict(main=1, platform=2, run=3, init=4, window=5,
                      render1=6, paint1=(90 if k % 2 else 110) * MS,
                      frame1=100 * MS + event["sequence"])
        for key, ns in phases.items():
            samples.setdefault(f"startup_{key}_ms", []).append(balance.milliseconds(ns))
        if not enabled:
            continue
        row = {key: event[key] for key in ("sequence", "role", "pid", "invocation",
                                           "round", "position", "executable")}
        ticket = i * 100 + event["sequence"]
        app = [1, ticket, event["pid"], 0, 10, 11, 12, 13, 30, 31, 32]
        row.update(version=1, ticket=ticket, pair=k + 1, phases_ns=phases, app=app,
                   reader_ns=[90 * MS, cold - 10], receipt_ns=[phases["frame1"], cold])
        journal(traces / f'{row["sequence"]}.json', [app])
        rows.append(row)
    for report in reports.values():
        report["metrics"]["cold_start_ms"] = sorted(report["samples"]["cold_start_ms"])[7]
    journal(work / "events.jsonl", events)
    journal(work / "startup.jsonl", rows)
    return (work, targets, prepared, reports), events, rows


class Balance(unittest.TestCase):
    def make(self, i):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        return synthetic(Path(temp.name).resolve(), i)

    def rejected(self, args):
        with self.assertRaises((Invalid, KeyError, ValueError, OSError)):
            balance.bind(*args)

    def test_startup_delivery_balance(self):
        app = [0, 1, 2, 4, 5, 11, 12, 16]
        result = balance.delivery(app, [101, 116], [110, 117])
        self.assertEqual(result, dict(
            pre_write=10, reader=15, receipt=7, pre_write_to_reader_change=5,
            frame1_queue=9, first_frame_queue=1, queue_change=-8, frame1_write=2,
            first_frame_write=4, registration_to_entry=1, entry_spacing=10,
            nested_to_entry=6, spawn_to_frame1=110))
        # Change only the reader interval, then only the queue.
        delayed = balance.delivery(app, [110, 111], [110, 117])
        self.assertEqual((delayed["pre_write_to_reader_change"], delayed["queue_change"]),
                         (-9, 6))
        queued = balance.delivery(app, [101, 116], [120, 120])
        self.assertEqual((queued["receipt"], queued["queue_change"]), (0, -15))
        # A long first flush and a later callback give the same gap. The
        # reader may already see either line while the write is still timed.
        stall = balance.delivery([0, 1, 2, 44, 45, 51, 52, 80], [3, 53], [4, 54])
        later = balance.delivery([0, 1, 2, 4, 5, 51, 52, 56], [3, 53], [4, 54])
        for row in (stall, later):
            self.assertEqual(row["receipt"], 50)
            self.assertEqual(row["pre_write"], 50)
            self.assertEqual(row["pre_write_to_reader_change"], 0)
        self.assertEqual((stall["frame1_write"], stall["nested_to_entry"]), (42, 6))
        self.assertEqual((later["frame1_write"], later["nested_to_entry"]), (2, 46))
        self.assertEqual(stall["first_frame_write"], 28)
        self.assertFalse(any(balance.delivery([0] * 8, [0, 0], [0, 0]).values()))
        self.assertEqual(balance.nanos(balance.milliseconds(1_234_567_891)), 1_234_567_891)
        for reader, receipt in (([3, 2], [4, 14]), ([3, 13], [15, 14]),
                                ([5, 13], [4, 14]), ([3, 15], [4, 14]),
                                ([1, 13], [4, 14]), ([3, 11], [4, 14]),
                                ([3, 13], [4, 2**64]), ([3, 13], [4, 2**63 + 15]),
                                ([3, 2**63 + 14], [4, 2**63 + 15])):
            with self.subTest(reader=reader, receipt=receipt), self.assertRaises(Invalid):
                balance.delivery(app, reader, receipt)
        for index, value in [(0, 1), (7, 2**64), (1, True), (2, 2.0), (1, -1)] + [
                (k, app[k + 1] + 1) for k in range(1, 7)]:
            changed = app.copy()
            changed[index] = value
            with self.assertRaises(Invalid):
                balance.delivery(changed, [101, 116], [110, 117])

    def test_startup_pair_binding(self):
        args = [self.make(i)[0] for i in range(1, 9)]
        report = balance.report(args)
        launches = report["launches"]
        self.assertEqual(len(launches), 240)
        for j, slot in enumerate(launches):
            self.assertEqual(slot["pair"], j % 30 // 2 + 1)
            self.assertEqual(slot["position"], j % 2 + 1)
            self.assertEqual(slot["delivery_ns"] is None, j < 120)
            if j >= 120:
                self.assertEqual(slot["delivery_ns"]["spawn_to_frame1"],
                                 100 * MS + slot["sequence"])
        self.assertEqual(len(report["invocations"]), 8)
        for i, summary in enumerate(report["invocations"], 1):
            self.assertEqual(summary["order"], ORDER[i - 1])
            self.assertEqual(len(summary["pairs"]), 15)
            if summary["order"] in ("AA", "BB"):
                self.assertEqual(summary["median_gap_ns"], 40 * MS)
                self.assertEqual([p["cold_ns"] for p in summary["pairs"]], [40 * MS] * 15)
                continue
            count = 5 if i <= 4 else 12
            self.assertEqual(summary["paired_crossings"], count)
            self.assertEqual(summary["sign_test_12_of_15"], i > 4)
            self.assertEqual([p["cold_ns"] for p in summary["pairs"]],
                             [30 * MS] * count + [0] * (15 - count))
            # The median moved to a different launch. Median of gaps is 0 or 30.
            self.assertEqual(summary["left_median_ns"], 207 * MS)
            self.assertEqual(summary["right_median_ns"], (212 if i <= 4 else 234) * MS)
            self.assertEqual(summary["median_gap_ns"], (5 if i <= 4 else 27) * MS)
            self.assertEqual(summary["median_crosses"], i > 4)
        across = report["same_position_b_minus_a"]
        self.assertEqual(len(across), 60)
        for j, row in enumerate(across):
            self.assertEqual(row["position"], j % 2 + 1)
            self.assertEqual(row["left"][1], row["right"][1])
            self.assertEqual(row["phases_ns"]["frame1"], 0)
            self.assertEqual(row["cold_ns"], 30 * MS if row["pair"] <= (5 if j < 30 else 12) else 0)
            if j >= 30:
                self.assertEqual(row["delivery_ns"]["receipt"], row["cold_ns"])
        for a, b in ((400, 420), (200, 215)):
            self.assertFalse(balance.crosses(a * MS, b * MS))
            self.assertTrue(balance.crosses(a * MS, b * MS + 1))
        self.assertFalse(balance.crosses(400 * MS, 370 * MS))
        # Shift the non-crossing B launches just enough to move its median
        # past both thresholds without satisfying the paired sign test.
        slots = deepcopy(launches[:30])
        for slot in slots:
            if slot["role"] == "candidate" and slot["pair"] > 5:
                slot["cold_ns"] += 12 * MS if slot["pair"] < 15 else -MS
        shifted = balance.summary(1, slots)
        self.assertTrue(shifted["median_crosses"])
        self.assertEqual(shifted["paired_crossings"], 5)
        self.assertFalse(shifted["sign_test_12_of_15"])
        self.assertEqual(shifted["pairs"][-1]["cold_ns"], -MS)
        self.assertEqual(shifted["candidate_minus_baseline_ns"], shifted["median_gap_ns"])
        for bad in (args[:-1], [args[0], *args[:-1]], args[::-1]):
            with self.assertRaises(Invalid):
                balance.report(bad)

    def test_startup_pair_binding_mutations(self):
        args, events, rows = self.make(6)  # BB uses a single executable.
        work, _, _, reports = args
        path = work / "startup.jsonl"
        traces = work / "traces"
        balance.bind(*args)
        for bad in (rows[:-1], rows + rows[:1], rows[::-1], [rows[1], *rows[1:]]):
            journal(path, bad)
            self.rejected(args)
        for key, value in (("role", "baseline"), ("version", True), ("pid", rows[1]["pid"]),
                           ("round", 2), ("position", 2), ("pair", 2), ("invocation", 5),
                           ("sequence", 4), ("ticket", 604), ("executable", "/apps/A"),
                           ("app", rows[1]["app"]), ("reader_ns", [1]), ("extra", 0),
                           ("receipt_ns", rows[1]["receipt_ns"]),
                           ("phases_ns", rows[1]["phases_ns"])):
            with self.subTest(key=key):
                journal(path, [dict(rows[0], **{key: value}), *rows[1:]])
                self.rejected(args)
        journal(path, rows)
        for role in reports:
            for section, key in (("idle", "role"), ("idle", "revision"), ("idle", "run_id"),
                                 ("metrics", "cold_start_ms"), ("samples", "cold_start_ms"),
                                 *(("samples", f"startup_{k}_ms") for k in balance.PHASES)):
                bad = deepcopy(args)
                obj = bad[3][role][section]
                if section == "samples":
                    obj[key][10] = balance.milliseconds(balance.nanos(obj[key][10]) + 1)
                else:
                    obj[key] = "stale"
                self.rejected(bad)
        for key, value in (("executable", "/wrong"), ("pid", 104), ("position", 2)):
            journal(work / "events.jsonl", [*events[:5], dict(events[5], **{key: value}),
                                             *events[6:]])
            self.rejected(args)
        journal(work / "events.jsonl", events)
        path = traces / "3.json"
        original = path.read_bytes()
        for data in ((traces / "4.json").read_bytes(), original * 2, original[:-1],
                     b" " * 256 + original, original.replace(b"32]", b"33]"),
                     original.replace(b"[1,", b"[true,")):
            path.write_bytes(data)
            self.rejected(args)
        path.write_bytes(original)
        extra = traces / "3.json.part"
        extra.touch()
        self.rejected(args)
        extra.unlink()
        path.unlink()
        self.rejected(args)
        path.symlink_to(traces / "4.json")
        self.rejected(args)

    def test_startup_pair_binding_off(self):
        args, _, _ = self.make(2)
        work, _, _, reports = args
        balance.bind(*args)
        for bad in ([], [0] * 16, [True] * 15, [999.0] * 15):
            changed = deepcopy(args)
            changed[3]["baseline"]["samples"]["startup_window_ms"] = bad
            self.rejected(changed)
        (work / "traces/3.json").touch()
        self.rejected(args)
        (work / "traces/3.json").unlink()
        journal(work / "startup.jsonl", [{}])
        self.rejected(args)
        (work / "startup.jsonl").unlink()
        self.rejected(args)


if __name__ == "__main__":
    unittest.main()
