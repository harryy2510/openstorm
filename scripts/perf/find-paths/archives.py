"""One reviewed opening, two immutable CI archives. Keep retrieval separate from launch."""
import os
from pathlib import Path
import platform
import re
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "scroll-archive"))
from sources import REPO, OUT, LIMIT, decode, digest, failure, members, request, require, save
from compare import read

A = "38b26d56fd842136b8aa2aaf056afe8d60d340e5"
B = "b115e90863d94aa55ffd852df5e655786dc55f53"
HEAD = "bc43faf6e50deb0c143f63a29687b1e0bc110c68"
PINS = {
    "A": (50598351089, 156127525311, 17354739491,
          "e90cf42880867688a6c086518527b6af65d173ebcb18cbf51ee58e4c3ef2877b"),
    "B": (50600457526, 156133966104, 17356208853,
          "021811d584221bba5c906ef09263169b2f9880d42f764402664177e0cfddbf61"),
}
PAIRS = [(apps, paths) for apps in ("AB", "AA", "BB", "BA") for paths in ("XY", "YX")]
PLAN = [dict(block=block, apps=apps, paths=paths, position=p+1, app=apps[p], location=paths[p])
        for block, order in enumerate((PAIRS, PAIRS[::-1]), 1) for apps, paths in order for p in (0, 1)]


def guard(env, event, checkout, arch):
    pr = event["pull_request"]
    head, base = pr["head"], pr["base"]
    require(env["GITHUB_EVENT_NAME"] == "pull_request" and event["action"] == "opened"
            and env["GITHUB_RUN_ATTEMPT"] == "1" and env["RUNNER_ENVIRONMENT"] == "github-hosted"
            and env["RUNNER_OS"] == "macOS" and env["RUNNER_ARCH"] == "ARM64" and arch == "arm64"
            and pr["author_association"] == "OWNER" and pr["draft"] is False
            and env["GITHUB_REPOSITORY"] == head["repo"]["full_name"] == base["repo"]["full_name"] == REPO
            and head["ref"] == "agent/T146-find-paths" and base["ref"] == "main"
            and checkout == head["sha"] == env["REVIEWED"] and re.fullmatch("[0-9a-f]{40}", checkout),
            "expected owner's opening head on hosted Apple silicon")
    for prefix, suffix in (("Independent GO ", checkout),
                           ("Reviewed opening head ", f"{checkout} and archived diff {A}..{B}")):
        require([line for line in pr["body"].splitlines() if line.startswith(prefix)] == [prefix + suffix],
                "missing or ambiguous independent review")


def fresh(expires):
    require(re.fullmatch(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ", expires)
            and expires > time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), "expired or invalid archive")


def source(side, get):
    run, job, number, pin = PINS[side]
    head, event, branch, result = (A, "push", "main", "success") if side == "A" else (
        HEAD, "pull_request", "agent/T142-scroll-join", "failure")
    path = f"actions/runs/{run}"
    info = get(path)
    require(info["id"] == run and info["run_attempt"] == 1 and info["head_sha"] == head
            and info["repository"]["full_name"] == info["head_repository"]["full_name"] == REPO
            and info["path"] == ".github/workflows/ci.yml" and info["conclusion"] == result
            and info["event"] == event and info["head_branch"] == branch, "wrong CI source")
    if side == "B":
        pr, = info["pull_requests"]
        require(pr["number"] == 159 and pr["head"]["sha"] == HEAD
                and pr["base"]["ref"] == "main" and pr["base"]["sha"] == A, "wrong PR")
    jobs = get(path + "/attempts/1/jobs?per_page=100")
    require(len(jobs["jobs"]) == jobs["total_count"], "incomplete jobs")
    mac, = [j for j in jobs["jobs"] if j["name"] == "macos"]
    steps = [(s["name"], s["conclusion"]) for s in mac["steps"]
             if s["name"] in ("Perf run", "Perf gate") or s["number"] == 29]
    require(mac["id"] == job and mac["run_id"] == run and mac["head_sha"] == head
            and mac["conclusion"] == result and steps == [("Perf run", "success"), ("Perf gate", result),
            ("Run actions/upload-artifact@v4", "success")], "wrong supplying Mac job")
    path = f"actions/artifacts/{number}"
    art = get(path)
    origin = art["workflow_run"]
    fresh(art["expires_at"])
    require(art["id"] == number and art["name"] == "macos-binaries" and art["expired"] is False
            and origin["id"] == run and origin["head_sha"] == head and origin["head_branch"] == branch
            and origin["repository_id"] == origin["head_repository_id"] == info["repository"]["id"]
            and mac["started_at"] <= art["created_at"] <= mac["completed_at"]
            and art["digest"] == "sha256:" + pin and 0 < art["size_in_bytes"] <= LIMIT, "artifact provenance")
    data = get(path + "/zip")
    require(len(data) == art["size_in_bytes"] and digest(data) == pin, "archive size or digest")
    return members(data, True), dict(run=run, job=job, attempt=1, head=head, artifact=number,
                                     sha256=pin, expires=art["expires_at"])


def retrieve(root, get=request):
    merge = get(f"git/commits/{B}")
    require(merge["sha"] == B and [p["sha"] for p in merge["parents"]] == [A, HEAD], "merge parents")
    files, inputs = {}, {}
    for side in PINS:
        files[side], inputs[side] = source(side, get)
    require(files["A"]["storm-perf"] == files["B"]["storm-perf"]
            and files["A"]["openstorm"] != files["B"]["openstorm"], "ambiguous executables")
    hashes = {k: digest(v["openstorm"]) for k, v in files.items()}
    hashes["driver"] = digest(files["B"]["storm-perf"])
    save(OUT/"sources.json", dict(merge=B, parents=[A, HEAD], inputs=inputs, hashes=hashes))
    for key in hashes:
        with (root/key).open("xb") as f:
            f.write(files["B"]["storm-perf"] if key == "driver" else files[key]["openstorm"])
        (root/key).chmod(0o500)


if __name__ == "__main__":
    os.umask(0o077)
    try:
        if sys.argv[1] == "opening":
            env = os.environ
            keys = "GITHUB_RUN_ID GITHUB_RUN_ATTEMPT ImageOS ImageVersion RUNNER_OS RUNNER_ARCH REVIEWED"
            save(OUT/"schedule.json", dict(plan=PLAN, pins=PINS, merge=B, parents=[A, HEAD],
                                           **{k: env[k] for k in keys.split()}))
            guard(env, decode(Path(env["GITHUB_EVENT_PATH"]).read_bytes()),
                  subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(), platform.machine())
        else:
            require(sys.argv[1] == "retrieve", "unknown stage")
            retrieve(Path(os.environ["PRIVATE"]))
    except Exception as error:
        failure(sys.argv[1], error)
