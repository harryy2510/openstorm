"""Controlled callbacks only. Keep the full journal in the test process."""
import json
from pathlib import Path
import subprocess
import sys
import unittest

sys.path.insert(0, str(Path(__file__).parent))
from test_timeline import BASE, OFF
from timeline import timeline

BINARY = sys.argv.pop(1)


def mount(mode, order):
    output = subprocess.check_output([BINARY, mode, order], timeout=60)
    *rows, count = map(json.loads, output.splitlines())
    data = timeline(BASE if mode == "on" else OFF, rows, count=count, lost=0,
                    samples_us=[1] * 999, missed=1)
    return rows, data


class Recorder(unittest.TestCase):
    def live_record_order(self):
        subprocess.run([BINARY, "faults"], check=True, timeout=60)
        for case, expected in (("reuse", "rejected"), ("pending", "rejected"),
                               ("tie", "accepted"), ("different", "accepted")):
            with self.subTest(worker_cpu=case):
                actual = subprocess.check_output([BINARY, "on", case], text=True, timeout=60)
                print("live_record_order worker CPU", case, actual.strip(), flush=True)
                self.assertEqual(actual.strip(), expected)
        early, a = mount("on", "early")
        late, b = mount("on", "late")
        for rows, data in ((early, a), (late, b)):
            self.assertEqual([j.get("outcome") for j in data["jobs"]],
                             ["accepted", "accepted", "cancelled", "stale", None])
            job = data["jobs"][1]
            self.assertEqual((job["start"], job["finish"], job["boundary"], job["child"]),
                             (5000300, 5011999, (501, "gap"), 3))
            self.assertEqual(job["spans"], [[22, 23, 5], [30, 40, 4]])
            self.assertEqual(job["worker_cpu"], 5011999 // 4 - 5000300 // 4)
            self.assertEqual(data["costs"][500]["worker_overlap"], 1699)
            self.assertEqual(data["costs"][501]["worker_overlap"], 1999)
            self.assertEqual(data["costs"][501]["cpu_native"], 5)
            self.assertEqual(data["costs"][501]["cpu_raster"], 50)
            self.assertEqual(data["pending"]["id"], 5)
            self.assertIsNone(data["frames"][6])
            self.assertEqual(data["frames"][500], 1999)
            for row in rows:
                t = row[1]
                self.assertEqual(row[6], t // 4 if row[5] in ("start", "finish")
                                 else 100_000_000 + t // 2)
            tied = [r for r in rows if r[3] == 502 and
                    (r[7] == ["preparation"] or r[5] == "cancel" and r[7] == [4])]
            self.assertEqual([r[1] for r in tied], [5020400] * 3)
            self.assertEqual([r[5] for r in tied], ["cancel", "enter", "leave"]
                             if rows is early else ["enter", "leave", "cancel"])
            print("live_record_order", tied, flush=True)
        self.assertNotEqual(a["tape"], b["tape"])
        self.assertEqual([i for i, pair in enumerate(zip(a["identities"], b["identities"]), 1)
                          if pair[0] != pair[1]], [502])

    def live_record_limits(self):
        subprocess.run([BINARY, "limits"], check=True, timeout=90)
        print("live_record_limits exact and +1 events=500000 jobs=2004 spans=1000000 bytes=262144",
              flush=True)

    def live_record_off(self):
        for order in ("early", "late"):
            traced, a = mount("on", order)
            rows, b = mount("off", order)
            self.assertEqual(a["frames"], b["frames"])
            self.assertEqual(b["costs"], {})
            self.assertIsNone(b["outside"])
            self.assertEqual([(r[3:6], r[7]) for r in rows],
                             [(r[3:6], r[7]) for r in traced if r[5] not in ("enter", "leave")
                              or r[7] == ["preparation"]])
            for row in rows:
                self.assertIsNone(row[6])
                if row[5] not in ("dispatch", "painted") or row[3:6] == [1000, "gap", "dispatch"] or row[3] == 1001:
                    self.assertEqual(row[2], 0)
            sample = [r for r in rows if r[3] == 502 and r[7] == ["preparation"]]
            self.assertEqual([r[5] for r in sample], ["enter", "leave"])
            print("live_record_off", order, sample, flush=True)


if __name__ == "__main__":
    result = unittest.TextTestRunner(verbosity=2).run(unittest.TestSuite(
        Recorder(name) for name in ("live_record_order", "live_record_limits", "live_record_off")))
    sys.exit(not result.wasSuccessful())
