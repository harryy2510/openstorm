"""Offline agent-scripts tests for the disposable Git patch."""
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from git_ready import HERE, SRC, apply, decode


class GitReady(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.src = self.root / SRC
        for name in ("git_panel.rs", "perf/search.rs", "perf/search/worker.rs"):
            target = self.src / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(HERE.parents[2] / SRC / name, target)
        self.worker = self.src / "perf/search/worker.rs"
        self.search = self.src / "perf/search.rs"

    def test_isolated_git_ready_and_race(self):
        before = self.search.read_text()
        apply(self.root)
        after = self.search.read_text()
        picker = before[before.index("let inputs = loop {") + len("let inputs = "):
                        before.index("};\n        let result = match inputs")]
        self.assertIn(picker, after)
        self.assertIn(before[before.index("async fn measure("):], after)
        self.assertIn('Err(_) => break Err(io::Error::other("lost Find window"))', after)
        self.assertIn("Instant::now() >= deadline", after)
        self.assertIn("async fn isolated_git_ready(", self.worker.read_text())

        # Compile the actual patched counters, worker guard and bracket. Leave
        # only GPUI dispatch and the platform CPU clock adapter for T150.
        w = self.worker.read_text()
        source = """
use std::sync::Mutex;
use std::time::{Duration, Instant};
""" + w[w.index("pub(crate) enum Scan"):w.index("// Production observes")] + (
            w[w.index("#[derive(Default)]\nstruct Jobs"):w.index("fn read() -> Reading")]
            + w[w.index("struct Record {"):w.index("pub(super) fn measure<T>")]
            + (HERE / "race.rs").read_text())
        harness = self.root / "bracket.rs"
        harness.write_text(source)
        binary = self.root / "test"
        subprocess.run(["rustc", "--edition=2024", "--test", harness, "-o", binary], check=True)
        subprocess.run([binary], check=True)

    def test_isolated_git_ready_sites(self):
        original = self.worker.read_text()
        for changed in (original.replace("let start = clock();", "changed"),
                        original + "\nlet end = clock();"):
            self.worker.write_text(changed)
            with self.assertRaises(ValueError):
                apply(self.root)
        with self.assertRaises(ValueError):
            apply(HERE.parents[2])

    def test_isolated_git_race_records(self):
        def log(row):
            return b"isolated_git_ready" + b"".join(
                b" " + key + b"=" + row for key in (b"ready", b"start", b"end", b"returned"))
        row = b"2,2,1,2,1,1,0,0"
        valid = log(row)
        self.assertEqual(decode(valid + b"\nfind_worker elapsed_us=5")["ready"][0], 2)
        for bad in (b"", valid + b"\n" + valid, valid.replace(b"start=", b"ready="),
                    valid.replace(row, b"3,3,1,3,1,1,0,0", 1), log(b"2,1,1,2,1,1,0,0"),
                    log(b"2,2,0,2,1,1,0,0"), log(b"2,2,1,1,1,1,0,0"),
                    log(b"2,2,1,2,1,1,0,1"), log(b"2,2,1,2,1,1,1,0"),
                    log(b"2,2,1,2,1,1,0"), log(b"9" * 2048)):
            with self.assertRaises(ValueError):
                decode(bad)


if __name__ == "__main__":
    unittest.main()
