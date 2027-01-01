"""Actions only. Exercise a mounted storm-perf with controlled children."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import round_driver
from round_binding import IDENTITY, ROLES, bind, decode, records
from sources import Invalid


class Mounted(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        temp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(temp.cleanup)
        cls.root = root = Path(temp.name).resolve()
        repo = HERE.parents[2]
        for name in ("Cargo.toml", "Cargo.lock"):
            shutil.copyfile(repo / name, root / name)
        for name in ("crates", "xtask", ".github/workflows"):
            shutil.copytree(repo / name, root / name)
        for name in round_driver.driver.PINS:
            path = root / "crates/storm-perf/src" / name
            original = path.read_bytes()
            path.write_bytes(original + b"\n")
            try:
                round_driver.mount(root)
            except ValueError as exc:
                if "changed" not in str(exc):
                    raise
            else:
                raise AssertionError("accepted changed driver site")
            path.write_bytes(original)
        round_driver.mount(root)
        build = subprocess.run(
            ["cargo", "test", "--locked", "-p", "storm-perf", "--bin", "storm-perf",
             "--no-run", "--message-format=json"], cwd=root, stdout=subprocess.PIPE,
            text=True, timeout=600)
        artifacts = [json.loads(line) for line in build.stdout.splitlines()]
        if build.returncode:
            for a in artifacts:
                if a["reason"] == "compiler-message" and a["message"]["level"] == "error":
                    print(a["message"]["code"], a["message"]["message"][:300])
            raise AssertionError("mounted driver build failed")
        cls.binary, = [a["executable"] for a in artifacts if a.get("executable")
                       and a["target"]["name"] == "storm-perf" and a["profile"]["test"]]

    def exercise(self, invocation=1, same=False, case="ok", leak=None):
        work, namespace = round_driver.reserve(self.root)
        home = work.parent
        self.assertEqual(home.stat().st_mode & 0o077, 0)
        (home / "case").write_text(case)
        fixture = home / "search-fixture-v1"
        last = fixture / "packages/pkg39/src/feature249/Component49999.tsx"
        last.parent.mkdir(parents=True)
        last.touch()
        (home / "search-fixture-v1.ready").write_text("50000")
        targets = {}
        args = ["--namespace", namespace, "--invocation", str(invocation), "--work", str(work),
                "--runs", "3", "--launches", "5", "--idle-secs", "30", "--search-cache", str(home)]
        for role, name, flag, base in zip(ROLES, ("pr", "main"), ("--app", "--base"), ("--", "--base-")):
            label = "a" if same or role == "candidate" else "b"
            app = home / label
            if not app.exists():
                shutil.copyfile(HERE / "controlled.py", app)
                with app.open("a") as out:
                    print("#", label, file=out)
                app.chmod(0o700)
            targets[role] = dict(executable=str(app), revision=label * 40, run_id=123)
            report = work / (name + ".json")
            if role == "candidate" and case == "alias":
                report = work / "traces/24.json"
            args.extend([flag, str(app), base + "revision", label * 40, base + "run-id", "123",
                         base + "out", str(report)])
        if case == "override":
            args.extend(["--app-env", "OPENSTORM_TYPE_TRACE=old"])
        arg_path = home / "args"
        arg_path.write_text(json.dumps(args))
        env = dict(os.environ, ROUND_PREFLIGHT=str(arg_path))
        if case != "ok":
            env["ROUND_REJECT"] = "1"
        if leak:
            env[leak] = "1"
        result = subprocess.run([self.binary, "--exact", "round_preflight::run_pair"],
                                env=env, cwd=home, capture_output=True, timeout=120)
        if leak in ("REUSE_SLOT", "REPLAY_FILE"):
            launches = len((home / "actual").read_bytes().splitlines()) if (home / "actual").exists() else 0
            print("round_driver_children", leak, "launches", launches, flush=True)
            self.assertEqual(launches, 0)
        if case == "log-alias":
            first = work / "traces/24.json"
            self.assertTrue((work / "pr/scroll-2.log").samefile(first))
            before = (home / "saved").read_bytes()
            after = first.read_bytes()
            print("round_driver_frames log-alias bytes", len(before), len(after),
                  "rejected", result.returncode == 0, flush=True)
            self.assertTrue(before and before == after, "earlier Scroll journal changed")
        self.assertEqual(result.returncode, 0, f"mounted invocation {invocation} {case}")
        self.assertIn(b"1 passed", result.stdout)
        if case != "ok":
            if case == "occupied":
                self.assertEqual((work / "pr.json").read_text(), "prior report")
            else:
                self.assertFalse((work / "pr.json").exists())
            if case != "leak":
                self.assertTrue(0 < (work / "failure.txt").stat().st_size <= 16385)
            return work
        prepared = dict(event="prepared", condition="E", mode="on", input=str(fixture),
                        invocation=invocation)
        return work, namespace, targets, prepared

    def check_logs(self, work, events, actual):
        measured = work / "measured"
        self.assertEqual({p.name for p in measured.iterdir()}, {"pr", "main"})
        self.assertEqual(measured.stat().st_mode & 0o077, 0)
        # T165 has independently checked every launch against its schedule.
        for role, name in zip(ROLES, ("pr", "main")):
            directory = measured / name
            self.assertEqual(directory.resolve(), directory)
            self.assertEqual(directory.stat().st_mode & 0o077, 0)
            expected = {}
            for kind in ("startup", "open"):
                sequences = [e["sequence"] for e in events[1::2]
                             if e["role"] == role and e["session"] == kind]
                self.assertEqual(len(sequences), 15)
                expected.update({f"{kind}-{seq}.log": seq for seq in sequences})
            self.assertEqual({p.name for p in directory.iterdir()}, set(expected))
            for filename, seq in expected.items():
                self.assertEqual((directory / filename).read_text(), f"{actual[seq-1][1]}\n")
            warmup = work / name / "startup.log"
            self.assertEqual(warmup.read_text(), f"{actual[ROLES.index(role)][1]}\n")
            self.assertFalse((work / name / "open.log").exists())

    def round_driver_children(self):
        seen = set()
        for invocation, same in [(1, False), (9, True)]:
            pair = self.exercise(invocation, same)
            work, namespace, targets, _ = pair
            bound = bind(*pair, seen)
            actual = records(work.parent / "actual", 94)
            events = records(work / "events.jsonl", 150)
            self.check_logs(work, events, actual)
            self.assertEqual(len([e for e in events if e["event"] == "complete"]), 74)
            self.assertEqual(events[-1]["session"], "search")
            self.assertEqual([r["role"] for r in bound], list(ROLES + ROLES[::-1] + ROLES))
            self.assertEqual([r["sequence"] for r in bound], [24, 26, 48, 50, 72, 74])
            self.assertEqual(len(records(work / "editor-rounds.log", 12)), 12)
            self.assertFalse((work / "typing.jsonl").exists())
            for seq, (kind, pid, argv, settings) in enumerate(actual, 1):
                expected = {"OPENSTORM_PERF": "startup" if kind == "idle" else kind}
                if kind == "idle":
                    expected["OPENSTORM_PERF_IDLE_FOCUS"] = "1"
                if kind == "scroll":
                    expected.update(OPENSTORM_SCROLL_OUTPUT=str(work / f"traces/{seq}.json"),
                                    OPENSTORM_SCROLL_TICKET=f"{namespace}-{invocation}-{seq}")
                self.assertTrue(settings == expected, f"child settings at {seq}")
                if seq <= 75:
                    launch = events[2 * seq - 1]
                    name = launch["session"]
                    self.assertEqual(kind, "startup" if name == "warmup" else name)
                    self.assertEqual(pid, launch["pid"])
                    self.assertTrue(argv == [launch["executable"]] + ([launch["input"]] if launch["input"] else []))
            self.assertEqual([a[0] for a in actual[74:]],
                             ["search", "find_in_files"] * 6 + ["analysis"] * 6 + ["idle"] * 2)
            order = ROLES + ROLES[::-1] + ROLES
            self.assertTrue([a[2][0] for a in actual[74:]] ==
                            [targets[k]["executable"] for k in
                             [k for k in order for _ in range(2)] + list(order + ROLES)])
            print("round_driver_children", dict(invocation=invocation, same=same,
                  completions=74, picker=events[-1]["sequence"], scroll=len(bound), children=len(actual)))
        self.assertEqual(len(seen), 24)
        for key in ("TYPE_TRACE", "SCROLL_OUTPUT", "SCROLL_TICKET", "SCROLL_WORK",
                    "PERF_DELAY_US", "PERF_SEARCH_DELAY_US", "PERF_ANALYSIS_DELAY_US"):
            work = self.exercise(case="leak", leak="OPENSTORM_" + key)
            self.assertFalse((work.parent / "actual").exists())
        for key in ("REUSE_SLOT", "REPLAY_FILE"):
            with self.subTest(inherited=key):
                self.exercise(case="leak", leak=key)
        redirected = self.exercise(case="directory-alias")
        self.assertTrue((redirected / "measured/pr").is_symlink())
        self.assertEqual(list((redirected.parent / "redirect").iterdir()), [])
        self.assertEqual(len(records(redirected.parent / "actual", 2)), 2)
        for case in ("override", "alias"):
            self.assertFalse((self.exercise(case=case).parent / "actual").exists())
        for case in ("lost", "truncated"):
            work = self.exercise(case=case)
            self.assertEqual(records(work / "events.jsonl", 48)[-1]["event"], "launch")
            self.assertIs(records(work / "editor-rounds.log", 2)[-1]["success"], False)
            self.assertEqual((work / "scroll.jsonl").stat().st_size, 0)

    def round_driver_frames(self):
        pair = self.exercise(9, True)
        work = pair[0]
        seen = set()
        rows = bind(*pair, seen)
        self.assertRaises(Invalid, bind, *pair, seen)
        for i, row in enumerate(rows):
            attempts = decode(Path(row["path"]).read_bytes())["journal"]
            self.assertEqual([j for j, v in enumerate(attempts, 1) if v is None], [500, 1000])
            self.assertEqual(row["frames"]["samples_us"], [v for v in attempts if v is not None])
            self.assertEqual(row["frames"]["missed"], 2)
            self.assertEqual(row["end"], {"event": "end"})
            self.assertEqual((row["frame_start"], row["frame_end"]), (998*(i//2), 998*(i//2+1)))
        print("round_driver_frames", {k: rows[0][k] for k in
              ("invocation", "sequence", "role", "position", "round", "frame_start", "frame_end")},
              "misses", [500, 1000])

        def reject(path, data):
            original = path.read_bytes()
            try:
                path.write_bytes(data)
                self.assertRaises(Invalid, bind, *pair, set())
            finally:
                path.write_bytes(original)

        raw = work / "scroll.jsonl"
        first, second = [Path(row["path"]) for row in rows[:2]]
        reject(first, second.read_bytes())
        reject(first, first.read_bytes()[:-1])
        reject(raw, raw.read_bytes()[:-1])
        reject(raw, b"x" * ((1 << 20) + 1))
        for key in (*IDENTITY, "ticket", "path", "frames", "end"):
            data = records(raw, 6)
            data[0][key] = {} if key == "end" else None
            if key == "frames":
                data[0][key] = data[1][key]
            reject(raw, b"".join(json.dumps(r).encode() + b"\n" for r in data))
        backup = first.with_suffix(".original")
        backup = work / backup.name
        first.rename(backup)
        for other in (second, work / "pr.json"):
            first.hardlink_to(other)
            self.assertRaises(Invalid, bind, *pair, set())
            first.unlink()
        backup.rename(first)
        self.assertEqual(len(bind(*pair, set())), 6)
        with self.subTest(case="log-alias"):
            self.exercise(case="log-alias")
        stale = self.exercise(case="stale")
        self.assertEqual((stale / "traces/24.json").read_text(), "prior journal")
        occupied = self.exercise(case="occupied")
        self.assertEqual(len(records(occupied / "scroll.jsonl", 6)), 6)
        noisy = self.exercise(case="noisy")
        log = (noisy / "pr/startup.log").read_bytes()
        self.assertEqual(len(log), 65536)
        self.assertTrue(log.endswith(b"[stderr truncated]\n"))
        overflow = self.exercise(case="overflow")
        self.assertEqual((overflow / "traces/24.json").stat().st_size, (128 << 20) + 1)


if __name__ == "__main__":
    suite = unittest.TestSuite(Mounted(name) for name in ("round_driver_children", "round_driver_frames"))
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    sys.exit(0 if result.wasSuccessful() and result.testsRun == 2 and not result.skipped else 1)
