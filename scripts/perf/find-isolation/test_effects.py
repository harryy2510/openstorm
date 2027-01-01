"""Synthetic sessions only. No driver, files, network or live clocks."""
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import effects as e
from sources import Invalid

HASHES = dict(C="c"*64, D="d"*64)
SAME = dict(C="c"*64, D="c"*64)
AXES = ("D-C", "Y-X", "2-1")
COSTS = {"first_hit_us", "metadata_us", "open_read_us", "slice_match_us",
         "elapsed_us", "thread_cpu_us", "process_cpu_us", "open_total_us",
         "initial_read_total_us", "eof_check_total_us"}
OPERATIONS = ("metadata", "open", "initial_read", "eof_check")
VISIT = tuple(f"{op}_{clock}_ns" for op in OPERATIONS for clock in ("elapsed", "user", "system"))


def high(p, axis):
    return {"D-C": p["app"] == "D", "Y-X": p["location"] == "Y",
            "2-1": p["position"] == 2}[axis]


def slots():
    values = []
    for i, p in enumerate(e.PLAN):
        costs = dict.fromkeys(COSTS, 10_000)
        costs.update(open_read_us=30_000, first_hit_us=60_000, elapsed_us=70_000)
        rows = [dict.fromkeys(VISIT, 1000) for _ in e.IDS] if p["mode"] == "on" else []
        sidecar = dict(pid=i+1, ids=e.IDS.copy(), visits=rows, callback_return_ns=60_001_000)
        values.append(dict(p, index=i, costs=costs, sidecar=sidecar))
    return values


def inject(values, amount):
    for p in values:
        delta = amount(p)
        for key in ("first_hit_us", "open_total_us", "open_read_us", "elapsed_us"):
            p["costs"][key] += delta
        p["sidecar"]["callback_return_ns"] += delta*1000
        if p["mode"] == "on":
            p["sidecar"]["visits"][0]["open_elapsed_ns"] += delta*10


