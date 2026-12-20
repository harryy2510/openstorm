"""One reviewed opening. Only the disposable driver receives a patch."""
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import tail
import driver
import opening as isolation
from opening import LOCK, OUT, REPO, digest, failure, measure, read, require, save
from sources import decode

BRANCH = "agent/T173-typing-pairs"
SOURCE = dict(A=tail.REVISIONS["A"], B="c9894ca049893ee086df58c27c23c7e2b1807518")
TREES = dict(A="0e4194364153a07cd6d1c39e16099d7bdac145e8", B="8ed3a31ef4c07190f7bba18943aa45257b6df688")
INPUTS = [LOCK, "73cb934de4706a914c15e8db2a3c037ce75699d9", "33efba19eca70a0721669965f491a523dc1095cc"]
TESTS = ["typing_pair_driver", "typing_pair_outputs"]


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
    save(OUT/"schedule.json", dict(pr=191, historical_runs=dict(A=50660339290, B=50666821751),
         revisions=tail.REVISIONS, checkouts=SOURCE, trees=TREES, plan=list(tail.schedule()),
         **{k: env[k] for k in keys.split()}))
    guard(env, decode(Path(env["GITHUB_EVENT_PATH"]).read_bytes()),
          subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(), platform.machine())


def mounted(output):
    for name in TESTS:
        require(output.splitlines().count(f"test typing_pair_preflight::{name} ... ok".encode()) == 1,
                "missing mounted test")
        print("passed", name, flush=True)


def build(root):
    manifest = dict(hashes={}, trees=TREES, checkouts=SOURCE, inputs=INPUTS)
    subprocess.run(["git", "fetch", "--no-tags", "--depth=1", f"https://github.com/{REPO}.git",
                    *SOURCE.values()], check=True)
    for role in ("driver", "A", "B"):
        side = "A" if role == "driver" else role
        src, target = root/f"source-{role}", root/f"target-{role}"
        subprocess.run(["git", "worktree", "add", "--detach", src, SOURCE[side]], check=True)
        target.mkdir()

        def run(*cmd):
            return subprocess.check_output(cmd, cwd=src, env=dict(os.environ, CARGO_TARGET_DIR=target,
                                                                  CARGO_PROFILE_TEST_DEBUG="0"))

        def check(patch):
            ids = run("git", "rev-parse", "HEAD", "HEAD^{tree}", "HEAD:Cargo.lock",
                      "HEAD:rust-toolchain.toml", "HEAD:crates/storm-perf").decode().splitlines()
            require(ids == [SOURCE[side], TREES[side], *INPUTS]
                    and not run("git", "ls-files", "--others", "--exclude-standard")
                    and run("git", "diff", "--no-ext-diff", "HEAD", "--") == patch,
                    "changed source, dependency or mount")
            tools = run("rustc", "-vV") + run("cargo", "-V")
            require(b"host: aarch64-apple-darwin\n" in tools and len(tools) < 2048, "wrong Rust host")
            for key, data in [("toolchain", tools), ("lock", read(src/"Cargo.lock"))]:
                require(manifest.setdefault(key, digest(data)) == digest(data), "build input drift")
            (OUT/"toolchain.txt").write_bytes(tools)

        patch = b""
        check(patch)
        if role == "driver":
            driver.mount(src)
            patch = run("git", "diff", "--no-ext-diff", "HEAD", "--")
            require(0 < len(patch) <= 1 << 20, "invalid patch")
            (OUT/"driver.patch").write_bytes(patch)
            manifest.update(patch=digest(patch))
            save(OUT/"sources.json", manifest)
            check(patch)
            mounted(run("cargo", "test", "--locked", "-p", "storm-perf", "--bin", "storm-perf",
                        "typing_pair_preflight::", "--", "--test-threads=1"))
            manifest.update(mounted=TESTS)
            name, flags = "storm-perf", []
        else:
            name, flags = "openstorm-type-trace", ["-p", "storm-app", "--features", "type-trace"]
        check(patch)
        run("cargo", "build", "--release", "--locked", *flags, "--bin", name)
        check(patch)
        binary = target/"release"/name
        manifest["hashes"][role] = digest(isolation.read_binary(binary))
        shutil.copyfile(binary, root/role)
        (root/role).chmod(0o500)
        require(digest(read(root/role, 128 << 20)) == manifest["hashes"][role], "copy mismatch")
        save(OUT/"sources.json", manifest)
        shutil.rmtree(target)
    measure.prepare(root/"cache")
    save(OUT/"fixture.json", measure.snapshot(root/"cache"))


if __name__ == "__main__":
    try:
        if sys.argv[1] == "guard":
            opening()
        else:
            require(sys.argv[1] == "build", "unknown stage")
            build(Path(os.environ["PRIVATE"]).resolve())
    except Exception as error:
        failure(sys.argv[1], error)
