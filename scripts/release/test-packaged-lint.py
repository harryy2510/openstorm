"""Drive the extracted release, observing actual child executable paths on macOS."""

import ctypes
import os
from pathlib import Path
import select
import shlex
import signal
import subprocess
import sys
import tempfile
import time

SAVED = b"export async function build() { await Promise.resolve(); }\n"
HELPER = Path("Contents/Resources/tsgolint/tsgolint")
SERVER = Path("Contents/Resources/typescript/lib/tsc")
PROC = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True)
PROC.proc_listchildpids.argtypes = [ctypes.c_int, ctypes.c_void_p, ctypes.c_int]
PROC.proc_pidpath.argtypes = [ctypes.c_int, ctypes.c_void_p, ctypes.c_uint32]


def children(pid):
    ids = (ctypes.c_int * 128)()
    ctypes.set_errno(0)
    count = PROC.proc_listchildpids(pid, ids, ctypes.sizeof(ids))
    if count < 0 or count >= len(ids) or (not count and ctypes.get_errno()):
        raise RuntimeError(f"cannot enumerate children of {pid}: {ctypes.get_errno()}")
    return set(ids[:count])


def executable(pid):
    path = ctypes.create_string_buffer(4096)
    if PROC.proc_pidpath(pid, path, len(path)) > 0:
        return Path(os.fsdecode(path.value))
    # A child can exit between enumeration and lookup. Never count that as proof.
    return None


def alive(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    return True


def remaining(deadline, phase):
    seconds = deadline - time.monotonic()
    if seconds <= 0:
        raise TimeoutError(f"timed out waiting for {phase}")
    return seconds


def observe(proc, app, source, marker, missing):
    # The app waits at each checkpoint. Observe a new helper *during* each
    # snapshot, never crediting an earlier launch for the unsaved revision.
    deadline = time.monotonic() + 90
    observed = {}
    pending = b""
    for phase in ("saved", "missing" if missing else "reported", "removed", "closed"):
        helpers = set()
        while b"\n" not in pending:
            remaining(deadline, phase)
            for pid in children(proc.pid):
                if pid in observed:
                    continue
                path = executable(pid)
                if path is None:
                    continue
                print(f"{phase}: child {pid} {path}", flush=True)
                observed[pid] = path
                if path == app / HELPER and not missing:
                    helpers.add(pid)
                elif path != app / SERVER:
                    raise RuntimeError(f"unexpected child {pid} {path}")
            if select.select([proc.stdout], [], [], 0.001)[0]:
                data = os.read(proc.stdout.fileno(), 4096)
                if not data or len(pending) + len(data) > 4096:
                    raise RuntimeError(f"missing or oversized {phase} response: {pending!r}")
                pending += data
        line, _, pending = pending.partition(b"\n")
        if line != f"packaged-lint {phase}".encode():
            raise RuntimeError(f"expected {phase}, got {line!r}")
        if len(helpers) != int(not missing and phase != "closed"):
            raise RuntimeError(f"{phase}: wrong bundled launches: {helpers}")
        if any(alive(pid) for pid in helpers):
            raise RuntimeError(f"{phase}: lint child survived publication")
        if source.read_bytes() != SAVED or marker.exists():
            raise RuntimeError(f"{phase}: disk changed or decoy ran")
        if phase == "closed":
            # Require teardown while OpenStorm is still alive. Account for
            # background LSP shutdown, and remember PIDs even after reparenting.
            while children(proc.pid) or any(alive(pid) for pid in observed):
                remaining(deadline, "child shutdown")
                time.sleep(0.02)
        proc.stdin.write(b"continue\n")
        proc.stdin.flush()
    tail, _ = proc.communicate(timeout=remaining(deadline, "exit"))
    if proc.returncode or pending + tail != b"packaged-lint complete\n":
        raise RuntimeError(f"incomplete session: {proc.returncode}, {pending + tail!r}")
    try:
        os.killpg(proc.pid, 0)
    except ProcessLookupError:
        return
    raise RuntimeError("descendant survived application exit")


def run(root, app, name, missing):
    subprocess.run(["codesign", "--verify", "--deep", "--strict", app], check=True)
    case = root / name
    home, cwd, project, search = (case / d for d in ("home", "cwd", "project", "bin"))
    home.mkdir(parents=True)
    marker = case / "decoy ran"
    for directory in (cwd, search, project / "node_modules/.bin", case / "node_modules/.bin"):
        directory.mkdir(parents=True)
        for command in ("tsrs-lint", "tsgolint"):
            decoy = directory / command
            decoy.write_text(f"#!/bin/sh\n: > {shlex.quote(str(marker))}\nexit 1\n")
            decoy.chmod(0o755)
    source = project / "source.ts"
    source.write_bytes(SAVED)
    (project / "tsconfig.json").write_text(
        '{"compilerOptions":{"target":"ES2022","module":"ESNext"},"files":["source.ts"]}'
    )
    (project / ".oxlintrc.json").write_text(
        '{"options":{"typeAware":true},"rules":{"typescript/no-floating-promises":"error"}}'
    )
    env = dict(os.environ, HOME=str(home), CFFIXED_USER_HOME=str(home),
               PATH=str(search), OPENSTORM_PERF=name)
    for key in ("OXLINT_TSGOLINT_PATH", "OPENSTORM_TYPESCRIPT7", "XDG_DATA_HOME", "XDG_CONFIG_HOME"):
        env.pop(key, None)
    proc = subprocess.Popen(
        [app / "Contents/MacOS/openstorm", project], env=env, cwd=cwd,
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, start_new_session=True,
    )
    try:
        observe(proc, app, source, marker, missing)
        if source.read_bytes() != SAVED or marker.exists():
            raise RuntimeError("disk changed or decoy ran during shutdown")
    finally:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        proc.wait(timeout=5)
    print(f"{name} passed", flush=True)


def packaged_lint(root, archive):
    unpacked = root / "Relocated Applications"
    subprocess.run(["ditto", "-x", "-k", archive, unpacked], check=True)
    app = unpacked / "OpenStorm.app"
    run(root, app, "packaged_lint", False)
    return app


def packaged_lint_failure(root, original):
    app = root / "Missing Helper.app"
    subprocess.run(["ditto", original, app], check=True)
    (app / HELPER).unlink()
    subprocess.run(["codesign", "--force", "--sign", "-", app], check=True)
    run(root, app, "packaged_lint_failure", True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="OpenStorm lint ") as tmp:
        root = Path(tmp).resolve()
        packaged_lint_failure(root, packaged_lint(root, sys.argv[1]))
