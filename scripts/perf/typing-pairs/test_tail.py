"""T172 synthetic T171 slots. No capture, application or timing dependency."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import tail
from sources import Invalid

A = "6c9cc4ce63eeecfa7acca12f9a9c52d454818b83"
B = "d30df9ee6eaac88d0af2aec463a47a90f170687e"


def phase(ns, dispatch=1_000_000, ui=30, process=40, sync=False):
    if sync:
        return dict(order="synchronous", d14_ns=ns, first=[ns, 90, 100],
                    second=[dispatch, ui, process])
    return dict(order="deferred", d14_ns=ns, first=[dispatch, ui, process],
                second=[ns - dispatch, 50, 60])


def set_frames(s, values):
    s.update(samples_us=values, missed=1000 - len(values), phases=None)
    if s["mode"] == "on":
        s["phases"] = [phase(v * 1000) for v in values] + [None] * s["missed"]


def inputs():
    rows = {}
    for i, pair in enumerate(((B, A), (A, A), (B, B), (A, B),
                              (A, B), (B, B), (A, A), (B, A)), 1):
        for r in range(1, 4):
            for side, role in enumerate(("candidate", "baseline")):
                pos = (2 - side) if r == 2 else (1 + side)
                s = dict(invocation=i, mode="off" if i < 5 else "on", round=r,
                         position=pos, revision=pair[side], role=role)
                set_frames(s, [4000] * 1000)
                rows[i, r, pos] = s
    return rows


class TypingPairs(unittest.TestCase):
    def test_typing_pair_slowdown_original(self):
        rows = inputs()
        # Synthetic distributions with #191's six nearest ranks, late counts and pool ranks.
        for r, (base, pr, late_a, late_b) in enumerate(
                [(5521, 8555, 8, 11), (5142, 6044, 0, 1), (5118, 7845, 1, 10)], 1):
            b = 2 if r == 2 else 1
            for pos, p99, late, pool in [(3 - b, base, late_a, 5166), (b, pr, late_b, 6874)]:
                samples = [4000] * 969 + [pool if r == 1 else 4000] * 20
                samples += [p99] * (11 - late) + [max(8100, p99)] * late
                set_frames(rows[1, r, pos], samples)
        result = tail.report(list(reversed(rows.values())))
        first = result["invocations"][0]
        self.assertTrue(first["slowdown"])
        self.assertEqual((first["best_b_us"], first["worst_a_us"]), (6044, 5521))
        self.assertEqual(first["pooled"]["baseline"], dict(
            revision=A, p50_us=4000, p99_us=5166, misses=0, over_8ms=9))
        self.assertEqual(first["pooled"]["candidate"], dict(
            revision=B, p50_us=4000, p99_us=6874, misses=0, over_8ms=22))
        self.assertEqual([s["p99_us"] for s in result["sessions"][:6]],
                         [8555, 5521, 5142, 6044, 7845, 5118])
        self.assertEqual([c["delta"]["p99_us"] for c in result["comparisons"]
                          if c["kind"] == "within" and c["left"]["invocation"] == 1],
                         [3034, 902, 2727])

    def test_typing_pair_slowdown_boundaries_and_modes(self):
        rows = inputs()
        for s in rows.values():
            if s["revision"] == B and s["mode"] == "on":
                set_frames(s, [4501] * 1000)
            if s["invocation"] == 1 and s["revision"] == B:
                set_frames(s, [4500 if s["round"] == 2 else 9000] * 1000)
            if s["invocation"] == 4:
                set_frames(s, [12600 if s["revision"] == B else 12000] * 1000)
        inv = tail.report(list(rows.values()))["invocations"]
        self.assertEqual([(i["invocation"], i["slowdown"]) for i in inv if "slowdown" in i],
                         [(1, False), (4, False), (5, True), (8, True)])
        self.assertEqual(inv[0]["pooled_gap_us"], 5000)
        self.assertEqual(inv[3]["pooled_gap_us"], 600)
        self.assertFalse(tail.slower(4000, 4500))
        self.assertTrue(tail.slower(12000, 12601))

    def test_typing_pair_slowdown_schedule(self):
        rows = inputs()
        for (i, r, pos), s in rows.items():
            set_frames(s, [1000 + i * 100 + 10 * r + pos] * 1000)
        report = tail.report(list(rows.values()))
        self.assertEqual(len(report["sessions"]), 48)
        self.assertEqual(len(report["comparisons"]), 36)
        for c in report["comparisons"]:
            x, y = c["left"], c["right"]
            self.assertEqual((x["mode"], x["round"]), (y["mode"], y["round"]))
            self.assertEqual(c["delta"]["p50_us"], 100 * (y["invocation"] - x["invocation"])
                             + y["position"] - x["position"])
            if c["kind"] == "second_minus_first":
                self.assertEqual((x["position"], y["position"]), (1, 2))
                self.assertEqual((x["revision"], x["invocation"]), (y["revision"], y["invocation"]))
            else:
                self.assertEqual((x["revision"], y["revision"]), (A, B))
                if c["kind"] == "within":
                    self.assertEqual(x["invocation"], y["invocation"])
                else:
                    self.assertEqual(x["position"], y["position"])
                    self.assertEqual({x["invocation"], y["invocation"]},
                                     {1, 4} if x["mode"] == "off" else {5, 8})
        data = list(rows.values())
        for invalid in [data[:-1], data + data[:1], data[:-1] + data[:1]]:
            with self.assertRaises(Invalid):
                tail.report(invalid)
        for change in (dict(mode="on"), dict(position=True), dict(role="baseline"),
                       dict(revision=A), dict(round=2), dict(phases=[]), dict(missed=1)):
            with self.subTest(change=change), self.assertRaises(Invalid):
                tail.report([dict(data[0], **change)] + data[1:])

    def test_typing_pair_tail(self):
        rows = inputs()
        # Round two of AB launches B first. Across orders it matches BA's first A.
        a, b, other = rows[5, 2, 2], rows[5, 2, 1], rows[8, 2, 1]
        a["phases"][2] = phase(9_000_000)
        b["phases"][3] = phase(9_000_000, 6_000_000, 42, 33)
        b["phases"][4] = phase(9_000_000)
        other["phases"][4] = phase(5_000_000)
        a["phases"][5] = phase(7_000_000, 200, 8, 10, True)
        b["phases"][5] = phase(8_000_001, 150, 6, 12, True)
        b["phases"][6] = phase(8_000_000, sync=True)
        a["phases"][7] = None
        b["phases"][7] = phase(9_000_000)
        a["phases"][8] = b["phases"][8] = phase(9_000_000)
        b["phases"][-1] = None
        for s in (a, b, other):
            s["samples_us"] = [p["d14_ns"] // 1000 for p in s["phases"] if p]
            s["missed"] = 1000 - len(s["samples_us"])
        set_frames(rows[4, 2, 1], [8000, 8001] + [4000] * 997)
        output = tail.report(list(rows.values()))
        contrasts = output["comparisons"]
        def matching(kind):
            return next(c for c in contrasts if c["kind"] == kind
                        and tail.coordinate(c["right"]) == (5, 2, 1))
        within = matching("within")
        keys = within["keys"]
        self.assertEqual(len(keys), 1000)
        self.assertEqual(keys[2]["d14_delta_ns"], -5_000_000)
        self.assertTrue(keys[2]["on_time_match"])
        self.assertEqual(keys[3]["phase_delta_ns"]["dispatch"], [5_000_000, 12, -7])
        self.assertEqual(keys[4]["phase_delta_ns"]["return_to_paint"], [5_000_000, 0, 0])
        self.assertEqual(matching("across")["keys"][4]["phase_delta_ns"]["return_to_paint"],
                         [4_000_000, 0, 0])
        self.assertEqual(keys[5]["d14_delta_ns"], 1_000_001)
        self.assertEqual(keys[5]["phase_delta_ns"], dict(
            start_to_paint=[1_000_001, 0, 0], paint_to_return=[-50, -2, 2]))
        self.assertTrue(keys[5]["right"]["over_8ms"])
        self.assertFalse(keys[6]["right"]["over_8ms"])
        self.assertEqual(keys[6]["status"], "different_order")
        self.assertIsNone(keys[6]["phase_delta_ns"])
        self.assertIsNone(keys[7]["left"])
        self.assertIsNone(keys[999]["right"])
        self.assertEqual(keys[999]["ordinal"], 999)
        for i in (6, 7, 8, 999):
            self.assertFalse(keys[i]["on_time_match"])
        self.assertEqual(keys[7]["status"], "missing_paint")
        self.assertEqual(within["right"]["over_8ms"], 4)
        self.assertEqual(within["right"]["misses"], 1)
        self.assertEqual(output["invocations"][4]["pooled"]["baseline"]["misses"], 1)
        self.assertEqual(output["invocations"][3]["pooled"]["baseline"]["over_8ms"], 1)
        self.assertTrue(all(c["keys"] is None for c in contrasts if c["left"]["mode"] == "off"))

    def test_typing_pair_tail_both_sides_and_ties(self):
        rows = inputs()
        set_frames(rows[8, 1, 1], [7000] * 12 + [4000] * 988)
        set_frames(rows[8, 1, 2], [4000] * 988 + [6000] * 12)
        c = next(c for c in tail.report(list(rows.values()))["comparisons"]
                 if c["kind"] == "within" and tail.coordinate(c["right"]) == (8, 1, 1))
        for side, expected in (("left", range(988, 1000)), ("right", range(12))):
            self.assertEqual([k["ordinal"] for k in c["keys"] if k[side]["session_tail"]],
                             list(expected))
            self.assertTrue(all(k[side]["pooled_tail"] for k in c["keys"]))


if __name__ == "__main__":
    unittest.main()
