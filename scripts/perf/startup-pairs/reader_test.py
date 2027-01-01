"""Actions only. Compile the disposable driver and reconcile its controlled runs."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import reader

sys.path.insert(0, str(reader.HERE.parent / "editor-order"))
import prefix


class Mounted(unittest.TestCase):
    def test_mounted_reader(self):
        repo = reader.HERE.parents[2]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            for name in ("Cargo.toml", "Cargo.lock"):
                shutil.copyfile(repo / name, root / name)
            for name in ("crates", "xtask", ".github/workflows"):
                shutil.copytree(repo / name, root / name)
            src = root / "crates/storm-perf/src"
            for name in reader.driver.PINS:
                path = src / name
                original = path.read_bytes()
                path.write_bytes(original + b"\n")
                with self.assertRaisesRegex(ValueError, "changed"):
                    reader.mount(root)
                path.write_bytes(original)
            reader.mount(root)
            with self.assertRaisesRegex(ValueError, "changed"):
                reader.mount(root)
            result = subprocess.run(
                ["cargo", "test", "--locked", "-p", "storm-perf", "--lib", "--bin", "storm-perf",
                 "startup_reader_", "--", "--test-threads=1"],
                cwd=root, env=dict(os.environ, STARTUP_PREFLIGHT_OUT=str(root)),
                stdout=subprocess.PIPE, text=True, timeout=600)
            print(result.stdout)
            self.assertEqual(result.returncode, 0)
            for test in ("session::reader_tests::startup_reader_queue",
                         "startup_reader_preflight::startup_reader_capture",
                         "startup_reader_preflight::startup_reader_lifetime"):
                self.assertEqual(result.stdout.splitlines().count(f"test {test} ... ok"), 1)
            for mode, invocation in (("off", 4), ("on", 5)):
                folder = root / mode
                work = folder / "work"
                targets = {role: dict(executable=str(folder / f"child-{side}"),
                                      revision=side * 40, run_id=123)
                           for role, side in zip(prefix.ROLES, "ab")}
                reports = {role: json.loads((work / f"{name}.json").read_bytes())
                           for role, name in prefix.DIRS.items()}
                prepared = dict(event="prepared", condition="E", mode=mode,
                                invocation=invocation, input=str(folder / "search-fixture-v1"))
                events = [json.loads(line) for line in (work / "events.jsonl").read_bytes().splitlines()]
                self.assertEqual(len(prefix.reconcile(work, targets, prepared, events, reports)), 12)


if __name__ == "__main__":
    unittest.main()
