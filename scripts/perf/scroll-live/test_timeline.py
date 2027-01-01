"""Synthetic controls for agent-scripts. No app, replay process or capture."""
from dataclasses import replace
from itertools import product
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).parent))
from timeline import Binding, timeline

BASE = Binding("0-on-PM-0", "ba6a1ebdb4ee1a5004bdf2d34a7d1157adb37705",
               "P", "on", "a"*64, "d"*64, 100, (0, 0, 800, 550, 2))
OFF = replace(BASE, mode="off")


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


def inspect(rows, binding=BASE, replay=None, lost=0, missed=1):
    return timeline(binding, rows, count=len(rows), lost=lost, samples_us=[0]*(1000-missed),
                    missed=missed, replay=replay)


def restamp(rows):
    rows.sort(key=lambda r: r[1])
    for i, row in enumerate(rows):
        row[0], row[2] = i, row[1] - (rows[i-1][1] if i else 0)
        row[6] = row[1] // 2


def move_preparation(rows, start, end):
    enter, leave = [r for r in rows if r[3] == 502 and r[7] == ["preparation"]]
    enter[1], leave[1] = 50200 + start, 50200 + end
    restamp(rows)
    return rows


def probes_off(rows):
    # Preparation only reserves a sequence position. Reuse the preceding stamp.
    off = []
    for row in rows:
        if row[5] in ("enter", "leave") and row[7] != ["preparation"]:
            continue
        prev = off[-1][1] if off else 0
        t = prev if row[7] == ["preparation"] else row[1]
        off.append([len(off), t, t-prev, *row[3:6], None, row[7]])
    return off