class Effects(unittest.TestCase):
    def assert_effects(self, metrics, axis, expected):
        self.assertEqual(metrics.keys(), expected.keys())
        for key, delta in expected.items():
            metric = metrics[key]
            sign = (delta > 0) - (delta < 0)
            self.assertEqual(metric["signs"], {a: sign if a == axis else 0 for a in AXES})
            self.assertEqual(len(metric["blocks"]), 2)
            for block in metric["blocks"]:
                self.assertEqual(block["spread"], 0)
                self.assertEqual(set(block["controls"]), {"CCXY", "CCYX", "DDXY", "DDYX"})
                self.assertEqual(set(block["deltas"]), set(AXES))
                for name, strata in block["deltas"].items():
                    self.assertEqual(len(strata), 4)
                    self.assertEqual(set(strata.values()), {delta if name == axis else 0})

    def test_isolated_session_effect(self):
        order = ["CDXY", "CDYX", "CCXY", "CCYX", "DDXY", "DDYX", "DCXY", "DCYX"]
        self.assertEqual([(p["block"], p["mode"]) for p in e.PLAN[::16]],
                         [(1, "off"), (1, "on"), (2, "on"), (2, "off")])
        for offset in range(0, 64, 16):
            expected = order if offset < 32 else order[::-1]
            for i, pair in enumerate(expected):
                for pos in range(2):
                    p = e.PLAN[offset + 2*i + pos]
                    self.assertEqual((p["apps"]+p["paths"], p["position"], p["app"], p["location"]),
                                     (pair, pos+1, pair[pos], pair[2+pos]))
        # Keep all 64 actual slots. Shorten only the matched prefix for the
        # matrix of effects. The full prefix passes through report below.
        with patch.object(e, "IDS", e.IDS[:2]):
            for axis in AXES:
                for sign in (-1, 1):
                    values = slots()
                    inject(values, lambda p: 20*sign*high(p, axis))
                    stages = dict(thread_cpu_us=-7, process_cpu_us=13, metadata_us=3,
                                  slice_match_us=-3, initial_read_total_us=5, eof_check_total_us=-5)
                    for p in values:
                        for key, delta in stages.items():
                            p["costs"][key] += delta*high(p, axis)
                    result = e.report(values, HASHES)
                    self.assertEqual(result["assessment"]["matched_ordinals"], {"open": [1]})
                    expected = dict(stages, first_hit_us=20*sign, open_total_us=20*sign,
                                    open_read_us=20*sign, elapsed_us=20*sign,
                                    callback_return_ns=20_000*sign, mixed_stream_us=0)
                    for mode in ("off", "on"):
                        self.assertEqual(result["assessment"][mode], {axis: sign})
                        totals = dict.fromkeys(VISIT, 0) if mode == "on" else {}
                        if mode == "on":
                            totals["open_elapsed_ns"] = 200*sign
                        self.assert_effects(result["sessions"][mode], axis, expected | totals)
                    same = e.report(values, SAME)
                    self.assertTrue(same["same_build"])
                    self.assertEqual(same["assessment"]["outcome"],
                                     "inconclusive" if axis == "D-C" else "repeated excess")

    def test_isolated_session_effect_ambiguity(self):
        with patch.object(e, "IDS", e.IDS[:2]):
            for change in (
                lambda p: 0,
                lambda p: 20*(p["mode"] == "on")*high(p, "D-C"),
                lambda p: 20*(p["mode"] == "off")*high(p, "D-C"),
                lambda p: 20*high(p, "D-C")*(1 if p["block"] == 1 else -1),
                lambda p: 20*high(p, "D-C")*(1 if p["position"] == 1 else -1),
                lambda p: 20*high(p, "D-C")*(1 if p["location"] == "Y" else -1),
                lambda p: 20*high(p, "D-C")*(1 if p["mode"] == "on" else -1),
                lambda p: 20*(high(p, "D-C")+high(p, "Y-X")),
                # Every cell has a same-build observation 20 above its other
                # observation. The build delta equals, never exceeds, spread.
                lambda p: 20*(high(p, "D-C")+(p["apps"] in ("CC", "DD"))),
            ):
                values = slots()
                inject(values, change)
                result = e.report(values, HASHES)
                self.assertEqual(result["assessment"]["outcome"], "inconclusive")
            for mode in e.MODES:
                for block in result["sessions"][mode]["first_hit_us"]["blocks"]:
                    self.assertEqual(block["spread"], 20)
                    self.assertEqual(set(block["deltas"]["D-C"].values()), {20})
            for key in ("open_total_us", "first_hit_us"):
                values = slots()
                inject(values, lambda p: 20*high(p, "D-C"))
                for p in values:
                    p["costs"][key] -= 40*high(p, "D-C")
                self.assertEqual(e.report(values, HASHES)["assessment"]["outcome"], "inconclusive")

    def test_isolated_visit_effect(self):
        values = slots()
        self.assertEqual(len(e.IDS), 2501)
        inject(values, lambda p: 20*high(p, "Y-X"))
        # Different magnitudes on each operation and component, opposite
        # signed CPU changes, with a second affected visit only for open.
        for p in values:
            if p["mode"] == "on" and high(p, "Y-X"):
                rows = p["sidecar"]["visits"]
                for i, key in enumerate(VISIT, 1):
                    rows[-1][key] += -i if key.endswith("_user_ns") else i
        result = e.report(values, HASHES)
        first, *middle, last = result["on_visits"]
        self.assertEqual((last["ordinal"], last["id"]), (2501, 10250))
        initial = dict.fromkeys(VISIT, 0)
        initial["open_elapsed_ns"] = 200
        self.assert_effects(first["metrics"], "Y-X", initial)
        self.assertEqual(len(middle), 2499)
        zero = dict.fromkeys(VISIT, 0)
        for visit in middle:
            self.assert_effects(visit["metrics"], "Y-X", zero)
        final = {key: -i if key.endswith("_user_ns") else i for i, key in enumerate(VISIT, 1)}
        self.assert_effects(last["metrics"], "Y-X", final)
        totals = {key: initial[key] + final[key] for key in VISIT}
        session = dict.fromkeys(COSTS, 0)
        session.update(first_hit_us=20, open_total_us=20, open_read_us=20, elapsed_us=20,
                       callback_return_ns=20_000, mixed_stream_us=0)
        self.assert_effects(result["sessions"]["off"], "Y-X", session)
        self.assert_effects(result["sessions"]["on"], "Y-X", session | totals)
        self.assertEqual(result["assessment"]["matched_ordinals"],
                         {op: [1, 2501] if op == "open" else [2501] for op in OPERATIONS})

    def test_isolated_visit_effect_changes_ordinal(self):
        with patch.object(e, "IDS", e.IDS[:2]):
            values = slots()
            inject(values, lambda p: 20*high(p, "D-C"))
            for p in values:
                if p["mode"] == "on" and p["block"] == 2 and p["app"] == "D":
                    a, b = p["sidecar"]["visits"]
                    a["open_elapsed_ns"] -= 200
                    b["open_elapsed_ns"] += 200
            result = e.report(values, HASHES)
            for mode in ("off", "on"):
                self.assertEqual(result["assessment"][mode], {"D-C": 1})
            self.assertEqual(result["sessions"]["on"]["open_elapsed_ns"]["signs"]["D-C"], 1)
            for visit, deltas in zip(result["on_visits"], ((200, 0), (0, 200)), strict=True):
                metric = visit["metrics"]["open_elapsed_ns"]
                self.assertEqual(metric["signs"]["D-C"], 0)
                self.assertEqual([set(b["deltas"]["D-C"].values()) for b in metric["blocks"]],
                                 [{d} for d in deltas])
            self.assertEqual(result["assessment"]["outcome"], "inconclusive")

    def test_isolated_visit_effect_reversals(self):
        with patch.object(e, "IDS", e.IDS[:2]):
            for reversal in ("session", "sum", "order", "block", "spread"):
                values = slots()
                inject(values, lambda p: 20*high(p, "D-C") * (
                    -1 if reversal == "session" and p["block"] == 2 else 1))
                for p in values:
                    if p["mode"] == "off":
                        continue
                    a, b = p["sidecar"]["visits"]
                    delta = 200*high(p, "D-C")
                    if reversal == "session":
                        # T137 pattern: repeatable visit differences despite
                        # session reversals. Neither supports attribution.
                        a["open_elapsed_ns"] = 1000+delta
                        b["initial_read_elapsed_ns"] -= delta
                    elif reversal == "sum":
                        b["open_elapsed_ns"] -= delta
                    elif reversal == "spread" and p["apps"] in ("CC", "DD"):
                        a["open_elapsed_ns"] += 200
                    elif ((reversal == "order" and p["position"] == 2)
                          or (reversal == "block" and p["block"] == 2)):
                        a["open_elapsed_ns"] -= 2*delta
                result = e.report(values, HASHES)
                self.assertEqual(result["assessment"]["outcome"], "inconclusive")
                metric = result["on_visits"][0]["metrics"]["open_elapsed_ns"]
                self.assertEqual(metric["signs"]["D-C"], int(reversal in ("session", "sum")))
                if reversal == "spread":
                    self.assertEqual([b["spread"] for b in metric["blocks"]], [200, 200])

    def test_isolated_visit_effect_missing(self):
        with patch.object(e, "IDS", e.IDS[:2]):
            values = slots()
            for bad in (values[:-1], values[::-1], values[32:]+values[:32],
                        [values[1], *values[1:]], [dict(values[0], location="Y"), *values[1:]]):
                with self.assertRaises(Invalid):
                    e.report(bad, HASHES)
            for corrupt in (lambda s: s["sidecar"]["ids"].reverse(),
                            lambda s: s["sidecar"]["visits"].pop(),
                            lambda s: s["sidecar"]["visits"][0].pop("open_user_ns"),
                            lambda s: s["sidecar"]["visits"][0].update(open_user_ns=True),
                            lambda s: s["sidecar"].update(pid=1),
                            lambda s: s["costs"].pop("open_total_us")):
                values = slots()
                corrupt(values[16])
                with self.assertRaises(Invalid):
                    e.report(values, HASHES)
            values = slots()
            values[0]["sidecar"]["visits"] = values[16]["sidecar"]["visits"]
            with self.assertRaises(Invalid):
                e.report(values, HASHES)


if __name__ == "__main__":
    unittest.main()
