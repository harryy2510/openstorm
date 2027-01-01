"""Synthetic T143 records only. No app, artifact or capture."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import rounds


def move(i, us=8000):
    cost = dict.fromkeys(rounds.METRICS, 0)
    cost.update(elapsed_ns=us*1000, paint_ns=us*1000-1000, paint_cpu_ns=us*500,
                sync_ns=1000, worker_overlap_ns=200)
    return dict(ordinal=i, cost=cost, work={k: f"{k}-{i}" for k in rounds.WORK})


def schedule():
    sessions = []
    for pair in ("BA", "AA", "BB", "AB", "DC", "CC", "DD", "CD"):
        for r in (1, 2, 3):
            targets = list(zip(("candidate", "baseline"), pair))
            for pos, (role, binary) in enumerate(targets[::-1] if r == 2 else targets, 1):
                us = 8000 + (10 if binary == "B" else 0) + (0, 40, 20)[r-1]
                sessions.append(dict(pair=pair, round=r, role=role, position=pos, binary=binary,
                                     moves=[move(i, us) for i in range(1, 1001)], clamp=[10000, 10001]))
    return sessions


class RoundTests(unittest.TestCase):
    def test_round_positions(self):
        expected = {
            "146": [14, 68, 157, 337, 340, 344, 422, 434, 441, 461, 513, 517, 587, 615,
                    627, 643, 851, 877, 941, 980],
            "154": [49, 100, 162, 174, 198, 214, 230, 245, 263, 269, 292, 293, 298,
                    299, 330, 364, 386, 387, 394, 730, 784, 815, 816, 819, 840, 876,
                    887, 901, 911, 914, 939, 942, 962, 964],
        }
        sessions = schedule()
        for start, issue in ((0, "146"), (24, "154")):
            for i in expected[issue]:
                sessions[start+4]["moves"][i-1] = move(i, 8334)
        sessions[27]["moves"][99] = move(100, 8334)
        moves = sessions[0]["moves"]
        moves[0]["cost"] = None
        moves[13] = move(14, 8333)
        moves[513-1] = move(513, 8334)
        sessions[1].pop("moves")
        sessions[1]["samples_us"] = [8333]*998 + [8334]
        result = rounds.report(sessions)
        for issue, frozen in expected.items():
            family = result[issue]
            self.assertEqual(family["frozen"], frozen)
            self.assertEqual(len(family["sessions"]), 24)
            spike = family["sessions"][4]
            self.assertEqual(spike["recurrence"], frozen)
            self.assertEqual(spike["full"]["p99_us"], 8334)
            self.assertEqual(spike["full"]["drops"], len(frozen))
            self.assertEqual(spike["clamp"], [10000, 10001])
        self.assertEqual(result["154"]["sessions"][3]["recurrence"], [100])
        known, unknown = result["146"]["sessions"][:2]
        self.assertEqual(known["full"], dict(moves=1000, painted=999, misses=1, late=1,
                                              drops=2, p99_us=8010))
        self.assertEqual(known["missed_at"], [1])
        self.assertEqual(known["late_at"], [513])
        self.assertEqual(known["recurrence"], [513])
        self.assertEqual([h["misses"] for h in known["halves"]], [1, 0])
        self.assertEqual([h["late"] for h in known["halves"]], [0, 1])
        self.assertEqual(unknown["full"]["drops"], 2)
        for key in ("halves", "recurrence", "missed_at", "late_at"):
            self.assertIsNone(unknown[key])
        first, _, baseline = result["146"]["within"][:3]
        self.assertEqual(first["excluded"], {"miss": [1]})
        self.assertEqual(first["frozen"]["513"]["elapsed_ns"], 0)
        self.assertEqual(baseline["matches"], [])
        self.assertEqual(len(baseline["excluded"]["unknown_miss_location"]), 1000)
        self.assertIsNone(baseline["mean"])
        self.assertEqual(result["146"]["contrasts"][0]["verdicts"]["elapsed_ns"]["reason"],
                         "empty intersection")
        self.assertEqual(rounds.counts([1]*990 + [9000]*10)["p99_us"], 1)

    def test_round_contrasts(self):
        sessions = schedule()
        # One different row color at equal counts. Another control differs from
        # every other launch, even though its two local identities agree.
        sessions[4]["moves"][13]["work"]["rows"] = "other-color"
        for s in sessions[10:12]:
            s["moves"][67]["work"]["highlight"] = "other-request"
        sessions[9]["moves"][100] = move(101, 9040)  # AA round two, actual second
        sessions[16]["moves"][200] = move(201, 9030)  # BB round three, actual first
        sessions[28]["moves"][99] = move(100, 19020)  # one #154 same-build spike
        result = rounds.report(sessions)
        family = result["146"]
        self.assertEqual(len(family["within"]), 16)
        first, switched = family["within"][:2]
        self.assertEqual(first["positions"], [1, 1])
        self.assertEqual(first["rounds"], [3, 1])
        self.assertEqual(first["mean"]["elapsed_ns"], 20000)
        self.assertEqual(first["excluded"], {"rows": [14]})
        self.assertEqual(switched["positions"], [1, 2])
        self.assertEqual(switched["rounds"], [3, 2])
        self.assertTrue(switched["switched"])
        self.assertEqual(switched["mean"]["paint_ns"], -20000)
        self.assertEqual(switched["mean"]["paint_cpu_ns"], -10000)
        self.assertEqual(switched["frozen"]["68"]["elapsed_ns"], -20000)
        one, two, three, delta1, delta2 = family["contrasts"]
        self.assertEqual(two["comparisons"]["BA"]["orders"], ["AB"])
        self.assertEqual(two["comparisons"]["AA"]["mean"]["elapsed_ns"], 1000)
        self.assertEqual(three["comparisons"]["BB"]["mean"]["elapsed_ns"], -1000)
        for group in (one, two, three):
            for pair in ("AB", "BA"):
                self.assertEqual(group["common_changes"][pair]["mean"]["elapsed_ns"], 10000)
            self.assertEqual(group["verdicts"]["elapsed_ns"]["status"], "positive")
        for group in (three, delta1, delta2):
            self.assertEqual(group["common"]["excluded"], {"rows": [14], "highlight": [68]})
            self.assertEqual(len(group["common"]["matches"]), 998)
        self.assertIn(68, three["comparisons"]["AA"]["matches"])
        aa = delta2["comparisons"]["AA"]
        self.assertEqual(aa["excluded"], {"highlight": [68]})
        self.assertEqual(len(aa["matches"]), 999)
        self.assertNotIn(68, aa["matches"])
        self.assertIn(101, aa["matches"])
        self.assertEqual(aa["total"]["elapsed_ns"], -1_000_000)
        self.assertEqual(aa["mean"]["elapsed_ns"], -1_000_000 / 999)
        fixed = delta2["common_changes"]["AA"]["within"]
        self.assertEqual(fixed["baseline"]["mean"]["elapsed_ns"], -20000)
        self.assertEqual(fixed["candidate"]["total"]["elapsed_ns"], -20000*998-1000000)
        spike = result["154"]["contrasts"][2]
        self.assertEqual(spike["comparisons"]["DC"]["mean"]["elapsed_ns"], -11000)
        self.assertEqual(spike["verdicts"]["elapsed_ns"]["status"], "inconclusive")
        self.assertEqual(spike["verdicts"]["elapsed_ns"]["reason"], "same build, order only")

    def test_round_contrasts_reversal_and_drift(self):
        sessions = schedule()
        runs = {s["pair"]: sessions[i:i+6] for i, s in enumerate(sessions[:24]) if i % 6 == 0}

        def verdict():
            return rounds.compare_group("146", runs, [1])["verdicts"]["elapsed_ns"]

        sessions[0]["moves"] = [move(i, 7990) for i in rounds.POSITIONS]
        self.assertEqual(verdict()["reason"], "order reversal")
        self.assertEqual(verdict()["status"], "inconclusive")
        sessions[19]["moves"] = [move(i, 7990) for i in rounds.POSITIONS]
        self.assertEqual(verdict()["status"], "negative")
        sessions[6]["moves"] = [move(i, 8010) for i in rounds.POSITIONS]
        self.assertEqual(verdict(), dict(status="inconclusive", reason="within control drift",
                                         drift=10000))

    def test_round_positions_reject_swaps(self):
        sessions = schedule()
        sessions[2], sessions[3] = sessions[3], sessions[2]
        with self.assertRaisesRegex(ValueError, "launch order"):
            rounds.report(sessions)
        rows = sessions[0]["moves"]
        rows[0], rows[1] = rows[1], rows[0]
        with self.assertRaisesRegex(ValueError, "movement order"):
            rounds.report(sessions)


if __name__ == "__main__":
    unittest.main()
