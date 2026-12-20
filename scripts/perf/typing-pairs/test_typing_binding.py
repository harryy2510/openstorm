"""Offline T170 journals over the existing T165 synthetic editor prefix."""
from copy import deepcopy
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import binding
from sources import Invalid
from test_prefix import case, write_rows

REVISIONS = {"A": "6c9cc4ce63eeecfa7acca12f9a9c52d454818b83",
             "B": "d30df9ee6eaac88d0af2aec463a47a90f170687e"}


def journal(path, records):
    path.write_text("".join(json.dumps(row) + "\n" for row in records))


def trace_for(row):
    frames = row["frames"]
    missing = (999, 300)[:frames["missed"]]
    samples = iter(frames["samples_us"])
    keys = []
    for i in range(1000):
        base = 10_000_000 * i
        ns = None if i in missing else next(samples) * 1000 + 999
        paint = None if ns is None else [base + ns, base + 50, base + ns + 20]
        keys.append(dict(ordinal=i, start=[base] * 3, returned=[base + 950, base, base + 100],
                         paint_before_return=False, paint=paint, d14_ns=ns))
    return dict(pid=row["pid"], path=row["path"], keys=keys)


def capture(work, pair, invocation):
    (work, targets, prepared, events, reports), index = case(work, "E", pair[0] == pair[1])
    mode = "on" if invocation > 4 else "off"
    prepared.update(invocation=invocation, mode=mode)
    events[0] = prepared.copy()
    for role, letter in zip(("candidate", "baseline"), pair):
        target = targets[role]
        target.update(revision=REVISIONS[letter], executable=f"/apps/{letter}", run_id=700)
        reports[role]["idle"] = dict(role=role, revision=target["revision"], run_id=700)
    for entry in index:
        target = targets[entry["role"]]
        entry.update(revision=target["revision"], run_id=700)
    write_rows(work, index)
    directory = work / "traces"
    directory.mkdir()
    raw = []
    for event in events[1:]:
        event.update(invocation=invocation, executable=targets[event["role"]]["executable"])
        if event["event"] != "complete" or event["session"] != "type":
            continue
        path = directory / f'{event["sequence"]}.json'
        row = {key: event[key] for key in ("invocation", "sequence", "role", "executable",
                                           "pid", "round", "position")}
        samples = [int(ms * 1000) for ms in event["samples_ms"]]
        row.update(path=str(path), frames=dict(event="keystrokes", samples_us=samples,
                                               missed=event["missed"]))
        raw.append(row)
        if mode == "on":
            path.write_text(json.dumps(trace_for(row)))
    journal(work / "events.jsonl", events)
    journal(work / "typing.jsonl", raw)
    return (work, targets, prepared, reports), raw, events, index


