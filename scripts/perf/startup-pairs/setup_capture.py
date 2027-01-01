"""One reviewed opening, two immutable source trees and three disposable builds."""
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
from urllib.request import urlopen

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import balance
import callback
import reader
import collect as typing
from opening import read_binary
from balance import REVISIONS, decode, read, require
from sources import REPO, OUT, digest, save

BRANCH = "agent/T251-startup-pairs"
SOURCE = dict(A=REVISIONS["A"], B="8a7393519348bcb4fd2814f2b811635af15672bc")
TREES = dict(A="1a5ca23b01d3ad429703777df6bc2b45892e62de", B="26572314c5c0a1e186b167bde33377ca46bed0e0")
INPUTS = {"Cargo.lock": "e1baaddfa1223ea0451fddc05b43e8150be771e1",
          "Cargo.toml": "094a28e43432371343fd9cfef8b90e8b5ac65d01",
          "rust-toolchain.toml": "73cb934de4706a914c15e8db2a3c037ce75699d9",
          "crates/storm-perf": "113ca64132e087700b1c3e3b202db2b11b661bf8"}
APP = ["perf::callback::mounted::startup_callback_order",
       "perf::callback::mounted::startup_callback_isolation",
       "perf::callback::controls::startup_callback_clock"]
TESTS = dict(driver=["session::reader_tests::startup_reader_queue",
                     "startup_reader_preflight::startup_reader_capture",
                     "startup_reader_preflight::startup_reader_lifetime"], A=APP, B=APP)
PLAN = dict(pr=292, historical_runs=dict(A="51103087920/1", B="51107999346/1"),
            revisions=REVISIONS, checkouts=SOURCE, trees=TREES, parents=list(SOURCE.values()),
            plan=[dict(pair=pair, mode="off" if i <= 4 else "on", invocation=i)
                  for i, pair in enumerate(balance.ORDER, 1)])


def failure(stage, error):
    save(OUT/"failure.json", dict(pr=292, stage=stage, outcome="inconclusive",
                                  reason=type(error).__name__))
    raise SystemExit(f"{stage} stopped") from None


def guard(env, event, checkout, arch):
    pr = event["pull_request"]
    head, base = pr["head"], pr["base"]
    require(env["GITHUB_EVENT_NAME"] == "pull_request" and event["action"] == "opened"
            and env["GITHUB_RUN_ATTEMPT"] == "1" and env["RUNNER_ENVIRONMENT"] == "github-hosted"
            and env["RUNNER_OS"] == "macOS" and env["RUNNER_ARCH"] == "ARM64" and arch == "arm64"
            and pr["author_association"] == "OWNER" and pr["draft"] is False
            and env["GITHUB_REPOSITORY"] == head["repo"]["full_name"] == base["repo"]["full_name"] == REPO
            and head["ref"] == BRANCH and base["ref"] == "main"
            and checkout == head["sha"] == env["REVIEWED"] and re.fullmatch("[0-9a-f]{40}", checkout),
            "expected owner's opening head on hosted Apple silicon")
    lines = [line for line in pr["body"].splitlines() if line.strip().startswith("Independent GO")]
    require(lines == ["Independent GO " + checkout], "missing or ambiguous independent review")


def opening():
    env = os.environ
    keys = "GITHUB_RUN_ID GITHUB_RUN_ATTEMPT ImageOS ImageVersion RUNNER_OS RUNNER_ARCH REVIEWED"
    save(OUT/"schedule.json", dict(PLAN, **{k: env[k] for k in keys.split()}))
    guard(env, decode(Path(env["GITHUB_EVENT_PATH"]).read_bytes()),
          subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(), platform.machine())
    with open(env["GITHUB_ENV"], "a") as out:
        print("SCHEDULE=" + digest(read(OUT/"schedule.json")), file=out)


def merge(record):
    require(record["sha"] == REVISIONS["B"] and record["tree"]["sha"] == TREES["B"]
            and [parent["sha"] for parent in record["parents"]] == PLAN["parents"],
            "wrong tested merge")


def mounted(role, output):
    for test in TESTS[role]:
        require(output.splitlines().count(f"test {test} ... ok".encode()) == 1,
                "missing mounted test")
        print(role, "passed", test, flush=True)


