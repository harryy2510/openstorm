"""Hosted Mac diagnostics only. None of these reports are D15 gate inputs."""
import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch
import zipfile

OUT = Path("idle-journal")
ORDER = ("AA", "AB", "BA", "BB")
SLOTS = [(pair + str(i), mode) for pair in ORDER for i, mode in enumerate(pair)]
ENV = os.environ


def save(name, value):
    (OUT / name).write_text(json.dumps(value, indent=2) + "\n")


def sha(data):
    return hashlib.sha256(data).hexdigest()


def full(value, size=40):
    return isinstance(value, str) and bool(re.fullmatch(f"[a-f0-9]{{{size}}}", value))


def identity(merge, base, head, run, attempt, checkout):
    if (not all(map(full, (merge, base, head))) or checkout != [merge, base, head]
            or run <= 0 or attempt <= 0):
        raise ValueError("unverified merge or diagnostic run")
    return dict(revision=merge, tested_base=base, head=head, run=run, attempt=attempt)


def current():
    checkout = subprocess.check_output(["git", "show", "-s", "--format=%H %P", "HEAD"])
    return identity(ENV["GITHUB_SHA"], ENV["TESTED_BASE"], ENV["PR_HEAD"],
                    int(ENV["GITHUB_RUN_ID"]), int(ENV["GITHUB_RUN_ATTEMPT"]),
                    checkout.decode().split())


def binary(mode):
    return Path(ENV["RUNNER_TEMP"]) / mode


def build(mode):
    return dict(current(), mode=mode, sha256=sha(binary(mode).read_bytes()))


def activity(log):
    lines = [line for line in log.splitlines() if line.startswith("idle_activity ")]
    fields = dict(re.findall(r"(\w+)=(\w+)", lines[0])) if len(lines) == 1 else {}
    for key in "renders paints pending_polls activations frame_source attached".split():
        fields.setdefault(key, "unknown")
    if fields["frame_source"] != "CVDisplayLink":
        for key in ("active", "paused", "woken"):
            fields.setdefault(key, "unknown")
    return fields


def valid_activity(fields, mode):
    if fields["frame_source"] not in ("CADisplayLink", "CVDisplayLink"):
        return False
    flags = ["attached"] + (["active", "paused", "woken"]
                             if fields["frame_source"] == "CADisplayLink" else [])
    if not all(fields.get(k) in ("true", "false") for k in flags):
        return False
    if not all(fields[k].isdigit() for k in ("renders", "paints", "pending_polls", "activations")):
        return False
    if mode == "A":
        return "journal_complete" not in fields
    keys = "native local no_render inactive thermal low_power animation reentry draws presents"
    return (fields.get("journal_complete") == "true" and fields.get("lost") == "0"
            and fields.get("skip_coverage") == "retained_only"
            and all(fields.get(k, "").isdigit() for k in keys.split()))


def slot_verified(source, builds, slot, mode, row):
    digest = builds[mode]["sha256"]
    expected = dict(source, mode=mode, sha256=digest)
    return (full(digest, 64) and builds["A"]["sha256"] != builds["B"]["sha256"]
            and builds[mode] == expected == row["binary"] and row["slot"] == slot
            and row["log"] == slot + "/idle.log" and full(row["log_sha256"], 64))


def provenance(source, builds, rows):
    return (len(rows) == len(SLOTS) == len({row["log_sha256"] for row in rows})
            and all(slot_verified(source, builds, slot, mode, row)
                    for (slot, mode), row in zip(SLOTS, rows)))


def tag_for(slot, binary):
    return json.dumps(dict(binary, slot=slot), sort_keys=True)


def log_digest(slot, binary, data):
    # Identical quiet samples are common. The launcher appends its identity after teardown.
    if data.endswith(("\nlaunch " + tag_for(slot, binary) + "\n").encode()):
        return sha(data)


