"""Synthetic reports for the branch-only macOS job."""
import json
from pathlib import Path
import tempfile
import unittest

import typing_crossover as diagnostic


class Evidence(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.work = self.root / "work"
        self.work.mkdir()
        for side in ("pr", "main"):
            (self.work / side).mkdir()

    def fixture(self, pair):
        ids = {"C": (diagnostic.MERGE, 49907886383), "M": (diagnostic.MAIN, 49905845341)}
        rows = []
        for slot, label, role, side in zip("AB", pair, ("candidate", "baseline"), ("pr", "main")):
            rev, run = ids[label]
            provenance = dict(role=role, revision=rev, run_id=run)
            idle = dict(sample_seconds=30, active_at_start=True, active_throughout=False, **provenance)
            samples = dict(cold_start_ms=[1] * 15, open_to_highlight_ms=[1] * 15,
                           search_everywhere_p99_ms=[1] * 3, find_in_files_first_ms=[1] * 3,
                           keystroke_ms=[], scroll_ms=[], scroll_frames_over_budget=[0] * 3,
                           keystroke_missed=[0, 1, 2])
            for i, order in enumerate(("AB", "BA", "AB")):
                for session, kind in (("type", "keystroke"), ("scroll", "scroll")):
                    log = f"{side}/{session}-{i + 1}.log"
                    (self.work / log).touch()
                    x = (1 if label == "M" else 4) + i
                    pool = samples[kind + "_ms"]
                    start = len(pool)
                    pool.extend([x] * (1000 - (i if session == "type" else 0)))
                    for q in (50, 99):
                        samples.setdefault(f"{kind}_p{q}_ms", []).append(x)
                    rows.append(dict(session=session, round=i + 1, position=order.index(slot) + 1,
                                     log=log, success=True, sample_index=i, frame_start=start,
                                     frame_end=len(pool), **provenance))
            diagnostic.save(self.root / f"{slot}.json", dict(host="macos-aarch64",
                            paired_launches=True, idle=idle, samples=samples))
        rows.sort(key=lambda r: (r["round"], r["position"]))
        self.write_index(rows)
        return rows

    def write_index(self, rows):
        (self.work / "editor-rounds.log").write_text("".join(json.dumps(r) + "\n" for r in rows))

    def test_swaps_and_same_source(self):
        sessions = []
        for i, pair in enumerate(("CM", "MM", "CC", "MC", "MC", "CC", "MM", "CM"), 1):
            self.assertEqual(diagnostic.ORDER[i - 1], pair)
            self.fixture(pair)
            argv = diagnostic.command(self.root, pair)
            rows = diagnostic.collect(self.root, i, pair)
            self.assertEqual("".join(r["slot"] for r in rows), "ABBAAB")
            self.assertEqual([r["missed"] for r in rows], [0, 0, 1, 1, 2, 2])
            for slot, flag, prefix, row in zip("AB", ("--app", "--base"), ("--", "--base-"), rows):
                self.assertEqual(argv[argv.index(flag) + 1], f"target/{slot}/openstorm")
                self.assertEqual(argv[argv.index(prefix + "revision") + 1], row["revision"])
                self.assertEqual(argv[argv.index(prefix + "run-id") + 1], str(row["run_id"]))
            sessions.extend(rows)
        for summary in diagnostic.compare(sessions).values():
            self.assertEqual(summary["swap_C_minus_M_ms"], {"A": 3, "B": 3})
            self.assertEqual(summary["largest_absolute_control_ms"], 0)

    def test_bad_evidence(self):
        for change in (lambda rows: rows.pop(), lambda rows: rows.append(rows[0]),
                       lambda rows: rows.reverse(), lambda rows: rows.__setitem__(2, rows[0]),
                       lambda rows: rows[0].update(run_id=49907886383),
                       lambda rows: rows[2].update(role="candidate"),
                       lambda rows: rows[1].update(success=False),
                       lambda rows: rows[4].update(frame_start=999),
                       lambda rows: rows[0].update(frame_end=999),
                       lambda rows: rows[6].update(sample_index=0)):
            rows = self.fixture("MC")
            change(rows)
            self.write_index(rows)
            with self.assertRaises(ValueError):
                diagnostic.collect(self.root, 4, "MC")
        for key in ("keystroke_p99_ms", "keystroke_missed", "scroll_frames_over_budget"):
            self.fixture("CC")
            path = self.root / "B.json"
            report = json.loads(path.read_text())
            report["samples"][key][0] += 1
            diagnostic.save(path, report)
            with self.assertRaises(ValueError):
                diagnostic.collect(self.root, 3, "CC")


if __name__ == "__main__":
    unittest.main()