class Pairs(unittest.TestCase):
    def make(self, pair, invocation):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        return capture(Path(temp.name).resolve(), pair, invocation)

    def rejected(self, args):
        with self.assertRaises((Invalid, KeyError, OSError, ValueError)):
            binding.bind(*args)

    def test_typing_pair_binding(self):
        for invocation, pair in enumerate(("BA", "AA", "BB", "AB", "AB", "BB", "AA", "BA"), 1):
            with self.subTest(invocation=invocation):
                args, raw, events, index = self.make(pair, invocation)
                work, targets, prepared, reports = args
                slots = binding.bind(*args)
                self.assertEqual(len(slots), 6)
                for i, slot in enumerate(slots):
                    side = (0, 1, 1, 0, 0, 1)[i]
                    role = ("candidate", "baseline")[side]
                    self.assertEqual(slot["role"], role)
                    self.assertEqual(slot["revision"], REVISIONS[pair[side]])
                    self.assertEqual((slot["round"], slot["position"]), (i // 2 + 1, i % 2 + 1))
                    self.assertEqual((slot["invocation"], slot["mode"]), (invocation, prepared["mode"]))
                    self.assertEqual(slot["samples_us"], raw[i]["frames"]["samples_us"])
                    self.assertEqual(slot["missed"], i // 2)
                    if invocation <= 4:
                        self.assertIsNone(slot["phases"])
                    else:
                        self.assertEqual(len(slot["phases"]), 1000)
                        self.assertEqual(slot["phases"][0]["d14_ns"], (1 + i // 2 + side) * 10**6 + 999)
                        self.assertEqual(slot["phases"].count(None), i // 2)
                if invocation <= 4:
                    Path(raw[0]["path"]).write_text("{}")
                    self.rejected(args)
                    continue
                for role in targets:
                    for section, key in (("samples", "keystroke_ms"), ("metrics", "keystroke_p99_ms"),
                                         ("idle", "role"), ("idle", "revision"), ("idle", "run_id")):
                        bad = deepcopy(args)
                        values = bad[3][role][section]
                        if section == "samples":
                            values[key][1001] += 0.001
                        else:
                            values[key] = "wrong"
                        self.rejected(bad)
                for field in ("frame_start", "frame_end", "sample_index", "round", "position"):
                    bad = deepcopy(index)
                    bad[4][field] += 1
                    write_rows(work, bad)
                    self.rejected(args)
                write_rows(work, index)
                for mutation in (events[:-1], events + events[-1:], events[:45] + events[47:]):
                    journal(work / "events.jsonl", mutation)
                    self.rejected(args)
                journal(work / "events.jsonl", events)
                for field, value in (("role", "baseline"), ("position", 2), ("round", 2),
                                     ("executable", "/stale"), ("sequence", 25), ("invocation", 1),
                                     ("pid", raw[1]["pid"]), ("path", raw[1]["path"]), ("extra", 1)):
                    journal(work / "typing.jsonl", [dict(raw[0], **{field: value}), *raw[1:]])
                    self.rejected(args)
                for mutation in (raw[:-1], raw + raw[:1], [raw[1], *raw[1:]], raw[::-1]):
                    journal(work / "typing.jsonl", mutation)
                    self.rejected(args)
                journal(work / "typing.jsonl", raw)
                path = Path(raw[0]["path"])
                other = Path(raw[1]["path"])
                trace = json.loads(path.read_text())
                for field, value in (("pid", raw[1]["pid"]), ("path", str(other)),
                                     ("keys", json.loads(other.read_text())["keys"])):
                    path.write_text(json.dumps(dict(trace, **{field: value})))
                    self.rejected(args)
                path.write_text(json.dumps(trace))
                extra = path.with_name("stale.json")
                extra.touch()
                self.rejected(args)
                extra.unlink()
                path.unlink()
                self.rejected(args)
                path.symlink_to(other)
                self.rejected(args)
                path.unlink()
                path.write_text(json.dumps(trace))
                extra = work / "alias"
                extra.hardlink_to(path)
                self.rejected(args)

    def test_typing_pair_binding_raw(self):
        # Off has no trace to catch a changed sample or a replay with fresh metadata.
        args, raw, events, _ = self.make("AA", 2)
        work, _, _, reports = args
        for field, value in (("missed", 1), ("missed", False), ("event", "scroll"),
                             ("samples_us", []), ("extra", 0)):
            bad = deepcopy(raw)
            bad[0]["frames"][field] = value
            journal(work / "typing.jsonl", bad)
            self.rejected(args)
        for sample in (1001, 1000.0, False, -1, 2**64):
            bad = deepcopy(raw)
            bad[0]["frames"]["samples_us"][0] = sample
            journal(work / "typing.jsonl", bad)
            self.rejected(args)
        # Rebind both copies and update the baseline report without changing pooled p50.
        # Baseline medians become 1, 3, 4 and its pooled p50 remains 3.
        raw[1]["frames"] = raw[0]["frames"]
        events[50]["samples_ms"] = events[46]["samples_ms"]
        pool = reports["baseline"]["samples"]
        pool["keystroke_ms"][:1000] = events[46]["samples_ms"]
        pool["keystroke_p50_ms"][0] = 1.0
        journal(work / "events.jsonl", events)
        journal(work / "typing.jsonl", raw)
        with self.assertRaisesRegex(Invalid, "reused keystrokes"):
            binding.bind(*args)

    def test_typing_pair_phases(self):
        samples = [1, 2] + [4] * 996
        row = dict(pid=1, path="/test", frames=dict(samples_us=samples, missed=2))
        keys = trace_for(row)["keys"]
        keys[1].update(paint_before_return=True, returned=[10_004_000, 10_000_400, 10_006_000])
        result = binding.phases(keys, samples, 2)
        self.assertEqual(result[0], dict(order="deferred", first=[950, 0, 100],
                                         second=[1049, 50, 1919], d14_ns=1999))
        self.assertEqual(result[1], dict(order="synchronous", first=[2999, 50, 3019],
                                         second=[1001, 350, 2981], d14_ns=2999))
        self.assertIsNone(result[300])
        self.assertIsNone(result[999])
        self.assertEqual(result[301]["d14_ns"], 4999)
        # Neither 950 ns nor 1050 ns may be truncated before adding the phases.
        boundary = keys[0] | dict(paint=[2000, 50, 2020], d14_ns=2000)
        exact = binding.phases([boundary, *keys[1:]], [2, *samples[1:]], 2)
        self.assertEqual(exact[0]["second"], [1050, 50, 1920])
        with self.assertRaises(Invalid):
            binding.phases([boundary, *keys[1:]], samples, 2)
        for early in (False, True):
            tied = keys[0] | dict(returned=keys[0]["paint"], paint_before_return=early)
            phase = binding.phases([tied, *keys[1:]], samples, 2)[0]
            self.assertEqual(phase["order"], "synchronous" if early else "deferred")
            self.assertEqual(phase["second"], [0, 0, 0])
        for i, field, value in ((0, "ordinal", False), (999, "ordinal", 998),
                                (0, "d14_ns", 1998), (1, "d14_ns", 4000),
                                (0, "d14_ns", 2**64), (0, "paint_before_return", 0),
                                (300, "d14_ns", 0), (999, "paint_before_return", True),
                                (999, "returned", [2**64] * 3), (0, "start", [-1, 0, 0]),
                                (1, "paint", None), (0, "start", [0, 0]), (0, "extra", 1)):
            with self.subTest(i=i, field=field), self.assertRaises(Invalid):
                changed = keys.copy()
                changed[i] = dict(keys[i], **{field: value})
                binding.phases(changed, samples, 2)
        for i, field, prev, endpoint in (
                (0, "paint", 0, "returned"), (1, "start", 0, "paint"),
                (1, "paint", 1, "start"), (1, "returned", 1, "paint"),
                (2, "start", 1, "returned"), (300, "returned", 300, "start"),
                (301, "start", 300, "returned"), (999, "returned", 999, "start")):
            for clock in range(3):
                with self.subTest(i=i, field=field, clock=clock), self.assertRaises(Invalid):
                    changed = keys.copy()
                    stamp = keys[i][field].copy()
                    stamp[clock] = keys[prev][endpoint][clock] - 1
                    changed[i] = dict(keys[i], **{field: stamp})
                    binding.phases(changed, samples, 2)
        for bad in (keys[:-1], keys + keys[:1]):
            with self.assertRaises(Invalid):
                binding.phases(bad, samples, 2)
        for altered, count in ((samples[::-1], 2), (samples, 1), (samples[1:], 3)):
            with self.assertRaises(Invalid):
                binding.phases(keys, altered, count)


if __name__ == "__main__":
    unittest.main()
