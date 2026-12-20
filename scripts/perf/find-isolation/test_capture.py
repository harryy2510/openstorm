"""Exercise the opening and real collection loop without launching an app."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import capture as c
import opening as o
import test_effects
from test_visit_binding import TOTAL, encode, logs, operations
from sources import Invalid

READY = b"isolated_git_ready" + b"".join(
    b" " + key + b"=1,1,1,1,1,1,0,0" for key in (b"ready", b"start", b"end", b"returned")) + b"\n"


class Capture(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.addCleanup(os.chdir, Path.cwd())
        os.chdir(tmp.name)
        self.enterContext(patch.object(c.m, "FILES", 3))

    def test_isolated_opening(self):
        sha = "a"*40
        env = dict(GITHUB_REPOSITORY=o.REPO, GITHUB_EVENT_NAME="pull_request", GITHUB_RUN_ATTEMPT="1",
                   RUNNER_ENVIRONMENT="github-hosted", RUNNER_ARCH="ARM64", RUNNER_OS="macOS", REVIEWED=sha)
        line = "Independent GO " + sha
        pr = dict(author_association="OWNER", draft=False, base=dict(repo=dict(full_name=o.REPO), ref="main"),
                  head=dict(repo=dict(full_name=o.REPO), sha=sha, ref="agent/T150-find-isolation"), body=line)
        event = dict(action="opened", pull_request=pr)
        o.guard(env, event, sha, "arm64")
        for obj, key, wrong in [(event, "action", "synchronize"), (event, "action", "reopened"),
                (pr, "body", ""), (pr, "body", line+"\n"+line), (pr, "body", line+"1"),
                (pr, "draft", True), (pr, "author_association", "MEMBER"), (pr["base"], "ref", "other"),
                (pr["head"]["repo"], "full_name", "fork"), (pr["head"], "ref", "wrong"),
                (env, "GITHUB_RUN_ATTEMPT", "2"), (env, "RUNNER_ENVIRONMENT", "self-hosted"),
                (env, "REVIEWED", "b"*40), (env, "GITHUB_EVENT_NAME", "push")]:
            with patch.dict(obj, {key: wrong}), self.assertRaises(Invalid):
                o.guard(env, event, sha, "arm64")
        with self.assertRaises(Invalid):
            o.guard(env, event, "b"*40, "arm64")
        with self.assertRaises(Invalid):
            o.mounted(Path.cwd(), lambda *args, **env: b"running 0 tests\n")
        workflow = (o.HERE.parents[2]/".github/workflows/find-isolation.yml").read_text()
        self.assertIn("types: [opened]", workflow)
        self.assertIn("github.run_attempt == 1", workflow)
        self.assertIn("ref: ${{ github.event.pull_request.head.sha }}", workflow)
        self.assertIn("persist-credentials: false", workflow)
        self.assertIn("permissions:\n  contents: read\n\njobs:", workflow)
        self.assertIn("if: always()", workflow)
        self.assertEqual(len(o.re.findall(r"uses: actions/[a-z-]+@[0-9a-f]{40}\n", workflow)), 2)
        for word in ("secrets.", "github.token", "cache@", "pull_request_target"):
            self.assertNotIn(word, workflow)

    def prepare(self, case):
        folder = Path.cwd()/case
        folder.mkdir()
        os.chdir(folder)
        self.addCleanup(os.chdir, folder.parent)
        c.OUT.mkdir()
        root = folder/"private"
        root.mkdir()
        hashes = {}
        for role in ("C", "D", "driver"):
            (root/role).write_bytes(role.encode())
            hashes[role] = c.digest(role.encode())
        c.save(c.OUT/"sources.json", dict(hashes=hashes))
        c.m.prepare(root/"cache")
        c.save(c.OUT/"fixture.json", c.m.snapshot(root/"cache"))
        self.calls = []
        self.case = case
        return root

    def fake(self, args, *, cwd, env, timeout, **kwargs):
        i = len(self.calls)
        self.calls.append(i)
        p = c.effects.PLAN[i]
        self.assertEqual(cwd.name, f"slot-{i}")
        self.assertEqual(Path(args[3]).read_text(), p["app"])
        self.assertEqual(Path(args[3]).relative_to(cwd.parent).as_posix(), c.m.PATHS[p["location"]])
        self.assertEqual(args[4:7], ["--search-only", "--runs", "1"])
        self.assertEqual(timeout, 180)
        self.assertEqual(env["ISOLATED_MODE"], p["mode"])
        if self.case == "timeout":
            raise subprocess.TimeoutExpired(args, timeout)
        on = int(p["mode"] == "on")
        header = [int(env["ISOLATED_TICKET"]), on, i+100, 42*on, 1, 1000, 0,
                  10250, 1, 1, 0, 1, 40000, 42, TOTAL, TOTAL, TOTAL, TOTAL, 3*TOTAL]
        log = logs(cpu=31000+i)
        values = {c.m.HIT: 40, c.m.PICKER[0]: 1, c.m.PICKER[1]: i+2}
        if self.case == "overlap":
            log = log.replace(b"git_jobs=0 git_overlap_us=0", b"git_jobs=1 git_overlap_us=815")
        if self.case == "ticket":
            header[0] = 0
        if self.case == "mode":
            header[1] = 1
        if self.case == "reuse":
            values[c.m.PICKER[1]] = 2
        if self.case == "worker":
            header[2] = 100
        if self.case == "digest":
            Path(args[3]).chmod(0o700)
            Path(args[3]).write_bytes(b"other")
        if self.case == "fixture":
            (cwd.parent/"cache"/(c.m.FIXTURE+".ready")).write_bytes(b"0")
        if self.case == "path":
            args[3] = str(cwd.parent/c.m.PATHS["Y"])
        (cwd/"pr").mkdir()
        (cwd/"pr/find-in-files-0.log").write_bytes(
            log + (b"" if self.case in ("ready", "overlap") else READY))
        if self.case != "overlap":
            Path(args[-1]).write_bytes(encode(dict(host="macos-aarch64", paired_launches=False,
                metrics=values, samples={k: [v] for k, v in values.items()})))
        Path(env["ISOLATED_SIDECAR"]).write_bytes(encode(header)+encode(c.effects.IDS)
                                              + (self.rows if on else b"[]\n")+log)
        return subprocess.CompletedProcess(args, int(self.case == "overlap"))

    def test_isolated_launch(self):
        for case, reason in (("path", "wrong observed launch"), ("digest", "binary drift"),
                             ("reuse", "reused launch evidence"), ("timeout", "TimeoutExpired"),
                             ("overlap", "git_jobs=1 git_overlap_us=815"), ("ticket", "unbound launch"),
                             ("mode", "unbound launch"), ("fixture", "fixture marker"),
                             ("worker", "reused worker"), ("ready", "ValueError")):
            with self.subTest(case=case), patch.object(c.effects, "report") as report:
                root = self.prepare(case)
                with self.assertRaises(SystemExit):
                    c.collect(root, self.fake)
                report.assert_not_called()
                i = int(case in ("reuse", "worker"))
                self.assertEqual(self.calls, list(range(i+1)))
                error = json.loads((c.OUT/"failure.json").read_bytes())
                self.assertIn(reason, error["reason"])
                self.assertEqual(error["index"], i)
                journal = json.loads((c.OUT/f"slot-{i}/journal.json").read_bytes())
                self.assertEqual(journal["index"], i)
                if case == "overlap":
                    self.assertEqual(journal["logs"]["find_worker"]["git_overlap_us"], 815)
                self.assertFalse((c.OUT/"contrasts.json").exists())
                os.chdir(root.parent.parent)

    def test_isolated_report(self):
        root = self.prepare("complete")
        self.rows = encode(operations())
        c.collect(root, self.fake)
        self.assertEqual(self.calls, list(range(64)))
        result = json.loads((c.OUT/"contrasts.json").read_bytes())
        self.assertEqual(len(result["on_visits"]), 2501)
        self.assertEqual(result["assessment"]["outcome"], "inconclusive")
        self.assertIn("reason", json.loads((c.OUT/"dm.json").read_bytes()))
        self.assertEqual(len(list(c.OUT.glob("slot-*/visits.txt"))), 64)
        with patch.object(c.effects, "IDS", c.effects.IDS[:2]):
            slots = test_effects.slots()
            test_effects.inject(slots, lambda p: 20*(p["location"] == "Y"))
            handoff = c.handoff(c.effects.report(slots, test_effects.HASHES))
            self.assertEqual(handoff["factor"], "Y-X")
            self.assertEqual(handoff["evidence"]["open"][0]["signs"],
                             dict(elapsed=1, user=0, system=0))


if __name__ == "__main__":
    unittest.main()
