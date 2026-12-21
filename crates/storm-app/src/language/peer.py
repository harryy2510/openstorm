#!/usr/bin/env python3
"""A single-process stdio peer. Each hover is a barrier for prior opens."""
import json
import os
from pathlib import Path
import signal
import socket
import sys

signal.alarm(30)
events = Path("events")
mode = Path("mode")
pid = os.getpid()
opens = []
previous = Path("previous")
if previous.exists():
    try:
        os.kill(int(previous.read_text()), 0)
    except ProcessLookupError:
        pass
    else:
        raise AssertionError("previous server was not reaped")
previous.write_text(str(pid))


def record(event):
    with events.open("a") as log:
        print(json.dumps(event), file=log)


stream = sys.stdin.buffer
while line := stream.readline():
    signal.alarm(30)
    length = int(line.split(b":")[1])
    while stream.readline().strip():
        pass
    message = json.loads(stream.read(length))
    method = message["method"]
    if method == "exit":
        break
    if method == "textDocument/didOpen":
        doc = message["params"]["textDocument"]
        opens.append([doc["uri"].rsplit("/", 1)[1], doc["text"]])
    if "id" not in message:
        continue
    response = {"jsonrpc": "2.0", "id": message["id"], "result": None}
    if method == "initialize":
        record(["init", pid])
        if mode.read_text() == "fail":
            # Make an accidental retry observable without an unbounded crash loop.
            mode.write_text("answer")
            break
        if mode.read_text() in ("pause", "stuck"):
            gate = socket.socket(socket.AF_UNIX)
            Path("gate").unlink(missing_ok=True)
            gate.bind("gate")
            gate.listen()
        response["result"] = {"capabilities": {
            "positionEncoding": "utf-16", "textDocumentSync": 1,
        }}
    elif method == "textDocument/hover":
        params = message["params"]
        record(["hover", pid, params["position"], sorted(opens), params["textDocument"]["uri"]])
        action = mode.read_text()
        if action == "exit":
            break
        if action == "error":
            del response["result"]
            response["error"] = {"code": -32602, "message": "live error"}
        else:
            response["result"] = {"contents": f"answer from {pid}"}
    body = json.dumps(response).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
    sys.stdout.buffer.flush()
    if method == "initialize" and mode.read_text() in ("pause", "stuck"):
        gate.accept()[0].close()
        gate.close()
