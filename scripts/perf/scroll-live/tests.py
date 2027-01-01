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


def journal(replay=False, palette=73, tails=False, extra=0, clamp_request=False, prepaint_miss=False):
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
    emit(4, "finish", 1, "ok")
    emit(5, "receive", 1, 0, "ok", [[2, 4, 3]])
    emit(7, "decision", 1, 0, "accepted", False)
    emit(8, "invalidate", 1, 1)
    paint = [1, 0, 50, 73, 0, 91]
    emit(9, "initial", *paint, after="gap")
    for n in range(1, 1002):
        t = 100*n
        emit(t, "dispatch", after="dispatch")
        step = n
        if n == 7 and not prepaint_miss:
            emit(t+60, "miss", after="gap")
            continue
        emit(t+10, "prepaint", after="prepaint")
        if n <= 1000:
            emit(t+10, "enter", "sync")
        if n == 500:
            emit(t+11, "request", 2, 0, 20, 70, 0)
        if n == (1001 if clamp_request else 1000):
            emit(t+12, "request", 5, 2, 50, 100, 0)
            emit(t+13, "start", 5)
        if n <= 1000:
            emit(t+(12 if n == 502 else 14), "leave", "sync")
        if n == 7:
            emit(t+60, "miss", after="gap")
            continue
        if n == 500:
            emit(t+15, "start", 2)
        if n == 502:
            emit(t+12, "cancel", 3)
            emit(t+13, "finish", 3, "stopped")
            emit(t+14, "receive", 3, 0, "stopped", None)
            emit(t+16, "decision", 3, 1, "cancelled", True)
            emit(t+17, "enter", "sync")
            emit(t+18, "request", 4, 1, 30, 80, 3)
            emit(t+19, "start", 4)
            emit(t+22, "leave", "sync")
            emit(t+22, "invalidate", 3, 0)
            emit(t+23, "finish", 4, "ok")
            emit(t+24, "cancel", 4)
            emit(t+25, "receive", 4, 1, "ok", [[40, 42, 4]])
            emit(t+28, "decision", 4, 2, "stale", False)
            emit(t+30, "enter", "sync")
            emit(t+36, "leave", "sync")
            emit(t+37, "invalidate", 4, 0)
        if n <= 1000:
            emit(t+(37 if n == 502 else 15), "enter", "preparation")
            if n in (500, 501):
                emit(t+20, "enter", "native")
                emit(t+30, "leave", "native")
            emit(t+(39 if n == 502 else 35), "leave", "preparation")
        emit(t+40, "paint", after="paint")
        if n in (500, 501):
            emit(t+45, "enter", "raster")
            emit(t+55, "leave", "raster")
        tail = 20 if 993 <= n <= 1000 else 10 if 981 <= n <= 992 else 0
        paint[3] = palette if n <= 500 else 73 if n == 501 else 83
        delay = (tail if tails else 0) + (extra if 503 <= n <= 1000 else 0)
        emit(t+60+delay, "painted", *paint, after="gap")
        if n == 501:
            emit(t+60, "finish", 2, "ok")
            emit(t+67, "receive", 2, 0, "ok", [[22, 23, 5], [30, 40, 4]])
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
        elapsed = 3000 + {"P": 0, "M": 16, "U": 20, "R": 2}[side] + j
        elapsed += {"live": 10, "first": 0, "second": -2}[run]
        delta = elapsed-3000
        costs = Counter()
        for i, phase in enumerate(("sync", "preparation", "native", "paint", "raster", "acceptance"), 1):
            costs["wall_"+phase] = 300+i*delta
            costs["cpu_"+phase] = 30+(i+1)*delta
            costs["overlap_"+phase] = (i+2)*(32-delta) if run == "live" else 0
        costs["wall_residual"] = elapsed-sum(v for k, v in costs.items() if k.startswith("wall_"))
        slot = dict(binding=b, playback=run != "live", tape=digest(tag), frames=[elapsed]*1000, missed=0,
                    identities=[1]*1000, costs=dict.fromkeys(range(1, 1001), costs) if mode == "on" else {})
        observed.append((key, pid, slot))
    return observed, bindings


