"""Offline app mount checks. T251 runs the GPUI preflight on each pinned tree."""
from pathlib import Path
import shutil
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import callback


class CallbackMount(unittest.TestCase):
    def test_startup_callback_isolation(self):
        repo = callback.HERE.parents[2]
        with self.assertRaisesRegex(ValueError, "disposable"):
            callback.mount(repo)
        with tempfile.TemporaryDirectory() as work:
            root = Path(work).resolve()
            src = root / callback.SRC
            (src / "perf").mkdir(parents=True)
            for name in callback.PINS:
                shutil.copyfile(repo / callback.SRC / name, src / name)
            perf = src / "perf.rs"
            idle = src / "perf/idle.rs"
            before = perf.read_text(), idle.read_text()
            for path, site in [(perf, "first.first_frame"), (idle, "fn announce"),
                               (perf, "out.flush()"), (perf, "writeln!(out,")]:
                original = path.read_text()
                self.assertIn(site, original)
                path.write_text(original.replace(site, "drift"))
                with self.assertRaisesRegex(ValueError, "changed"):
                    callback.mount(root)
                path.write_text(original)
                self.assertEqual((perf.read_text(), idle.read_text()), before)
            callback.mount(root)
            mounted = perf.read_text()
            self.assertIn(callback.OBSERVED, mounted)
            self.assertIn('writeln!(out, "{MARK}{json}")?;\n    out.flush()', mounted)
            self.assertIn("pub(super) fn announce", idle.read_text())
            for test in ("startup_callback_order", "startup_callback_isolation"):
                self.assertIn("async fn " + test, mounted)
            with self.assertRaisesRegex(ValueError, "changed"):
                callback.mount(root)


if __name__ == "__main__":
    unittest.main()
