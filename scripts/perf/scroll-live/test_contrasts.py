"""Synthetic T139 slots. No journal, app, replay process or capture."""
from collections import Counter, namedtuple
from hashlib import sha256
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).parent))
from contrasts import population, report, schedule, verdict

Binding = namedtuple("Binding", "launch source side mode binary fixture size canvas")
SOURCES = dict(P="ba6a1ebdb4ee1a5004bdf2d34a7d1157adb37705",
               M="34f33c3cb494039d8cb5540dfd20314e9075aac1",
               B="294326bbce595180d01e0ad97c4cfcf3101b7e6d")


def expected_order():
    # Spell out both blocks independently of the production ordering logic.
    for block, modes, pairs, order in (
        (0, ("on", "off"), "PM MP PP MM UR RU UU RR",
         [(0, "live"), (1, "live"), (0, "first"), (1, "first"), (0, "second"), (1, "second")]),
        (1, ("off", "on"), "RR UU RU UR MM PP MP PM",
         [(0, "live"), (1, "live"), (1, "first"), (0, "first"), (1, "second"), (0, "second")]),
    ):
        for mode in modes:
            for pair in pairs.split():
                for j, run in order:
                    yield block, mode, pair, j, run


def launches():
    bindings, observed = {}, []
    for pid, key in enumerate(expected_order(), 1):
        block, mode, pair, j, run = key
        tag = f"{block}-{mode}-{pair}-{j}"
        side = pair[j]
        source = "B" if side in "RU" else side
        binary = {"P": "a", "M": "b", "B": "c"}[source]*64
        b = Binding(tag, SOURCES[source], side, mode, binary, "d"*64, 100, (0, 0, 800, 550, 2))
        if run == "live":
            bindings[tag] = b
        tape = sha256(tag.encode()).hexdigest()
        elapsed = 3000 + {"P": 0, "M": 16, "U": 20, "R": 2}[side] + j
        elapsed += {"live": 10, "first": 0, "second": -2}[run]
        delta = elapsed-3000
        costs = Counter()
        for i, phase in enumerate(("sync", "preparation", "native", "paint", "raster", "acceptance"), 1):
            costs["wall_"+phase] = 300+i*delta
            costs["cpu_"+phase] = 30+(i+1)*delta
            costs["overlap_"+phase] = (i+2)*(32-delta) if run == "live" else 0
        costs["wall_residual"] = elapsed-sum(v for k, v in costs.items() if k.startswith("wall_"))
        slot = dict(binding=b, playback=run != "live", tape=tape, frames=[elapsed]*1000, missed=0,
                    identities=[1]*1000, costs=dict.fromkeys(range(1, 1001), costs) if mode == "on" else {})
        observed.append((key, pid, slot))
    return observed, bindings


