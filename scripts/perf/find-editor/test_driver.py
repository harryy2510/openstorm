"""Run only the standalone driver controls here. T169 runs the mounted preflight."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import driver as d


class Driver(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        cls.root = Path(tmp.name).resolve()
        cls.binary = cls.root / "controls"
        subprocess.run(["rustc", "--edition=2024", d.HERE/"driver_controls.rs",
                        "-o", cls.binary], check=True)

    def control(self, case, **extra):
        work = Path(tempfile.mkdtemp(dir=self.root))
        if case == "occupied":
            (work / "visits-1.txt").write_text("reserved")
        result = subprocess.run([self.binary, work, case], env={"PATH": os.defpath, **extra})
        self.assertEqual(result.returncode == 0, case in ("editor", "search"))
        lines = (work / "children.jsonl").read_bytes()
        self.assertLessEqual(len(lines), 1 << 20)
        return work, [json.loads(line) for line in lines.splitlines()]

    def test_editor_driver_events(self):
        for case in ("editor", "search"):
            work, events = self.control(case)
            self.assertEqual(events[0], dict(event="prepared", invocation=3, mode="on",
                condition="E" if case == "editor" else "S", input=str(work/"project")))
            actual = (work/"actual").read_text().splitlines()
            self.assertEqual(len(actual), 86 if case == "editor" else 12)
            self.assertEqual(len(events), 2*len(actual)+1)
            for i, line in enumerate(actual, 1):
                pid, ticket, mode, dest = line.split()
                start, end = events[2*i-1:2*i+1]
                self.assertEqual((start.pop("event"), end.pop("event")), ("launch", "complete"))
                self.assertEqual((start["sequence"], start["pid"]), (i, int(pid)))
                self.assertEqual(start["executable"], "/bin/sh")
                self.assertTrue(start.items() <= end.items())
                self.assertIs(end["success"], True)
                if start["session"] == "find_in_files":
                    self.assertEqual((start["ticket"], start["mode"], start["sidecar"]), (ticket, mode, dest))
                else:
                    self.assertEqual((ticket, mode, dest), ("X", "X", "X"))
                    self.assertFalse({"ticket", "mode", "sidecar"} & start.keys())
                if start["session"] in ("type", "scroll"):
                    self.assertEqual((end["missed"], end["samples_ms"]), (1, [0.125]*999))
                if start["session"] in ("open", "startup"):
                    self.assertEqual(end["value_ms"], 12.25)
                if start["session"] in ("type", "scroll", "open"):
                    self.assertEqual(end["milestone"], "first_highlight")
        for case, count in (("truncate", 0), ("failure", 2), ("skip", 5),
                            ("override", 1), ("occupied", 3), ("overwrite", 25)):
            work, rows = self.control(case)
            self.assertEqual(len(rows), count)
            if case == "failure":
                self.assertEqual(rows[-1]["event"], "launch")
            if case == "occupied":
                self.assertEqual((work/"visits-1.txt").read_text(), "reserved")
        for key in ("ISOLATED_MODE", "ISOLATED_TICKET", "ISOLATED_SIDECAR"):
            self.assertEqual(len(self.control(key, **{key: "x"})[1]), 1)

    def test_editor_driver_pairs(self):
        work, rows = self.control("search")
        self.assertEqual(len({x["pid"] for x in rows[1::2]}), 12)
        for i, role in enumerate(("candidate", "baseline", "baseline", "candidate", "candidate", "baseline")):
            picker, search, find, hit = rows[1+i*4:5+i*4]
            for child in picker, find:
                self.assertEqual((child["round"], child["position"], child["role"]), (i//2+1, i%2+1, role))
            self.assertEqual((picker["session"], find["session"]), ("search", "find_in_files"))
            self.assertEqual((search["samples_ms"], hit["samples_ms"]), ([0.5]*100, [i+0.125]))
            self.assertEqual((find["ticket"], find["sidecar"]), (str(101+i), str(work/f"visits-{i+1}.txt")))

        src = d.HERE.parents[2]/"crates/storm-perf/src"
        root = self.root/"disposable"
        dst = root/"crates/storm-perf/src"
        dst.mkdir(parents=True)
        for name in d.PINS:
            shutil.copyfile(src/name, dst/name)
        original = (src/"main.rs").read_text()
        for bad in ("", "mod editor_logs;\nmod editor_logs;"):
            (dst/"main.rs").write_text(original.replace("mod editor_logs;", bad))
            with self.assertRaises(ValueError):
                d.mount(root)
        (dst/"main.rs").write_text(original)
        d.mount(root)
        main = (dst/"main.rs").read_text()
        self.assertEqual((dst/"session.rs").read_bytes(), (src/"session.rs").read_bytes())
        self.assertIn("let started = Instant::now();\n        let mut child = command.spawn()?", (dst/"session.rs").read_text())
        app = (src.parents[1]/"storm-app/src/perf/search.rs").read_text()
        self.assertLess(app.index("first = Some(micros(start));"), app.index("cancel.cancel();", app.index("first = Some(micros(start));")))
        search = main[main.index("fn measure_search("):main.index("fn measure_analysis(")]
        self.assertNotIn("Ok(false)", search)
        self.assertEqual(search.count("observed_child("), 2)
        self.assertEqual(search.count("driver::complete("), 2)
        self.assertIn('if editor {\n        measure_editor_session(targets, work, runs, launches, args)?;\n'
                      '    }\n    measure_project(targets, &fixture, runs, Target::measure_search)?;\n'
                      '    driver::finish()\n}', main)
        for a, b in [("fn measure_project(", "fn analysis_fixture("),
                     ("fn measure_editor_session(", "fn measure_idle_pair("),
                     ("fn report(&self", "fn editor_interval(")]:
            self.assertEqual(original[original.index(a):original.index(b)], main[main.index(a):main.index(b)])
        self.assertIn("fn editor_driver_preflight()", main)
        self.assertIn('return Err(io::Error::other("driver stderr overflow"))', (dst/"editor_logs.rs").read_text())
        self.assertIn("super::driver::complete(sessions.last()", (dst/"editor_logs.rs").read_text())


if __name__ == "__main__":
    unittest.main()