def launch(slot, mode, expected):
    actual = build(mode)
    folder = OUT / slot
    row = dict(slot=slot, binary=actual, log=slot + "/idle.log", log_sha256=None,
               complete=False, focus="unknown")
    if actual != expected:
        return dict(row, error="binary or checkout changed")
    result = subprocess.run(
        ["cargo", "test", "--locked", "-p", "storm-perf", "--bin", "storm-perf",
         "idle_tests::idle_journal_pair", "--", "--ignored", "--exact"],
        env=dict(ENV, JOURNAL_APP=str(binary(mode)), JOURNAL_SLOT=str(folder.absolute()),
                 JOURNAL_TAG=tag_for(slot, actual)))
    sample = folder / "sample.json"
    if sample.exists():
        row.update(json.loads(sample.read_text()))
    log = OUT / row["log"]
    if log.exists():
        data = log.read_bytes()
        row["activity"] = activity(data.decode(errors="replace"))
        row["log_sha256"] = log_digest(slot, actual, data)
    flags = [row.get(k) for k in ("active_at_start", "active_throughout")]
    row["focus"] = "lost" if False in flags else "held" if flags == [True, True] else "unknown"
    row["complete"] = (row["log_sha256"] is not None and result.returncode == 0 and row["focus"] == "held"
                       and row.get("sample_seconds") == 30 and (row.get("elapsed_seconds") or 0) >= 30
                       and row.get("process_cpu_seconds") is not None
                       and valid_activity(row.get("activity", activity("")), mode))
    return row


def differences(rows):
    deltas = {}
    for i, pair in enumerate(ORDER):
        left, right = rows[2*i:2*i+2]
        a, b = [r.get("process_cpu_seconds") for r in (left, right)]
        deltas[pair] = dict(complete=left["complete"] and right["complete"],
                            second_minus_first=None if None in (a, b) else round(b-a, 9))
    return deltas


def pair():
    source = current()
    builds = {mode: json.loads((OUT / (mode + ".json")).read_text()) for mode in "AB"}
    rows = []
    for slot, mode in SLOTS:
        try:
            rows.append(launch(slot, mode, builds[mode]))
        except (OSError, ValueError) as error:
            rows.append(dict(slot=slot, binary=None, log=slot+"/idle.log", log_sha256=None,
                             complete=False, focus="unknown", error=str(error)))
        save("slots.json", rows)
    finish_pairs(source, builds, rows)


def finish_pairs(source, builds, rows):
    for (slot, mode), row in zip(SLOTS, rows):
        try:
            verified = (slot_verified(source, builds, slot, mode, row)
                        and log_digest(slot, builds[mode], (OUT / row["log"]).read_bytes())
                        == row["log_sha256"])
        except OSError as error:
            row["log_error"] = str(error)
            verified = False
        row["verified"] = verified
        row["complete"] &= verified
    save("slots.json", rows)
    linked = provenance(source, builds, rows) and all(row["verified"] for row in rows)
    deltas = differences(rows)
    save("pairs.json", dict(source, provenance=linked, pairs=deltas))
    with open(ENV["GITHUB_STEP_SUMMARY"], "a") as summary:
        print("Signed CPU seconds, second minus first. Counts span the wider handshake "
              "and cannot assign CPU cost or clear #98. Skip reasons require retained work.\n",
              file=summary)
        for key in ORDER:
            def display(k):
                d = deltas[k]["second_minus_first"]
                return "unknown" if d is None else f"{d:+.3f}"
            print(f"- {key} {display(key)}, AA {display('AA')}, BB {display('BB')}, "
                  f"complete={deltas[key]['complete']}, provenance={linked}", file=summary)
    if not linked or not all(row["complete"] for row in rows):
        raise SystemExit("incomplete diagnostic, see slots.json")


def linked_artifact(head, run, artifact, role):
    ref = artifact.get("workflow_run") or {}
    digest = artifact.get("digest") or ""
    if (not full(head) or not run.get("id") or ref.get("id") != run["id"]
            or run.get("head_sha") != head or ref.get("head_sha") != head
            or not artifact.get("id") or not digest.startswith("sha256:")
            or not full(digest[7:], 64) or run.get("path") != ".github/workflows/ci.yml"):
        return False
    if role == "candidate":
        return run.get("event") == "pull_request" and artifact.get("name") == "perf-report"
    return (run.get("event") == "push" and run.get("head_branch") == "main"
            and run.get("conclusion") == "success" and artifact.get("name") == "macos-binaries")


