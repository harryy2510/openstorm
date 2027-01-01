"""Synthetic T167 projections. No capture."""
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import contrasts as c
from sources import Invalid

GROUPS = [(1, "off", "ES EE SS SE"), (1, "on", "ES EE SS SE"),
          (2, "on", "SE SS EE ES"), (2, "off", "SE SS EE ES")]
POSITIONS = [(1, 1, "candidate"), (1, 2, "baseline"), (2, 1, "baseline"),
             (2, 2, "candidate"), (3, 1, "candidate"), (3, 2, "baseline")]
PLAN = [dict(block=b, mode=m, order=order, condition=condition, member=j)
        for b, m, orders in GROUPS for order in orders.split()
        for j, condition in enumerate(order, 1)]
CLOCKS = [op+"_"+clock+"_ns" for op in ("metadata", "open", "initial_read", "eof_check")
          for clock in ("elapsed", "user", "system")]


def slots():
    values = []
    for i, plan in enumerate(PLAN, 1):
        for r, position, role in POSITIONS:
            costs = dict(first_hit_us=60_000, metadata_us=10_000, open_read_us=30_000,
                         open_total_us=10_000, initial_read_total_us=10_000,
                         eof_check_total_us=10_000, slice_match_us=5000, elapsed_us=70_000,
                         thread_cpu_us=40_000, process_cpu_us=50_000)
            rows = [dict.fromkeys(CLOCKS, 1000) for _ in c.IDS] if plan["mode"] == "on" else []
            side = dict(pid=len(values)+1, ids=c.IDS.copy(), visits=rows, callback_return_ns=5000)
            values.append(dict(invocation=i, mode=plan["mode"], round=r, position=position,
                               role=role, costs=costs, sidecar=side))
    return values


def shift(slot, hit, opening):
    slot["costs"]["first_hit_us"] += hit
    slot["costs"]["open_total_us"] += opening
    slot["costs"]["open_read_us"] += opening


def inject(values, sign=1):
    for slot in values:
        if PLAN[slot["invocation"]-1]["condition"] == "E":
            shift(slot, sign*30, sign*10)