class Controls(unittest.TestCase):
    def test_live_job_timeline(self):
        rows = journal()
        live = inspect(rows)
        playback = journal(True)
        copy = inspect(playback, replay=live)
        self.assertEqual(copy["tape"], live["tape"])
        off = [r[:6]+[None, r[7]] for r in rows if r[5] not in ("enter", "leave") or r[7] == ["preparation"]]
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
                                (3, 7, [1, 0, "ok", [[4, 51, 2]]]), (5, 7, [1, 0]),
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
        for data in (live, copy):
            stopped, stale = data["jobs"][2:4]
            self.assertEqual((stopped["result"], stopped["spans"]), ("stopped", None))
            self.assertEqual((stale["result"], stale["spans"]), ("ok", [[40, 42, 4]]))
        self.assertLess(live["jobs"][3]["finish"], live["jobs"][3]["cancel"])
        for kind, jid, field, value in [
                ("finish", 3, 1, "ok"), ("finish", 4, 1, "stopped"),
                ("receive", 3, 3, [[40, 42, 4]]), ("receive", 3, 3, []), ("receive", 4, 3, None),
                ("receive", 3, 2, "ok"), ("receive", 4, 2, "stopped"),
                ("decision", 3, 2, "stale"), ("decision", 4, 2, "cancelled"),
                ("decision", 4, 1, 1)]:
            for events, tape in ((rows, None), (playback, live)):
                if tape and kind == "finish":
                    continue
                args = next(r[-1] for r in events if r[5] == kind and r[-1][0] == jid)
                old, args[field] = args[field], value
                self.assertRaises(ValueError, inspect, events, replay=tape)
                args[field] = old
        empty = next(r[-1] for r in rows if r[5] == "receive" and r[-1][0] == 4)
        empty[3] = []
        self.assertEqual(inspect(rows)["jobs"][3]["outcome"], "stale")
        self.assertRaises(ValueError, inspect, playback, replay=inspect(rows))
        playback[1][-1][3][0][2] += 1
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
            self.assertEqual(frame["wall_residual"], 16)
            self.assertEqual(sum(v for k, v in frame.items() if k.startswith("cpu_")), 30)
        frame = data["costs"][500]
        self.assertEqual([frame[k] for k in ("wall_sync", "cpu_sync", "cpu_residual")], [4, 2, 8])
        self.assertEqual(inspect(journal(clamp_request=True))["pending"]["requested"], (1001, "prepaint"))
        self.assertIsNone(inspect(journal(prepaint_miss=True))["frames"][6])
        self.assertEqual(frame["overlap_native"], 10)

        def restamp(rows):
            rows.sort(key=lambda r: r[1])
            for i, row in enumerate(rows):
                row[0], row[2] = i, row[1] - (rows[i-1][1] if i else 0)
                row[6] = row[1] // 2

        def reject(rows, fault):
            restamp(rows)
            with self.assertRaises(ValueError, msg=fault):
                inspect(rows)

        for step, phase in ((500, "sync"), (503, "sync"), (503, "preparation"), (502, "sync")):
            rows = [r for r in journal() if not (r[3] == step and r[7] == [phase]
                                                and (step != 502 or r[1] < 50213))]
            reject(rows, f"missing ordinary {phase} at {step}")
        for phase, offset in (("sync", 14), ("preparation", 35)):
            rows = journal()
            for row in [r.copy() for r in rows if r[3] == 503 and r[7] == [phase]]:
                row[1] = 50300 + offset
                rows.append(row)
            reject(rows, f"duplicate {phase}")
        for fault in ("native dispatch", "sync after preparation"):
            rows = journal()
            for row in rows:
                if row[3] != 500:
                    continue
                if fault == "native dispatch":
                    if row[5] in ("request", "start"):
                        row[1] = 50021 if row[5] == "request" else 50022
                elif row[7] == ["sync"] or row[5] in ("request", "start"):
                    row[1] = 50036 + ("enter", "request", "leave", "start").index(row[5])
            reject(rows, fault)
        frame = data["costs"][502]
        self.assertEqual([frame[k] for k in ("wall_sync", "cpu_sync", "overlap_sync")], [13, 7, 5])
        self.assertEqual([frame[k] for k in ("wall_preparation", "cpu_preparation", "overlap_preparation")],
                         [2, 1, 0])
        self.assertEqual([frame[k] for k in ("wall_acceptance", "cpu_acceptance", "overlap_acceptance")],
                         [5, 3, 0])
        self.assertEqual([frame[k] for k in ("wall_residual", "cpu_residual", "overlap_residual")],
                         [20, 9, 12])
        self.assertEqual(frame["worker_overlap"], 17)
        self.assertEqual(data["jobs"][2]["child"], 4)
        self.assertNotIn("child", data["jobs"][3])
        # A worker can start and finish inside raster on different frames.
        rows = journal()
        for row in rows:
            if row[5] in ("start", "finish") and row[7][0] == 2:
                row[1], row[4] = 100*row[3] + 46, "paint"
        restamp(rows)
        self.assertEqual(inspect(rows)["jobs"][1]["execution"], 100)

        for phase in ("sync", "preparation", "native", "paint", "raster"):
            for replay in (None, data):
                rows = journal(replay is not None)
                events = [r for r in rows if r[3] == 502]
                if phase == "sync":
                    # Keep job 3's cancellation outside the enlarged sync.
                    next(r for r in events if r[5] == "cancel")[1] = 50210
                    next(r for r in events if r[5] == "enter")[1] = 50211
                    next(r for r in events if r[5] == "leave")[1] = 50223
                else:
                    # Wrap job 4's receipt and completion in the selected phase.
                    next(r for r in events if r[7] == [4] and r[5] == "cancel")[1] = 50223
                    enter, leave = [r for r in events if r[7] == ["preparation"]]
                    enter[1] = 50223
                    if phase in ("paint", "raster"):
                        leave[1] = 50224
                        next(r for r in events if r[5] == "paint")[1] = 50224
                        for row in events:
                            if 50225 <= row[1] <= 50237:
                                row[4] = "paint"
                    if phase in ("native", "raster"):
                        stage = "paint" if phase == "raster" else "prepaint"
                        for t, kind in ((50224, "enter"), (50238, "leave")):
                            rows.append([0, t, 0, 502, stage, kind, 0, [phase]])
                restamp(rows)
                with self.assertRaisesRegex(ValueError, f"foreground receipt during {phase}"):
                    inspect(rows, replay=replay)

        for end in (50222, 50236):
            rows = [r for r in journal() if not (r[1] == end and r[5] == "leave")]
            for i, row in enumerate(rows):
                row[0], row[2] = i, row[1] - (rows[i-1][1] if i else 0)
            self.assertRaises(ValueError, inspect, rows)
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
        for name, effect in (("PM", 17), ("UR", -17)):
            group = result["comparisons"][f"0-on-{name}-live"]
            for window in ("all", "first", "second"):
                delta = group[window][name]
                for i, phase in enumerate(("sync", "preparation", "native", "paint", "raster", "acceptance"), 1):
                    self.assertEqual(delta["wall_"+phase], i*effect)
                    self.assertEqual(delta["cpu_"+phase], (i+1)*effect)
                    self.assertEqual(delta["overlap_"+phase], -(i+2)*effect)
        self.assertEqual(result["comparisons"]["0-off-PM-live"]["all"]["PM"], {"elapsed": 17})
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
        # Feed all four orders/controls and their own replays through the
        # journal. Change only the first half's palette on one of eight tapes.
        tapes = {}
        for key, _, slot in observed[:24]:
            b = slot["binding"]
            palette = 74 if b == BASE else 73
            rows = journal(key[-1] != "live", palette, tails=True, extra=2 if b.side == "M" else 0)
            slot.update(inspect(rows, b, tapes.get(b)))
            if key[-1] == "live":
                tapes[b] = slot
        partial = report(observed, bindings)
        for run in ("live", "first", "second"):
            group = partial["comparisons"]["0-on-PM-"+run]
            self.assertEqual(group["ordinals"], list(range(500, 1000)))
            self.assertEqual(group["excluded"], {"miss": [6], "work": [i for i in range(500) if i != 6]})
            self.assertEqual(group["first"], dict.fromkeys(("PM", "MP", "PP", "MM")))
            self.assertEqual(group["second"]["PM"]["elapsed"], 2)
            self.assertEqual(partial["verdicts"]["on-PM-"+run], "inconclusive: empty")
            for j in (0, 1):
                stats = partial["sessions"][f"0-on-PM-{j}-{run}"]
                for window, p99, painted, missed in (("all", 70+2*j, 999, 1), ("first", 60, 499, 1),
                                                     ("second", 80+2*j, 500, 0)):
                    self.assertEqual(stats[window], dict(p99_ns=p99, painted=painted, missed=missed, late=0))
        self.assertEqual(population([None]*1000, 1000)["first"]["missed"], 500)
        self.assertEqual(verdict([([7, -7], [1, -2])]), "inconclusive: reversal")
        self.assertEqual(verdict([([7, 8], [1, -7])]), "inconclusive: drift")
        self.assertEqual(verdict([([8], [1]), ([-8], [1])]), "inconclusive: reversal")


if __name__ == "__main__":
    unittest.main()