class Controls(unittest.TestCase):
    def test_live_job_contrasts(self):
        observed, bindings = launches()
        self.assertEqual(len(observed), 192)
        self.assertEqual(list(schedule()), list(expected_order()))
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
        self.assertIn("Live always precedes replay", result["limit"])
        for block in (0, 1):
            for mode in ("on", "off"):
                for run in ("live", "first", "second"):
                    control = -1 if block and run != "live" else 1
                    for pair, signs in (("PM", [17, 15]), ("UR", [-17, -19])):
                        group = result["comparisons"][f"{block}-{mode}-{pair}-{run}"]
                        a, b = pair
                        for window in ("all", "first", "second"):
                            values = [group[window][p] for p in (pair, b+a, a+a, b+b)]
                            self.assertEqual([v["elapsed"] for v in values], signs+[control]*2)
                            if mode == "on":
                                for v, sign in zip(values, signs+[control]*2):
                                    self.assertEqual(v["wall_preparation"], 2*sign)
                                    self.assertEqual(v["cpu_acceptance"], 7*sign)
                                    self.assertEqual(v["overlap_raster"], -7*sign if run == "live" else 0)
                            if mode == "off":
                                self.assertTrue(all(set(v) == {"elapsed"} for v in values))
        for tag in bindings:
            own = result["comparisons"][tag+"-own"]
            for window in ("all", "first", "second"):
                live, replay = own[window]["live_minus_first"], own[window]["second_minus_first"]
                self.assertEqual((live["elapsed"], replay["elapsed"]), (10, -2))
                if bindings[tag].mode == "on":
                    self.assertEqual((live["wall_native"], replay["wall_native"]), (30, -6))
                    self.assertEqual((live["cpu_paint"], replay["cpu_paint"]), (50, -10))
                else:
                    self.assertEqual((live, replay), ({"elapsed": 10}, {"elapsed": -2}))

    def test_live_job_contrasts_reject_switches(self):
        observed, bindings = launches()
        slot = observed[0][2]
        saved = slot["binding"]
        slot["binding"] = observed[1][2]["binding"]
        self.assertRaises(ValueError, report, observed, bindings)
        slot["binding"] = saved
        self.assertRaises(ValueError, report, observed, {**bindings, saved.launch: saved._replace(binary="f"*64)})
        other = observed[1][2]["binding"]
        for change in (dict(source=SOURCES["M"]), dict(binary="e"*64), dict(fixture="e"*64),
                       dict(size=101), dict(canvas=(1, 0, 800, 550, 2)), dict(mode="off"),
                       dict(launch=other.launch), dict(side="M"),
                       dict(side="M", source=other.source, binary=other.binary)):
            with self.subTest(**change):
                # Keep the capture and both replays consistent with the expected binding.
                switched = saved._replace(**change)
                records = observed.copy()
                for index in (0, 2, 4):
                    key, pid, record = observed[index]
                    records[index] = (key, pid, {**record, "binding": switched})
                self.assertRaises(ValueError, report, records, {**bindings, saved.launch: switched})
        observed[48][2]["costs"] = slot["costs"]
        self.assertRaises(ValueError, report, observed, bindings)
        observed[48][2]["costs"] = {}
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
        compact = report(observed, bindings)
        group = compact["comparisons"]["0-on-PM-live"]
        self.assertEqual(group["ordinals"], [])
        self.assertEqual(group["excluded"], {"unknown_location": list(range(1000))})
        unknown = compact["sessions"]["0-on-PM-0-live"]
        self.assertIsNone(unknown["first"])
        self.assertIsNone(unknown["second"])
        self.assertEqual(unknown["all"]["missed"], 1)
        slot.update(frames=[8_333_999]*500 + [8_334_000]*500, missed=0, identities=[2]*1000)
        empty = report(observed, bindings)
        self.assertEqual(empty["verdicts"]["on-PM-live"], "inconclusive: empty")
        self.assertEqual(empty["comparisons"]["0-on-PM-live"]["ordinals"], [])
        stats = empty["sessions"]["0-on-PM-0-live"]
        self.assertEqual([stats[k]["late"] for k in ("all", "first", "second")], [500, 0, 500])
        self.assertEqual(stats["all"]["p99_ns"], 8_334_000)
        self.assertEqual(stats["first"]["p99_ns"], 8_333_999)
        self.assertEqual(stats["second"]["p99_ns"], 8_334_000)

    def test_live_job_contrasts_matching(self):
        observed, bindings = launches()
        # One tape differs only in the first half's palette, with equal run counts.
        for _, _, slot in observed[:24]:
            b = slot["binding"]
            palette = (74, 83) if b.launch == "0-on-PM-0" else (73, 83)
            slot["identities"] = [palette]*500 + [(83, 91)]*500
            extra = 2 if b.side == "M" else 0
            slot["frames"] = [60]*500 + [60+extra]*480 + [70+extra]*12 + [80+extra]*8
            slot["frames"][6] = None
            slot["missed"] = 1
            del slot["costs"][7]
        # Reverse M minus P in one block. Let a UU control equal the smaller
        # R minus U effect in the other block. Exercise both via report().
        for key, _, slot in observed:
            if key == (1, "off", "PM", 1, "live"):
                slot["frames"] = [2993]*1000
            if key == (0, "off", "UU", 1, "live"):
                slot["frames"] = [3013]*1000
        partial = report(observed, bindings)
        self.assertEqual(partial["verdicts"]["off-PM-live"], "inconclusive: reversal")
        self.assertEqual(partial["verdicts"]["off-UR-live"], "inconclusive: drift")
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