class EditorFind(unittest.TestCase):
    def test_editor_find_contrasts(self):
        self.assertEqual(c.PLAN, [dict(p, invocation=i) for i, p in enumerate(PLAN, 1)])
        self.assertEqual(c.POSITIONS, POSITIONS)
        strata = [dict(block=b, mode=m, round=r, position=p, role=role)
                  for b, m, _ in GROUPS for r, p, role in POSITIONS]
        with patch.object(c, "IDS", c.IDS[:2]):
            for sign in (-1, 1):
                values = slots()
                inject(values, sign)
                for slot in values:
                    plan = PLAN[slot["invocation"]-1]
                    costs = slot["costs"]
                    if plan["condition"] == "E":
                        costs["metadata_us"] += 4
                        costs["initial_read_total_us"] -= 2
                        costs["eof_check_total_us"] += 3
                        costs["open_read_us"] += 1
                        costs["slice_match_us"] -= 5
                        costs["elapsed_us"] += 6
                        costs["thread_cpu_us"] -= 7
                        costs["process_cpu_us"] += 8
                        slot["sidecar"]["callback_return_ns"] -= 9
                    if slot["role"] == "candidate":
                        shift(slot, 3, 1)
                    if plan["member"] == 2:
                        shift(slot, -12, 2)
                result = c.report(values)
                self.assertEqual(result["joint_sign"], sign)
                sessions = result["sessions"]
                self.assertEqual(sessions["strata"], strata)
                changes = dict(first_hit_us=30*sign, open_total_us=10*sign, metadata_us=4,
                               initial_read_total_us=-2, eof_check_total_us=3,
                               open_read_us=10*sign+1, slice_match_us=-5, elapsed_us=6,
                               thread_cpu_us=-7, process_cpu_us=8, callback_return_ns=-9,
                               mixed_stream_us=0)
                self.assertEqual(sessions["metrics"].keys(), changes.keys())
                for key, delta in changes.items():
                    drift = {"first_hit_us": -12, "open_total_us": 2, "open_read_us": 2}.get(key, 0)
                    expected = dict(ES=delta-drift, SE=delta+drift, EE=drift, SS=drift,
                                    spread=abs(drift), sign=(delta > 0) - (delta < 0))
                    # The smaller first-hit contrast must clear the control strictly.
                    self.assertEqual(sessions["metrics"][key], [expected]*24)
                for condition in "ES":
                    gaps = result["role_gaps"][condition]
                    self.assertEqual(len(gaps), 48)
                    for gap in gaps:
                        self.assertEqual(PLAN[gap["invocation"]-1]["condition"], condition)
                        self.assertEqual(gap["candidate_minus_baseline"]["first_hit_us"], 3)
                        self.assertEqual(gap["candidate_minus_baseline"]["open_total_us"], 1)

    def test_editor_find_contrasts_local_controls(self):
        with patch.object(c, "IDS", c.IDS[:2]):
            values = slots()
            inject(values)
            # Block two on, second SS, round two, position one.
            shift(values[(20-1)*6+2], -29, 9)
            # Same position in the first SE invocation (S).
            shift(values[(17-1)*6+2], -1, -3)
            result = c.report(values)
            self.assertEqual(result["joint_sign"], 1)
            rows = result["sessions"]["metrics"]["first_hit_us"]
            self.assertEqual(rows[14], dict(ES=30, SE=31, EE=0, SS=-29, spread=29, sign=1))
            self.assertEqual(sum(row["spread"] for row in rows), 29)
            self.assertEqual(result["sessions"]["metrics"]["open_total_us"][14],
                             dict(ES=10, SE=13, EE=0, SS=9, spread=9, sign=1))

    def test_editor_find_contrasts_reversals(self):
        with patch.object(c, "IDS", c.IDS[:2]):
            for case in ("tie", "order", "position", "block", "on only", "opposite",
                         "equal EE", "equal SS", "one stratum"):
                with self.subTest(case=case):
                    values = slots()
                    inject(values)
                    for slot in values:
                        p = PLAN[slot["invocation"]-1]
                        if p["condition"] == "E":
                            if case == "tie":
                                shift(slot, 0, -10)
                            if case == "opposite":
                                shift(slot, -60, 0)
                            if case == "on only" and slot["mode"] == "off":
                                shift(slot, -30, -10)
                            if ((case == "order" and p["order"] == "SE")
                                or (case == "position" and slot["position"] == 2)
                                or (case == "block" and p["block"] == 2)):
                                shift(slot, -60, -20)
                        if case == "equal "+p["order"] and p["member"] == 2:
                            shift(slot, 0, -10)
                    if case == "one stratum":
                        shift(values[-1], 30, 0)
                    result = c.report(values)
                    self.assertEqual(result["joint_sign"], 0)
                    self.assertNotIn("on", result)

    def test_editor_find_visits(self):
        values = slots()
        inject(values)
        for slot in values:
            p = PLAN[slot["invocation"]-1]
            if p["mode"] == "on" and p["condition"] == "E":
                rows = slot["sidecar"]["visits"]
                rows[-1].update(open_elapsed_ns=1200, open_user_ns=0, open_system_ns=3000)
        result = c.report(values)
        self.assertNotIn("off", result)
        on = result["on"]
        self.assertEqual(len(on["visits"]), 2501)
        self.assertEqual(on["sums"]["strata"], [s for s in result["sessions"]["strata"]
                                                if s["mode"] == "on"])
        self.assertEqual([(v["ordinal"], v["id"]) for v in on["visits"]], list(enumerate(c.IDS, 1)))
        last = on["visits"][-1]
        self.assertEqual(last["id"], 10250)
        for key, delta in dict(open_elapsed_ns=200, open_user_ns=-1000, open_system_ns=2000).items():
            expected = dict(ES=delta, SE=delta, EE=0, SS=0, spread=0, sign=1 if delta > 0 else -1)
            for summary in (last, on["sums"]):
                self.assertEqual(summary["metrics"][key], [expected]*12)
                self.assertEqual(summary["signs"][key], expected["sign"])
            self.assertEqual(on["matched_ordinals"][key], [2501])

    def test_editor_find_visits_controls(self):
        with patch.object(c, "IDS", c.IDS[:2]):
            for case in ("disjoint", "visit drift", "sum drift", "sum reversal"):
                values = slots()
                inject(values)
                for slot in values:
                    p = PLAN[slot["invocation"]-1]
                    if p["mode"] == "off":
                        continue
                    a, b = rows = slot["sidecar"]["visits"]
                    if p["condition"] == "E":
                        index = p["block"]-1 if case == "disjoint" else 0
                        rows[index]["open_elapsed_ns"] += 200
                        if case == "sum reversal":
                            b["open_elapsed_ns"] -= 400
                    if p["order"] == "SS" and p["member"] == 2:
                        if case == "visit drift":
                            a["open_elapsed_ns"] -= 200
                            b["open_elapsed_ns"] += 200
                        if case == "sum drift":
                            b["open_elapsed_ns"] += 200
                on = c.report(values)["on"]
                self.assertEqual(on["matched_ordinals"]["open_elapsed_ns"], [])
                self.assertEqual(on["sums"]["signs"]["open_elapsed_ns"],
                                 {"sum reversal": -1, "sum drift": 0}.get(case, 1))
                self.assertEqual(on["visits"][0]["signs"]["open_elapsed_ns"],
                                 int(case in ("sum drift", "sum reversal")))

    def test_editor_find_visits_invalid_before_analysis(self):
        with patch.object(c, "IDS", c.IDS[:2]), patch.object(c, "compare") as compare:
            values = slots()
            for bad in (values[:-1], values+[values[-1]], [values[1], *values[1:]],
                        [values[1], values[0], *values[2:]], values[48:]+values[:48]):
                with self.assertRaises(Invalid):
                    c.report(bad)
            for corrupt in (
                lambda v: v[0].update(invocation=True),
                lambda v: v[2].update(role="candidate"),
                lambda v: v[3].update(position=1),
                lambda v: v[4].update(round=2),
                lambda v: v[5].update(mode="on"),
                lambda v: v[-1]["sidecar"].update(pid=1),
                lambda v: v[-1]["costs"].pop("process_cpu_us"),
                lambda v: v[-1]["costs"].update(first_hit_us=False),
                lambda v: v[-1]["sidecar"].update(callback_return_ns=-1),
                lambda v: v[-1]["sidecar"]["ids"].reverse(),
                lambda v: v[-1]["sidecar"].update(visits=[{}]),
                lambda v: v[143]["sidecar"]["ids"].reverse(),
                lambda v: v[143]["sidecar"]["visits"].pop(),
                lambda v: v[143]["sidecar"]["visits"][-1].pop("metadata_elapsed_ns"),
                lambda v: v[143]["sidecar"]["visits"][-1].update(open_user_ns=True),
                lambda v: v[143]["sidecar"]["visits"][-1].update(open_elapsed_ns=2**52),
            ):
                values = slots()
                corrupt(values)
                with self.assertRaises(Invalid):
                    c.report(values)
            compare.assert_not_called()


if __name__ == "__main__":
    unittest.main()
