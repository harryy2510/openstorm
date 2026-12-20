"""Synthetic controls for agent-scripts. No app, replay process or capture."""
from collections import Counter
from dataclasses import replace
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).parent))
from timeline import Binding, digest, timeline
from contrasts import PINS, population, report, schedule, verdict

BASE = Binding("0-on-PM-0", PINS["P"], "P", "on", "a"*64, "d"*64, 100, (0, 0, 800, 550, 2))


def journal(replay=False):
    rows = []
    step, stage = 0, "initial"

    def emit(t, kind, *args, after=None):
        nonlocal stage
        if replay and kind in ("start", "finish"):
            return
        prev = rows[-1][1] if rows else 0
        rows.append([len(rows), t, t-prev, step, stage, kind, t//2, list(args)])
        if after:
            stage = after

    emit(0, "request", 1, 0, 0, 50, 0)
    emit(1, "start", 1)
    emit(4, "finish", 1)
    emit(5, "receive", 1, 0, [[2, 4, 3]])
    emit(7, "decision", 1, 0, "accepted", False)
    emit(8, "invalidate", 1, 1)
    paint = [1, 0, 50, 73, 0, 91]
    emit(9, "initial", *paint, after="gap")
    for n in range(1, 1002):
        t = 100*n
        emit(t, "dispatch", after="dispatch")
        step = n
        if n == 7:
            emit(t+60, "miss", after="gap")
            continue
        emit(t+10, "prepaint", after="prepaint")
        if n == 500:
            emit(t+11, "request", 2, 0, 20, 70, 0)
            emit(t+15, "start", 2)
        if n in (500, 501):
            emit(t+15, "enter", "preparation")
            emit(t+20, "enter", "native")
            emit(t+30, "leave", "native")
            emit(t+35, "leave", "preparation")
        if n == 502:
            emit(t+12, "cancel", 3)
            emit(t+13, "finish", 3)
            emit(t+14, "receive", 3, 0, [])
            emit(t+16, "decision", 3, 0, "cancelled", True)
            emit(t+17, "request", 4, 0, 30, 80, 3)
            emit(t+18, "invalidate", 3, 0)
            emit(t+20, "start", 4)
            emit(t+23, "finish", 4)
            emit(t+24, "receive", 4, 0, [[40, 42, 4]])
            emit(t+27, "decision", 4, 1, "stale", False)
            emit(t+28, "invalidate", 4, 0)
        if n == 1000:
            emit(t+12, "request", 5, 1, 50, 100, 0)
            emit(t+13, "start", 5)
        emit(t+40, "paint", after="paint")
        if n in (500, 501):
            emit(t+45, "enter", "raster")
            emit(t+55, "leave", "raster")
        emit(t+60, "painted", *paint, after="gap")
        if n == 501:
            emit(t+60, "finish", 2)
            emit(t+67, "receive", 2, 0, [[22, 23, 5], [30, 40, 4]])
            emit(t+71, "decision", 2, 0, "accepted", True)
            emit(t+72, "request", 3, 0, 30, 80, 2)
            emit(t+73, "invalidate", 2, 1)
            emit(t+78, "start", 3)
            paint = [2, 20, 70, 83, 0, 92]
    emit(t+70, "clamp", 5)
    return rows


def inspect(rows, binding=BASE, replay=None, lost=0):
    return timeline(binding, rows, count=len(rows), lost=lost, samples_us=[0]*999,
                    missed=1, replay=replay)


def launches():
    bindings, observed = {}, []
    for pid, key in enumerate(schedule(), 1):
        block, mode, pair, j, run = key
        tag = f"{block}-{mode}-{pair}-{j}"
        side = pair[j]
        source = "B" if side in "RU" else side
        b = replace(BASE, launch=tag, mode=mode, side=side, source=PINS[source],
                    binary={"P": "a", "M": "b", "B": "c"}[source]*64)
        bindings[tag] = b
        elapsed = 100 + {"P": 0, "M": 16, "U": 20, "R": 2}[side] + j
        elapsed += {"live": 10, "first": 0, "second": -2}[run]
        slot = dict(binding=b, playback=run != "live", tape=digest(tag), frames=[elapsed]*1000, missed=0,
                    identities=[1]*1000, costs=dict.fromkeys(range(1, 1001), Counter()) if mode == "on" else {})
        observed.append((key, pid, slot))
    return observed, bindings


class Controls(unittest.TestCase):
    def test_live_job_timeline(self):
        rows = journal()
        live = inspect(rows)
        playback = journal(True)
        copy = inspect(playback, replay=live)
        self.assertEqual(copy["tape"], live["tape"])
        off = [r[:6]+[None, r[7]] for r in rows if r[5] not in ("enter", "leave")]
        for i, row in enumerate(off):
            row[0], row[2] = i, row[1] - (off[i-1][1] if i else 0)
        self.assertEqual(inspect(off, replace(BASE, mode="off"))["costs"], {})
        self.assertRaises(ValueError, inspect, rows, replace(BASE, mode="off"))
        self.assertEqual(live["pending"]["id"], 5)
        self.assertEqual([x.get("outcome") for x in live["jobs"]],
                         ["accepted", "accepted", "cancelled", "stale", None])
        self.assertEqual(live["jobs"][1]["boundary"], (501, "gap"))
        self.assertEqual(live["jobs"][2]["parent"], 2)
        self.assertIsNone(live["frames"][6])
        self.assertRaises(ValueError, inspect, rows, lost=1)
        self.assertRaises(ValueError, inspect, rows, replay=live)
        for bad in (rows[:-1], rows[:2]+rows[3:], rows[:5]+rows[4:]):
            self.assertRaises(ValueError, inspect, bad)
        for i, field, value in [(1, 0, None), (2, 1, 0), (3, 2, 2), (4, 3, 1),
                                (1, 6, 2**64), (3, 4, "gap"), (1, 5, "finish"),
                                (3, 7, [1, 0, [[4, 51, 2]]]), (5, 7, [1, 0]),
                                (4, 7, [1, 0, "stale", False]), (-1, 7, [0])]:
            old, rows[i][field] = rows[i][field], value
            self.assertRaises(ValueError, inspect, rows)
            rows[i][field] = old
        for change in (dict(launch="other"), dict(source="f"*40), dict(fixture="e"*64),
                       dict(side="M"), dict(canvas=(1, 0, 800, 550, 2))):
            self.assertRaises(ValueError, inspect, playback, replace(BASE, **change), live)
        for kind, field in (("initial", 3), ("painted", 3), ("painted", 5)):
            args = next(r[-1] for r in playback if r[5] == kind)
            args[field] += 1
            self.assertRaises(ValueError, inspect, playback, replay=live)
            args[field] -= 1
        playback[1][-1][2][0][2] += 1
        self.assertRaises(ValueError, inspect, playback, replay=live)

    def test_live_job_intervals(self):
        data = inspect(journal())
        job = data["jobs"][1]
        self.assertEqual([job[k] for k in ("queue", "execution", "receipt_delay",
                                          "acceptance", "worker_cpu")], [4, 145, 7, 4, 73])
        for i, overlap in ((500, 45), (501, 60)):
            frame = data["costs"][i]
            self.assertEqual(frame["worker_overlap"], overlap)
            self.assertEqual(frame["overlap_raster"], 10)
            self.assertEqual(frame["wall_native"], 10)
            self.assertEqual(frame["wall_preparation"], 10)
            self.assertEqual(frame["wall_paint"], 10)
            self.assertEqual(frame["wall_residual"], 20)
            self.assertEqual(sum(v for k, v in frame.items() if k.startswith("cpu_")), 30)
        self.assertEqual(data["costs"][502]["wall_acceptance"], 5)
        self.assertEqual(data["outside"], 3 + 40 + 22 + 110)
        self.assertNotIn(7, data["costs"])
        self.assertNotIn("worker_cpu", data["pending"])

    def test_live_job_contrasts(self):
        observed, bindings = launches()
        self.assertEqual(len(observed), 192)
        self.assertEqual(observed[96][0], (1, "off", "RR", 0, "live"))
        self.assertEqual(observed[98][0], (1, "off", "RR", 1, "first"))
        result = report(observed, bindings)
        self.assertEqual(result["verdicts"]["on-PM-live"], "positive")
        self.assertEqual(result["verdicts"]["off-UR-first"], "negative")
        self.assertEqual(result["verdicts"]["on-M-own"], "positive")
        group = result["comparisons"]["1-on-PM-first"]["first"]
        self.assertEqual([group[p]["elapsed"] for p in ("PM", "MP", "PP", "MM")], [17, 15, -1, -1])
        self.assertEqual(result["comparisons"]["0-on-PM-0-own"]["all"]["second_minus_first"]["elapsed"], -2)
        for bad in (observed[:-1], observed[::-1], observed[:1]+observed[:-1]):
            self.assertRaises(ValueError, report, bad, bindings)
        cost = observed[0][2]["costs"].pop(501)
        self.assertRaises(ValueError, report, observed, bindings)
        observed[0][2]["costs"][501] = cost
        observed[2][2]["playback"] = False
        self.assertRaises(ValueError, report, observed, bindings)
        observed[2][2]["playback"] = True
        observed[2][2]["tape"] = observed[1][2]["tape"]
        self.assertRaises(ValueError, report, observed, bindings)
        observed[2][2]["tape"] = observed[0][2]["tape"]
        slot = observed[0][2]
        slot["frames"].pop()
        self.assertRaises(ValueError, report, observed, bindings)
        slot.update(missed=1)
        unknown = report(observed, bindings)["sessions"]["0-on-PM-0-live"]
        self.assertIsNone(unknown["first"])
        self.assertEqual(unknown["all"]["missed"], 1)
        slot.update(frames=[8_333_999]*500 + [8_334_000]*500, missed=0, identities=[2]*1000)
        empty = report(observed, bindings)
        self.assertEqual(empty["verdicts"]["on-PM-live"], "inconclusive: empty")
        self.assertEqual(empty["comparisons"]["0-on-PM-live"]["ordinals"], [])
        stats = empty["sessions"]["0-on-PM-0-live"]
        self.assertEqual([stats[k]["late"] for k in ("all", "first", "second")], [500, 0, 500])
        self.assertEqual(population([None]*1000, 1000)["first"]["missed"], 500)
        self.assertEqual(verdict([([7, -7], [1, -2])]), "inconclusive: reversal")
        self.assertEqual(verdict([([7, 8], [1, -7])]), "inconclusive: drift")
        self.assertEqual(verdict([([8], [1]), ([-8], [1])]), "inconclusive: reversal")


if __name__ == "__main__":
    unittest.main()
