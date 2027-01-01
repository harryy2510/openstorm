"""Offline agent-scripts controls. Fake archives and a recording launch boundary only."""
from copy import deepcopy
import io
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch, Mock
import sys
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
import compare as c
import sources as s


def fake_pair(pair):
    files, rows = {}, []
    spike = ([8.334]*10 + [8.333]*490)*2
    for side, name in enumerate(s.REPORTS):
        rev, run = s.SOURCE[pair[side]]
        identity = dict(role=c.ROLES[side], revision=rev, run_id=run)
        values = [1, 1, 20] if not side else [0, 0, 4]
        samples = dict(keystroke_ms=[2]*3000, keystroke_missed=[0]*3, keystroke_p50_ms=[2]*3,
                       keystroke_p99_ms=[2]*3, scroll_p50_ms=[8.333]*3,
                       scroll_p99_ms=[8.333, 8.333, 8.333 if side else 8.334],
                       scroll_frames_over_budget=values, scroll_ms=[])
        for i, count in enumerate(values):
            samples["scroll_ms"] += spike if count == 20 else [8.334]*count + [8.333]*(1000-count)
            for kind in ("type", "scroll"):
                log = ("main" if side else "pr") + f"/{kind}-{i+1}.log"
                files["target/perf/"+log] = b""
                rows.append(dict(**identity, round=i+1, position=(2-side if i == 1 else side+1),
                                 session=kind, log=log, success=True, sample_index=i,
                                 frame_start=i*1000, frame_end=(i+1)*1000))
        files[name] = json.dumps(dict(idle=dict(**identity, sample_seconds=30), paired_launches=True,
            samples=samples, metrics=dict(scroll_frames_over_budget=sum(values)/3, scroll_p99_ms=8.333))).encode()
    rows.sort(key=lambda r: (r["round"], r["position"]))
    files[s.INDEX] = b"".join(json.dumps(row).encode()+b"\n" for row in rows)
    return files


def zipped(files, mode=0o100644):
    stream = io.BytesIO()
    with zipfile.ZipFile(stream, "w") as archive:
        for name, data in files.items():
            entry = zipfile.ZipInfo(name)
            entry.external_attr = mode << 16
            archive.writestr(entry, data)
    return stream.getvalue()


def api(archives):
    values = {"git/commits/"+s.B: dict(sha=s.B, parents=[dict(sha=s.A), dict(sha=s.HEAD)])}
    repo = dict(full_name=s.REPO, id=1)
    for key, (number, pin) in s.PINS.items():
        base = key == "A"
        head, run = (s.A, 50042112282) if base else (s.HEAD, 50537702320)
        status = "success" if base else "failure"
        path = f"actions/runs/{run}"
        values[path] = dict(id=run, run_attempt=1, head_sha=head, repository=repo, head_repository=repo,
            event="push" if base else "pull_request", head_branch="main", path=".github/workflows/ci.yml",
            conclusion=status, pull_requests=[dict(number=146, head=dict(sha=head), base=dict(ref="main", sha=s.A))])
        steps = [dict(name="Perf run", conclusion="success"), dict(name="Perf gate", conclusion=status)]
        mac = dict(id=2, name="macos", run_id=run, conclusion=status, started_at="01", completed_at="03", steps=steps)
        values[path+"/attempts/1/jobs?per_page=100"] = dict(total_count=1, jobs=[mac])
        url = f"actions/artifacts/{number}"
        values[url] = dict(id=number, name="perf-report" if key == "report" else "macos-binaries",
            workflow_run=dict(id=run, head_sha=head, repository_id=1, head_repository_id=1),
            created_at="02", expired=False, expires_at="2999", digest="sha256:"+pin,
            size_in_bytes=len(archives[key]))
        values[url+"/zip"] = archives[key]
    return values


