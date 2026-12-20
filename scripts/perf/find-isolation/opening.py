"""One reviewed opening. Only a disposable checkout of A is ever patched."""
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import effects
import git_ready
import measure
import observer
import visits
from archives import A, REPO, OUT, digest, failure, read, require, save

LOCK = "53137bd9fb06a7dd42d34c332af6f5a9f0bf61f0"
BRANCH = "agent/T150-find-isolation"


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
    approvals = [line for line in pr["body"].splitlines() if line.startswith("Independent GO ")]
    require(approvals == ["Independent GO " + checkout], "missing or ambiguous independent review")


def opening():
    env = os.environ
    keys = "GITHUB_RUN_ID GITHUB_RUN_ATTEMPT ImageOS ImageVersion RUNNER_OS RUNNER_ARCH REVIEWED"
    save(OUT/"schedule.json", dict(source=A, lock=LOCK, plan=effects.PLAN,
                                   **{key: env[key] for key in keys.split()}))
    guard(env, json.loads(Path(env["GITHUB_EVENT_PATH"]).read_bytes()),
          subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(), platform.machine())


def mounted(root, cargo):
    names = ["isolated_git_ready", "isolated_git_ready_dispatch", "isolated_git_ready_offline",
             "isolated_git_race"]
    def tests(pattern, expected, **env):
        output = cargo("test", "--locked", "--lib", "-p", "storm-app", pattern,
                       "--", "--test-threads=1", **env)
        passed = re.findall(rb"^test [^ ]+::(isolated_\w+) \.\.\. ok$", output, re.M)
        require(sorted(x.decode() for x in passed) == sorted(expected), "missing mounted test")
        print("passed", *expected, flush=True)

    tests("isolated_git_", names)
    save(OUT/"mounted.json", names)
    measure.prepare(root/"cache")
    snapshot = measure.snapshot(root/"cache")
    save(OUT/"fixture.json", snapshot)
    for ticket, mode in enumerate(effects.MODES, 1):
        work = root/mode
        work.mkdir()
        tests("isolated_worker_prefix", ["isolated_worker_prefix"],
              PREFIX_ROOT=root/"cache"/measure.FIXTURE, PREFIX_LOG=work/"log", PREFIX_SAMPLE=work/"sample",
              ISOLATED_TICKET=str(ticket), ISOLATED_MODE=mode, ISOLATED_SIDECAR=work/"sidecar")
        logs = {}
        measure.records(read(work/"log", 65536), logs)
        costs = measure.costs({measure.HIT: [int(read(work/"sample", 20))/1000]}, logs)
        data = visits.decode(work/"sidecar", ticket, mode, logs)
        require(measure.snapshot(root/"cache") == snapshot, "preflight fixture changed")
        save(OUT/f"prefix-{mode}.json", dict(ticket=ticket, pid=data["pid"], logs=logs, costs=costs))
        (OUT/f"prefix-{mode}.txt").write_bytes(read(work/"sidecar", 4 << 20))


def build(root):
    src = root/"source"
    subprocess.run(["git", "fetch", "--no-tags", "--depth=1", f"https://github.com/{REPO}.git", A],
                   check=True)
    subprocess.run(["git", "worktree", "add", "--detach", src, A], check=True)

    def command(*args, **env):
        return subprocess.check_output(args, cwd=src, env={**os.environ, **env})

    def inputs():
        require(command("git", "rev-parse", "HEAD", "HEAD:Cargo.lock").splitlines()
                == [A.encode(), LOCK.encode()], "source mismatch")
        require(not command("git", "ls-files", "--others", "--exclude-standard"), "unexpected source")
        patch = command("git", "diff", "--no-ext-diff", "HEAD", "--")
        tools = command("rustc", "-vV") + command("cargo", "-V")
        require(b"host: aarch64-apple-darwin\n" in tools and len(tools) < 2048, "wrong Rust host")
        return patch, tools, digest(read(src/"Cargo.lock"))

    hashes = {}
    manifest = dict(source=A, hashes=hashes)
    for role in ("driver", "tests", "C", "D"):
        target = root/f"target-{role}"
        target.mkdir()
        def cargo(*args, **env):
            return command("cargo", *args, CARGO_TARGET_DIR=target, CARGO_PROFILE_TEST_DEBUG="0", **env)
        if role == "driver":
            pristine, tools, lock = inputs()
            require(not pristine, "modified driver source")
            (OUT/"toolchain.txt").write_bytes(tools)
            manifest.update(source_lock=lock, toolchain=digest(tools))
            expected = pristine, tools, lock
        elif role == "tests":
            git_ready.apply(src)
            observer.patch(src)
            with (src/git_ready.SRC/"perf/search.rs").open("ab") as file:
                file.write((HERE/"prefix.rs").read_bytes())
            command("git", "add", "-N", "crates/storm-open-clock")
            patch, current, lock = inputs()
            require(current == tools and 0 < len(patch) < 1 << 20, "invalid mounted sources")
            (OUT/"mounted.patch").write_bytes(patch)
            manifest.update(patch=digest(patch), build_lock=lock)
            expected = patch, tools, lock
        require(inputs() == expected, "inputs changed before build")
        if role == "tests":
            save(OUT/"sources.json", manifest)
            mounted(root, cargo)
        else:
            name = "storm-perf" if role == "driver" else "openstorm"
            cargo("build", "--release", "--locked", "--bin", name)
            binary = target/"release"/name
            hashes[role] = digest(read_binary(binary))
            shutil.copyfile(binary, root/role)
            (root/role).chmod(0o500)
            require(digest(read(root/role, 128 << 20)) == hashes[role], "copy mismatch")
        require(inputs() == expected, "inputs changed during build")
        save(OUT/"sources.json", manifest)
        shutil.rmtree(target)


def read_binary(path):
    # Cargo can hard-link release binaries to their hashed deps entry.
    require(path.resolve() == path and path.is_file() and 0 < path.stat().st_size <= 128 << 20,
            "invalid build output")
    return path.read_bytes()


if __name__ == "__main__":
    try:
        if sys.argv[1] == "guard":
            opening()
        else:
            build(Path(os.environ["PRIVATE"]).resolve())
    except Exception as error:
        failure(sys.argv[1], error)
