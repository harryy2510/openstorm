"""Fake paired invocations through the same file, schedule and comparison checks."""
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import collect as c
import provision as p
from sources import Invalid
from test_typing_binding import capture, journal, trace_for
from test_tail import inputs, set_frames, phase


class Capture(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.addCleanup(os.chdir, Path.cwd())
        os.chdir(tmp.name)
        self.root = Path.cwd()/"private"
        self.root.mkdir(mode=0o700)
        c.OUT.mkdir()
        self.enterContext(patch.object(c.measure, "FILES", 3))
        c.measure.prepare(self.root/"cache")
        c.save(c.OUT/"fixture.json", c.measure.snapshot(self.root/"cache"))
        c.save(c.OUT/"schedule.json", dict(plan=list(c.tail.schedule()), GITHUB_RUN_ID="700"))
        hashes = {}
        for name in ("driver", "A", "B"):
            (self.root/name).write_bytes(name.encode())
            hashes[name] = c.digest(name.encode())
        (c.OUT/"driver.patch").write_bytes(b"patch")
        (c.OUT/"toolchain.txt").write_bytes(b"rustc")
        c.save(c.OUT/"sources.json", dict(hashes=hashes, patch=c.digest(b"patch"),
               toolchain=c.digest(b"rustc"), mounted=p.TESTS, trees=p.TREES,
               checkouts=p.SOURCE, inputs=p.INPUTS))
        self.calls = []

    def test_typing_pair_opening(self):
        sha = "a"*40
        env = dict(GITHUB_REPOSITORY=p.REPO, GITHUB_EVENT_NAME="pull_request", GITHUB_RUN_ATTEMPT="1",
                   RUNNER_ENVIRONMENT="github-hosted", RUNNER_ARCH="ARM64", RUNNER_OS="macOS", REVIEWED=sha)
        line = "Independent GO " + sha
        pr = dict(author_association="OWNER", draft=False, base=dict(repo=dict(full_name=p.REPO), ref="main"),
                  head=dict(repo=dict(full_name=p.REPO), sha=sha, ref="agent/T173-typing-pairs"), body=line)
        event = dict(action="opened", pull_request=pr)
        p.guard(env, event, sha, "arm64")
        for obj, key, wrong in [(event, "action", "synchronize"), (event, "action", "reopened"),
                (pr, "body", ""), (pr, "body", line+"\n"+line), (pr, "body", line+"1"),
                (pr, "draft", True), (pr, "author_association", "MEMBER"), (pr["base"], "ref", "other"),
                (pr["head"]["repo"], "full_name", "fork"), (pr["head"], "ref", "wrong"),
                (env, "GITHUB_RUN_ATTEMPT", "2"), (env, "RUNNER_ENVIRONMENT", "self-hosted"),
                (env, "REVIEWED", "b"*40), (env, "GITHUB_EVENT_NAME", "push")]:
            with patch.dict(obj, {key: wrong}), self.assertRaises(Invalid):
                p.guard(env, event, sha, "arm64")
        with self.assertRaises(Invalid):
            p.guard(env, event, "b"*40, "arm64")
        with self.assertRaises(Invalid):
            p.mounted(b"running 0 tests\n")
        with self.assertRaises(Invalid):
            p.mounted(b"test typing_pair_preflight::typing_pair_driver ... ok\n")
        workflow = (p.HERE.parents[2]/".github/workflows/typing-pairs.yml").read_text()
        for setting in ["types: [opened]", "branches: [main]", "permissions:\n  contents: read\n\n",
                        "ref: ${{ github.event.pull_request.head.sha }}", "persist-credentials: false",
                        "github.run_attempt == 1", "if: always()", "path: evidence/", p.BRANCH]:
            self.assertIn(setting, workflow)
        actions = re.findall(r"uses: (\S+)", workflow)
        self.assertEqual(len(actions), 2)
        for action in actions:
            self.assertRegex(action, r"^actions/(checkout|upload-artifact)@[a-f0-9]{40}$")
        self.assertNotRegex(workflow, r"secrets|cache|workflow_dispatch|pull_request_target|retry")
        self.assertLess(workflow.index("provision.py\" guard"), workflow.index("provision.py\" build"))
        self.assertLess(workflow.index("provision.py\" build"), workflow.index("collect.py"))

    def test_typing_pair_opening_inputs(self):
        for name in ("driver.patch", "toolchain.txt"):
            path = c.OUT/name
            original = path.read_bytes()
            path.write_bytes(b"changed")
            with self.assertRaises(Invalid):
                c.collect(self.root, self.fake)
            path.write_bytes(original)
        path = c.OUT/"sources.json"
        manifest = c.decode(c.read(path))
        for key in ("trees", "checkouts", "mounted", "inputs"):
            c.save(path, dict(manifest, **{key: []}))
            with self.assertRaises(Invalid):
                c.collect(self.root, self.fake)
        self.assertEqual(self.calls, [])

    def fake(self, args, cwd, env, timeout):
        i = len(self.calls) + 1
        self.calls.append(i)
        pair = ("BA", "AA", "BB", "AB", "AB", "BB", "AA", "BA")[i-1]
        work = cwd/"work"
        self.assertEqual(cwd, self.root/f"pair-{i}")
        self.assertEqual(set(env), {"PATH", "HOME", "TMPDIR"})
        self.assertEqual(args[:2], [str(self.root/"driver"), "run"])
        flags = dict(zip(args[2::2], args[3::2], strict=True))
        self.assertEqual(len(flags)*2+2, len(args))
        self.assertEqual(flags, {
            "--app": str(self.root/pair[0]), "--base": str(self.root/pair[1]),
            "--revision": c.tail.REVISIONS[pair[0]], "--base-revision": c.tail.REVISIONS[pair[1]],
            "--run-id": "700", "--base-run-id": "700", "--launches": "5", "--runs": "3",
            "--idle-secs": "30", "--search-cache": str(self.root/"cache"), "--work": str(work),
            "--out": str(work/"pr.json"), "--base-out": str(work/"main.json"),
            "--mode": "off" if i <= 4 else "on", "--invocation": str(i)})
        (cwd/"driver.log").write_bytes(b"storm-perf: editor round 1 of 3, pr\ninvalid /private/secret\n")
        work.mkdir(mode=0o700)
        (_, _, _, reports), raw, events, index = capture(work, pair, i)
        for n in (5000, 10000):
            (work/f"{n}.ts").write_bytes(c.source(n))
        for name in c.LOGS:
            (work/name).write_bytes(b"/private/secret\nfind_io count=5\n")
        events[0]["input"] = events[-1]["input"] = str(self.root/"cache/search-fixture-v1")
        for event in events[1:] + raw:
            event["pid"] += 1000*i
            event["executable"] = str(self.root/Path(event["executable"]).name)
        for row, entry in zip(raw, index[::2], strict=True):
            seq = row["sequence"]
            samples = reports[row["role"]]["samples"]["keystroke_ms"]
            offset = 1 if self.fault == "reuse" else i
            row["frames"]["samples_us"][0] += offset
            value = row["frames"]["samples_us"][0]/1000
            samples[entry["frame_start"]] = events[seq*2]["samples_ms"][0] = value
            if i > 4:
                c.save(Path(row["path"]), trace_for(row))
        journal(work/"typing.jsonl", raw)
        journal(work/"events.jsonl", events)
        for role, report in reports.items():
            report.update(paired_launches=True, host="macos-aarch64")
            report["idle"].update(sample_seconds=30, elapsed_seconds=31, process_cpu_seconds=0,
                                  active_at_start=i != 2, active_throughout=i > 2)
            report["metrics"].update(empty_window_rss_mb=80, idle_cpu_percent=0)
            for key in c.PROJECT:
                report["samples"][key] = [1, 2, 3]
                report["metrics"][key] = 2
            c.save(work/c.REPORTS[role], report)
        if self.fault == "timeout":
            raise subprocess.TimeoutExpired(args, timeout)
        if self.fault == "argv":
            args[3] = args[5]
        if self.fault == "hash":
            (self.root/"A").write_bytes(b"wrong")
        if self.fault == "fixture":
            (self.root/"cache/search-fixture-v1.ready").write_bytes(b"wrong")
        if self.fault == "input":
            path = work/"5000.ts"
            path.write_bytes(path.read_bytes().replace(b"const", b"wrong"))
        if self.fault == "missing":
            (work/"main.json").unlink()
        if self.fault == "partial":
            with (work/"events.jsonl").open("ab") as log:
                log.write(b'{"private":"secret')
        if self.fault == "focus":
            reports["baseline"]["idle"].update(active_at_start=False, active_throughout=True)
            c.save(work/"main.json", reports["baseline"])
        if self.fault == "idle":
            reports["baseline"]["idle"]["run_id"] = 50660339290
            c.save(work/"main.json", reports["baseline"])
        if self.fault == "highlight":
            del events[46]["milestone"]
            journal(work/"events.jsonl", events)
        if self.fault == "index":
            journal(work/"editor-rounds.log", index[:-1])
        if self.fault == "oversize":
            (work/"pr/type-1.log").write_bytes(b"x"*65537)
        return subprocess.CompletedProcess(args, int(self.fault == "exit"))

    def test_typing_pair_join(self):
        self.fault = None
        c.collect(self.root, self.fake)
        self.assertEqual(self.calls, list(range(1, 9)))
        report = c.decode(c.read(c.OUT/"contrasts.json", 32 << 20))
        self.assertEqual(len(report["sessions"]), 48)
        self.assertEqual(len(report["comparisons"]), 36)
        self.assertEqual(c.decode(c.read(c.OUT/"assessment.json"))["outcome"], "inconclusive")
        for i in self.calls:
            folder = c.OUT/f"pair-{i}"
            self.assertEqual(c.read(folder/"pr/type-1.log"), b"find_io count=5")
            self.assertNotIn(str(self.root).encode(), c.read(folder/"events.jsonl"))
            self.assertEqual(len(list(folder.glob("traces/*.json"))), 6 if i > 4 else 0)

    def rejected(self, fault):
        self.fault = fault
        with self.assertRaises(SystemExit):
            c.collect(self.root, self.fake)
        self.assertEqual(self.calls, [1, 2] if fault == "reuse" else [1])
        self.assertTrue((c.OUT/f"pair-{len(self.calls)}/journal.json").exists())
        self.assertEqual(len(c.read(c.OUT/"pair-1/events.jsonl").splitlines()), 150)
        self.assertEqual(c.read(c.OUT/"pair-1/driver.log"), b"storm-perf: editor round 1 of 3, pr\ninvalid")
        self.assertFalse((c.OUT/"contrasts.json").exists())
        self.assertFalse((c.OUT/"assessment.json").exists())
        self.assertIn("reason", c.decode(c.read(c.OUT/"failure.json")))

    def test_typing_pair_interpretation(self):
        rows = inputs()
        for slot in rows.values():
            if slot["revision"] == c.tail.REVISIONS["B"]:
                set_frames(slot, [6000]*1000)
        report = c.tail.report(list(rows.values()))
        self.assertEqual(c.assess(report)["outcome"], "mechanism review")
        for row in report["invocations"]:
            if "slowdown" in row:
                with patch.dict(row, slowdown=False):
                    self.assertEqual(c.assess(report)["outcome"], "inconclusive")
        for row in report["comparisons"]:
            if row["kind"] == "second_minus_first":
                for gap in (2000, -2000, 2001):
                    with patch.dict(row["delta"], p99_us=gap):
                        self.assertEqual(c.assess(report)["outcome"], "inconclusive")
        rows[5, 1, 2]["phases"][0] = phase(6000000, dispatch=3000000)
        self.assertEqual(c.assess(c.tail.report(list(rows.values())))["outcome"], "inconclusive")


for fault in ("timeout", "argv", "hash", "fixture", "input", "missing", "idle", "highlight",
              "index", "oversize", "exit", "reuse", "partial", "focus"):
    setattr(Capture, "test_typing_pair_join_" + fault, lambda self, f=fault: self.rejected(f))


if __name__ == "__main__":
    unittest.main()