class Controls(unittest.TestCase):
    def test_live_job_timeline_prepared_coverage(self):
        old, new = [2, 20, 70], [5, 50, 100]
        for binding, case in product((BASE, OFF), ("before", "after", "miss")):
            missed = 2 if case == "miss" else 1
            live = None
            for playback in (False, True):
                rows = journal(playback)
                frame, clamp = [r for r in rows if r[3] >= 1000 and r[5] == "painted"]
                clamp[7][:3] = new
                rows[-1][7] = [0]
                # Stable ties put finish after preparation leave at +35.
                events = [(35, "finish", [5, "ok"]),
                          (36, "receive", [5, 2, "ok", [[51, 52, 4]]]),
                          (37, "decision", [5, 2, "accepted", False]),
                          (38, "enter", ["sync"]), (39, "leave", ["sync"]),
                          (39, "invalidate", [5, 1])]
                if case == "before":
                    enter = next(r for r in rows if r[3] == 1000 and r[7] == ["preparation"])
                    enter[1] = 100020
                for offset, kind, args in events:
                    if playback and kind == "finish":
                        continue
                    t = 100000 + offset - (20 if case == "before" else 0)
                    rows.append([0, t, 0, 1000, "prepaint", kind, 0, args])
                if case == "miss":
                    rows.remove(frame)
                    paint = next(r for r in rows if r[3] == 1000 and r[5] == "paint")
                    paint[5] = "miss"
                elif case != "after":
                    frame[7][:3] = new
                restamp(rows)
                if binding == OFF:
                    rows = probes_off(rows)
                with self.subTest(mode=binding.mode, case=case, playback=playback):
                    result = inspect(rows, binding, replay=live, missed=missed)
                    self.assertIsNone(result["pending"])
                    if case == "miss":
                        self.assertIsNone(result["frames"][-1])
                    else:
                        expected = frame[7][:3]
                        frame[7][:3] = new if case == "after" else old
                        with self.assertRaisesRegex(ValueError, "paint coverage"):
                            inspect(rows, binding, replay=live, missed=missed)
                        frame[7][:3] = expected
                    clamp[7][:3] = old
                    with self.assertRaisesRegex(ValueError, "paint coverage"):
                        inspect(rows, binding, replay=live, missed=missed)
                    clamp[7][:3] = new
                    if not playback:
                        live = result

    def test_live_job_off_order(self):
        def events(playback, shifted):
            rows = journal(playback)
            if shifted:
                move_preparation(rows, 22, 23)
            if playback:
                for row in rows:
                    row[1] *= 2
                    if row[3:5] == [502, "prepaint"]:
                        row[1] = 2 * 50210
            return probes_off(rows)

        live = [inspect(events(False, side), OFF) for side in (False, True)]
        first, second = live
        self.assertNotEqual(first["tape"], second["tape"])
        self.assertEqual([i for i, (a, b) in enumerate(zip(first["identities"], second["identities"]), 1)
                          if a != b], [502])
        paints = [[e for e in data["projection"] if e[2] == "painted"] for data in live]
        self.assertEqual(paints[0], paints[1])
        for side, recording in enumerate(live):
            playback = events(True, side)
            copy = inspect(playback, OFF, replay=recording)
            self.assertEqual(copy["frames"][501], 2 * recording["frames"][501])
            self.assertEqual(copy["tape"], recording["tape"])
            self.assertEqual(copy["identities"], recording["identities"])
            for data in (recording, copy):
                self.assertEqual(data["costs"], {})
                self.assertIsNone(data["outside"])
            self.assertRaises(ValueError, inspect, playback, OFF, replay=live[1-side])

    def test_live_job_off_boundaries(self):
        live = inspect(probes_off(journal()), OFF)
        for replay in (None, live):
            playback = replay is not None
            for start, end, fault in ((23, 24, "cancellation"), (24, 26, "receipt")):
                rows = move_preparation(journal(playback), start, end)
                with self.assertRaisesRegex(ValueError, f"foreground {fault} during preparation"):
                    inspect(probes_off(rows), OFF, replay=replay)

        # Check malformed live journals directly, with no replay digest to catch them.
        for copies in (0, 2):
            rows = journal()
            pair = [r for r in rows if r[3] == 503 and r[7] == ["preparation"]]
            rows[rows.index(pair[0]):rows.index(pair[1])+1] = pair * copies
            self.assertRaises(ValueError, inspect, probes_off(rows), OFF)
        for kind in ("enter", "leave"):
            rows = journal()
            rows.remove(next(r for r in rows if r[3] == 503 and r[5] == kind
                             and r[7] == ["preparation"]))
            self.assertRaises(ValueError, inspect, probes_off(rows), OFF)
        for offset in (20, 36):
            rows = journal()
            for row in rows:
                if row[3] == 500 and row[5] in ("request", "start"):
                    row[1] = 50000 + offset
            restamp(rows)
            self.assertRaises(ValueError, inspect, probes_off(rows), OFF)
        self.assertIsNone(inspect(probes_off(journal(prepaint_miss=True)), OFF)["frames"][6])
        rows = probes_off(journal())
        marker = next(r for r in rows if r[5] == "enter")
        marker[6] = 0
        self.assertRaises(ValueError, inspect, rows, OFF)
        marker[6] = None
        marker[7] = ["sync"]
        self.assertRaises(ValueError, inspect, rows, OFF)

    def test_live_job_timeline_preparation_order(self):
        live = inspect(journal())
        shifted = move_preparation(journal(True), 22, 23)
        self.assertRaises(ValueError, inspect, shifted, replay=live)

        other = inspect(move_preparation(journal(), 22, 23))
        self.assertRaises(ValueError, inspect, journal(True), replay=other)
        self.assertNotEqual(live["tape"], other["tape"])
        self.assertEqual([i for i, (a, b) in enumerate(zip(live["identities"], other["identities"]), 1)
                          if a != b], [502])
        for recording, playback in ((live, journal(True)), (other, shifted)):
            for row in playback:
                row[1] *= 2
            restamp(playback)
            copy = inspect(playback, replay=recording)
            self.assertEqual(copy["costs"][502]["wall_preparation"],
                             2 * recording["costs"][502]["wall_preparation"])
            self.assertEqual(copy["tape"], recording["tape"])
            self.assertEqual(copy["identities"], recording["identities"])

    def test_live_job_timeline(self):
        rows = journal()
        live = inspect(rows)
        playback = journal(True)
        copy = inspect(playback, replay=live)
        self.assertEqual(copy["tape"], live["tape"])
        self.assertEqual(inspect(probes_off(rows), OFF)["costs"], {})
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

        for replay in (None, data):
            # Stable ties put cancel before leave at +24, receipt outside at +25.
            rows = move_preparation(journal(replay is not None), 23, 24)
            with self.assertRaisesRegex(ValueError, "foreground cancellation during preparation"):
                inspect(rows, replay=replay)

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

                # Move cancellation inside the same phase, just before receipt.
                jid = 3 if phase == "sync" else 4
                cancel = next(r for r in events if r[5] == "cancel" and r[7] == [jid])
                receipt = next(r for r in events if r[5] == "receive" and r[7][0] == jid)
                cancel[1] = 50212 if jid == 3 else receipt[1]
                cancel[4] = receipt[4]
                restamp(rows)
                with self.assertRaisesRegex(ValueError, f"foreground cancellation during {phase}"):
                    inspect(rows, replay=replay)

        for end in (50222, 50236):
            rows = [r for r in journal() if not (r[1] == end and r[5] == "leave")]
            for i, row in enumerate(rows):
                row[0], row[2] = i, row[1] - (rows[i-1][1] if i else 0)
            self.assertRaises(ValueError, inspect, rows)
        self.assertEqual(data["outside"], 3 + 40 + 22 + 110)
        self.assertNotIn(7, data["costs"])
        self.assertNotIn("worker_cpu", data["pending"])


if __name__ == "__main__":
    unittest.main()
