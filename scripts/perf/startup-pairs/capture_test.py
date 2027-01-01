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
import capture as c
import setup_capture as p
from sources import Invalid
from balance_test import synthetic, journal, MS


class Capture(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.addCleanup(os.chdir, Path.cwd())
        os.chdir(tmp.name)
        self.root = Path.cwd()/"private"
        self.root.mkdir(mode=0o700)
        c.OUT.mkdir()
        self.enterContext(patch.object(c.typing.measure, "FILES", 3))
        c.typing.measure.prepare(self.root/"cache")
        c.save(c.OUT/"fixture.json", c.typing.measure.snapshot(self.root/"cache"))
        c.save(c.OUT/"schedule.json", dict(p.PLAN, GITHUB_RUN_ID="700", GITHUB_RUN_ATTEMPT="1"))
        hashes, patches = {}, {}
        for role in p.TESTS:
            (self.root/role).write_bytes(role.encode())
            hashes[role] = c.digest(role.encode())
            (c.OUT/f"{role}.patch").write_bytes(b"patch")
            patches[role] = c.digest(b"patch")
        (c.OUT/"toolchain.txt").write_bytes(b"rustc")
        c.save(c.OUT/"sources.json", dict(hashes=hashes, patches=patches, toolchain=c.digest(b"rustc"),
               mounted=p.TESTS, inputs=p.INPUTS, fixture=c.digest(c.read(c.OUT/"fixture.json")),
               schedule=c.digest(c.read(c.OUT/"schedule.json"))))
        self.pin = c.digest(c.read(c.OUT/"sources.json"))
        self.calls = []
        self.fault = None

    def test_startup_opening(self):
        sha = "a"*40
        env = dict(GITHUB_REPOSITORY=p.REPO, GITHUB_EVENT_NAME="pull_request", GITHUB_RUN_ATTEMPT="1",
                   RUNNER_ENVIRONMENT="github-hosted", RUNNER_ARCH="ARM64", RUNNER_OS="macOS", REVIEWED=sha)
        line = "Independent GO " + sha
        pr = dict(author_association="OWNER", draft=False, base=dict(repo=dict(full_name=p.REPO), ref="main"),
                  head=dict(repo=dict(full_name=p.REPO), sha=sha, ref="agent/T251-startup-pairs"), body=line)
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
            p.mounted("driver", b"running 0 tests\n")
        with self.assertRaises(Invalid):
            p.mounted("driver", b"test typing_pair_preflight::typing_pair_driver ... ok\n")
        workflow = (p.HERE.parents[2]/".github/workflows/startup-pairs.yml").read_text()
        for setting in ["types: [opened]", "branches: [main]", "permissions:\n  contents: read\n\n",
                        "ref: ${{ github.event.pull_request.head.sha }}", "persist-credentials: false",
                        "github.run_attempt == '1'", "if: always()", "path: evidence/", p.BRANCH]:
            self.assertIn(setting, workflow)
        actions = re.findall(r"uses: (\S+)", workflow)
        self.assertEqual(len(actions), 2)
        for action in actions:
            self.assertRegex(action, r"^actions/(checkout|upload-artifact)@[a-f0-9]{40}$")
        self.assertNotRegex(workflow, r"secrets|cache|workflow_dispatch|pull_request_target|retry")
        self.assertLess(workflow.index("setup_capture.py\" guard"), workflow.index("setup_capture.py\" build"))
        self.assertLess(workflow.index("setup_capture.py\" build"), workflow.index("/capture.py"))

        merge = dict(sha=c.REVISIONS["B"], tree=dict(sha=p.TREES["B"]),
                     parents=[dict(sha=x) for x in p.SOURCE.values()])
        p.merge(merge)
        for key, value in [("sha", p.SOURCE["B"]), ("parents", merge["parents"][::-1]),
                           ("tree", dict(sha=p.TREES["A"]))]:
            with patch.dict(merge, {key: value}), self.assertRaises(Invalid):
                p.merge(merge)
        for role, tests in p.TESTS.items():
            lines = [f"test {test} ... ok".encode() for test in tests]
            p.mounted(role, b"\n".join(lines))
            for line in lines:
                with self.assertRaises(Invalid):
                    p.mounted(role, b"\n".join(x for x in lines if x != line))
        for name in ("fixture.json", "schedule.json", "sources.json", "driver.patch", "A.patch", "B.patch", "toolchain.txt"):
            path = c.OUT/name
            original = path.read_bytes()
            path.write_bytes(b"{}")
            with self.assertRaises(Invalid):
                c.capture(self.root, self.pin, self.fake)
            path.write_bytes(original)
        self.assertFalse(self.calls)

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
            "--revision": c.REVISIONS[pair[0]], "--base-revision": c.REVISIONS[pair[1]],
            "--run-id": "700", "--base-run-id": "700", "--launches": "5", "--runs": "3",
            "--idle-secs": "30", "--search-cache": str(self.root/"cache"), "--work": str(work),
            "--out": str(work/"pr.json"), "--base-out": str(work/"main.json"),
            "--mode": "off" if i <= 4 else "on", "--invocation": str(i)})
        (cwd/"driver.log").write_bytes(b"storm-perf: editor round 1 of 3, pr\ninvalid /private/secret\n")
        work.mkdir(mode=0o700)
        (_, _, _, reports), events, rows = synthetic(work, i)
        for n in (5000, 10000):
            (work/f"{n}.ts").write_bytes(c.typing.source(n))
        for name in c.typing.LOGS:
            (work/name).write_bytes(b"/private/secret\n")
        events[0]["input"] = events[-1]["input"] = str(self.root/"cache/search-fixture-v1")
        for event in events[1:] + rows:
            event["pid"] += 1000*i
            event["executable"] = str(self.root/Path(event["executable"]).name)
        for row in rows:
            row["app"][2] = row["pid"]
            journal(work/"traces"/f'{row["sequence"]}.json', [row["app"]])
        journal(work/"startup.jsonl", rows)
        journal(work/"events.jsonl", events)
        for role, report in reports.items():
            report.update(host="macos-aarch64")
            report["idle"].update(sample_seconds=30, elapsed_seconds=31, process_cpu_seconds=0,
                                  active_at_start=True, active_throughout=True)
            report["metrics"].update(empty_window_rss_mb=80, idle_cpu_percent=0)
            for key in c.typing.PROJECT:
                report["samples"][key] = [1, 2, 3]
                report["metrics"][key] = 2
            c.save(work/c.typing.REPORTS[role], report)
        if self.fault == "probe" and i == 5:
            journal(work/"startup.jsonl", rows[:-1])
        if self.fault == "order":
            events[53]["position"] = 2
            journal(work/"events.jsonl", events)
        if self.fault == "project":
            del reports["baseline"]["samples"]["analysis_index_cold_ms"]
            c.save(work/"main.json", reports["baseline"])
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
            reports["baseline"]["idle"]["run_id"] = 51103087920
            c.save(work/"main.json", reports["baseline"])
        if self.fault == "highlight":
            del events[46]["milestone"]
            journal(work/"events.jsonl", events)
        if self.fault == "oversize":
            (work/"pr/type-1.log").write_bytes(b"x"*65537)
        return subprocess.CompletedProcess(args, int(self.fault == "exit"))

    def test_startup_capture(self):
        c.capture(self.root, self.pin, self.fake)
        self.assertEqual(self.calls, list(range(1, 9)))
        report = c.decode(c.read(c.OUT/"contrasts.json", 2 << 20))
        self.assertEqual(len(report["launches"]), 240)
        self.assertEqual(c.decode(c.read(c.OUT/"assessment.json"))["outcome"], "inconclusive")
        for i in self.calls:
            folder = c.OUT/f"pair-{i}"
            self.assertEqual(len(c.read(folder/"events.jsonl").splitlines()), 150)
            self.assertEqual(len(list(folder.glob("traces/*.json"))), 30 if i > 4 else 0)
        for path in c.OUT.rglob("*"):
            if path.is_file():
                data = c.read(path, 2 << 20)
                self.assertNotIn(str(self.root).encode(), data)
                self.assertNotIn(b"/private/secret", data)

    def rejected(self, fault):
        self.fault = fault
        with self.assertRaises(SystemExit):
            c.capture(self.root, self.pin, self.fake)
        self.assertEqual(self.calls, [1, 2, 3, 4, 5] if fault == "probe" else [1])
        self.assertTrue((c.OUT/f"pair-{len(self.calls)}/journal.json").exists())
        self.assertEqual(len(c.read(c.OUT/"pair-1/events.jsonl").splitlines()), 150)
        self.assertFalse((c.OUT/"assessment.json").exists())
        self.assertEqual(c.decode(c.read(c.OUT/"failure.json"))["outcome"], "inconclusive")

    def test_startup_contrasts(self):
        groups = []
        for i in range(1, 9):
            work = self.root/f"synthetic-{i}"
            work.mkdir()
            groups.append(synthetic(work, i)[0])
        report = c.balance.report(groups)
        rows = list(report["same_position_b_minus_a"])
        for s in report["invocations"]:
            if s["direction"] == "second_minus_first":
                s.update(median_gap_ns=0, candidate_minus_baseline_ns=0)
                continue
            s.update(median_crosses=True, median_gap_ns=30*MS)
            rows.extend(s["pairs"])
        for which in ("callback", "queue"):
            for row in rows:
                row.update(cold_ns=30*MS, crosses=True)
                if row["delivery_ns"]:
                    q = 30*MS if which == "queue" else 0
                    row["delivery_ns"].update(nested_to_entry=30*MS-q, pre_write=30*MS-q,
                        queue_change=q, first_frame_queue=q, spawn_to_frame1=0,
                        pre_write_to_reader_change=0)
            self.assertEqual(c.assess(report)["mechanism"], which)
            for s in report["invocations"]:
                for gap in (30, -30):
                    if s["direction"] == "second_minus_first":
                        change = dict(median_gap_ns=gap*MS)
                    else:
                        change = dict(median_crosses=False, median_gap_ns=min(0, gap)*MS)
                    with patch.dict(s, change):
                        self.assertEqual(c.assess(report)["outcome"], "inconclusive")
            with patch.dict(rows[0]["phases_ns"], frame1=30*MS):
                self.assertIsNone(c.assess(report)["mechanism"])
            with patch.dict(rows[-1]["delivery_ns"], pre_write_to_reader_change=40*MS):
                self.assertIsNone(c.assess(report)["mechanism"])


for fault in ("probe", "order", "project", "timeout", "argv", "hash", "fixture", "input",
              "missing", "idle", "highlight", "oversize", "exit", "partial", "focus"):
    setattr(Capture, "test_startup_capture_" + fault, lambda self, f=fault: self.rejected(f))


if __name__ == "__main__":
    unittest.main()
