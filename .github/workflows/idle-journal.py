"""Hosted Mac diagnostics only. None of these reports are D15 gate inputs."""
import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time
import unittest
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


def provenance(source, builds, rows):
    if len(rows) != len(SLOTS) or builds["A"]["sha256"] == builds["B"]["sha256"]:
        return False
    seen = set()
    for (slot, mode), row in zip(SLOTS, rows):
        digest = builds[mode]["sha256"]
        expected = dict(source, mode=mode, sha256=digest)
        if (not full(digest, 64) or builds[mode] != expected or row["binary"] != expected
                or row["slot"] != slot or row["log"] != slot + "/idle.log"
                or not full(row["log_sha256"], 64) or row["log_sha256"] in seen):
            return False
        seen.add(row["log_sha256"])
    return True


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
    row["complete"] = (result.returncode == 0 and row["focus"] == "held"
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
    linked = provenance(source, builds, rows) and all(
        sha((OUT / row["log"]).read_bytes()) == row["log_sha256"] for row in rows)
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


def linked_report(source, sample, run, artifact, role):
    ref = artifact.get("workflow_run") or {}
    rev = sample.get("revision")
    candidate = role == "candidate"
    head = source["head"] if candidate else rev
    digest = artifact.get("digest") or ""
    if (not full(rev) or sample.get("role") != role or type(sample.get("run_id")) is not int
            or sample["run_id"] <= 0
            or sample["run_id"] != run.get("id") or ref.get("id") != run["id"]
            or run.get("head_sha") != head or ref.get("head_sha") != head
            or not artifact.get("id") or not digest.startswith("sha256:")
            or not full(digest[7:], 64) or run.get("path") != ".github/workflows/ci.yml"):
        return "unknown"
    if candidate:
        if (run.get("event") == "pull_request" and artifact.get("name") == "perf-report"
                and rev == source["revision"]):
            return "matched"
        return "unknown"
    if (run.get("event") != "push" or run.get("head_branch") != "main"
            or run.get("conclusion") != "success" or artifact.get("name") != "macos-binaries"):
        return "unknown"
    return "matched" if rev == source["tested_base"] else "unmatched"


def api(path, raw=False):
    data = subprocess.check_output(["gh", "api", f"repos/{ENV['GITHUB_REPOSITORY']}/actions/{path}"])
    return data if raw else json.loads(data)


def find_artifact(run, name):
    items = api(f"runs/{run['id']}/artifacts")["artifacts"]
    matches = [a for a in items if a["name"] == name and not a["expired"]]
    return matches[0] if len(matches) == 1 else {}


def d15():
    source = current()
    report = dict(source, candidate="unknown", baseline="unknown")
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
            report[role] = linked_report(source, sample, run, artifact, role)
            report[role + "_source"] = dict(
                run=run["id"], attempt=run["run_attempt"], conclusion=run["conclusion"],
                head=run["head_sha"], artifact=artifact.get("id"), digest=artifact.get("digest"))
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
