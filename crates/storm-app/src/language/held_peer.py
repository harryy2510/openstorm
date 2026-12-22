#!/usr/bin/env python3
"""A parked server exits on command. Only its descendant keeps stdio open."""

import json
import os
from pathlib import Path
import signal
import socket
import sys


def receive():
    line = sys.stdin.buffer.readline()
    length = int(line.split(b":")[1])
    assert sys.stdin.buffer.readline() == b"\r\n"
    return json.loads(sys.stdin.buffer.read(length))


def record(*event):
    with Path("events").open("a") as log:
        print(json.dumps(event), file=log)


def park(gate):
    control, _ = gate.accept()
    command = control.recv(1)
    if command == b"p":
        # The client really sent this hover. Leave it unanswered.
        request = receive()
        assert request["method"] == "textDocument/hover"
        assert request["params"]["textDocument"]["uri"].endswith("/b.ts")
        record("pending", pid, request["params"]["position"])
    else:
        assert command == b"x"
    if os.fork():
        os._exit(0)

    signal.alarm(20)
    os.fstat(0)
    os.fstat(1)
    control.sendall(b"h")
    control.close()
    # No stdio activity until the test explicitly ends the observation.
    release, _ = gate.accept()
    command = release.recv(1)
    os.fstat(0)
    os.fstat(1)
    if command == b"l":
        # The transport-only control routed the new hover to the dead peer.
        assert receive()["method"] == "textDocument/hover"
    else:
        assert command == b"r"
        # Both client workers must have closed their ends by now.
        assert os.read(0, 1) == b""
        try:
            os.write(1, b"!")
        except BrokenPipeError:
            pass
        else:
            raise AssertionError("old reader still open")
    os.close(0)
    os.close(1)
    release.sendall(b"d")
    os._exit(0)


signal.alarm(20)
pid = os.getpid()
previous = Path("previous")
if previous.exists():
    try:
        os.kill(int(previous.read_text()), 0)
    except ProcessLookupError:
        pass
    else:
        raise AssertionError("previous child still present")
previous.write_text(str(pid))
opens = []
mode = Path("mode")
replacement = None
while True:
    message = receive()
    signal.alarm(20)
    method = message["method"]
    if method == "exit":
        record("exit", pid)
        break
    if method == "textDocument/didOpen":
        doc = message["params"]["textDocument"]
        opens.append([doc["uri"].rsplit("/", 1)[1], doc["text"]])
        if mode.read_text() == "first-open":
            record("opens", pid, opens)
            mode.write_text("answer")
            break
        if replacement and len(opens) == 2:
            record("opens", pid, sorted(opens))
            park(replacement)
    if "id" not in message:
        continue
    response = {"jsonrpc": "2.0", "id": message["id"], "result": None}
    action = mode.read_text()
    if method == "initialize":
        record("init", pid)
        if action in ("replace", "twice"):
            replacement = socket.socket(socket.AF_UNIX)
            replacement.bind(f"control-{pid}")
            replacement.listen()
            mode.write_text("replace" if action == "twice" else "answer")
        if action == "fail":
            mode.write_text("answer")
            break
        response["result"] = {"capabilities": {
            "positionEncoding": "utf-16", "textDocumentSync": 1,
        }}
    elif method == "textDocument/hover":
        params = message["params"]
        name = params["textDocument"]["uri"].rsplit("/", 1)[1]
        record("hover", pid, name, params["position"], sorted(opens))
        if action == "park":
            gate = socket.socket(socket.AF_UNIX)
            gate.bind("control")
            gate.listen()
            mode.write_text("answer")
        if action == "error":
            del response["result"]
            response["error"] = {"code": -32602, "message": "live error"}
        else:
            response["result"] = {"contents": f"answer from {pid}"}
    elif method == "shutdown":
        record("shutdown", pid)
    body = json.dumps(response).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
    sys.stdout.buffer.flush()
    if method == "textDocument/hover" and action == "park":
        park(gate)
