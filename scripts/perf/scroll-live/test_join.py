"""Full T139 schedule from synthetic event rows. No capture or app."""
from dataclasses import replace
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).parent))
from join import joined_report, joined_slots
from test_contrasts import expected_order, SOURCES
from test_timeline import BASE, journal, move_preparation, probes_off, restamp
from timeline import timeline


def binding(key):
    block, mode, pair, j, _ = key
    side = pair[j]
    source = "B" if side in "RU" else side
    return replace(BASE, launch=f"{block}-{mode}-{pair}-{j}", mode=mode, side=side,
                   source=SOURCES[source], binary={"P": "a", "M": "b", "B": "c"}[source]*64)


BINDINGS = {binding(k).launch: binding(k) for k in expected_order() if k[-1] == "live"}


def event(rows, kind, step):
    return next(r for r in rows if r[5] == kind and r[3] == step)


def recording(key, tapes):
    b = binding(key)
    block, mode, pair, j, run = key
    # Keep #152's first 24 recordings, including its p99 tails and empty half.
    original = block == 0 and mode == "on" and pair in ("PM", "MP", "PP", "MM")
    rows = journal(run != "live", palette=74 if b == BASE else 73, tails=original,
                   extra=2 if original and b.side == "M" else 0)
    if b.launch in ("1-on-PM-0", "1-off-PM-0"):
        move_preparation(rows, 22, 23)
    if b.side == "R":
        for row in rows:
            if row[5] == "painted":
                row[7][4] = 12
    if b.launch == "0-off-PM-0":
        event(rows, "painted", 200)[7][5] += 1
        event(rows, "receive", 501)[7][3][0][2] += 1
    if not original:
        factor = {"P": 3, "M": 7, "U": 8, "R": 4}[b.side] + j
        factor += {"live": 2, "first": 0, "second": 1}[run]
        for row in rows:
            row[1] *= factor
    restamp(rows)
    if mode == "off":
        rows = probes_off(rows)
    data = dict(rows=rows, count=len(rows), lost=0, samples_us=[0]*999, missed=1)
    if run == "live":
        # The synthetic producer records the digest independently of the join.
        tapes[b.launch] = timeline(b, **data)["tape"]
        return b, None, data
    return b, tapes[b.launch], data


def recordings():
    tapes = {}
    for pid, key in enumerate(expected_order(), 1):
        yield key, pid, *recording(key, tapes)


