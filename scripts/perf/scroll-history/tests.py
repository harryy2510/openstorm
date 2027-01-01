"""Synthetic T211 inputs. The archived elapsed examples supply no work or phase data."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import history


def move(i, us=8000):
    cost = dict.fromkeys(history.rounds.METRICS, 0)
    cost.update(elapsed_ns=us*1000, paint_ns=us*1000, paint_cpu_ns=us*500,
                worker_overlap_ns=200)
    return dict(ordinal=i, cost=cost, work={k: f"{k}-{i}" for k in history.rounds.WORK})


def schedule():
    sessions = []
    for pair in ("BA", "AA", "BB", "AB"):
        for r in (1, 2, 3):
            targets = list(zip(("candidate", "baseline"), pair))
            if r == 2:
                targets.reverse()
            for pos, (role, binary) in enumerate(targets, 1):
                sessions.append(dict(pair=pair, round=r, role=role, position=pos, binary=binary,
                                     moves=[move(i) for i in range(1, 1001)], clamp=[10000, 10001]))
    return sessions


class HistoryTests(unittest.TestCase):
    def test_history_scroll_transitions(self):
        sessions = schedule()
        with self.assertRaisesRegex(ValueError, "schedule"):
            history.report(sessions[:-1])
        for index, key, wrong in ((0, "pair", "AB"), (2, "binary", "B"),
                                  (8, "role", "candidate"), (15, "position", 1),
                                  (23, "round", 2), (23, "clamp", [9999, 10000])):
            with self.subTest(index=index, key=key), self.assertRaises(ValueError):
                history.report(sessions[:index] + [dict(sessions[index], **{key: wrong})]
                               + sessions[index+1:])
        moves = sessions[-1]["moves"]
        with self.assertRaisesRegex(ValueError, "movement count"):
            history.report(sessions[:-1] + [dict(sessions[-1], moves=moves[:-1])])
        with self.assertRaisesRegex(ValueError, "movement order"):
            history.report(sessions[:-1] + [dict(sessions[-1], moves=moves[::-1])])

        # Swapped lateness at equal total time and equal drop counts.
        b, a = [s["moves"] for s in sessions[:2]]
        b[:3] = [move(1, 8334), move(2, 8333), move(3, 9000)]
        a[:3] = [move(1, 8333), move(2, 8334), move(3, 9000)]
        # Round two actually launches AB, AA, BB, BA. Change both AA
        # fingerprints together, so even pairwise matching would miss this.
        for s in sessions[8:10]:
            s["moves"][8]["work"].update(rows="other", highlight="other")
        sessions[2]["moves"][8] = move(9, 9000)  # A late, excluded for two reasons
        sessions[3]["moves"][9]["cost"] = None  # B miss
        sessions[3]["moves"][10] = move(11, 9000)
        sessions[9]["moves"][11] = move(12, 9000)
        sessions[14]["moves"][12] = move(13, 9000)
        sessions[20]["moves"][13] = move(14, 9000)
        sessions[21]["moves"][9] = move(10, 9000)  # A late opposite a BA miss
        sessions[5].pop("moves")
        sessions[5]["samples_us"] = [8333]*997 + [8334]
        report = history.report(sessions)
        self.assertEqual(len(report["sessions"]), 24)
        for actual, expected in zip(report["sessions"], sessions):
            for key in ("pair", "round", "role", "binary", "position", "clamp"):
                self.assertEqual(actual[key], expected[key])
            self.assertEqual(actual["full"]["moves"], 1000)
        first, second, third = report["rounds"]
        swap = first["comparisons"]["BA"]
        self.assertEqual(swap["both_on_time"], list(range(4, 1001)))
        self.assertEqual(swap["both_late"], [3])
        self.assertEqual(swap["newly_late"], [1])
        self.assertEqual(swap["recovered"], [2])
        self.assertEqual(swap["drop_delta"], 0)
        self.assertEqual(second["excluded"], {"9": ["rows", "highlight"], "10": ["miss"]})
        self.assertEqual(len(second["matches"]), 998)
        self.assertEqual(report["sessions"][3]["missed_at"], [10])
        pairs = second["comparisons"]
        for pair, order, position, change in (("BA", "AB", 2, 11), ("AA", "AA", 2, 12),
                                              ("BB", "BB", 2, -13), ("AB", "BA", 1, 14)):
            result = pairs[pair]
            self.assertEqual(result["order"], order)
            self.assertEqual(result["positive"]["position"], position)
            self.assertEqual(result["newly_late"], [change] if change > 0 else [])
            self.assertEqual(result["recovered"], [-change] if change < 0 else [])
            self.assertEqual(len(result["both_on_time"]), 997)
        self.assertEqual(pairs["BA"]["negative"]["unmatched_at"], [9])
        self.assertEqual(pairs["AB"]["negative"]["unmatched_at"], [10])
        self.assertEqual(pairs["AB"]["drop_delta"], 0)
        keys = ("matched_late_delta", "unmatched_late_delta", "miss_delta", "drop_delta")
        self.assertEqual([pairs["BA"][k] for k in keys], [1, -1, 1, 1])
        self.assertEqual([pairs["BB"][k] for k in keys], [-1, 0, 0, -1])
        unknown = report["sessions"][5]
        for key in ("missed_at", "late_at", "recurrence"):
            self.assertIsNone(unknown[key])
        self.assertEqual(third["matches"], [])
        self.assertEqual(len(third["excluded"]), 1000)
        lost = third["comparisons"]["BA"]
        self.assertIsNone(lost["negative"]["unmatched_at"])
        self.assertEqual([lost[k] for k in keys], [0, -1, -2, -3])
        for key in ("both_on_time", "both_late", "newly_late", "recovered"):
            self.assertEqual(lost[key], [])

    def test_history_scroll_costs(self):
        sessions = schedule()
        for start, b, a in ((0, 50158, 4127), (4, 47768, 3039)):
            sessions[start]["moves"][9] = move(10, b)
            sessions[start+1]["moves"][9] = move(10, a)
        # One crossing, opposite signed elapsed in AB, equal magnitude in AA.
        cost = sessions[0]["moves"][26]["cost"]
        cost.update(elapsed_ns=9000000, sync_ns=1500000, paint_ns=7500000,
                    sync_cpu_ns=600000, paint_cpu_ns=3500000, worker_overlap_ns=100)
        sessions[19]["moves"][26] = move(27, 7000)
        sessions[6]["moves"][26] = move(27, 7000)
        sessions[12]["moves"][99] = move(100, 9000)  # control-only recovery
        sessions[18]["moves"][15]["work"]["paint"] = "other"
        for m in sessions[8]["moves"]:
            m["work"]["geometry"] = "other"
        report = history.report(sessions)
        self.assertEqual(report["archive_234_late"], {"B": [12, 7, 2], "A": [0, 0, 5]})
        self.assertEqual(report["sessions"][0]["full"]["late"], 2)
        first, second, third = report["rounds"]
        for group, b, a in ((first, 50158, 4127), (third, 47768, 3039)):
            detail = group["details"]["10"]["BA"]
            self.assertEqual((detail["positive_us"], detail["negative_us"]), (b, a))
            self.assertEqual(detail["delta"]["elapsed_ns"], (b-a)*1000)
        rows = first["details"]
        self.assertEqual(set(rows), {"9", "10", "11", "16", "27", "100"})
        self.assertEqual(rows["16"], {"excluded": ["paint"]})
        for i in ("9", "10", "11", "27", "100"):
            self.assertEqual(set(rows[i]), {"BA", "AA", "BB", "AB"})
        self.assertEqual(rows["27"]["BA"]["delta"], dict(
            elapsed_ns=1000000, worker_overlap_ns=-100, sync_ns=1500000, paint_ns=-500000,
            sync_cpu_ns=600000, paint_cpu_ns=-500000, preparation_ns=0, layout_ns=0,
            acceptance_ns=0, residual_ns=0, preparation_cpu_ns=0, layout_cpu_ns=0,
            acceptance_cpu_ns=0, residual_cpu_ns=0))
        self.assertEqual(rows["27"]["AB"]["delta"]["elapsed_ns"], -1000000)
        self.assertEqual(rows["27"]["AA"]["delta"]["elapsed_ns"], 1000000)
        self.assertEqual(rows["100"]["BB"]["delta"]["paint_cpu_ns"], -500000)
        self.assertEqual(rows["100"]["AB"]["delta"]["elapsed_ns"], 0)
        self.assertTrue(second["inconclusive"])
        self.assertEqual(second["details"], {i: {"excluded": ["geometry"]}
                                            for i in ("9", "10", "11", "16")})


if __name__ == "__main__":
    unittest.main()
