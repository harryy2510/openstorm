"""Offline agent-scripts controls. No executable, network or real capture."""
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
import archives as a
import measure as m
from sources import Invalid

FUTURE = "2999-01-01T00:00:00Z"


def archive(app, driver=b"driver", mode=0o100755):
    stream = io.BytesIO()
    header = bytes.fromhex("cffaedfe0c0000010000000002000000") + bytes(16)
    with zipfile.ZipFile(stream, "w") as z:
        for name, value in (("openstorm", app), ("storm-perf", driver)):
            item = zipfile.ZipInfo(name)
            item.external_attr = mode << 16
            z.writestr(item, header+value)
    return stream.getvalue()


def api():
    data = {"git/commits/"+a.B: dict(sha=a.B, parents=[dict(sha=a.A), dict(sha=a.HEAD)])}
    repo = dict(full_name=a.REPO, id=1)
    for k, (run, job, number, pin) in a.PINS.items():
        head, event, branch, status = (a.A, "push", "main", "success") if k == "A" else (
            a.HEAD, "pull_request", "agent/T142-scroll-join", "failure")
        path = f"actions/runs/{run}"
        data[path] = dict(id=run, run_attempt=1, head_sha=head, repository=repo, head_repository=repo,
            event=event, head_branch=branch, path=".github/workflows/ci.yml", conclusion=status,
            pull_requests=[dict(number=159, head=dict(sha=head), base=dict(ref="main", sha=a.A))])
        steps = [dict(name="Perf run", conclusion="success"), dict(name="Perf gate", conclusion=status),
                 dict(name="Run actions/upload-artifact@v4", number=29, conclusion="success")]
        mac = dict(id=job, name="macos", run_id=run, head_sha=head, conclusion=status,
                   started_at="01", completed_at="03", steps=steps)
        data[path+"/attempts/1/jobs?per_page=100"] = dict(total_count=1, jobs=[mac])
        url = f"actions/artifacts/{number}"
        raw = data[url+"/zip"] = archive(k.encode())
        data[url] = dict(id=number, name="macos-binaries", workflow_run=dict(id=run, head_sha=head,
            head_branch=branch, repository_id=1, head_repository_id=1), created_at="02", expired=False,
            expires_at=FUTURE, digest="sha256:"+pin, size_in_bytes=len(raw))
    return data


def inputs(hit=40000):
    metrics = dict(zip([m.HIT, *m.PICKER], [hit/1000, 1, 2]))
    report = json.dumps(dict(host="macos-aarch64", paired_launches=False, metrics=metrics,
                        samples={k: [v] for k, v in metrics.items()})).encode()
    log = (f"find_worker elapsed_us={hit+10} thread_cpu_us=20001 process_cpu_us=30002 "
           "index_jobs=0 index_overlap_us=0 git_jobs=0 git_overlap_us=0\n"
           f"find_stages first_hit_us={hit} visited=2501 searched=2501 skipped=0 bytes_read=114494 "
           "metadata_us=17 open_read_us=15001 slice_match_us=18 streams=0 mixed_stream_us=0\n"
           f"find_io first_hit_us={hit}" + "".join(
           f" {op}_count=2501 {op}_total_us={total} {op}_max_us=30 {op}_first_max_visit=1"
           for op, total in zip(("open", "initial_read", "eof_check"), (9000, 4000, 2000))) + "\n")
    return report, log.encode()


