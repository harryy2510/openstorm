"""Deterministic process samples for the Mac ZIP smoke."""

from pathlib import Path
import unittest

from lint_children import APP, HELPER, SERVER, LintChildren

BUNDLE = Path("/Relocated Applications/OpenStorm.app")
IMAGE = BUNDLE / APP
LINT = BUNDLE / HELPER
TSC = BUNDLE / SERVER
OTHER = Path("/usr/local/bin/tsgolint")


class LaunchEvidence(unittest.TestCase):
    def setUp(self):
        self.children = LintChildren(BUNDLE, False)

    def test_pre_exec_resolves_once_per_snapshot(self):
        for pid, phase in enumerate(("saved", "reported", "removed"), start=2):
            self.children.sample(phase, {1: TSC, pid: IMAGE})
            self.children.sample(phase, {1: TSC, pid: None})
            self.assertEqual(self.children.helpers, set())
            for _ in range(2):
                self.children.sample(phase, {1: TSC, pid: LINT})
            self.assertEqual(self.children.helpers, {pid})
            self.children.sample(phase, {1: TSC})
            self.children.checkpoint(phase, lambda child: child == 1)
        self.children.sample("closed", {})
        self.children.checkpoint("closed", lambda child: False)
        self.assertEqual(self.children.seen, {1, 2, 3, 4})

    def test_unresolved_even_with_a_proven_helper(self):
        for path in (None, IMAGE):
            children = LintChildren(BUNDLE, False)
            children.sample("saved", {1: path, 2: LINT})
            with self.assertRaisesRegex(RuntimeError, "unresolved"):
                children.checkpoint("saved", lambda pid: False)
            with self.assertRaisesRegex(RuntimeError, "disappeared"):
                children.sample("saved", {})

    def test_unknown_and_changed_images(self):
        for first in (IMAGE, TSC, LINT):
            children = LintChildren(BUNDLE, False)
            children.sample("saved", {1: first})
            with self.assertRaisesRegex(RuntimeError, "unexpected|changed"):
                children.sample("saved", {1: OTHER})

    def test_missing_helper_and_shutdown_forbid_launch(self):
        for phase in ("missing", "closed"):
            children = LintChildren(BUNDLE, phase == "missing")
            children.sample(phase, {1: IMAGE})
            children.sample(phase, {1: TSC, 2: IMAGE})
            with self.assertRaisesRegex(RuntimeError, "unexpected"):
                children.sample(phase, {1: TSC, 2: LINT})

    def test_missed_duplicate_reused_or_live_helper(self):
        with self.assertRaisesRegex(RuntimeError, "wrong bundled launches"):
            self.children.checkpoint("saved", lambda pid: False)
        self.children.sample("saved", {2: LINT})
        with self.assertRaisesRegex(RuntimeError, "survived publication"):
            self.children.checkpoint("saved", lambda pid: True)
        self.children.checkpoint("saved", lambda pid: False)
        with self.assertRaisesRegex(RuntimeError, "reused"):
            self.children.sample("reported", {2: LINT})
        self.children.sample("reported", {3: LINT, 4: LINT})
        with self.assertRaisesRegex(RuntimeError, "wrong bundled launches"):
            self.children.checkpoint("reported", lambda pid: False)


if __name__ == "__main__":
    unittest.main()
