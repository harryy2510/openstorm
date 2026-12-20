"""T135. Authenticate only to the API. Never log responses, exceptions or redirects."""
import hashlib
import http.client
import io
import json
import os
from pathlib import Path
import platform
import re
import stat
import subprocess
import sys
import time
from urllib.parse import urlsplit
import zipfile

REPO = "harryy2510/openstorm"
A = "d3db3d5497c309535bb121879d53efbfc1ccf9a0"
B = "7cba707415e239c9a526e8e297d2ee9aa2018a7b"
HEAD = "c8453a86bcd524c0318172c69761bc58384527d8"
SOURCE = {"A": (A, 50042112282), "B": (B, 50537702320)}
PINS = {
    "A": (17111755458, "9e5b7d88dd738d1da683d1c4994cc909000a9a934ae0e57902d493a7dec3830e"),
    "B": (17330482549, "a4070875cd6970bbb7f1e47d7c7dc5cac0ebc684002d57ef9507020b6b653824"),
    "report": (17330492929, "dfd8d16531add12c00012dad75ae567da35e5616d34c81d52524737722f0147c"),
}
TOOLS = {"openstorm", "storm-perf"}
INDEX = "target/perf/editor-rounds.log"
REPORTS = ["perf-report.json", "perf-main.json"]
LIMIT = 32 << 20
OUT = Path("evidence")


class Invalid(Exception):
    pass


def require(ok, reason):
    if not ok:
        raise Invalid(reason)


def save(path, data):
    path.write_text(json.dumps(data, indent=2, allow_nan=False) + "\n")


def digest(data):
    return hashlib.sha256(data).hexdigest()


def unique(items):
    require(len(items) == len(dict(items)), "duplicate JSON key")
    return dict(items)


def decode(raw):
    return json.loads(raw, object_pairs_hook=unique)


def guard(env, event, checkout, arch):
    pr = event["pull_request"]
    head = pr["head"]
    line = f"Reviewed opening head {checkout} and archived diff {A}..{B}"
    require(env["GITHUB_EVENT_NAME"] == "pull_request" and event["action"] == "opened"
            and env["GITHUB_RUN_ATTEMPT"] == "1" and arch == "arm64"
            and env["RUNNER_ENVIRONMENT"] == "github-hosted" and env["RUNNER_OS"] == "macOS"
            and pr["author_association"] == "OWNER" and not pr["draft"]
            and env["GITHUB_REPOSITORY"] == head["repo"]["full_name"] == pr["base"]["repo"]["full_name"] == REPO
            and head["ref"] == "agent/T135-scroll-archive" and pr["base"]["ref"] == "main"
            and checkout == head["sha"] == env["REVIEWED"] and line in pr["body"].splitlines(),
            "expected owner's reviewed opening on hosted arm64 Mac")


def request(path):
    api = http.client.HTTPSConnection("api.github.com", timeout=60)
    api.request("GET", f"/repos/{REPO}/{path}", headers={
        "User-Agent": "OpenStorm-T135", "Authorization": "Bearer " + os.environ["GH_TOKEN"]})
    response = api.getresponse()
    if not path.endswith("/zip"):
        require(response.status == 200, f"metadata HTTP {response.status}")
        raw = response.read(2 << 20)
        require(len(raw) < 2 << 20, "oversize metadata")
        return decode(raw)
    require(response.status == 302, f"artifact HTTP {response.status}")
    url = urlsplit(response.getheader("Location"))
    require(url.scheme == "https" and url.hostname and not url.username, "unsafe redirect")
    storage = http.client.HTTPSConnection(url.hostname, timeout=90)
    storage.request("GET", url.path + "?" + url.query)
    archive = storage.getresponse()
    require(archive.status == 200, f"download HTTP {archive.status}")
    return archive.read(LIMIT + 1)