class Controls(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.addCleanup(os.chdir, Path.cwd())
        os.chdir(temp.name)
        a.OUT.mkdir()
        self.root = Path.cwd()/"private"
        self.root.mkdir()
        self.enterContext(patch.object(m, "FILES", 3))
        pins = {k: (*v[:3], a.digest(archive(k.encode()))) for k, v in a.PINS.items()}
        self.enterContext(patch.object(a, "PINS", pins))
        self.api = api()

    def test_find_path_sources(self):
        env = dict(GITHUB_REPOSITORY=a.REPO, GITHUB_EVENT_NAME="pull_request", GITHUB_RUN_ATTEMPT="1",
                   RUNNER_ENVIRONMENT="github-hosted", RUNNER_ARCH="ARM64", RUNNER_OS="macOS", REVIEWED=a.B)
        body = f"Independent GO {a.B}\nReviewed opening head {a.B} and archived diff {a.A}..{a.B}"
        pr = dict(author_association="OWNER", draft=False, base=dict(repo=dict(full_name=a.REPO), ref="main"),
                  head=dict(repo=dict(full_name=a.REPO), sha=a.B, ref="agent/T146-find-paths"), body=body)
        event = dict(action="opened", pull_request=pr)
        a.guard(env, event, a.B, "arm64")
        for obj, key, wrong in [(env, "GITHUB_RUN_ATTEMPT", "2"), (event, "action", "synchronize"),
                (pr, "body", body+"\n"+body), (pr, "body", body.splitlines()[1]), (pr, "draft", True),
                (pr, "body", body.replace(a.A, a.HEAD)), (pr, "author_association", "MEMBER"),
                (pr["head"]["repo"], "full_name", "fork"), (pr["base"], "ref", "other"),
                (pr["head"], "ref", "agent/T137-find-reads"), (env, "RUNNER_ENVIRONMENT", "self-hosted")]:
            with patch.dict(obj, {key: wrong}), self.assertRaises(Invalid):
                a.guard(env, event, a.B, "arm64")
        with self.assertRaises(Invalid):
            a.guard(env, event, a.A, "arm64")
        run = self.api["actions/runs/50600457526"]
        jobs = self.api["actions/runs/50600457526/attempts/1/jobs?per_page=100"]
        job = jobs["jobs"][0]
        url = "actions/artifacts/17356208853"
        art = self.api[url]
        for obj, key, wrong in [(run, "head_sha", a.B), (run, "run_attempt", 2),
                (run["pull_requests"][0], "number", 146), (job, "id", 1), (jobs, "total_count", 2),
                (job["steps"][2], "conclusion", "failure"), (job["steps"][1], "conclusion", "success"),
                (self.api["git/commits/"+a.B], "parents", [dict(sha=a.HEAD), dict(sha=a.A)]),
                (art, "expired", True), (art, "expires_at", "2000-01-01T00:00:00Z"), (art, "created_at", "04"),
                (art, "digest", "bad"), (art["workflow_run"], "id", 1), (self.api, url+"/zip", archive(b"A"))]:
            with patch.dict(obj, {key: wrong}), self.assertRaises(Invalid):
                a.retrieve(self.root, self.api.__getitem__)
        for raw in [archive(b"B", b"other!"), archive(b"B", mode=0o120777),
                    archive(b"B").replace(b"openstorm", b"../secret"),
                    archive(b"B").replace(b"openstorm", b"storm-per"),
                    archive(b"B").replace(bytes.fromhex("cffaedfe"), bytes(4))]:
            pin = a.digest(raw)
            with patch.dict(a.PINS, B=(*a.PINS["B"][:3], pin)), patch.dict(self.api, {url+"/zip": raw}), \
                    patch.dict(art, digest="sha256:"+pin), self.assertRaises((Invalid, zipfile.BadZipFile)):
                a.retrieve(self.root, self.api.__getitem__)
        self.assertFalse(any(self.root.iterdir()))
        a.retrieve(self.root, self.api.__getitem__)
        self.assertTrue((self.root/"driver").read_bytes().endswith(b"driver"))

    def test_find_path_slots(self):
        a.retrieve(self.root, self.api.__getitem__)
        root = self.root
        sources = a.decode((a.OUT/"sources.json").read_bytes())
        m.prepare(root/"cache")
        fixture = m.snapshot(root/"cache")
        calls = []
        def record(argv, cwd, env, **kwargs):
            self.assertEqual(set(env), {"PATH", "HOME", "TMPDIR"})
            self.assertEqual(argv[0], str(root/"driver"))
            self.assertEqual(argv[4:10], ["--search-only", "--runs", "1", "--search-cache", str(root/"cache"), "--work"])
            self.assertEqual(argv[10:], [str(cwd), "--out", str(cwd/"report.json")])
            app = Path(argv[3])
            calls.append(app.read_bytes()[-1:].decode()+":"+str(app.relative_to(root)))
            report, log = inputs(40000+len(calls))
            (cwd/"report.json").write_bytes(report)
            (cwd/"pr").mkdir()
            (cwd/"pr/find-in-files-0.log").write_bytes(b"private information\n"+log)
            return subprocess.CompletedProcess(argv, 0)
        rows = [m.launch(root, i, sources, fixture, record) for i in range(32)]
        pairs = "AXBY AYBX AXAY AYAX BXBY BYBX BXAY BYAX".split()
        expected = [s[j]+":"+{"X":"perf-main/openstorm", "Y":"target/release/openstorm"}[s[j+1]]
                    for s in pairs+pairs[::-1] for j in (0, 2)]
        self.assertEqual(calls, expected)
        def check(slots):
            return m.reconcile(root, slots, sources["hashes"], fixture)
        self.assertIn("first_hit_us", check(rows))
        self.assertNotIn("private information", (a.OUT/"slot-0.json").read_text())
        for wrong in [rows[:-1], [rows[1], *rows[1:]], rows[::-1]]:
            with self.assertRaises(Invalid):
                check(wrong)
        for key, value in [(3, "target/release/openstorm"), (10, "slot-1"), (6, "3")]:
            argv = rows[4]["argv"].copy()
            argv[key] = value
            with self.assertRaises(Invalid):
                m.check_args(4, argv)
        for key in ("driver", "app"):
            with patch.dict(rows[1]["after"], {key:"wrong"}), self.assertRaises(Invalid):
                check(rows)
        report = root/"slot-1/report.json"
        report.write_bytes((root/"slot-0/report.json").read_bytes())
        with self.assertRaises(Invalid):
            check(rows)
        with self.assertRaises(FileExistsError):
            m.launch(root, 1, sources, fixture, record)
        driver = (root/"driver").read_bytes()
        for i, change in [(4, "path"), (5, "app"), (6, "driver"), (7, "fixture")]:
            shutil.rmtree(root/f"slot-{i}")
            def substitute(*args, **kwargs):
                result = record(*args, **kwargs)
                if change == "path":
                    result.args[3] = str(root/"target/release/openstorm")
                elif change == "fixture":
                    marker = root/"cache"/(m.FIXTURE+".ready")
                    marker.unlink()
                    marker.write_bytes(b"3")
                else:
                    path = Path(result.args[0 if change == "driver" else 3])
                    path.unlink()
                    path.write_bytes(b"changed")
                return result
            with self.assertRaises(Invalid):
                m.launch(root, i, sources, fixture, substitute)
            self.assertIn("find_io", a.decode((a.OUT/f"slot-{i}.json").read_bytes())["logs"])
            if change == "driver":
                (root/"driver").write_bytes(driver)
        file = next((root/"cache"/m.FIXTURE).rglob("*.tsx"))
        file.write_bytes(file.read_bytes().replace(b"value", b"other"))
        with self.assertRaises(Invalid):
            m.snapshot(root/"cache")

    def test_find_path_work_rejects_first_git_overlap(self):
        a.retrieve(self.root, self.api.__getitem__)
        report, clean = inputs(606427)
        log = clean.replace(b"git_jobs=0 git_overlap_us=0", b"git_jobs=1 git_overlap_us=815")
        calls = []

        def record(argv, cwd, **kwargs):
            calls.append(cwd)
            (cwd/"report.json").write_bytes(report)
            (cwd/"pr").mkdir()
            (cwd/"pr/find-in-files-0.log").write_bytes(log)
            return subprocess.CompletedProcess(argv, 0)

        with self.assertRaises(SystemExit) as stopped:
            m.collect(self.root, record)
        self.assertNotIn(stopped.exception.code, (None, 0))
        self.assertEqual(calls, [self.root/"slot-0"])
        rejected = a.decode((a.OUT/"slot-0.json").read_bytes())
        self.assertEqual((rejected["app"], rejected["location"]), ("A", "X"))
        self.assertEqual(rejected["samples"][m.HIT], [606.427])
        self.assertEqual(rejected["report_hash"], a.digest(report))
        self.assertEqual(rejected["log_hash"], a.digest(log))
        self.assertEqual(rejected["logs"]["find_worker"]["git_jobs"], 1)
        self.assertEqual(rejected["logs"]["find_worker"]["git_overlap_us"], 815)
        self.assertNotIn("costs", rejected)
        for name in ("contrasts.json", "dm.json", "slot-1.json"):
            self.assertFalse((a.OUT/name).exists())
        failure = a.decode((a.OUT/"failure.json").read_bytes())
        self.assertEqual(failure["outcome"], "inconclusive")
        self.assertIn("slot-0", failure["reason"])
        self.assertIn("git_jobs=1 git_overlap_us=815 index_jobs=0 index_overlap_us=0", failure["reason"])

        logs = rejected["logs"]
        logs["find_worker"]["index_jobs"] = 1
        with self.assertRaisesRegex(m.BackgroundWork, "git_overlap_us=815 index_jobs=1"):
            m.costs(rejected["samples"], logs)
        logs["find_io"]["open_count"] -= 1
        with self.assertRaisesRegex(Invalid, "invalid operation counts"):
            m.costs(rejected["samples"], logs)

    def test_find_path_work(self):
        def work(report, log):
            records = {}
            m.records(log, records)
            return m.costs(m.samples(report), records)
        report, log = inputs()
        self.assertEqual(work(report, log), dict(first_hit_us=40000, elapsed_us=40010,
            thread_cpu_us=20001, process_cpu_us=30002, metadata_us=17, slice_match_us=18,
            open_read_us=15001, open_total_us=9000, initial_read_total_us=4000, eof_check_total_us=2000))
        for value in (15000, 15002):
            work(report, log.replace(b"15001", str(value).encode()))
        for value in (14999, 15003):
            with self.assertRaises(Invalid):
                work(report, log.replace(b"15001", str(value).encode()))
        for token in ("searched=2501", "visited=2501", "skipped=0", "bytes_read=114494", "streams=0",
                      "git_jobs=0", "git_overlap_us=0", "index_jobs=0", "index_overlap_us=0", "open_count=2501",
                      "initial_read_count=2501", "eof_check_count=2501", "open_first_max_visit=1"):
            with self.assertRaises(Invalid):
                work(report, log.replace(token.encode(), (token+"9" if "visit" not in token else token+"9999").encode()))
        for bad in (log+log, log.split(b"find_io")[0], log.replace(b"40000", b"40001", 1),
                    log.replace(b"find_io ", b"find_io first_hit_us=1 "), log.replace(b"20001", b"-1"),
                    log.replace(b"find_io first_hit_us=40000", b"find_io first_hit_us=40001")):
            with self.assertRaises(Invalid):
                work(report, bad)
        with self.assertRaises(Invalid):
            work(inputs(40001)[0], log)

    def test_find_path_contrasts(self):
        for direction in (1, -1):
            rows = [dict(hit=100+direction*10*(p["app"]=="B"), cpu=200+direction*7*(p["location"]=="Y"),
                         io=300+direction*3*(p["position"]==2), tie=3) for p in a.PLAN]
            report = m.contrasts(rows)
            self.assertEqual(m.handoff(report)["B-A"]["metrics"], ["hit"])
            for metric, axis, size in zip(("hit", "cpu", "io", "tie"), ("B-A", "Y-X", "2-1", ""), (10, 7, 3, 0)):
                self.assertEqual(report[metric]["signs"], {k: direction*(k==axis) for k in ("B-A","Y-X","2-1")})
                for block in report[metric]["blocks"]:
                    self.assertEqual(set(block["controls"]), {"AAXY", "AAYX", "BBXY", "BBYX"})
                    if axis:
                        self.assertEqual(list(block["deltas"][axis].values()), [direction*size]*4)
        for field in ("block", "location", "position"):
            rows = [dict(x=100+(p["app"]=="B")*(10 if p[field]==a.PLAN[0][field] else -10)) for p in a.PLAN]
            self.assertEqual(m.contrasts(rows)["x"]["signs"]["B-A"], 0)
        rows = [dict(x=100+10*(p["app"]=="B")) for p in a.PLAN]
        rows[0]["x"] -= 10
        result = m.contrasts(rows)["x"]
        self.assertEqual(result["blocks"][0]["spread"], 10)
        self.assertEqual(result["signs"]["B-A"], 0)
        for bad in (rows[:-1], [*rows[:-1], {}]):
            with self.assertRaises(Invalid):
                m.contrasts(bad)


if __name__ == "__main__":
    unittest.main()
