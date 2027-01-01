"""Drive the release app, keeping it alive until Stop has proved teardown."""

from contextlib import contextmanager
import json
import os
from pathlib import Path
import select
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time


def fixture(root):
    project = root / "Mapped Project"
    project.mkdir()
    source = project / "fixture.ts"
    code = """let answer = 40;
answer += 2;
console.log('fixture answer', answer);
setInterval(() => {}, 1000);
"""
    source.write_text(code.replace("let answer", "let answer: number"))
    # Leave two generated lines unmapped. TS 2 and 3 execute at JS 4 and 5.
    source.with_suffix(".js").write_text(
        "'use strict';\n"
        f"require('node:fs').writeFileSync({json.dumps(str(root / 'target.pid'))}, String(process.pid));\n"
        + code + "//# sourceMappingURL=fixture.js.map\n"
    )
    source.with_suffix(".js.map").write_text(json.dumps({
        "version": 3, "file": "fixture.js", "sources": [source.name],
        "sourcesContent": [source.read_text()], "names": [],
        "mappings": ";;AAAA;AACA;AACA;AACA",
    }))
    return source


def environment(root):
    home = root / "profile"
    home.mkdir()
    env = {k: v for k, v in os.environ.items() if not k.startswith(("OPENSTORM_", "XDG_"))}
    # Observe the real Node launch before any entry point can change its argv.
    # Do not replace Node, route DAP traffic, or tell the app where js-debug is.
    probe = root / "record.cjs"
    probe.write_text("""
const fs = require('node:fs');
if (require('node:worker_threads').isMainThread) {
    fs.appendFileSync(__dirname + '/launches', JSON.stringify({
        pid: process.pid, parent: process.ppid, argv: process.argv, flags: process.execArgv,
        stdin: fs.fstatSync(0).isFIFO(), stdout: fs.fstatSync(1).isFIFO(),
    }) + '\\n');
}
""")
    env.update(HOME=str(home), CFFIXED_USER_HOME=str(home), OPENSTORM_PERF="packaged_debug",
               NODE_OPTIONS=f'--require="{probe}"')
    return env