def metadata(key, get):
    number, pin = PINS[key]
    base = key == "A"
    head, run = (A, SOURCE["A"][1]) if base else (HEAD, SOURCE["B"][1])
    path = f"actions/runs/{run}"
    info = get(path)
    result = "success" if base else "failure"
    require(info["id"] == run and info["run_attempt"] == 1 and info["head_sha"] == head
            and info["repository"]["full_name"] == info["head_repository"]["full_name"] == REPO
            and info["path"] == ".github/workflows/ci.yml" and info["conclusion"] == result
            and info["event"] == ("push" if base else "pull_request"), "wrong CI source")
    if base:
        require(info["head_branch"] == "main", "wrong push")
    else:
        pr, = info["pull_requests"]
        require(pr["number"] == 146 and pr["head"]["sha"] == HEAD
                and pr["base"]["ref"] == "main" and pr["base"]["sha"] == A, "wrong PR")
    jobs = get(path + "/attempts/1/jobs?per_page=100")
    require(len(jobs["jobs"]) == jobs["total_count"], "ambiguous job list")
    mac, = [j for j in jobs["jobs"] if j["name"] == "macos"]
    require(mac["run_id"] == run and mac["conclusion"] == result and
            [(s["name"], s["conclusion"]) for s in mac["steps"] if s["name"] in ("Perf run", "Perf gate")]
            == [("Perf run", "success"), ("Perf gate", result)], "wrong Mac steps")
    art = get(f"actions/artifacts/{number}")
    origin = art["workflow_run"]
    require(art["id"] == number and art["name"] == ("perf-report" if key == "report" else "macos-binaries")
            and origin["id"] == run and origin["head_sha"] == head
            and origin["repository_id"] == origin["head_repository_id"] == info["repository"]["id"]
            and mac["started_at"] <= art["created_at"] <= mac["completed_at"]
            and art["expired"] is False and art["expires_at"] > time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
            and art["digest"] == "sha256:" + pin and 0 < art["size_in_bytes"] <= LIMIT,
            "artifact provenance, expiry, size or digest")
    return dict(artifact=number, sha256=pin, size=art["size_in_bytes"], run=run, job=mac["id"],
                created=art["created_at"], expires=art["expires_at"], head=head, attempt=1)


def members(data, binary):
    with zipfile.ZipFile(io.BytesIO(data)) as z:
        names = set()
        require(len(z.filelist) <= 128 and sum(m.file_size for m in z.filelist) <= 128 << 20,
                "archive expansion limit")
        for m in z.filelist:
            name = m.filename
            require(name == m.orig_filename and re.fullmatch(r"[a-z0-9._/-]+", name)
                    and not {"", ".", ".."}.intersection(name.split("/")) and name not in names
                    and stat.S_ISREG(m.external_attr >> 16), "unsafe or duplicate member")
            names.add(name)
        if binary:
            require(names == TOOLS, "unexpected binary members")
            files = {name: z.read(name) for name in names}
            for raw in files.values():
                require(len(raw) >= 32 and raw[:8] == bytes.fromhex("cffaedfe0c000001")
                        and raw[12:16] == bytes.fromhex("02000000"), "not arm64 Mach-O executable")
            return files
        logs = {f"{side}/{kind}-{r}.log" for side in ("pr", "main")
                for kind in ("type", "scroll") for r in range(1, 4)}
        require(z.getinfo(INDEX).file_size <= 65536, "oversize index")
        indexed = [decode(line)["log"] for line in z.read(INDEX).splitlines()]
        require(len(indexed) == 12 and set(indexed) == logs, "unexpected indexed logs")
        selected = REPORTS + [INDEX] + ["target/perf/" + name for name in logs]
        require(all(z.getinfo(n).file_size <= (1 << 20 if n in REPORTS else 65536)
                    for n in selected), "oversize report evidence")
        return {name: z.read(name) for name in selected}


def retrieve(root, get=request):
    merge = get(f"git/commits/{B}")
    require(merge["sha"] == B and [p["sha"] for p in merge["parents"]] == [A, HEAD], "merge parents")
    sources = {}
    archives = {}
    for key in PINS:
        item = sources[key] = metadata(key, get)
        data = archives[key] = get(f"actions/artifacts/{item['artifact']}/zip")
        require(len(data) == item["size"] and digest(data) == item["sha256"], "download size or digest")
    save(OUT / "sources.json", dict(merge=B, parents=[A, HEAD], inputs=sources))
    hashes = {}
    for key, data in archives.items():
        for name, raw in members(data, key != "report").items():
            file = root / key / name
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_bytes(raw)
            if key != "report":
                file.chmod(0o500)
                hashes[key + "/" + name] = digest(raw)
    save(OUT / "executables.json", hashes)


def failure(stage, error):
    detail = str(error) if isinstance(error, Invalid) else type(error).__name__
    save(OUT / "failure.json", dict(stage=stage, reason=detail, outcome="unresolved provenance or missing evidence"))
    raise SystemExit(f"{stage} stopped: {detail}") from None


if __name__ == "__main__":
    os.umask(0o077)
    try:
        if sys.argv[1] == "guard":
            env = os.environ
            save(OUT / "run.json", {k: env[k] for k in (
                "REVIEWED", "GITHUB_RUN_ID", "GITHUB_RUN_ATTEMPT", "RUNNER_OS", "ImageVersion", "RUNNER_ARCH")})
            guard(env, decode(Path(env["GITHUB_EVENT_PATH"]).read_bytes()),
                  subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(), platform.machine())
        elif sys.argv[1] == "retrieve":
            retrieve(Path(os.environ["RUNNER_TEMP"]) / "archive")
    except Exception as error:
        failure(sys.argv[1], error)