def linked_report(source, sample, run, artifact, role):
    rev = sample.get("revision")
    head = source["head"] if role == "candidate" else rev
    if (not full(rev) or sample.get("role") != role or type(sample.get("run_id")) is not int
            or sample["run_id"] <= 0 or sample["run_id"] != run.get("id")
            or not linked_artifact(head, run, artifact, role)):
        return "unknown"
    if role == "candidate":
        return "matched" if rev == source["revision"] else "unknown"
    return "matched" if rev == source["tested_base"] else "unmatched"


def api(path, raw=False):
    data = subprocess.check_output(["gh", "api", f"repos/{ENV['GITHUB_REPOSITORY']}/actions/{path}"])
    return data if raw else json.loads(data)


def collection(path, key):
    items = []
    page = 1
    while True:
        response = api(f"{path}?per_page=100&page={page}")
        items.extend(response[key])
        if len(items) >= response["total_count"]:
            return items
        if not response[key]:
            return []
        page += 1


def find_artifact(run, name):
    items = collection(f"runs/{run['id']}/artifacts", "artifacts")
    matches = [a for a in items if a["name"] == name and not a["expired"]]
    return matches[0] if len(matches) == 1 else {}


def supplier(run, artifact):
    # Artifacts lack attempt numbers. A partial rerun may retain a previous upload.
    created = artifact.get("created_at")
    if not created:
        return None, None
    for number in range(run["run_attempt"], 0, -1):
        path = f"runs/{run['id']}/attempts/{number}"
        attempt = run if number == run["run_attempt"] else api(path)
        if (attempt.get("id") != run["id"] or attempt.get("head_sha") != run["head_sha"]
                or attempt.get("run_attempt") != number or not attempt.get("run_started_at")):
            break
        if created < attempt["run_started_at"]:
            continue
        jobs = [job for job in collection(path + "/jobs", "jobs") if job["name"] == "macos"]
        if len(jobs) != 1:
            break
        job = jobs[0]
        if (job.get("run_id") == run["id"] and job.get("run_attempt") == number
                and job.get("head_sha") == run["head_sha"] and job.get("id")
                and job.get("started_at") and job["started_at"] <= created
                and (created <= job["completed_at"] if job.get("completed_at")
                     else job.get("status") == "in_progress")):
            return attempt, job
        break
    return None, None


def record_supplier(report, role, head, run, artifact):
    if not linked_artifact(head, run, artifact, role):
        return False
    attempt, job = supplier(run, artifact)
    report[role + "_source"] = dict(
        run=run["id"], attempt=attempt and attempt["run_attempt"],
        conclusion=attempt and attempt["conclusion"], job=job and job["id"],
        head=run["head_sha"], artifact=artifact["id"], digest=artifact["digest"])
    if job and role == "candidate":
        gates = [s for s in job.get("steps") or [] if s["name"] == "Perf gate"]
        if len(gates) == 1 and gates[0].get("status") == "completed":
            report["perf_gate"] = gates[0].get("conclusion") or "unknown"
    save("d15.json", report)
    return attempt is not None


def d15():
    source = current()
    report = dict(source, candidate="unknown", baseline="unknown", perf_gate="unknown")
    save("d15.json", report)
    # The independent CI job can finish later and can fail its comparison.
    for _ in range(41):
        query = f"workflows/ci.yml/runs?event=pull_request&head_sha={source['head']}"
        runs = api(query)["workflow_runs"]
        if not runs:
            return
        run = runs[0]
        artifact = find_artifact(run, "perf-report")
        if artifact:
            break
        if run["status"] == "completed":
            return
        time.sleep(30)
    else:
        return
    archive = api(f"artifacts/{artifact['id']}/zip", raw=True)
    if artifact.get("digest") != "sha256:" + sha(archive):
        return
    verified = record_supplier(report, "candidate", source["head"], run, artifact)
    with zipfile.ZipFile(io.BytesIO(archive)) as files:
        for role, name, folder in (("candidate", "report", "pr"), ("baseline", "main", "main")):
            path = f"perf-{name}.json"
            if path not in files.namelist():
                continue
            sample = json.loads(files.read(path)).get("idle") or {}
            log = f"target/perf/{folder}/idle.log"
            text = files.read(log).decode(errors="replace") if log in files.namelist() else ""
            report[role + "_sample"] = dict(sample, activity=activity(text))
            save("d15.json", report)
            if role == "baseline":
                if report["candidate"] != "matched" or type(sample.get("run_id")) is not int:
                    continue
                run = api(f"runs/{sample['run_id']}")
                artifact = find_artifact(run, "macos-binaries")
                verified = record_supplier(report, role, sample.get("revision"), run, artifact)
            if verified:
                report[role] = linked_report(source, sample, run, artifact, role)
                save("d15.json", report)


