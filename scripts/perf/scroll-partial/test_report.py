"""Synthetic T160 inputs only. No capture or product launches."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import partial_report

REVISIONS = {
    "M": "378ff4dee4f37ad6e23fee0212da9b89efff8176",
    "P": "2a0ae4b7617dc139213a9c9489082fbba7d54fe4",
    "S": "9a677bcc42524629decdba2f120d3dcaee4edf3a",
}
# Literal order, including the two inner launches in reversed roles.
ORDER = ("MPPMMP", "SSSSSS", "PSSPPS", "MMMMMM", "SMMSSM",
         "PPPPPP", "MSSMMS", "SPPSSP", "PMMPPM")
ROLES = ("candidate", "baseline", "baseline", "candidate", "candidate", "baseline")


def cost(us):
    values = dict.fromkeys(partial_report.rounds.METRICS, 0)
    values.update(elapsed_ns=us*1000, preparation_ns=us*700, paint_ns=us*300,
                  paint_cpu_ns=us*200, worker_overlap_ns=us*400)
    return values


def schedule(sign=1):
    sessions = []
    for order in ORDER:
        for index, binary in enumerate(order):
            us = 8000 + sign * {"M": 50, "P": 30, "S": 0}[binary]
            if order[0] == order[1] and index % 2:
                us += sign * {"M": 1, "P": 2, "S": 3}[binary]
            values = cost(us)
            moves = [dict(ordinal=i, cost=values, delivery="accepted", preparation_source="job-1",
                          palette="red,blue", work=dict.fromkeys(partial_report.rounds.WORK, str(i)))
                     for i in range(1, 1001)]
            sessions.append(dict(launch=len(sessions)+1, pair=order[:2], round=index//2+1,
                                 position=index%2+1, role=ROLES[index], binary=binary,
                                 revision=REVISIONS[binary], moves=moves, clamp=[10000, 10001]))
    return sessions


class PartialReport(unittest.TestCase):
    def test_partial_orders(self):
        for sign in (1, -1):
            output = partial_report.report(schedule(sign))
            self.assertEqual(len(output["sessions"]), 54)
            for s in output["sessions"]:
                self.assertEqual(s["full"]["moves"], 1000)
                self.assertEqual(s["clamp"], [10000, 10001])
                self.assertEqual(list(s["detail"]), {
                    1: ["317", "318", "565"], 2: ["8", "9", "10"], 3: []
                }[s["round"]])
                for i, move in s["detail"].items():
                    self.assertEqual(move["ordinal"], int(i))
                    self.assertLess(move["cost"]["elapsed_ns"], 8333000)
            for pair, delta in (("MP", 20), ("PS", 30), ("MS", 50)):
                groups = output["contrasts"][pair]
                self.assertEqual([g["round"] for g in groups], [1, 2, 3])
                for g in groups:
                    self.assertEqual(g["verdicts"]["elapsed_ns"]["status"],
                                     "positive" if sign == 1 else "negative")
                    for p in (pair, pair[::-1]):
                        diff = g["changes"][p]
                        self.assertEqual(diff["order"], p[::-1] if g["round"] == 2 else p)
                        self.assertEqual(diff["mean"]["elapsed_ns"], sign*delta*1000)
                    for b in pair:
                        control = g["changes"][b*2]
                        self.assertEqual(control["mean"]["elapsed_ns"],
                                         sign * {"MM": 1000, "PP": 2000, "SS": 3000}[b*2])

    def test_partial_orders_reject_substitutions(self):
        sessions = schedule()
        with self.assertRaisesRegex(ValueError, "incomplete"):
            partial_report.report(sessions[:-1])
        for i, key, wrong in ((0, "revision", REVISIONS["P"]), (0, "binary", "P"),
                              (1, "launch", 1), (2, "role", "candidate"),
                              (3, "position", 1), (4, "round", 1), (6, "pair", "PP")):
            invalid = sessions.copy()
            invalid[i] = dict(sessions[i], **{key: wrong})
            with self.assertRaisesRegex(ValueError, "wrong scroll launch"):
                partial_report.report(invalid)
        sessions[:6], sessions[6:12] = sessions[6:12], sessions[:6]
        with self.assertRaisesRegex(ValueError, "wrong scroll launch"):
            partial_report.report(sessions)

    def test_partial_matches(self):
        sessions = schedule()
        sessions[0]["moves"][316]["delivery"] = "retained"
        sessions[48]["moves"][317]["preparation_source"] = "job-2"
        for s in sessions[18:20]:  # both MM launches agree locally
            s["moves"][564]["palette"] = "blue,red"
        sessions[30]["moves"][99]["cost"] = None  # PP
        sessions[6]["moves"][49]["work"]["geometry"] = "other"  # SS
        sessions[0]["moves"][0]["cost"] = cost(8060)
        sessions[2]["moves"][7]["cost"] = cost(8333)
        sessions[2]["moves"][8]["cost"] = cost(8334)
        sessions[2]["moves"][9]["cost"] = None
        output = partial_report.report(sessions)
        first, second, third = output["contrasts"]["MP"]
        self.assertEqual(first["common"]["excluded"], {
            "delivery": [317], "preparation_source": [318], "palette": [565], "miss": [100]
        })
        self.assertEqual(len(first["common"]["matches"]), 996)
        self.assertEqual(first["changes"]["MP"]["frozen"], {})
        self.assertEqual(output["sessions"][0]["detail"]["317"]["delivery"], "retained")
        for p in ("MP", "PM"):
            diff = first["changes"][p]
            us = 996*20 + (10 if p == "MP" else 0)
            for k, scale in (("elapsed_ns", 1000), ("paint_ns", 300), ("preparation_ns", 700),
                             ("paint_cpu_ns", 200), ("worker_overlap_ns", 400)):
                self.assertEqual(diff["total"][k], scale*us)
                self.assertEqual(diff["mean"][k], scale*us/996)
        self.assertEqual(first["changes"]["PP"]["total"]["elapsed_ns"], 996*2000)
        self.assertEqual(output["contrasts"]["PS"][0]["common"]["excluded"],
                         {"geometry": [50], "miss": [100]})
        self.assertEqual(output["contrasts"]["MS"][0]["common"]["excluded"],
                         {"geometry": [50], "palette": [565]})
        self.assertEqual(second["common"]["frozen_matches"], [8, 9])
        self.assertEqual(second["changes"]["MP"]["frozen"]["8"]["elapsed_ns"], -283000)
        self.assertEqual(len(third["common"]["matches"]), 1000)
        s = output["sessions"][2]
        self.assertEqual(s["full"], dict(moves=1000, painted=999, misses=1, late=1,
                                         drops=2, p99_us=8030))
        self.assertEqual(s["missed_at"], [10])
        self.assertEqual(s["late_at"], [9])
        self.assertIsNone(s["detail"]["10"]["cost"])

    def test_partial_matches_inconclusive(self):
        sessions = schedule()
        # Round one lacks positions, round two has disjoint MP and PM matches.
        sessions[0].pop("moves")
        sessions[0]["samples_us"] = [8000]*998 + [9000]
        for move in sessions[2]["moves"][:500] + sessions[50]["moves"][500:]:
            move["palette"] = "blue,red"
        # Round three flips the sign of one order, then ties PP drift on PS.
        for move in sessions[4]["moves"]:
            move["cost"] = cost(8010)
        for move in sessions[35]["moves"]:
            move["cost"] = cost(8000)
        output = partial_report.report(sessions)
        self.assertIsNone(output["sessions"][0]["detail"])
        self.assertEqual(output["sessions"][0]["full"]["drops"], 2)
        one, two, three = output["contrasts"]["MP"]
        for group, reason in ((one, "unknown_miss_location"), (two, "palette")):
            self.assertEqual(group["common"]["excluded"][reason], list(range(1, 1001)))
            self.assertEqual(group["common"]["matches"], [])
            self.assertIsNone(group["changes"]["MP"]["mean"])
            self.assertEqual(group["verdicts"]["elapsed_ns"]["status"], "inconclusive")
        self.assertEqual(three["verdicts"]["elapsed_ns"]["reason"], "order reversal")
        self.assertEqual(three["verdicts"]["elapsed_ns"]["status"], "inconclusive")
        self.assertEqual(output["contrasts"]["PS"][2]["verdicts"]["elapsed_ns"],
                         dict(reason="within control drift", drift=30000, status="inconclusive"))


if __name__ == "__main__":
    unittest.main()