def alive(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    return True


def remaining(deadline, phase):
    seconds = deadline - time.monotonic()
    if seconds <= 0:
        raise TimeoutError(phase)
    return seconds


def expect(proc, deadline, evidence):
    line = b""
    while b"\n" not in line:
        if not select.select([proc.stdout], [], [], remaining(deadline, evidence))[0]:
            raise TimeoutError(evidence)
        block = os.read(proc.stdout.fileno(), 4096)
        if not block or len(line) + len(block) > 4096:
            raise RuntimeError(f"missing or oversized {evidence}: {line!r}")
        line += block
    if line != f"packaged_debug {evidence}\n".encode() or proc.poll() is not None:
        raise RuntimeError(f"expected {evidence} from live app, got {line!r}")
    print(line.decode().strip(), flush=True)


def send(proc, command):
    proc.stdin.write(f"{command}\n".encode())
    proc.stdin.flush()


def packaged_debug(proc, root, contents, source, deadline):
    expect(proc, deadline, "ready")
    send(proc, "start")
    expect(proc, deadline, f"{source}:2 answer=40 watch=41")
    send(proc, "step")
    expect(proc, deadline, f"{source}:3 answer=42 watch=43")
    send(proc, "resume")
    expect(proc, deadline, "fixture answer 42")

    records = [json.loads(line) for line in (root / "launches").read_text().splitlines()]
    adapter, = [record for record in records if record["parent"] == proc.pid]
    print("adapter launch", adapter, flush=True)
    entry = contents / "Resources/js-debug/src/flatSessionLauncher.js"
    check_adapter(adapter, entry)
    return adapter["pid"], int((root / "target.pid").read_text())


def check_adapter(adapter, entry):
    node = Path(shutil.which("node")).resolve(strict=True)
    if (adapter["argv"] != [str(node), str(entry)] or adapter["flags"]
            or adapter["stdin"] is not True or adapter["stdout"] is not True
            or entry.resolve(strict=True) != entry):
        raise RuntimeError("expected the extracted flatSessionLauncher.js on stdio")


def transport_controls(root):
    # Exercise the same preload and check with one descriptor changed at a time.
    entry = root / "flatSessionLauncher.js"
    entry.write_text("")
    env = environment(root)
    launches = root / "launches"
    for pipes in [(True, True), (False, True), (True, False), (False, False)]:
        launches.write_text("")
        peer, child = socket.socketpair()
        with peer, child:
            subprocess.run(
                ["node", entry], env=env, check=True, timeout=10,
                stdin=subprocess.PIPE if pipes[0] else child,
                stdout=subprocess.PIPE if pipes[1] else child,
            )
        record = json.loads(launches.read_text())
        if (record["stdin"], record["stdout"]) != pipes:
            raise RuntimeError(f"incorrect descriptor evidence for {pipes}: {record}")
        if all(pipes):
            check_adapter(record, entry)
        else:
            check_adapter(dict(record, stdin=True, stdout=True), entry)
            try:
                check_adapter(record, entry)
            except RuntimeError:
                continue
            raise RuntimeError(f"accepted socket transport: {record}")


def packaged_debug_stop(proc, pids, deadline):
    if (any(pid <= 1 or pid == proc.pid for pid in pids) or len(set(pids)) != 2
            or not all(alive(pid) for pid in pids) or proc.poll() is not None):
        raise RuntimeError(f"missing live adapter or target before Stop: {pids}")
    print("packaged_debug_stop live adapter and target", pids, flush=True)
    send(proc, "stop")
    expect(proc, deadline, "Stopped")
    shutdown = min(deadline, time.monotonic() + 10)
    while any(alive(pid) for pid in pids):
        remaining(shutdown, f"leaked adapter or target: {pids}")
        time.sleep(0.02)
    if proc.poll() is not None:
        raise RuntimeError("app exited before Stop was verified")
    print("packaged_debug_stop both gone before app exit", pids, flush=True)
    send(proc, "exit")
    tail, _ = proc.communicate(timeout=remaining(deadline, "app exit"))
    if proc.returncode or tail != b"packaged_debug complete\n":
        raise RuntimeError(f"incomplete session: {proc.returncode}, {tail!r}")


@contextmanager
def cleanup_on_failure(proc):
    try:
        yield
    except BaseException:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        except OSError as error:
            print(f"packaged_debug: group cleanup failed: {error}", file=sys.stderr)
            try:
                proc.kill()
            except OSError as error:
                print(f"packaged_debug: app cleanup failed: {error}", file=sys.stderr)
        try:
            proc.wait(timeout=5)
        except (OSError, subprocess.TimeoutExpired) as error:
            print(f"packaged_debug: app wait failed: {error}", file=sys.stderr)
        raise


def cleanup_control():
    from unittest.mock import Mock, patch

    proc = Mock(pid=123)
    primary = RuntimeError("missing mapped stop")
    with patch.object(os, "killpg", side_effect=PermissionError) as group, patch("sys.stderr"):
        try:
            with cleanup_on_failure(proc):
                raise primary
        except RuntimeError as error:
            if error is not primary:
                raise
        else:
            raise RuntimeError("cleanup suppressed the missing stop")
    group.assert_called_once_with(proc.pid, signal.SIGKILL)
    proc.kill.assert_called_once_with()
    proc.wait.assert_called_once_with(timeout=5)


def run(root, archive):
    unpacked = root / "Relocated Applications"
    subprocess.run(["ditto", "-x", "-k", archive, unpacked], check=True, timeout=60)
    app = unpacked / "OpenStorm.app"
    subprocess.run(["codesign", "--verify", "--deep", "--strict", app], check=True, timeout=60)
    contents = app / "Contents"
    source = fixture(root)
    cwd = root / "unrelated"
    cwd.mkdir()
    proc = subprocess.Popen(
        [contents / "MacOS/openstorm", source], cwd=cwd, env=environment(root),
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, start_new_session=True,
    )
    with cleanup_on_failure(proc):
        deadline = time.monotonic() + 100
        pids = packaged_debug(proc, root, contents, source, deadline)
        packaged_debug_stop(proc, pids, deadline)
        try:
            os.killpg(proc.pid, 0)
        except ProcessLookupError:
            return
        raise RuntimeError("surviving application process group")


if __name__ == "__main__":
    cleanup_control()
    with tempfile.TemporaryDirectory() as controls:
        transport_controls(Path(controls).resolve())
    with tempfile.TemporaryDirectory() as scratch:
        run(Path(scratch).resolve(), Path(sys.argv[1]).resolve(strict=True))
