"""Negative controls use the same acceptance and comparison paths as Mac slots."""
from copy import deepcopy
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch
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
        misses = set(range(1002)) - {p[0] for p in self.paints}
        def replay(rows, paints):
            r.replay_scroll_delivery(rows, paints, self.rows, self.paints, misses)
        replay(self.rows, self.paints)
        for bad in (self.paints[1:], self.paints[:-1], self.paints[:2]+self.paints[1:],
                    self.paints[:1]+self.paints[2:]):
            self.assertRaises(ValueError, replay, self.rows, bad)
        for index in (0, -1):
            bad = deepcopy(self.paints)
            bad[index][-1] += 1
            self.assertRaises(ValueError, replay, self.rows, bad)
        shifted = deepcopy(self.rows)
        shifted[1][1] -= 1
        for rows in (shifted, self.rows[:-1], self.rows*2, self.rows[::-1]):
            self.assertRaises(ValueError, replay, rows, self.paints)
        for i in range(5):
            paints = deepcopy(self.paints)
            paints[2][i] += 1
            self.assertRaises(ValueError, replay, self.rows, paints)
            if i in (1, 2, 3):
                self.assertRaises(ValueError, r.replay_scroll_delivery, self.rows, paints, self.rows, paints, misses)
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
            steps = r.reconcile(data, [[.001]*1000, 0], False)
            return r.inspect(data, steps, "U", bounds, False, self.rows)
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

    def test_replay_report_reconciles_before_matching(self):
        bounds = [12, 24, 800, 550, 2]
        events = r.events_by_step(self.rows)
        paints = [[i, 1, 0, 50, i+1] if i < 8 else [i, 2, 20, 70, i+1] for i in range(1001)]
        paints.append([1001, 3, 50, 90, 1002])

        def launch(tag, side, mode, hashes, seen, capture=None):
            pid = len(seen)+1
            seen.add(pid)
            with (r.OUT / "order.jsonl").open("a") as out:
                print(json.dumps(dict(tag=tag, side=side, mode=mode, hashes=hashes, pid=pid)), file=out)
            if capture is None:
                capture = self.rows, paints, bounds
                hashes["tape"] = r.reuse.digest(r.TAPE)
            enabled = mode == "on"
            candidate = tag == "0-on-MP-0"
            actual = paints.copy()
            steps, samples = [], []
            before = [0, 36]
            for i in range(1000):
                after = [(i+1)*10, min((i+1)*10+36, 10001)]
                n = after[1]-after[0]
                reused = int(enabled and side == "R" and i == 0)
                count = n-reused if enabled else 0
                lane, detail = [0]*32, [0]*17
                if enabled:
                    lane[0], lane[15], lane[21] = count, n, count-1
                    lane[3] = lane[6] = lane[12] = 1
                    detail[0] = detail[3] = detail[9] = detail[12] = detail[13] = 1
                body = detail.copy()
                if candidate and i >= 980:
                    body[13] = 99
                gap, jobs = events[i] if enabled else [[], []]
                def counts(flags):
                    return [flags.count(False), flags.count(True)]
                elapsed = 12000000 if i >= 980 else 4000000
                if candidate and i == 500:
                    elapsed = None
                    actual.pop(501)
                else:
                    samples.append(elapsed//1000)
                steps.append(dict(index=i, before=before, after=after, bounds=bounds,
                    mounts=[[bounds, before], [bounds, after]], native=[lane]*2, details=[body, detail],
                    events=[gap, jobs], gap_jobs=counts(gap), jobs=counts(jobs), clock_reads=6*enabled,
                    palette=[0, int(enabled)], canvas=[800,550] if enabled else [0,0],
                    phase_cpu=[0]*3, phases_ns=[0]*3, cpu=0, elapsed_ns=elapsed, residual_ns=elapsed,
                    text=[count,0], gutter=[count,0], overlap=[[0,0]]*2, reused=reused))
                before = after
            if tag == "1-on-MP-0":
                actual.pop(501)  # No D14 miss.
            if tag == "1-off-UR-0":
                actual[502] = actual[502][:-1] + [42]
            data = dict(enabled=enabled, overflow=False, steps=steps, clamp=before,
                        terminal=[bounds, [[bounds, before]]], selection=[int(side=="U"), int(side=="R")],
                        borrowed=int(side=="R"), paints=actual, delivery_sha256=hashes["tape"])
            return capture, data, dict(samples_us=samples, missed=1000-len(samples)), self.rows

        with TemporaryDirectory() as tmp, patch.object(r, "launch", launch), \
                patch.multiple(r, OUT=Path(tmp), FIXTURE=Path(tmp)/"fixture", TAPE=Path(tmp)/"tape"):
            r.FIXTURE.write_bytes(b"x"*90)
            r.TAPE.write_text(json.dumps(self.rows))
            (r.OUT / "builds.txt").write_text("a P\nb M\nc B")
            (r.OUT / "fixture.sha256").write_text(r.reuse.digest(r.FIXTURE))
            self.assertRaises(ValueError, r.run)
            def read(name):
                return json.loads((r.OUT / name).read_text())
            self.assertEqual(set(read("failures.json")), {"1-on-MP-0", "1-off-UR-0"})
            report = read("0-on-PM.comparison")
            full = report["slots"]["MP"][0]
            self.assertEqual(full, read("0-on-MP-0.timing"))
            self.assertEqual(full["all"], dict(painted=999, missed=1, late=20, p99_ns=12000000))
            self.assertEqual(full["second"], dict(painted=499, missed=1, late=20, p99_ns=12000000))
            self.assertEqual(report["common"]["excluded"], {"body_runs": list(range(980, 1000)), "miss": [500]})
            self.assertEqual(len(report["common"]["ordinals"]), 979)
            self.assertEqual(report["all"]["MP"]["candidate"], dict(late=0, p99_ns=4000000))
            for mode, contrast in (("on", "PM"), ("off", "UR")):
                bad = read(f"1-{mode}-{contrast}.comparison")
                self.assertIn("inconclusive", bad["verdict"])
                self.assertNotIn("common", bad)
                self.assertEqual(len(bad["slots"]), 4)
                for pair, launches in bad["slots"].items():
                    self.assertEqual(len(launches), 2)
                    for i, stats in enumerate(launches):
                        self.assertEqual(stats, read(f"1-{mode}-{pair}-{i}.timing"))
                        self.assertEqual(stats["all"], dict(painted=1000, missed=0, late=20, p99_ns=12000000))
                self.assertIn("inconclusive", read("summary.json")[contrast]["both"])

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
                no_reference, _ = r.replay_scroll_pairs(slots, a+b, {500})
                self.assertEqual(no_reference["common"]["excluded"], {"capture_miss": [500]})
                self.assertNotIn(500, no_reference["pairs"][a+b]["ordinals"])
                self.assertEqual(no_reference["slots"][a+b][0]["all"]["painted"], 1000)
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
