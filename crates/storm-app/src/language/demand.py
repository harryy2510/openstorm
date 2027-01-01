#!/usr/bin/env python3
"""One stdio server per launch. Record before acknowledging each request."""
import json
import os
from pathlib import Path
import signal
import socket
import sys

signal.alarm(30)
pid = os.getpid()


def record(*fields):
    with open("events", "a") as log:
        print(json.dumps([pid, *fields]), file=log)


record("launch")
stream = sys.stdin.buffer
while line := stream.readline():
    signal.alarm(30)
    length = int(line.split(b":")[1])
    while stream.readline().strip():
        pass
    message = json.loads(stream.read(length))
    method = message["method"].split("/")[-1]
    result = None
    error = None
    if method == "initialize":
        record(method)
        if Path("ready").exists():
            with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as gate:
                gate.settimeout(5)
                gate.bind("release")
                gate.sendto(b"?", "ready")
                assert gate.recv(1) == b"!"
        result = {"capabilities": {"textDocumentSync": 1, "positionEncoding": "utf-16"}}
    elif method in ("shutdown", "exit"):
        assert "params" not in message
        record(method)
        if method == "exit":
            break
        if Path("retiring").exists():
            with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as gate:
                gate.settimeout(5)
                gate.bind("ack")
                gate.sendto(b"?", "retiring")
                assert gate.recv(1) == b"!"
    elif "textDocument" in message.get("params", {}):
        params = message["params"]
        doc = params["textDocument"]
        name = doc["uri"].rsplit("/", 1)[1]
        if method == "didOpen":
            record(method, name, doc["text"])
            if Path("opened").exists():
                with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as opened:
                    opened.sendto(name.encode(), "opened")
        elif method == "didChange":
            change, = params["contentChanges"]
            record(method, name, change["text"])
            if Path("changed").exists():
                with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as changed:
                    changed.sendto(change["text"].encode(), "changed")
        elif method == "hover":
            record(method, name)
            result = {"contents": f"{name} from {pid}"}
        elif method == "diagnostic":
            record(method, name)
            if Path("hold-diagnostic").exists():
                Path("hold-diagnostic").unlink()
                with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as held:
                    held.sendto(b"?", "diagnostic-ready")
                continue
            if Path("fail-diagnostic").exists():
                error = {"code": -32603, "message": "controlled failure"}
            else:
                result = {"kind": "full", "items": [{
                    "message": "controlled type error", "severity": 1, "code": 2322,
                    "range": {"start": {"line": 1, "character": 0},
                              "end": {"line": 1, "character": 6}},
                }]}
        else:
            record(method, name)
    if "id" in message:
        payload = {"error": error} if error else {"result": result}
        body = json.dumps({"jsonrpc": "2.0", "id": message["id"], **payload}).encode()
        sys.stdout.buffer.write(f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
        sys.stdout.buffer.flush()