class Controls(unittest.TestCase):
    def test_live_job_join(self):
        result = joined_report(recordings(), BINDINGS)
        comparisons = result["comparisons"]
        self.assertEqual(len(result["sessions"]), 192)
        for key in expected_order():
            b = binding(key)
            stats = result["sessions"][b.launch + "-" + key[-1]]
            self.assertEqual("job_costs" in stats, b.mode == "on" and key[-1] == "live")
            self.assertEqual(stats["clamp"], dict(pending=5,
                             painted=[2, 20, 70, 83, 12 if b.side == "R" else 0, 92]))
            for window, painted, missed in (("all", 999, 1), ("first", 499, 1), ("second", 500, 0)):
                self.assertEqual((stats[window]["painted"], stats[window]["missed"]), (painted, missed))
        # Job 5 overlaps the last painted movement for 67 ns, then runs
        # outside it for 90 ns until clamp. No finish or CPU stamp exists.
        self.assertEqual(result["sessions"]["0-on-PM-0-live"]["job_costs"], dict(
            requests=5, outside_ns=155, overlap_ns=189,
            queue=dict(count=5, total_ns=13), execution=dict(count=4, total_ns=187),
            worker_cpu=dict(count=4, total_ns=94), receipt_delay=dict(count=4, total_ns=11),
            acceptance=dict(count=4, total_ns=11)))
        for run in ("live", "first", "second"):
            group = comparisons["0-on-PM-"+run]
            self.assertEqual(group["ordinals"], list(range(500, 1000)))
            self.assertEqual(group["excluded"], {"miss": [6], "work": [i for i in range(500) if i != 6]})
            self.assertEqual(group["first"], dict.fromkeys(("PM", "MP", "PP", "MM")))
            self.assertEqual(group["second"]["PM"]["elapsed"], 2)
            self.assertEqual(result["verdicts"]["on-PM-"+run], "inconclusive: empty")
            for j in (0, 1):
                stats = result["sessions"][f"0-on-PM-{j}-{run}"]
                for window, p99, painted, missed in (("all", 70+2*j, 999, 1), ("first", 60, 499, 1),
                                                     ("second", 80+2*j, 500, 0)):
                    self.assertEqual(stats[window], dict(p99_ns=p99, painted=painted, missed=missed, late=0))

            # Step 502 changes work across recordings, but stays matched on
            # each own replay. Ordinals in the report are zero based.
            for name, effect, work in (("1-on-PM", 4, [501]), ("1-on-UR", -4, []),
                                       ("0-off-PM", 4, [199, 501]), ("1-off-PM", 4, [501]),
                                       ("1-off-UR", -4, [])):
                block, mode, pair = name.split("-")
                group = comparisons[name+"-"+run]
                self.assertEqual(group["excluded"], dict(miss=[6], work=work))
                self.assertEqual(group["ordinals"], [i for i in range(1000) if i != 6 and i not in work])
                control = -1 if block == "1" and run != "live" else 1
                a, b = pair
                for window in ("all", "first", "second"):
                    for p, scale in ((pair, effect+1), (b+a, effect-1), (a+a, control), (b+b, control)):
                        self.check_delta(group[window][p], mode, scale)
        for tag, b in BINDINGS.items():
            own = comparisons[tag+"-own"]
            self.assertEqual(own["ordinals"], [i for i in range(1000) if i != 6])
            self.assertEqual(own["excluded"], dict(miss=[6], work=[]))
            for window in ("all", "first", "second"):
                unchanged = tag.startswith("0-on-") and b.side in "PM"
                self.check_delta(own[window]["live_minus_first"], b.mode, 0 if unchanged else 2)
                self.check_delta(own[window]["second_minus_first"], b.mode, 0 if unchanged else 1)

    def test_live_job_join_pending_at_clamp(self):
        # A queued job has no measured queue delay. A finished job without
        # foreground receipt has execution and CPU, but no receipt delay.
        for state in ("queued", "finished"):
            with self.subTest(state=state):
                key, pid, b, loaded, data = next(recordings())
                rows = data["rows"]
                if state == "queued":
                    rows.remove(event(rows, "start", 1000))
                else:
                    rows.append([0, 100023, 0, 1000, "prepaint", "finish", 0, [5, "ok"]])
                restamp(rows)
                data["count"] = len(rows)
                _, _, slot = next(joined_slots([(key, pid, b, loaded, data)]))
                self.assertEqual(slot["clamp"]["pending"], 5)
                costs = slot["job_costs"]
                self.assertEqual(costs["receipt_delay"], dict(count=4, total_ns=11))
                self.assertEqual(costs["acceptance"], dict(count=4, total_ns=11))
                self.assertEqual(costs["outside_ns"], 65)
                if state == "queued":
                    self.assertEqual(costs["queue"], dict(count=4, total_ns=12))
                    self.assertEqual(costs["overlap_ns"], 122)
                else:
                    self.assertEqual(costs["execution"], dict(count=5, total_ns=197))
                    self.assertEqual(costs["worker_cpu"], dict(count=5, total_ns=99))
                    self.assertEqual(costs["overlap_ns"], 132)

    def check_delta(self, delta, mode, scale):
        if mode == "off":
            self.assertEqual(delta, {"elapsed": 60*scale})
            return
        self.assertEqual(delta["elapsed"], 60*scale)
        for phase, wall in (("sync", 4), ("preparation", 20), ("paint", 20), ("residual", 16)):
            self.assertEqual(delta["wall_"+phase], wall*scale)
            self.assertEqual(delta["cpu_"+phase], wall*scale//2)
            self.assertEqual(delta["overlap_"+phase], 0)

    def reject_at(self, prefix):
        def stream():
            yield from prefix
            self.fail("consumed another recording after bad evidence")
        with self.assertRaises(ValueError):
            joined_report(stream(), BINDINGS)

    def test_live_job_join_rejects_substitution(self):
        stream = recordings()
        first, other, replay = next(stream), next(stream), next(stream)
        key, pid, b, loaded, data = replay
        for change in (dict(source=SOURCES["M"]), dict(launch=other[2].launch)):
            self.reject_at([(first[0], first[1], replace(b, **change), None, first[4])])
        self.reject_at([first, other, (key, pid, b, loaded, {**data, "samples_us": [1]*999})])
        for kind, step, field, value in (
            ("request", 500, 2, 19), ("receive", 501, 3, [[23, 24, 5], [30, 40, 4]]),
            ("cancel", 502, 0, 4), ("decision", 502, 2, "stale"),
            ("invalidate", 501, 1, 0), ("painted", 502, 2, 69),
            ("painted", 502, 3, 74), ("painted", 502, 5, 93),
            ("painted", 1001, 5, 93), ("clamp", 1001, 0, 0),
        ):
            with self.subTest(kind=kind, step=step, field=field):
                args = event(data["rows"], kind, step)[7]
                old, args[field] = args[field], value
                self.reject_at([first, other, replay])
                args[field] = old
        stale = next(r[7] for r in data["rows"] if r[5] == "decision" and r[7][0] == 4)
        stale[2] = "accepted"
        self.reject_at([first, other, replay])
        stale[2] = "stale"
        # Move the gap delivery into dispatch, before ordinary prepaint.
        rows = journal(True, palette=74, tails=True)
        for row in rows:
            if row[3:5] == [501, "gap"]:
                row[1] += 34
                row[3:5] = [502, "dispatch"]
        for t, kind in ((50205, "enter"), (50206, "leave")):
            rows.append([0, t, 0, 502, "dispatch", kind, 0, ["sync"]])
        restamp(rows)
        self.reject_at([first, other, (key, pid, b, loaded, {**data, "rows": rows, "count": len(rows)})])
        move_preparation(data["rows"], 22, 23)
        self.reject_at([first, other, replay])

    def test_live_job_join_off_preparation(self):
        # Keep the loaded tape and paints intact. Move playback preparation
        # before job 4 cancellation and delivery, after job 3 invalidation.
        prefix = []
        for record in recordings():
            prefix.append(record)
            if record[0] == (0, "off", "PM", 0, "first"):
                break
        key, pid, b, loaded, data = prefix[-1]
        rows = data["rows"]
        boundaries = [r for r in rows if r[3] == 502 and r[7] == ["preparation"]]
        self.assertEqual([r[5] for r in boundaries], ["enter", "leave"])
        for row in boundaries:
            self.assertEqual(row[2], 0)
            self.assertIsNone(row[6])
            rows.remove(row)
        i = rows.index(event(rows, "invalidate", 502)) + 1
        rows[i:i] = boundaries
        data["rows"] = probes_off(rows)
        self.reject_at(prefix)

    def test_live_job_join_swapped_tapes(self):
        # PP has identical foreground events. Only the launch distinguishes
        # the two tapes, so checking the replayed events alone would pass.
        stream = recordings()
        prefix = [next(stream) for _ in range(14)]
        key, pid, b, loaded, data = next(stream)
        self.assertEqual(key, (0, "on", "PP", 0, "first"))
        swapped = next(stream)[3]
        self.assertNotEqual(loaded, swapped)
        self.reject_at(prefix + [(key, pid, b, swapped, data)])

    def test_live_job_join_borrowed_rows(self):
        stream = recordings()
        prefix = []
        for record in stream:
            prefix.append(record)
            if record[0] == (0, "on", "UR", 1, "first"):
                break
        event(prefix[-1][4]["rows"], "painted", 502)[7][4] = 11
        self.reject_at(prefix)


if __name__ == "__main__":
    unittest.main()
