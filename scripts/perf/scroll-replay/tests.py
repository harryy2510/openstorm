"""Negative controls use the same acceptance and comparison paths as Mac slots."""
from copy import deepcopy
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).parent))
import replay as r


class Controls(unittest.TestCase):
    rows = [[[1, 0, 0, 0, 0, 50], 0, [[2, 4, 3]]],
            [[2, 4, 0, 0, 20, 70], 8, [[22, 23, 5], [30, 40, 4]]],
            [[3, 8, 1, 0, 50, 90], 1001, [[60, 75, 0]]]]
    paints = [[0, 1, 0, 50, 3], [7, 1, 0, 50, 2], [8, 2, 20, 70, 5],
              [1000, 2, 20, 70, 9], [1001, 3, 50, 90, 7]]

    def test_record_scroll_delivery(self):
        r.record_scroll_delivery(self.rows, 90)
        for field, ix, value in [(0, 0, 3), (0, 1, 8), (0, 2, 1), (0, 3, 1),
                                 (0, 4, 23), (0, 5, 95), (2, 0, [21, 33, 0]),
                                 (2, 1, [30, 30, 3]), (2, 1, [30, 42, 22])]:
            bad = deepcopy(self.rows)
            bad[1][field][ix] = value
            self.assertRaises(ValueError, r.record_scroll_delivery, bad, 90)
        for bad in ([], self.rows[:-1], self.rows*335, self.rows[::-1]):
            self.assertRaises(ValueError, r.record_scroll_delivery, bad, 90)

    def test_replay_scroll_delivery(self):
        def replay(rows, paints):
            r.replay_scroll_delivery(rows, paints, self.rows, self.paints)
        replay(self.rows, self.paints)
        shifted = deepcopy(self.rows)
        shifted[1][1] -= 1
        for rows in (shifted, self.rows[:-1], self.rows*2, self.rows[::-1]):
            self.assertRaises(ValueError, replay, rows, self.paints)
        for i in range(5):
            paints = deepcopy(self.paints)
            paints[2][i] += 1
            self.assertRaises(ValueError, replay, self.rows, paints)
            if i in (1, 2, 3):
                self.assertRaises(ValueError, r.replay_scroll_delivery, self.rows, paints, self.rows, paints)
        events = r.events_by_step(self.rows)
        self.assertEqual(events[3:8], [[[], [False]], [[], []], [[], []], [[], []], [[True, False], []]])
        self.assertEqual(events[-1], [[True], []])

    def test_scroll_isolation_slots(self):
        workflow = (r.HERE.parents[2] / ".github/workflows/scroll-replay.yml").read_text()
        for rule in ("types: [opened]", "branches: [main]", "github.run_attempt == 1",
                     "github.repository == 'harryy2510/openstorm'",
                     "github.event.pull_request.head.repo.full_name == github.repository",
                     "github.head_ref == 'agent/T134-scroll-replay'"):
            self.assertIn(rule, workflow)
        r.guard(r.GUARD)
        for i in range(len(r.GUARD)):
            self.assertRaises(ValueError, r.guard, r.GUARD[:i]+["bad"]+r.GUARD[i+1:])
        pins = dict(B="b", P="p", M="m", fixture="f")
        order = [dict(tag="capture", side="P", pid=1, mode="on", hashes=pins)]
        hashes = dict(pins, tape="t")
        order.extend(dict(tag=t, side=s, pid=i+2, mode=t.split("-")[1], hashes=hashes)
                     for i, (t, s) in enumerate(r.plan()))
        r.journal(order, hashes)
        for bad in (order[:-1], order[::-1], order[:1]+order[:-1]):
            self.assertRaises(ValueError, r.journal, bad, hashes)
        for k in order[-1]:
            self.assertRaises(ValueError, r.journal, order[:-1]+[order[-1] | {k: 1}], hashes)

    def test_scroll_isolation_canvas(self):
        bounds = [12, 24, 800, 550, 2]
        def span(i):
            return [i*10, min(i*10+36, 10001)]
        step = dict(native=[[0]*32]*2, details=[[0]*17]*2, events=[[], []], palette=[0,0],
                    clock_reads=0, gap_jobs=[0,0], jobs=[0,0], phase_cpu=[0]*3, phases_ns=[0]*3,
                    elapsed_ns=1000, residual_ns=1000, cpu=0, text=[0,0], gutter=[0,0],
                    overlap=[[0,0]]*2, reused=0, bounds=bounds, canvas=[0,0])
        steps = [dict(step, index=i, before=span(i), after=span(i+1),
                      mounts=[[bounds, span(i)], [bounds, span(i+1)]]) for i in range(1000)]
        data = dict(enabled=False, overflow=False, steps=steps, clamp=span(1000),
                    terminal=[bounds, [[bounds, span(1000)]]], selection=[23,0],
                    borrowed=0, paints=[[i] for i in range(1002)])
        def inspect():
            return r.inspect(data, dict(samples_us=[1]*1000, missed=0), "U", bounds, False, self.rows)
        movements = inspect()
        self.assertEqual(movements[0][1], {"elapsed": 1000})
        self.assertEqual(r.slot_stats(movements)["all"],
                         dict(painted=1000, missed=0, p99_ns=1000, late=0))
        self.assertRaises(ValueError, r.slot_stats, movements + [movements[-1]])
        for change in (dict(mounts=[]), dict(after=[10, 47]), dict(bounds=[12,24,800,576,2]),
                       dict(bounds=[12,24,800,579,2]), dict(details=[[1]*17]*2), dict(clock_reads=1)):
            original = steps[1]
            steps[1] = original | change
            self.assertRaises(ValueError, inspect)
            steps[1] = original
        data["borrowed"] = 1
        self.assertRaises(ValueError, inspect)

    def test_replay_scroll_pairs(self):
        def series(scale, enabled):
            lane = [1, 99, 90, 1, 85, 82, 1, 80, 75, 1, 5, 4, 1, 40, 30,
                    1, 20, 10, 1, 9, 3, 0, 0, 1, 0, 0, 1, 0, 0, 0, 0, 4]
            details = [1, 10, 7, 2, 10, 7, 1, 15, 11, 1, 20, 12, 42, 4, 1, 9, 8]
            for a, end in [(lane, 21), (details, 12)]:
                for i in range(end):
                    if i % 3:
                        a[i] *= scale
            step = dict(native=[lane]*2, details=[details]*2, events=[[], []], gap_jobs=[0,0],
                        jobs=[0,0], palette=[0, int(enabled)], canvas=[800,550], overlap=[], text=[1,0],
                        gutter=[1,0], phases_ns=[10*scale,220*scale,90*scale],
                        phase_cpu=[6*scale,200*scale,50*scale], residual_cpu=10*scale)
            def row(ms):
                elapsed = (ms+scale)*1_000_000
                return r.syntax.enrich(dict(step, elapsed_ns=elapsed, residual_ns=elapsed-320*scale,
                    state="late" if ms+scale > 8 else "on_time"), enabled)
            return [row(3)]*490+[row(7)]*10+[row(4)]*480+[row(9)]*20

        for enabled in (False, True):
            low, mid, high = [series(i, enabled) for i in (1, 2, 3)]
            for a, b in ("PM", "UR"):
                slots = {a+b: [low, high], b+a: [high, low], a+a: [mid, low], b+b: [mid, high]}
                report, effects = r.replay_scroll_pairs(slots, a+b)
                self.assertEqual(effects, [[2000000, 2000000, -1000000, 1000000]]*3)
                for name, p99, late in (("first", 10, 10), ("second", 12, 20), ("all", 12, 30)):
                    group = report[name][b+a]
                    self.assertEqual(group["candidate"], dict(p99_ns=p99*1000000, late=late))
                    delta = group["delta_ns"]
                    if enabled:
                        for unit, nums in (("wall", [20, 44, 144, 36]), ("cpu", [12, 40, 88, 12])):
                            self.assertEqual([delta[unit+"_"+k] for k in ("sync","preparation","paint","raster")], nums)
                            self.assertEqual(sum(v for k,v in delta.items() if k.startswith(unit+"_")),
                                             2000000 if unit == "wall" else 532)
                    else:
                        self.assertEqual(delta, {"elapsed": 2000000})
                self.assertEqual(report["verdict"], "positive")
                if enabled:
                    candidate = high.copy()
                    candidate[500] = (high[500][0], {}, "miss")
                    for i in range(980, 1000):
                        work, metrics, state = high[i]
                        candidate[i] = (work | {"body_runs": 99}, metrics, state)
                    changed, _ = r.replay_scroll_pairs(slots | {b+a: [candidate, low]}, a+b)
                    full, partner = changed["slots"][b+a]
                    self.assertEqual(full, {
                        "first": dict(painted=500, missed=0, late=10, p99_ns=10000000),
                        "second": dict(painted=499, missed=1, late=20, p99_ns=12000000),
                        "all": dict(painted=999, missed=1, late=30, p99_ns=12000000)})
                    self.assertEqual(partner["all"], dict(painted=1000, missed=0, late=20, p99_ns=10000000))
                    for match in (changed["common"], changed["pairs"][b+a]):
                        self.assertEqual(match["excluded"], {"body_runs": list(range(980, 1000)), "miss": [500]})
                        self.assertEqual(len(match["ordinals"]), 979)
                    self.assertEqual(changed["second"][b+a]["candidate"], dict(late=0, p99_ns=7000000))
                    self.assertEqual(changed["all"][b+a]["candidate"], dict(late=10, p99_ns=10000000))
                    self.assertEqual(changed["pairs"][b+a]["paired"], changed["all"][b+a])
                    self.assertEqual(changed["pairs"][a+b]["paired"]["candidate"]["late"], 30)
                slots[b+a] = [low, high]
                self.assertIn("reversal", r.replay_scroll_pairs(slots, a+b)[0]["verdict"])
                slots[b+a] = [high, low]
                slots[a+a] = [low, high]
                self.assertIn("variation", r.replay_scroll_pairs(slots, a+b)[0]["verdict"])
                slots[a+a] = [low, [(low[0][0], {}, "miss")]*500 + low[500:]]
                empty, _ = r.replay_scroll_pairs(slots, a+b)
                self.assertIn("empty", empty["verdict"])
                self.assertEqual(empty["slots"][a+a][1]["first"],
                                 dict(painted=0, missed=500, late=0, p99_ns=None))
                self.assertEqual(empty["common"]["excluded"]["miss"], list(range(500)))


if __name__ == "__main__":
    unittest.main()