def build(root):
    # The historical test merge can be absent from advertised Git refs. Verify
    # its two parents and tree independently before using the equal head tree.
    with urlopen(f"https://api.github.com/repos/{REPO}/git/commits/{REVISIONS['B']}", timeout=60) as response:
        merge(decode(response.read(65536)))
    manifest = dict(hashes={}, patches={}, mounted={}, inputs=INPUTS, schedule=os.environ["SCHEDULE"])
    require(digest(read(OUT/"schedule.json")) == manifest["schedule"], "changed opening")
    subprocess.run(["git", "fetch", "--no-tags", "--depth=1", f"https://github.com/{REPO}.git",
                    *SOURCE.values()], check=True)
    for role in TESTS:
        driver = role == "driver"
        side = "A" if driver else role
        src, target = root/f"source-{role}", root/f"target-{role}"
        subprocess.run(["git", "worktree", "add", "--detach", src, SOURCE[side]], check=True)
        target.mkdir()

        def run(*cmd):
            return subprocess.check_output(cmd, cwd=src, env=dict(os.environ, CARGO_TARGET_DIR=target,
                                                                  CARGO_PROFILE_TEST_DEBUG="0"))

        def diff():
            return run("git", "diff", "--no-ext-diff", "HEAD", "--")

        def check(patch):
            ids = run("git", "rev-parse", "HEAD", "HEAD^{tree}",
                      *("HEAD:" + k for k in INPUTS)).decode().splitlines()
            require(ids == [SOURCE[side], TREES[side], *INPUTS.values()]
                    and not run("git", "ls-files", "--others") and diff() == patch,
                    "changed source, dependency or mount")
            tools = run("rustc", "-vV") + run("cargo", "-V")
            require(b"host: aarch64-apple-darwin\n" in tools and len(tools) < 2048, "wrong Rust host")
            for key, data in [("toolchain", tools), ("lock", read(src/"Cargo.lock"))]:
                require(manifest.setdefault(key, digest(data)) == digest(data), "build input drift")
            (OUT/"toolchain.txt").write_bytes(tools)

        check(b"")
        (reader if driver else callback).mount(src)
        patch = diff()
        sites = ({"crates/storm-perf/src/" + name for name in reader.driver.PINS} if driver else
                 {str(callback.SRC/name) for name in callback.PINS})
        require(0 < len(patch) <= 1 << 20
                and set(run("git", "diff", "--name-only", "HEAD").decode().splitlines()) == sites,
                "invalid patch")
        (OUT/f"{role}.patch").write_bytes(patch)
        manifest["patches"][role] = digest(patch)
        save(OUT/"sources.json", manifest)
        check(patch)
        package, name = ("storm-perf", "storm-perf") if driver else ("storm-app", "openstorm")
        filters = ["--bin", name, "startup_reader_"] if driver else ["startup_callback_"]
        mounted(role, run("cargo", "test", "--locked", "-p", package, "--lib", *filters,
                          "--", "--test-threads=1"))
        manifest["mounted"][role] = TESTS[role]
        check(patch)
        run("cargo", "build", "--release", "--locked", "-p", package, "--bin", name)
        check(patch)
        binary = target/"release"/name
        manifest["hashes"][role] = digest(read_binary(binary))
        shutil.copyfile(binary, root/role)
        (root/role).chmod(0o500)
        require(digest(read(root/role, 128 << 20)) == manifest["hashes"][role], "copy mismatch")
        save(OUT/"sources.json", manifest)
        shutil.rmtree(target)
    typing.measure.prepare(root/"cache")
    save(OUT/"fixture.json", typing.measure.snapshot(root/"cache"))
    manifest["fixture"] = digest(read(OUT/"fixture.json"))
    save(OUT/"sources.json", manifest)
    with open(os.environ["GITHUB_ENV"], "a") as out:
        print("MANIFEST=" + digest(read(OUT/"sources.json")), file=out)


if __name__ == "__main__":
    try:
        if sys.argv[1] == "guard":
            opening()
        else:
            require(sys.argv[1] == "build", "unknown stage")
            build(Path(os.environ["PRIVATE"]).resolve())
    except Exception as error:
        failure(sys.argv[1], error)
