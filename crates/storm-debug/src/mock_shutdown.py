"""A DAP peer which leaves evaluations outstanding until both disconnects arrive."""

import json
import os
from pathlib import Path
import socket
import stat
import subprocess
import sys


def read():
    length = int(sys.stdin.buffer.readline().split(b":", 1)[1])
    assert sys.stdin.buffer.readline() == b"\r\n"
    return json.loads(sys.stdin.buffer.read(length))


def write(kind, **fields):
    global seq
    seq += 1
    body = json.dumps(dict(type=kind, seq=seq, **fields)).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
    sys.stdout.buffer.flush()


def respond(request, success=True, **body):
    write("response", request_seq=request["seq"], command=request["command"],
          success=success, sessionId=request.get("sessionId"), body=body)


def output(line):
    write("event", event="output", body={"output": line})


for fd in (0, 1):
    assert stat.S_ISFIFO(os.fstat(fd).st_mode)

seq = 0
evaluations = []
disconnects = []
while True:
    request = read()
    command = request["command"]
    session = request.get("sessionId")
    if command == "initialize":
        respond(request)
        write("event", event="initialized", sessionId=session)
    elif command == "launch":
        if Path("record").exists():
            mode, limit = "ack", 0
            Path("launch.json").write_text(json.dumps(request["arguments"]))
            Path("adapter-pid").write_text(str(os.getpid()))
            Path("cwd").write_bytes(os.getcwdb())
            for key in ("PATH", "TMPDIR", "HOME", "CARGO_PKG_NAME"):
                Path(key).write_bytes(os.environb[key.encode()])
            if Path("probe").exists():
                result = subprocess.check_output(["/usr/bin/env", "node"])
                Path("descendant").write_bytes(result)
        else:
            mode, limit = request["arguments"]["args"]
        child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"],
                                 stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                 stderr=subprocess.DEVNULL)
        Path("pid").write_text(str(child.pid))
        respond(request)
    elif command == "attach":
        respond(request)
    elif command == "configurationDone":
        respond(request)
        if session is None:
            write("request", command="attachedChildSession",
                  arguments={"config": {"sessionId": "worker"}})
        else:
            write("event", event="stopped", sessionId=session,
                  body={"reason": "breakpoint", "threadId": 1})
    elif command == "stackTrace":
        respond(request, stackFrames=[{"id": 1, "name": "main", "line": 1, "column": 1}])
    elif command == "scopes":
        respond(request, scopes=[])
        if Path("hold").exists():
            # Keep copies of another adapter's stdio until this process exits.
            with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as receiver:
                receiver.bind("stdio.sock")
                output("ready")
                _, held, _, _ = socket.recv_fds(receiver, 1, 2)
                assert len(held) == 2
                output("retained")
        else:
            if Path("share").exists():
                with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as sender:
                    sender.connect("../holder/stdio.sock")
                    socket.send_fds(sender, [b"x"], [0, 1])
            output("ready")
    elif command == "evaluate":
        assert session == "worker"
        evaluations.append(request)
        output(f"pending {len(evaluations)}")
    elif command == "disconnect":
        assert len(evaluations) == int(limit)
        assert request["arguments"]["terminateDebuggee"] is True
        disconnects.append(request)
        if len(disconnects) == 1:
            assert session == "worker"
            continue
        assert session is None
        assert child.poll() is None
        child.terminate()
        child.wait(timeout=2)
        Path("terminated").write_text("worker then root")
        if evaluations:
            respond(evaluations[0], success=False)
        respond(disconnects[0], success=mode != "reject")
        if mode != "timeout":
            respond(request)
        # Stay alive with stdout open, including when withholding the root reply.
        sys.stdin.buffer.read()
        break
    else:
        raise AssertionError(command)