class Evidence(unittest.TestCase):
    def test_idle_journal_provenance(self):
        merge, base, head = "a"*40, "b"*40, "c"*40
        source = identity(merge, base, head, 9, 2, [merge, base, head])
        for checkout in ([merge, base, head[:7]], [merge, head, base], [merge, merge, head]):
            with self.assertRaises(ValueError):
                identity(merge, base, head, 9, 2, checkout)
        builds = {m: dict(source, mode=m, sha256=sha(m.encode())) for m in "AB"}
        rows = [dict(slot=s, binary=builds[m], log=s+"/idle.log", log_sha256=sha(s.encode()),
                     complete=True, process_cpu_seconds=n/100)
                for n, (s, m) in enumerate(SLOTS)]
        log = ("\nlaunch " + tag_for("AA0", builds["A"]) + "\n").encode()
        self.assertEqual(log_digest("AA0", builds["A"], log), sha(log))
        self.assertIsNone(log_digest("AA1", builds["A"], log))
        self.assertIsNone(log_digest("AA0", builds["B"], log))
        self.assertTrue(provenance(source, builds, rows))
        self.assertFalse(provenance(source, builds, rows[2:]))
        for mutation in [dict(binary=builds["B"]), dict(log=rows[1]["log"]),
                         dict(log_sha256=rows[1]["log_sha256"])] + [
                dict(binary=dict(builds["A"], **change)) for change in
                [dict(revision=base), dict(attempt=1), dict(run=8), dict(sha256="0"*64)]]:
            self.assertFalse(provenance(source, builds, [dict(rows[0], **mutation), *rows[1:]]))
        rows[3].update(complete=False, process_cpu_seconds=0)
        delta = differences(rows)
        self.assertEqual(delta["AB"], dict(complete=False, second_minus_first=-0.02))
        self.assertEqual(delta["AA"]["second_minus_first"], 0.01)
        self.assertEqual(delta["BB"]["second_minus_first"], 0.01)

    def test_idle_journal_invalid_logs(self):
        source = dict(revision="a"*40, tested_base="b"*40, head="c"*40, run=9, attempt=1)
        builds = {m: dict(source, mode=m, sha256=sha(m.encode())) for m in "AB"}
        quiet = ("idle_activity renders=0 paints=0 pending_polls=0 activations=0 "
                 "frame_source=CVDisplayLink attached=true")
        journal = (" journal_complete=true skip_coverage=retained_only native=0 local=0 "
                   "no_render=0 inactive=0 thermal=0 low_power=0 animation=0 "
                   "reentry=0 draws=0 presents=0 lost=0")

        def child(args, env):
            folder = Path(env["JOURNAL_SLOT"])
            folder.mkdir()
            slot = folder.name
            mode = json.loads(env["JOURNAL_TAG"])["mode"]
            save(slot + "/sample.json", dict(active_at_start=True, active_throughout=True,
                 sample_seconds=30, elapsed_seconds=31, process_cpu_seconds=int(slot[-1])/100))
            data = quiet + (journal if mode == "B" else "") + "\nlaunch " + env["JOURNAL_TAG"] + "\n"
            if slot == "AA1":
                data = (OUT / "AA0/idle.log").read_text()
            if slot == "BB1" and tamper:
                file = OUT / "AB0/idle.log"
                file.write_text("changed\n" + file.read_text())
            (folder / "idle.log").write_text(data)
            return subprocess.CompletedProcess(args, 0)

        for tamper in (False, True):
            with tempfile.TemporaryDirectory() as tmp, patch.dict(globals(), OUT=Path(tmp),
                    current=lambda: source, build=builds.get), patch.object(subprocess, "run", child), \
                    patch.dict(ENV, RUNNER_TEMP=tmp, GITHUB_STEP_SUMMARY=tmp + "/summary"):
                for mode in "AB":
                    save(mode + ".json", builds[mode])
                with self.assertRaises(SystemExit):
                    pair()
                slots = json.loads((OUT / "slots.json").read_text())
                result = json.loads((OUT / "pairs.json").read_text())
                self.assertFalse(result["provenance"])
                self.assertEqual([r["complete"] for r in slots], [True, False, not tamper] + [True]*5)
                self.assertEqual([r["process_cpu_seconds"] for r in slots], [0, .01]*4)
                self.assertEqual([result["pairs"][k]["complete"] for k in ORDER],
                                 [False, not tamper, True, True])

    def test_idle_journal_baseline_mismatch(self):
        source = dict(revision="6b7bf4d1918012e94f12292a79853ab34e2c51d4",
                      tested_base="f2184671700ce5aea599c62b2433ec6b0603dbeb",
                      head="b1ef8456a12b762e1f90c00af528411cc94ba451")
        rev = "dc070298ef759d744902606b2671004c9004d664"
        common = dict(active_at_start=True, active_throughout=True, sample_seconds=30)
        candidate = dict(common, role="candidate", revision=source["revision"],
                         run_id=49890162500, process_cpu_seconds=0.06)
        ci = dict(id=49890162500, head_sha=source["head"], event="pull_request",
                  path=".github/workflows/ci.yml", conclusion="failure")
        perf = dict(name="perf-report", id=17041909145, workflow_run=ci,
                    digest="sha256:3094e71723841f6502d4d505332ca7da1b5b3bf59823d2333be146fc8cb70a8d")
        self.assertEqual(linked_report(source, candidate, ci, perf, "candidate"), "matched")
        for change in [dict(run_id=1), dict(revision=source["head"])]:
            bad = dict(candidate, **change)
            self.assertEqual(linked_report(source, bad, ci, perf, "candidate"), "unknown")
        main = dict(common, role="baseline", revision=rev,
                    run_id=49879643138, process_cpu_seconds=0.01)
        push = dict(id=49879643138, head_sha=rev, event="push", head_branch="main",
                    path=".github/workflows/ci.yml", conclusion="success")
        artifact = dict(name="macos-binaries", id=17040085504, workflow_run=push,
                        digest="sha256:58331b286bce6820c67c9e5d6421e16397525fbc49e3e825fa084c4631df5dc5")
        self.assertEqual(linked_report(source, main, push, artifact, "baseline"), "unmatched")
        exact = dict(source, tested_base=rev)
        self.assertEqual(linked_report(exact, main, push, artifact, "baseline"), "matched")
        for change in [dict(workflow_run=ci), dict(id=None), dict(digest=None)]:
            bad = dict(artifact, **change)
            self.assertEqual(linked_report(exact, main, push, bad, "baseline"), "unknown")
        for sample in (candidate, main):
            self.assertTrue(sample["active_at_start"] and sample["active_throughout"])
        old = activity("idle_activity renders=0 paints=0")
        self.assertEqual((old.pop("renders"), old.pop("paints")), ("0", "0"))
        self.assertEqual(old["pending_polls"], "unknown")
        self.assertEqual(old["frame_source"], "unknown")
        self.assertEqual(set(old.values()), {"unknown"})
        self.assertAlmostEqual(candidate["process_cpu_seconds"] - main["process_cpu_seconds"], .05)

        archive = io.BytesIO()
        with zipfile.ZipFile(archive, "w") as files:
            for name, folder, sample in [("report", "pr", candidate), ("main", "main", main)]:
                files.writestr(f"perf-{name}.json", json.dumps(dict(idle=sample)))
                files.writestr(f"target/perf/{folder}/idle.log", "idle_activity renders=0 paints=0")
        ci.update(run_attempt=1, run_started_at="2026-12-16T19:54:18Z")
        push.update(run_attempt=1, run_started_at="2026-12-16T19:04:30Z")
        perf.update(expired=False, created_at="2026-12-16T20:10:35Z",
                    digest="sha256:" + sha(archive.getvalue()))
        artifact.update(expired=False, created_at="2026-12-16T19:19:41Z")
        job = dict(id=153748698687, name="macos", run_id=ci["id"], run_attempt=1,
                   head_sha=source["head"], started_at="2026-12-16T19:54:23Z",
                   status="in_progress")
        baseline = dict(job, id=153711801299, run_id=push["id"], head_sha=rev,
                        started_at="2026-12-16T19:04:31Z", completed_at="2026-12-16T19:19:46Z")
        routes = {
            "workflows/ci.yml/runs?event=pull_request&head_sha=" + source["head"]:
                dict(workflow_runs=[ci]),
            "runs/49890162500/artifacts?per_page=100&page=1": dict(total_count=1, artifacts=[perf]),
            "artifacts/17041909145/zip": archive.getvalue(),
            "runs/49890162500/attempts/1/jobs?per_page=100&page=1":
                dict(total_count=2, jobs=[dict(name="linux")]),
            "runs/49890162500/attempts/1/jobs?per_page=100&page=2": dict(total_count=2, jobs=[job]),
            "runs/49879643138": push,
            "runs/49879643138/artifacts?per_page=100&page=1": dict(total_count=1, artifacts=[artifact]),
            "runs/49879643138/attempts/1/jobs?per_page=100&page=1": dict(total_count=1, jobs=[baseline]),
        }

        def assemble():
            with tempfile.TemporaryDirectory() as tmp, patch.dict(globals(), OUT=Path(tmp),
                    current=lambda: source, api=lambda path, raw=False: routes[path]):
                d15()
                return json.loads((OUT / "d15.json").read_text())

        for conclusion, gate in [(None, "failure"), ("failure", "success"), ("failure", None)]:
            ci.update(conclusion=conclusion, status="completed" if conclusion else "in_progress")
            job["steps"] = [dict(name="Perf gate", conclusion=gate, status="completed")] if gate else []
            saved = assemble()
            self.assertEqual(saved["perf_gate"], gate or "unknown")
            self.assertEqual(saved["candidate_source"]["conclusion"], conclusion)
            self.assertEqual(saved["candidate_source"]["job"], job["id"])
            self.assertEqual((saved["candidate"], saved["baseline"]), ("matched", "unmatched"))
            for role, expected in [("candidate", candidate), ("baseline", main)]:
                actual = saved[role + "_sample"]
                fields = actual.pop("activity")
                self.assertEqual(actual, expected)
                self.assertEqual((fields["renders"], fields["paints"]), ("0", "0"))
                self.assertEqual((fields["pending_polls"], fields["frame_source"]), ("unknown",)*2)
        job["steps"] = [dict(name="Perf gate", conclusion="failure", status="completed")]
        routes["runs/49890162500/attempts/1"] = dict(ci)
        ci.update(run_attempt=2, run_started_at="2026-12-16T20:11:00Z", conclusion="success")
        saved = assemble()
        self.assertEqual(saved["candidate_source"]["attempt"], 1)
        self.assertEqual(saved["perf_gate"], "failure")
        for change in [dict(run_id=1), dict(run_attempt=2), dict(head_sha=rev),
                       dict(completed_at="2026-12-16T20:10:00Z")]:
            with patch.dict(job, change):
                saved = assemble()
                self.assertEqual((saved["candidate"], saved["perf_gate"]), ("unknown", "unknown"))
                self.assertEqual(saved["candidate_sample"]["process_cpu_seconds"], .06)

        empty = io.BytesIO()
        with zipfile.ZipFile(empty, "w"):
            pass
        routes["artifacts/17041909145/zip"] = empty.getvalue()
        perf["digest"] = "sha256:" + sha(empty.getvalue())
        saved = assemble()
        self.assertEqual((saved["candidate"], saved["perf_gate"]), ("unknown", "failure"))
        self.assertNotIn("candidate_sample", saved)
        perf["workflow_run"] = push
        self.assertEqual(assemble()["perf_gate"], "unknown")


if __name__ == "__main__":
    command = sys.argv[1]
    if command == "test":
        unittest.main(argv=[sys.argv[0]])
    OUT.mkdir(exist_ok=True)
    if command == "build":
        save(sys.argv[2] + ".json", build(sys.argv[2]))
    elif command == "pair":
        pair()
    elif command == "d15":
        d15()
