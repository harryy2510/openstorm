"""Exercise the actual driver offline. Controlled tapes deliberately have no playback schema."""
from copy import deepcopy
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import launch
from sources import Invalid
from test_contrasts import expected_order, SOURCES

HEAD, MERGE = "a"*40, "b"*40
REPO = "harryy2510/openstorm"
CANVAS = (0, 0, 800, 550, 2)


def sha(path):
    return sha256(path.read_bytes()).hexdigest()


def encode(path, binding):
    envelope = json.loads(path.read_bytes())
    tag, run = envelope["tag"], envelope["run"]
    if run != "live" or tag != binding.launch:
        raise ValueError("not a live result")
    return b"\x00opaque\xff" + tag.encode()


class Controls(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = root = Path(temp.name).resolve()
        self.fixture = root / "10000.ts"
        self.fixture.write_bytes(b"controlled fixture")
        self.fixture_hash = sha(self.fixture)
        self.targets()
        patches = root / "patches"
        patches.mkdir()
        for name in launch.PATCHES:
            (patches / name).write_bytes(name.encode())
        self.inputs = dict(
            env=dict(GITHUB_REPOSITORY=REPO, GITHUB_EVENT_NAME="pull_request",
                     GITHUB_HEAD_REF="agent/T139-scroll-live", GITHUB_BASE_REF="main",
                     GITHUB_RUN_ATTEMPT="1", GITHUB_RUN_ID="739", GITHUB_SHA=MERGE,
                     RUNNER_ENVIRONMENT="github-hosted", RUNNER_OS="macOS", RUNNER_ARCH="ARM64",
                     REVIEWED=HEAD),
            event=dict(action="opened", repository=dict(full_name=REPO), pull_request=dict(
                draft=False, author_association="OWNER",
                head=dict(repo=dict(full_name=REPO), ref="agent/T139-scroll-live", sha=HEAD),
                base=dict(repo=dict(full_name=REPO), ref="main"))),
            checkout=HEAD, reviewed=HEAD,
            sources=dict(SOURCES, HOOK="6ea4b3538e4041d5409cf198e4e5f64a5b773cfe"),
            parents=dict(deepcopy(launch.PARENTS),
                         M=[SOURCES["P"], "8ea25515eba037c5b62a54c093777d33589c6206"]),
            dependencies=launch.DEPENDENCIES.copy(), patch_dir=patches,
            patches={p.name: sha(p) for p in patches.iterdir()})
        self.count = 0

    def targets(self, fault=""):
        self.binaries = {}
        for side, source in SOURCES.items():
            path = self.root / side
            path.write_text(f"#!{sys.executable} -I\nBUILD={side!r}\nSOURCE={source!r}\nFAULT={fault!r}\n"
                            + (HERE / "launch_control.py").read_text())
            path.chmod(0o700)
            self.binaries[side] = sha(path)

    def drive(self, **kw):
        self.count += 1
        self.work = self.root / str(self.count)
        return launch.drive(self.work, self.inputs, self.binaries, self.fixture_hash, CANVAS, encode, **kw)

    def rejected(self, complete=0, *, reason=None, **kw):
        with self.assertRaises((Invalid, OSError, ValueError, subprocess.TimeoutExpired)) as failure:
            self.drive(**kw)
        if reason is not None:
            self.assertEqual(str(failure.exception), reason)
        data = (self.work / "failure.json").read_bytes()
        self.assertLess(len(data), 256)
        self.assertNotIn(str(self.root).encode(), data)
        self.assertEqual(json.loads(data)["complete"], complete)
        self.assertFalse((self.work / "comparison.json").exists())

    def test_live_launch_order(self):
        observed, bindings = self.drive()
        self.assertEqual([key for key, _, _ in observed], list(expected_order()))
        self.assertEqual(len(observed), 192)
        self.assertEqual(len(bindings), 64)
        self.assertEqual(len({pid for _, pid, _ in observed}), 192)
        self.assertEqual(len({p for _, _, p in observed}), 192)
        tickets, captures = set(), {}
        for n, (key, pid, path) in enumerate(observed):
            block, mode, pair, pos, run = key
            tag = f"{block}-{mode}-{pair}-{pos}"
            side = pair[pos]
            target = side if side in "PM" else "B"
            b = bindings[tag]
            self.assertEqual((b.launch, b.side, b.source, b.binary, b.mode, b.canvas, b.fixture, b.size),
                             (tag, side, SOURCES[target], sha(self.root / target), mode,
                              CANVAS, self.fixture_hash, self.fixture.stat().st_size))
            log = json.loads((self.work / f"{n}.log").read_bytes())
            self.assertEqual(log["key"], list(key))
            self.assertEqual((log["pid"], log["tag"], log["journal"]), (pid, tag, sha(path)))
            self.assertEqual(json.loads(path.read_bytes()), dict(tag=tag, run=run, pid=pid,
                             ticket=log["ticket"], journal="opaque"))
            self.assertNotIn(log["ticket"], bindings)
            tickets.add(log["ticket"])
            if run == "live":
                captures[tag] = sha(self.work / (tag + ".tape"))
                self.assertEqual(captures[tag], sha256(encode(path, b)).hexdigest())
            self.assertEqual(log["tape"], captures[tag])
            if n in (0, 98, 191):
                print("controlled", key, "pid", pid, "capture", tag, "sha256", log["tape"][:12])
        self.assertEqual(len(tickets), 192)
        self.assertEqual(len(set(captures.values())), 64)

    def test_live_launch_order_substitutions(self):
        for fault in ("argv", "ticket", "pid", "selected", "key", "launch", "mode", "side",
                      "source", "binary", "fixture", "size", "canvas", "journal", "missing",
                      "overflow", "REUSE_PATH", "OPENSTORM_SCROLL_OUTPUT", "OPENSTORM_PERF",
                      "FIXTURE_BYTES", "SYNTAX_SLOT", "REVIEWED", "GITHUB_RUN_ID", "LIVE_RUN"):
            with self.subTest(fault=fault):
                self.targets(fault)
                self.rejected()
        for fault, count in (("duplicate output", 1), ("REPLAY_FILE", 2), ("drift", 2),
                             ("swap PP", 14), ("swap RR", 44), ("copied", 1), ("alias", 2)):
            with self.subTest(fault=fault):
                self.targets(fault)
                self.rejected(count)
        self.assertTrue((self.work / "2.log").is_symlink())
        self.assertEqual(sha(self.work / "0.journal"), json.loads((self.work / "0.log").read_bytes())["journal"])
        self.targets("timeout")
        self.rejected(timeout=0.25)
        self.assertIn(json.loads((self.work / "failure.json").read_bytes())["error"],
                      ("TimeoutError", "TimeoutExpired"))
        self.targets("fixture drift")
        self.rejected()

    def test_live_launch_order_envelopes(self):
        for run, slot in (("live", 0), ("first", 2)):
            for field in ("ticket", "pid", "tag", "run"):
                with self.subTest(run=run, field=field):
                    self.targets(f"envelope {run} {field}")
                    with patch.object(launch, "receive", wraps=launch.receive) as child:
                        self.rejected(slot, reason="switched journal")
                    self.assertEqual(child.call_count, slot + 1)
                    self.assertEqual((self.work / f"{slot}.log").read_bytes(), b"")
                    if run == "live":
                        self.assertFalse(list(self.work.glob("*.tape")))

    def test_live_launch_order_log_identity(self):
        for fault, reason in (("replace log", "replaced or resized output"),
                              ("write log", "unexpected log bytes")):
            with self.subTest(fault=fault):
                self.targets(fault)
                self.rejected(reason=reason)
                self.assertEqual((self.work / "0.log").read_bytes(), b"fake")
                self.assertFalse((self.work / "1.log").exists())

    def test_live_launch_order_preflight(self):
        rows = list(expected_order())
        with patch.object(launch, "receive") as child:
            for bad in (rows[:-1], [rows[1], *rows[1:]], rows[::-1]):
                with patch.object(launch.contrasts, "schedule", return_value=bad):
                    self.rejected()
            for key in ("OPENSTORM_PERF_DELAY_US", "OPENSTORM_SCROLL_TICKET", "REPLAY_FILE",
                        "REUSE_PATH", "ISOLATED_DELAY", "NATIVE_ROW_CONTROL", "SYNTAX_SLOT"):
                with patch.dict(os.environ, {key: ""}):
                    self.rejected()
            self.binaries["B"] = self.binaries["P"]
            self.rejected()
            self.targets()
            (self.root / "B").write_bytes(b"replaced")
            self.rejected()
            child.assert_not_called()

    def test_live_launch_inputs(self):
        self.assertEqual(launch.opening(**self.inputs), (HEAD, MERGE, "739"))
        mutations = [
            ("checkout", MERGE), ("reviewed", MERGE), ("env.REVIEWED", MERGE),
            ("env.GITHUB_SHA", HEAD), ("env.GITHUB_REPOSITORY", "fork"),
            ("env.GITHUB_EVENT_NAME", "pull_request_target"), ("env.GITHUB_RUN_ATTEMPT", "2"),
            ("env.GITHUB_HEAD_REF", "agent/T134-scroll-replay"), ("env.GITHUB_BASE_REF", "other"),
            ("env.RUNNER_OS", "Linux"), ("env.RUNNER_ARCH", "X64"), ("env.RUNNER_ENVIRONMENT", "self-hosted"),
            ("event.action", "synchronize"), ("event.repository.full_name", "fork"),
            ("event.pull_request.head.ref", "other"), ("event.pull_request.base.ref", "other"),
            ("event.pull_request.head.sha", MERGE), ("event.pull_request.head.repo.full_name", "fork"),
            ("event.pull_request.base.repo.full_name", "fork"), ("event.pull_request.draft", True),
            ("event.pull_request.author_association", "MEMBER")]
        for k in self.inputs["sources"]:
            mutations.extend([(f"sources.{k}", HEAD), (f"parents.{k}", [MERGE])])
        for k in self.inputs["dependencies"]:
            mutations.append((f"dependencies.{k}", "f"*64))
        original = self.inputs
        with patch.object(launch, "receive") as child:
            for field, value in mutations:
                with self.subTest(field=field):
                    self.inputs = data = deepcopy(original)
                    *keys, name = field.split(".")
                    for key in keys:
                        data = data[key]
                    data[name] = value
                    self.rejected()
            self.inputs = original
            for name in launch.PATCHES:
                path = original["patch_dir"] / name
                path.write_bytes(b"substitution")
                self.rejected()
                path.write_bytes(name.encode())
            child.assert_not_called()


if __name__ == "__main__":
    unittest.main()
