"""Actions only. Build the disposable driver and run controlled children."""
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import driver


class Mounted(unittest.TestCase):
    def test_typing_pair_driver_and_outputs(self):
        repo = driver.HERE.parents[2]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            for name in ("Cargo.toml", "Cargo.lock"):
                shutil.copyfile(repo / name, root / name)
            for name in ("crates", "xtask", ".github/workflows"):
                shutil.copytree(repo / name, root / name)
            src = root / "crates/storm-perf/src"
            for name in driver.PINS:
                path = src / name
                original = path.read_bytes()
                path.write_bytes(original + b"\n")
                with self.assertRaisesRegex(ValueError, "changed"):
                    driver.mount(root)
                path.write_bytes(original)
            driver.mount(root)
            with self.assertRaisesRegex(ValueError, "changed"):
                driver.mount(root)
            result = subprocess.run(
                ["cargo", "test", "--locked", "-p", "storm-perf", "--bin", "storm-perf",
                 "typing_pair_preflight::", "--", "--test-threads=1"],
                cwd=root, stdout=subprocess.PIPE, text=True, timeout=600)
            print(result.stdout)
            self.assertEqual(result.returncode, 0)
            for name in ("typing_pair_driver", "typing_pair_outputs"):
                self.assertIn(f"typing_pair_preflight::{name} ... ok", result.stdout)


if __name__ == "__main__":
    unittest.main()