class Controls(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.addCleanup(os.chdir, Path.cwd())
        os.chdir(temp.name)
        s.OUT.mkdir()
        self.root = Path.cwd()/"private"
        self.root.mkdir()
        header = bytes.fromhex("cffaedfe0c0000010000000002000000") + bytes(16)
        self.tools = {name: header+name.encode() for name in s.TOOLS}
        archives = {side: zipped({k: v+side.encode() for k, v in self.tools.items()}) for side in "AB"}
        archives["report"] = zipped(fake_pair("BA"))
        pins = {k: (s.PINS[k][0], s.digest(raw)) for k, raw in archives.items()}
        patcher = patch.object(s, "PINS", pins)
        patcher.start()
        self.addCleanup(patcher.stop)
        self.api = api(archives)

    def test_archive_guard(self):
        env = dict(GITHUB_REPOSITORY=s.REPO, GITHUB_EVENT_NAME="pull_request", GITHUB_RUN_ATTEMPT="1",
                   RUNNER_ENVIRONMENT="github-hosted", RUNNER_OS="macOS", REVIEWED=s.HEAD)
        repo = dict(full_name=s.REPO)
        pr = dict(author_association="OWNER", draft=False, base=dict(repo=repo, ref="main"),
                  head=dict(repo=repo, sha=s.HEAD, ref="agent/T135-scroll-archive"),
                  body=f"Reviewed opening head {s.HEAD} and archived diff {s.A}..{s.B}")
        event = dict(action="opened", pull_request=pr)
        s.guard(env, event, s.HEAD, "arm64")
        for data, key in [(env, "GITHUB_RUN_ATTEMPT"), (env, "GITHUB_EVENT_NAME"), (event, "action"),
                          (pr, "body"), (pr["head"], "sha"), (pr["head"], "ref"), (repo, "full_name"),
                          (pr["base"], "ref"), (env, "RUNNER_ENVIRONMENT")]:
            with patch.dict(data, {key: "wrong"}), self.assertRaises(s.Invalid):
                s.guard(env, event, s.HEAD, "arm64")
        with self.assertRaises(s.Invalid):
            s.guard(env, event, s.B, "arm64")

    def test_archive_sources_redirect(self):
        api_connection, storage = Mock(), Mock()
        redirect = api_connection.getresponse.return_value
        redirect.status = 302
        redirect.getheader.return_value = "https://example.invalid/zip?signature=fake"
        storage.getresponse.return_value.status = 200
        storage.getresponse.return_value.read.return_value = b"data"
        with patch.dict(os.environ, GH_TOKEN="fake"), patch.object(
                s.http.client, "HTTPSConnection", side_effect=[api_connection, storage]):
            self.assertEqual(s.request("actions/artifacts/1/zip"), b"data")
            self.assertEqual(api_connection.request.call_args.kwargs["headers"]["Authorization"], "Bearer fake")
            storage.request.assert_called_once_with("GET", "/zip?signature=fake")

    def test_archive_sources(self):
        run = self.api["actions/runs/50537702320"]
        job = self.api["actions/runs/50537702320/attempts/1/jobs?per_page=100"]["jobs"][0]
        art = self.api["actions/artifacts/17330482549"]
        for obj, key, wrong in [
                (run, "head_sha", s.B), (run, "run_attempt", 2), (run, "path", "other.yml"),
                (run, "head_repository", dict(full_name="fork")), (run["pull_requests"][0], "number", 145),
                (self.api["git/commits/"+s.B], "parents", []), (job["steps"][0], "conclusion", "failure"),
                (job["steps"][1], "conclusion", "success"), (art, "expired", True), (art, "expires_at", "2000"),
                (art, "created_at", "04"), (art, "name", "extra"), (art["workflow_run"], "id", 1),
                (art, "digest", "bad"), (self.api, "actions/artifacts/17330492929/zip", b"changed")]:
            with patch.dict(obj, {key: wrong}), self.assertRaises(s.Invalid):
                s.retrieve(self.root, self.api.__getitem__)
            self.assertFalse(any(self.root.iterdir()))
        duplicate = zipped(self.tools | {"openstorx": b""}).replace(b"openstorx", b"openstorm")
        with self.assertRaises(s.Invalid):
            s.members(duplicate, True)
        with patch.object(s, "LIMIT", 1), self.assertRaises(s.Invalid):
            s.retrieve(self.root, self.api.__getitem__)
        for raw in [zipped(self.tools, 0o120777), zipped({"../openstorm": b""}),
                    zipped(self.tools | {"extra": b""}), zipped(self.tools | {"openstorm": bytes(32)}),
                    zipped({"x"+str(i): b"" for i in range(129)}), zipped({"openstorm": b""})]:
            with self.assertRaises(s.Invalid):
                s.members(raw, True)
        s.retrieve(self.root, self.api.__getitem__)
        self.assertEqual((self.root/"A/openstorm").read_bytes(), self.tools["openstorm"]+b"A")

    def test_archive_order(self):
        s.retrieve(self.root, self.api.__getitem__)
        hashes = s.decode((s.OUT/"executables.json").read_bytes())
        calls = []
        def record(argv, cwd, env, **kwargs):
            self.assertEqual(set(env), {"PATH", "HOME", "TMPDIR"})
            self.assertEqual(argv[0], str(self.root/"B/storm-perf"))
            pair = "".join(Path(argv[argv.index(flag)+1]).parent.name for flag in ("--app", "--base"))
            calls.append(pair)
            for name, data in fake_pair(pair).items():
                (cwd/name).parent.mkdir(parents=True, exist_ok=True)
                (cwd/name).write_bytes(data)
            for name in ("5000.ts", "10000.ts"):
                (cwd/"target/perf"/name).write_text(name)
        fixture = {}
        for i in range(8):
            dest = c.launch(self.root, i, hashes, fixture, record)
            c.reconcile(dest, calls[-1], [])
        self.assertEqual(calls, "BA AA BB AB AB BB AA BA".split())
        argv = c.command(self.root, "BA")
        argv[3], argv[5] = argv[5], argv[3]
        with self.assertRaises(s.Invalid):
            c.check_command(self.root, argv, 0)
        with self.assertRaises(s.Invalid):
            c.check_command(self.root, c.command(self.root, "AB"), 0)
        with self.assertRaises(FileExistsError):
            c.launch(self.root, 0, hashes, {}, record)
        def drift(argv, **kwargs):
            record(argv, **kwargs)
            (self.root/"A/openstorm").chmod(0o600)
            (self.root/"A/openstorm").write_bytes(b"drift")
        with tempfile.TemporaryDirectory() as temp, self.assertRaises(s.Invalid):
            clean = Path(temp).resolve()
            with patch.object(c, "OUT", clean):
                (self.root/"1").rename(self.root/"saved")
                c.launch(self.root, 0, hashes, fixture, drift)
        index = dest/s.INDEX
        rows = [s.decode(line) for line in index.read_bytes().splitlines()]
        for bad in [rows[:-1], rows[::-1], rows[:1]*12] + [
                [rows[0] | {key: value}] + rows[1:] for key, value in
                (("position", 2), ("sample_index", 1), ("frame_start", 1), ("log", rows[1]["log"]))]:
            index.write_text("\n".join(map(json.dumps, bad)))
            with self.assertRaises(s.Invalid):
                c.reconcile(dest, "BA", [])
        index.write_text("\n".join(map(json.dumps, rows)))
        (dest/"target/perf"/rows[0]["log"]).unlink()
        with self.assertRaises(FileNotFoundError):
            c.reconcile(dest, "BA", [])

    def test_archive_counts(self):
        s.retrieve(self.root, self.api.__getitem__)
        folder = self.root/"report"
        result = c.reconcile(folder, "BA", [1, 500, 501])
        spike = result["sessions"][4]
        self.assertEqual((spike["drops"], spike["halves"], spike["recurrence"]), (20, [10, 10], [1, 501]))
        self.assertEqual(c.counts([8.333]*998+[8.334], []),
                         dict(painted=999, late=1, misses=1, drops=2, p99_ms=8.333))
        file = folder/s.REPORTS[0]
        report = s.decode(file.read_bytes())
        for obj, field, value in [(report["metrics"], c.COUNT, 0), (report["samples"], c.COUNT, [1, 1, 19]),
                                  (report["idle"], "revision", s.A), (report["idle"], "run_id", 1)]:
            with patch.dict(obj, {field: value}), self.assertRaises(s.Invalid):
                s.save(file, report)
                c.reconcile(folder, "BA", [])

    def test_archive_contrast(self):
        runs = []
        for pair in c.ORDER:
            rows = []
            for r in range(1, 4):
                for pos, side in enumerate([1, 0] if r == 2 else [0, 1]):
                    rows.append(dict(round=r, position=pos+1, binary=pair[side], role=c.ROLES[side],
                                     drops=4 if pair[side] == "B" else 1))
            runs.append(dict(pair=pair, sessions=rows))
        self.assertTrue(c.contrast(runs)["repeated_binary_association"])
        for index, row, increase in [(0, 1, 9), (3, 0, 10), (7, 1, 12), (1, 0, 9), (2, 1, 10)]:
            changed = deepcopy(runs)
            changed[index]["sessions"][row]["drops"] += increase
            self.assertFalse(c.contrast(changed)["repeated_binary_association"])
        runs[1]["sessions"][3]["drops"] = 4
        self.assertEqual(c.contrast(runs)["blocks"][0]["means"]["AA"], 1)
        with self.assertRaises(s.Invalid):
            c.contrast(runs[:-1])
        runs[-1]["sessions"].pop()
        with self.assertRaises(s.Invalid):
            c.contrast(runs)


if __name__ == "__main__":
    unittest.main()
